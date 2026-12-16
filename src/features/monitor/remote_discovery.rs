//! Discover local capture sources without changing the server's environment.
//! Socket/device presence is only a hint: a bounded image probe admits a source.
use super::{DesktopEnvironment, Monitor, native_capture, parse_ppm, run_with_timeout};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    fs::{self, OpenOptions},
    io::Read,
    os::unix::fs::{FileTypeExt, MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};

const MAX_CANDIDATES: usize = 8;
const MAX_ENTRIES: usize = 128;
const PROBE_TIMEOUT: Duration = Duration::from_millis(700);
const SCAN_TIMEOUT: Duration = Duration::from_millis(1600);
const CACHE_TIME: Duration = Duration::from_secs(10);
const REFRESH_INTERVAL: Duration = Duration::from_millis(500);

#[derive(Clone, Debug)]
pub(in super::super) struct DisplaySource {
    pub id: String,
    pub display: String,
    pub environment: DesktopEnvironment,
    pub monitors: Vec<Monitor>,
}

#[derive(Default)]
struct Cache {
    scanned: Option<Instant>,
    sources: Vec<DisplaySource>,
}

pub(in super::super) struct Discovery {
    cache: Mutex<Cache>,
    scanning: Arc<tokio::sync::Mutex<()>>,
    waiters: tokio::sync::Semaphore,
}

impl Default for Discovery {
    fn default() -> Self {
        Self {
            cache: Mutex::new(Cache::default()),
            scanning: Arc::new(tokio::sync::Mutex::new(())),
            waiters: tokio::sync::Semaphore::new(8),
        }
    }
}

impl Discovery {
    fn cached(&self, refresh: bool) -> Result<Option<Vec<DisplaySource>>, String> {
        let cache = self
            .cache
            .lock()
            .map_err(|_| "Display discovery lock poisoned")?;
        let age = if refresh {
            REFRESH_INTERVAL
        } else {
            CACHE_TIME
        };
        Ok(cache
            .scanned
            .filter(|t| t.elapsed() < age)
            .map(|_| cache.sources.clone()))
    }

    pub(in super::super) async fn sources(
        self: &Arc<Self>,
        environment: &DesktopEnvironment,
        refresh: bool,
    ) -> Result<Vec<DisplaySource>, String> {
        if let Some(sources) = self.cached(refresh)? {
            return Ok(sources);
        }
        let _waiter = self
            .waiters
            .try_acquire()
            .map_err(|_| "Display discovery is busy")?;
        let scan_guard = self.scanning.clone().lock_owned().await;
        if let Some(sources) = self.cached(refresh)? {
            return Ok(sources);
        }
        let environment = environment.clone();
        // The worker holds the scan lock's work even if its HTTP caller leaves.
        // Store the result inside the worker so cancelled requests can reuse it.
        let discovery = self.clone();
        tokio::task::spawn_blocking(move || {
            let _scan_guard = scan_guard;
            let sources = scan(&environment);
            let mut cache = discovery
                .cache
                .lock()
                .map_err(|_| "Display discovery lock poisoned")?;
            cache.scanned = Some(Instant::now());
            cache.sources = sources.clone();
            Ok(sources)
        })
        .await
        .map_err(|e| format!("Display discovery: {e}"))?
    }
}

fn entries(path: &Path) -> Vec<PathBuf> {
    fs::read_dir(path)
        .into_iter()
        .flatten()
        .take(MAX_ENTRIES)
        .filter_map(Result::ok)
        .map(|e| e.path())
        .collect()
}

fn runtime_dirs(environment: &DesktopEnvironment) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(path) = environment.runtime_dir.as_ref().map(PathBuf::from)
        && path.is_absolute()
    {
        dirs.push(path);
    }
    let mut others = entries(Path::new("/run/user"));
    others.sort();
    for path in others {
        if dirs.len() >= 16 {
            break;
        }
        if path
            .file_name()
            .is_some_and(|n| n.as_encoded_bytes().iter().all(u8::is_ascii_digit))
            && path.is_dir()
            && !dirs.contains(&path)
        {
            dirs.push(path);
        }
    }
    dirs
}

fn user_homes() -> HashMap<u32, String> {
    let mut bytes = Vec::new();
    if let Ok(file) = fs::File::open("/etc/passwd") {
        let _ = file.take(1024 * 1024 + 1).read_to_end(&mut bytes);
    }
    if bytes.len() > 1024 * 1024 {
        return HashMap::new();
    }
    String::from_utf8_lossy(&bytes)
        .lines()
        .filter_map(|line| {
            let mut parts = line.split(':');
            let uid = parts.nth(2)?.parse().ok()?;
            let home = parts.nth(2)?;
            Path::new(home)
                .is_absolute()
                .then(|| (uid, home.to_owned()))
        })
        .collect()
}

fn authority_paths(environment: &DesktopEnvironment, runtimes: &[PathBuf]) -> Vec<String> {
    let mut paths = Vec::new();
    if let Some(path) = &environment.xauthority {
        paths.push(path.clone());
    }
    if let Some(home) = &environment.home {
        paths.push(
            Path::new(home)
                .join(".Xauthority")
                .to_string_lossy()
                .into_owned(),
        );
    }
    for runtime in runtimes {
        let mut files = entries(runtime);
        files.sort();
        files.push(runtime.join("gdm/Xauthority"));
        for path in files {
            let name = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
            if (name.contains("Xauthority")
                || name.contains("Xwaylandauth")
                || name.starts_with(".Xwayland-auth"))
                && path
                    .metadata()
                    .is_ok_and(|m| m.is_file() && m.len() <= 1024 * 1024)
            {
                let path = path.to_string_lossy().into_owned();
                if !paths.contains(&path) {
                    paths.push(path);
                }
            }
            if paths.len() >= 8 {
                return paths;
            }
        }
    }
    paths
}

#[derive(Clone)]
struct Candidate {
    environment: DesktopEnvironment,
    authorities: Vec<String>,
}

fn authority_matches(path: &str, display: &str) -> bool {
    let Some(number) = display.rsplit(':').next().and_then(|n| n.split('.').next()) else {
        return false;
    };
    let Ok(file) = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)
    else {
        return false;
    };
    if !file
        .metadata()
        .is_ok_and(|m| m.is_file() && m.len() <= 1024 * 1024)
    {
        return false;
    }
    let mut data = Vec::new();
    if file.take(1024 * 1024 + 1).read_to_end(&mut data).is_err() || data.len() > 1024 * 1024 {
        return false;
    }
    fn field<'a>(bytes: &mut &'a [u8]) -> Option<&'a [u8]> {
        let length = u16::from_be_bytes(bytes.split_off(..2)?.try_into().ok()?) as usize;
        bytes.split_off(..length)
    }
    let mut bytes = data.as_slice();
    while bytes.split_off(..2).is_some() {
        if field(&mut bytes).is_none() {
            return false;
        }
        let Some(n) = field(&mut bytes) else {
            return false;
        };
        let Some(name) = field(&mut bytes) else {
            return false;
        };
        if field(&mut bytes).is_none() {
            return false;
        }
        if (n.is_empty() || n == number.as_bytes()) && name == b"MIT-MAGIC-COOKIE-1" {
            return true;
        }
    }
    false
}

fn fresh(environment: &DesktopEnvironment, backend: &str) -> DesktopEnvironment {
    DesktopEnvironment {
        backend: backend.into(),
        display: None,
        wayland_display: None,
        runtime_dir: None,
        gpu_card: None,
        selected_backend: Arc::new(Mutex::new(Some(backend.into()))),
        ..environment.clone()
    }
}

fn candidates(environment: &DesktopEnvironment) -> Vec<Candidate> {
    let runtimes = runtime_dirs(environment);
    let authorities = authority_paths(environment, &runtimes);
    let homes = user_homes();
    let mut x11 = Vec::new();
    let mut seen = HashSet::new();
    if let Some(display) = &environment.display {
        let mut selected = fresh(environment, "x11");
        selected.display = Some(display.clone());
        let server = display.rsplit_once(':').map_or_else(
            || display.clone(),
            |(host, rest)| format!("{host}:{}", rest.split('.').next().unwrap_or(rest)),
        );
        seen.insert(server);
        x11.push(Candidate {
            environment: selected,
            authorities: authorities.clone(),
        });
    }
    let mut sockets = entries(Path::new("/tmp/.X11-unix"));
    sockets.sort();
    for socket in sockets {
        if x11.len() >= MAX_CANDIDATES {
            break;
        }
        let Some(number) = socket
            .file_name()
            .and_then(|n| n.to_str())
            .and_then(|n| n.strip_prefix('X'))
            .filter(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
            .and_then(|n| n.parse::<u16>().ok())
        else {
            continue;
        };
        let Ok(metadata) = socket.metadata() else {
            continue;
        };
        let display = format!(":{number}");
        if !metadata.file_type().is_socket() || !seen.insert(display.clone()) {
            continue;
        }
        let mut selected = fresh(environment, "x11");
        selected.display = Some(display);
        let mut paths = authorities.clone();
        if let Some(home) = homes.get(&metadata.uid()) {
            let path = Path::new(home)
                .join(".Xauthority")
                .to_string_lossy()
                .into_owned();
            if !paths.contains(&path) {
                paths.insert(usize::from(!paths.is_empty()), path);
            }
        }
        paths.truncate(8);
        x11.push(Candidate {
            environment: selected,
            authorities: paths,
        });
    }
    let mut wayland = Vec::new();
    let mut seen = HashSet::new();
    if let (Some(display), Some(runtime)) = (&environment.wayland_display, &environment.runtime_dir)
    {
        let mut selected = fresh(environment, "wayland");
        selected.wayland_display = Some(display.clone());
        selected.runtime_dir = Some(runtime.clone());
        seen.insert(Path::new(runtime).join(display));
        wayland.push(Candidate {
            environment: selected,
            authorities: Vec::new(),
        });
    }
    for runtime in runtimes {
        let mut sockets = entries(&runtime);
        sockets.sort();
        for socket in sockets {
            if wayland.len() >= MAX_CANDIDATES {
                break;
            }
            let Some(name) = socket.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if !name.starts_with("wayland-")
                || !socket.metadata().is_ok_and(|m| m.file_type().is_socket())
                || !seen.insert(socket.clone())
            {
                continue;
            }
            let mut selected = fresh(environment, "wayland");
            selected.wayland_display = Some(name.into());
            selected.runtime_dir = Some(runtime.to_string_lossy().into_owned());
            wayland.push(Candidate {
                environment: selected,
                authorities: Vec::new(),
            });
        }
    }
    let gpu: Vec<_> = super::super::remote_gpu::device_candidates()
        .into_iter()
        .take(MAX_CANDIDATES)
        .map(|card| {
            let mut selected = fresh(environment, "gpu");
            selected.gpu_card = Some(card);
            Candidate {
                environment: selected,
                authorities: Vec::new(),
            }
        })
        .collect();
    // Probe every family even if a different family contains several stale sockets.
    let mut families: Vec<_> = if environment.wayland() {
        vec![wayland.into_iter(), x11.into_iter(), gpu.into_iter()]
    } else {
        vec![x11.into_iter(), wayland.into_iter(), gpu.into_iter()]
    };
    let mut result = Vec::new();
    loop {
        let before = result.len();
        for family in &mut families {
            if let Some(candidate) = family.next() {
                result.push(candidate);
            }
        }
        if result.len() == before {
            return result;
        }
    }
}

fn source(
    environment: DesktopEnvironment,
    display: String,
    monitors: Vec<Monitor>,
) -> DisplaySource {
    let mut hash = Sha256::new();
    for field in [environment.backend.as_str(), display.as_str()] {
        hash.update((field.len() as u64).to_le_bytes());
        hash.update(field.as_bytes());
    }
    DisplaySource {
        id: format!("{:x}", hash.finalize()),
        display,
        environment,
        monitors,
    }
}

fn probe(candidate: Candidate, timeout: Duration) -> Vec<DisplaySource> {
    let mut environment = candidate.environment;
    match environment.backend.as_str() {
        "x11" => {
            let deadline = Instant::now() + timeout;
            let mut authorities = candidate.authorities;
            authorities.sort_by_cached_key(|path| {
                !authority_matches(path, environment.display.as_deref().unwrap_or(""))
            });
            let mut attempts = Vec::new();
            for path in authorities {
                if !attempts.contains(&Some(path.clone())) {
                    attempts.push(Some(path));
                }
            }
            if !attempts.contains(&environment.xauthority) {
                attempts.push(environment.xauthority.clone());
            }
            for auth in attempts {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    break;
                }
                environment.xauthority = auth;
                if let Ok(displays) = native_capture::probe_displays(&environment, remaining) {
                    return displays
                        .into_iter()
                        .map(|(display, monitors)| {
                            let mut selected = environment.clone();
                            selected.display = Some(display.clone());
                            source(selected, display, monitors)
                        })
                        .collect();
                }
            }
            Vec::new()
        }
        "wayland" => {
            let result = run_with_timeout(
                &environment,
                "grim",
                &["-t".into(), "ppm".into(), "-".into()],
                None,
                timeout,
            );
            let Ok(ppm) = result else {
                return Vec::new();
            };
            let Ok((_, width, height)) = parse_ppm(&ppm) else {
                return Vec::new();
            };
            let display = Path::new(environment.runtime_dir.as_deref().unwrap_or(""))
                .join(environment.wayland_display.as_deref().unwrap_or(""))
                .to_string_lossy()
                .into_owned();
            vec![source(
                environment,
                display,
                vec![Monitor {
                    left: 0,
                    top: 0,
                    width,
                    height,
                }],
            )]
        }
        "gpu" => {
            let card = environment.gpu_card.as_deref().unwrap_or("");
            let Ok((width, height)) = super::super::remote_gpu::probe_card(card, timeout) else {
                return Vec::new();
            };
            let display = format!(
                "/dev/dri/{}",
                Path::new(card)
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
            );
            vec![source(
                environment,
                display,
                vec![Monitor {
                    left: 0,
                    top: 0,
                    width,
                    height,
                }],
            )]
        }
        _ => Vec::new(),
    }
}

fn scan(environment: &DesktopEnvironment) -> Vec<DisplaySource> {
    let candidates = candidates(environment);
    let count = candidates.len().min(4);
    let queue = Mutex::new(candidates.into_iter().enumerate().collect::<VecDeque<_>>());
    let results = Mutex::new(Vec::new());
    let deadline = Instant::now() + SCAN_TIMEOUT;
    thread::scope(|scope| {
        for _ in 0..count {
            scope.spawn(|| {
                loop {
                    let remaining = deadline.saturating_duration_since(Instant::now());
                    if remaining.is_zero() {
                        break;
                    }
                    let Some((index, candidate)) = queue.lock().unwrap().pop_front() else {
                        break;
                    };
                    let found = probe(candidate, remaining.min(PROBE_TIMEOUT));
                    results.lock().unwrap().push((index, found));
                }
            });
        }
    });
    let mut results = results.into_inner().unwrap();
    results.sort_by_key(|(index, _)| *index);
    let mut seen = HashSet::new();
    results
        .into_iter()
        .flat_map(|(_, sources)| sources)
        .filter(|s| !s.monitors.is_empty() && seen.insert(s.id.clone()))
        .take(64)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn source_identity_retains_display_and_backend_without_auth_or_geometry() {
        let mut environment = fresh(&DesktopEnvironment::default(), "x11");
        let monitor = Monitor {
            left: 0,
            top: 0,
            width: 640,
            height: 480,
        };
        let first = source(environment.clone(), ":42.0".into(), vec![monitor]);
        environment.xauthority = Some("/different/session-cookie".into());
        let resized = source(environment.clone(), ":42.0".into(), vec![]);
        assert_eq!(first.id, resized.id);
        assert_ne!(
            first.id,
            source(environment.clone(), ":42.1".into(), vec![]).id
        );
        environment.backend = "wayland".into();
        assert_ne!(first.id, source(environment, ":42.0".into(), vec![]).id);
    }
}
