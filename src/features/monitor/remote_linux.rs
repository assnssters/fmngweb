//! Linux desktop capture and input adapters.
//!
//! X11 capture has a dedicated connection independent of input and clipboard.
//! Wayland adapters use bounded helpers with the current desktop environment.
use super::{MAX_CAPTURE_PIXELS, Monitor};
use native_capture::X11Capture;
use serde_json::Value;
use std::{
    collections::VecDeque,
    env,
    io::{Read, Write},
    os::{
        fd::AsRawFd,
        unix::{fs::FileTypeExt, process::CommandExt},
    },
    path::Path,
    process::{Command, Stdio},
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};

#[path = "remote_discovery.rs"]
mod discovery;
#[path = "remote_x11_capture.rs"]
mod native_capture;
#[path = "remote_x11.rs"]
mod native_x11;
pub(super) use discovery::Discovery;

const MAX_RAW_BYTES: usize = 32 * 1024 * 1024;
const COMMAND_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Clone, Debug)]
pub struct DesktopEnvironment {
    pub backend: String,
    pub display: Option<String>,
    pub wayland_display: Option<String>,
    pub runtime_dir: Option<String>,
    pub xauthority: Option<String>,
    pub home: Option<String>,
    pub gpu_card: Option<String>,
    // Clones used by capture, input and clipboard share the actual provider.
    pub(super) selected_backend: Arc<Mutex<Option<String>>>,
}

impl Default for DesktopEnvironment {
    fn default() -> Self {
        Self {
            backend: "auto".into(),
            display: env::var("DISPLAY").ok().filter(|v| !v.is_empty()),
            wayland_display: env::var("WAYLAND_DISPLAY").ok().filter(|v| !v.is_empty()),
            runtime_dir: env::var("XDG_RUNTIME_DIR").ok().filter(|v| !v.is_empty()),
            xauthority: env::var("XAUTHORITY").ok().filter(|v| !v.is_empty()),
            home: env::var("HOME").ok().filter(|v| !v.is_empty()),
            gpu_card: env::var("WINMNG_GPU_CARD").ok().filter(|v| !v.is_empty()),
            selected_backend: Arc::new(Mutex::new(None)),
        }
    }
}

impl DesktopEnvironment {
    pub(super) fn freeze_backend(&mut self) {
        self.backend = chosen_backend(&self.backend, self);
    }

    fn wayland(&self) -> bool {
        self.wayland_display.is_some() && self.runtime_dir.is_some()
    }
    fn apply(&self, command: &mut Command) {
        for (name, value) in [
            ("DISPLAY", &self.display),
            ("WAYLAND_DISPLAY", &self.wayland_display),
            ("XDG_RUNTIME_DIR", &self.runtime_dir),
            ("XAUTHORITY", &self.xauthority),
            ("HOME", &self.home),
        ] {
            if let Some(value) = value {
                command.env(name, value);
            } else {
                command.env_remove(name);
            }
        }
        match self.backend.as_str() {
            "x11" => {
                command.env_remove("WAYLAND_DISPLAY");
            }
            "wayland" => {
                command.env_remove("DISPLAY").env_remove("XAUTHORITY");
            }
            _ => {}
        }
    }
}

pub(super) fn requested_backend(requested: &str) -> String {
    let value = if requested.trim().is_empty() || requested == "auto" {
        env::var("WINMNG_REMOTE_BACKEND").unwrap_or_else(|_| "auto".into())
    } else {
        requested.into()
    };
    match value.to_ascii_lowercase().as_str() {
        "x11" | "wayland" | "windows" | "gpu" => value.to_ascii_lowercase(),
        _ => "auto".into(),
    }
}

fn backend_candidates(requested: &str, environment: &DesktopEnvironment) -> VecDeque<String> {
    let requested = requested_backend(requested);
    if requested != "auto" {
        return VecDeque::from([requested]);
    }
    automatic_candidates(environment)
}

fn automatic_candidates(environment: &DesktopEnvironment) -> VecDeque<String> {
    let mut candidates = VecDeque::new();
    let selected = environment
        .selected_backend
        .lock()
        .ok()
        .and_then(|v| v.clone());
    // On a real Wayland session DISPLAY can be Xwayland, whose root does
    // not contain native Wayland windows. A stale compositor name, however,
    // should not delay X11 capture or misidentify it in capabilities.
    let preferred = selected.as_deref().or_else(|| {
        let socket = Path::new(environment.runtime_dir.as_deref()?)
            .join(environment.wayland_display.as_deref()?);
        (environment.display.is_some()
            && !socket.metadata().is_ok_and(|m| m.file_type().is_socket()))
        .then_some("x11")
    });
    for (backend, available) in [
        ("wayland", environment.wayland()),
        ("x11", environment.display.is_some()),
        // An X11 failure must not redirect an automatic session to a DRM
        // device. Explicit GPU capture and headless fallback remain available.
        ("gpu", environment.display.is_none()),
    ] {
        if !available {
            continue;
        }
        if Some(backend) == preferred {
            candidates.push_front(backend.into());
        } else {
            candidates.push_back(backend.into());
        }
    }
    candidates
}

fn chosen_backend(requested: &str, environment: &DesktopEnvironment) -> String {
    backend_candidates(requested, environment)
        .pop_front()
        .unwrap_or_else(|| "gpu".into())
}

fn remember_backend(environment: &DesktopEnvironment, backend: &str) {
    if let Ok(mut selected) = environment.selected_backend.lock()
        && selected.as_deref() != Some(backend)
    {
        *selected = Some(backend.to_owned());
    }
}

fn executable(name: &str) -> bool {
    Command::new("sh")
        .args(["-c", "command -v -- \"$1\" >/dev/null 2>&1", "winmng", name])
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

fn run_bounded(
    environment: &DesktopEnvironment,
    program: &str,
    args: &[String],
    stdin: Option<&[u8]>,
) -> Result<Vec<u8>, String> {
    run_with_timeout(environment, program, args, stdin, COMMAND_TIMEOUT)
}

fn run_with_timeout(
    environment: &DesktopEnvironment,
    program: &str,
    args: &[String],
    stdin: Option<&[u8]>,
    timeout: Duration,
) -> Result<Vec<u8>, String> {
    if stdin.is_some_and(|input| input.len() > 4 * 1024 * 1024) {
        return Err("Input exceeds 4 MiB".into());
    }
    if timeout.is_zero() {
        return Err("Desktop command timed out before starting".into());
    }
    let deadline = Instant::now() + timeout.min(COMMAND_TIMEOUT);
    let mut command = Command::new(program);
    command.args(args).process_group(0);
    environment.apply(&mut command);
    if stdin.is_some() {
        command.stdin(Stdio::piped());
    } else {
        command.stdin(Stdio::null());
    }
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = command
        .spawn()
        .map_err(|e| format!("start {program}: {e}"))?;
    let result = (|| {
        let mut output = child.stdout.take().ok_or("Missing command stdout")?;
        let mut errors = child.stderr.take().ok_or("Missing command stderr")?;
        let mut input = child.stdin.take();
        for fd in [
            Some(output.as_raw_fd()),
            Some(errors.as_raw_fd()),
            input.as_ref().map(AsRawFd::as_raw_fd),
        ]
        .into_iter()
        .flatten()
        {
            // Child pipes are owned by this invocation; nonblocking I/O lets
            // one thread drain both streams and enforce the same deadline.
            let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
            if flags < 0 || unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0
            {
                return Err(format!(
                    "Set {program} pipe nonblocking: {}",
                    std::io::Error::last_os_error()
                ));
            }
        }
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let mut written = 0;
        loop {
            let out_done = drain_pipe(&mut output, &mut stdout, MAX_RAW_BYTES, deadline)?;
            let err_done = drain_pipe(&mut errors, &mut stderr, 64 * 1024, deadline)?;
            if let (Some(pipe), Some(bytes)) = (input.as_mut(), stdin) {
                match pipe.write(&bytes[written..]) {
                    Ok(n) => written += n,
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
                    Err(e) => return Err(format!("Write {program}: {e}")),
                }
                if written == bytes.len() {
                    input = None;
                }
            }
            if let Some(status) = child
                .try_wait()
                .map_err(|e| format!("Wait for {program}: {e}"))?
            {
                drain_pipe(&mut output, &mut stdout, MAX_RAW_BYTES, deadline)?;
                drain_pipe(&mut errors, &mut stderr, 64 * 1024, deadline)?;
                // Clipboard utilities can leave a selection-owner child; do
                // not wait forever for a pipe inherited by that child.
                if !status.success() {
                    let detail = String::from_utf8_lossy(&stderr);
                    return Err(format!("{program} failed ({status}): {}", detail.trim()));
                }
                return Ok(stdout);
            }
            if Instant::now() >= deadline {
                return Err(format!(
                    "{program} timed out after {} ms: {}",
                    timeout.as_millis(),
                    String::from_utf8_lossy(&stderr).trim()
                ));
            }
            if out_done && err_done {
                thread::sleep(Duration::from_millis(1));
            } else {
                thread::sleep(Duration::from_millis(5));
            }
        }
    })();
    if result.is_err() || program == "grim" {
        // Capture helpers never need a background owner. Clipboard utilities
        // retain selection owners only after success. Negative pid addresses
        // the dedicated child process group.
        unsafe {
            libc::kill(-(child.id() as i32), libc::SIGKILL);
        }
        let _ = child.kill();
        let _ = child.wait();
    }
    result
}

fn drain_pipe(
    pipe: &mut impl Read,
    bytes: &mut Vec<u8>,
    limit: usize,
    deadline: Instant,
) -> Result<bool, String> {
    let mut buffer = [0; 16 * 1024];
    loop {
        if Instant::now() >= deadline {
            return Err("Desktop command timed out".into());
        }
        match pipe.read(&mut buffer) {
            Ok(0) => return Ok(true),
            Ok(n) => {
                if bytes.len().saturating_add(n) > limit {
                    return Err(format!("Desktop command output exceeds {limit} bytes"));
                }
                bytes.extend_from_slice(&buffer[..n]);
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => return Ok(false),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(format!("Read desktop command: {e}")),
        }
    }
}

fn x11_monitors(environment: &DesktopEnvironment) -> Result<Vec<Monitor>, String> {
    native_x11::monitors(environment)
}

fn wayland_monitors(environment: &DesktopEnvironment) -> Result<Vec<Monitor>, String> {
    // grim's PPM output is also used as the source of truth.  This avoids
    // inventing a display size on compositors that do not expose wlr-randr.
    if !executable("grim") {
        return Err("grim is required for Wayland desktop capture".into());
    }
    let ppm = run_bounded(
        environment,
        "grim",
        &["-t".into(), "ppm".into(), "-".into()],
        None,
    )?;
    let (_, w, h) = parse_ppm(&ppm)?;
    Ok(vec![Monitor {
        left: 0,
        top: 0,
        width: w,
        height: h,
    }])
}

pub fn monitors_in(environment: &DesktopEnvironment) -> Result<Vec<Monitor>, String> {
    let automatic = requested_backend(&environment.backend) == "auto";
    let mut errors = Vec::new();
    for backend in backend_candidates(&environment.backend, environment) {
        let mut selected = environment.clone();
        selected.backend = backend.clone();
        match provider_monitors(&selected) {
            Ok(monitors) if !monitors.is_empty() => {
                if automatic {
                    remember_backend(environment, &backend);
                }
                return Ok(monitors);
            }
            Ok(_) => errors.push(format!("{backend}: no displays are available")),
            Err(error) => errors.push(format!("{backend}: {error}")),
        }
    }
    Err(errors.join("; "))
}

fn provider_monitors(environment: &DesktopEnvironment) -> Result<Vec<Monitor>, String> {
    match environment.backend.as_str() {
        "wayland" => wayland_monitors(environment),
        "gpu" => {
            let (_, width, height) = super::remote_gpu::capture_bgra(
                &super::remote_gpu::GpuCaptureConfig {
                    card: environment
                        .gpu_card
                        .clone()
                        .unwrap_or_else(|| "card0".into()),
                    scale: 1.0,
                    ..Default::default()
                },
                None,
            )?;
            Ok(vec![Monitor {
                left: 0,
                top: 0,
                width,
                height,
            }])
        }
        "windows" => Err("Windows capture backend is unavailable on Linux".into()),
        _ => x11_monitors(environment),
    }
}

fn parse_ppm(bytes: &[u8]) -> Result<(&[u8], u32, u32), String> {
    if !bytes.starts_with(b"P6") || !bytes.get(2).is_some_and(u8::is_ascii_whitespace) {
        return Err("grim returned a non-PPM image".into());
    }
    let mut at = 2usize;
    let mut fields = Vec::new();
    while fields.len() < 3 {
        while at < bytes.len() && bytes[at].is_ascii_whitespace() {
            at += 1;
        }
        if at < bytes.len() && bytes[at] == b'#' {
            while at < bytes.len() && bytes[at] != b'\n' {
                at += 1;
            }
            continue;
        }
        let start = at;
        while at < bytes.len() && !bytes[at].is_ascii_whitespace() {
            at += 1;
        }
        if start == at {
            return Err("Malformed PPM header".into());
        }
        fields.push(&bytes[start..at]);
    }
    let width: u32 = std::str::from_utf8(fields[0])
        .ok()
        .and_then(|s| s.parse().ok())
        .ok_or("Invalid PPM width")?;
    let height: u32 = std::str::from_utf8(fields[1])
        .ok()
        .and_then(|s| s.parse().ok())
        .ok_or("Invalid PPM height")?;
    let max: u32 = std::str::from_utf8(fields[2])
        .ok()
        .and_then(|s| s.parse().ok())
        .ok_or("Invalid PPM max value")?;
    if max != 255 || width == 0 || height == 0 || width as u64 * height as u64 > MAX_CAPTURE_PIXELS
    {
        return Err("PPM dimensions exceed the capture limit".into());
    }
    // PPM has a single delimiter after maxval. Pixel bytes may themselves be
    // whitespace, so skipping all whitespace corrupts valid grim frames.
    if bytes.get(at) == Some(&b'\r') && bytes.get(at + 1) == Some(&b'\n') {
        at += 2;
    } else if bytes.get(at).is_some_and(u8::is_ascii_whitespace) {
        at += 1;
    } else {
        return Err("Missing PPM pixel delimiter".into());
    }
    let expected = width as usize * height as usize * 3;
    if bytes.len().saturating_sub(at) != expected {
        return Err("Truncated PPM frame".into());
    }
    Ok((&bytes[at..], width, height))
}

fn scale_rgb_to_bgra(rgb: &[u8], width: u32, height: u32, scale: f64) -> (Vec<u8>, u32, u32) {
    let out_w = ((width as f64 * scale).round() as u32).max(1);
    let out_h = ((height as f64 * scale).round() as u32).max(1);
    let mut bgra = vec![0u8; out_w as usize * out_h as usize * 4];
    for y in 0..out_h {
        let sy = ((y as f64 / out_h as f64) * height as f64) as u32;
        for x in 0..out_w {
            let sx = ((x as f64 / out_w as f64) * width as f64) as u32;
            let src = (sy.min(height - 1) * width + sx.min(width - 1)) as usize * 3;
            let dst = (y * out_w + x) as usize * 4;
            bgra[dst..dst + 3].copy_from_slice(&[rgb[src + 2], rgb[src + 1], rgb[src]]);
            bgra[dst + 3] = 255;
        }
    }
    (bgra, out_w, out_h)
}

pub struct Capturer {
    backend: String,
    fallbacks: VecDeque<String>,
    automatic: bool,
    monitor: usize,
    scale: f64,
    resolution: Option<(u32, u32)>,
    pixels: Vec<u8>,
    width: u32,
    height: u32,
    environment: DesktopEnvironment,
    x11: Option<X11Capture>,
}

impl Capturer {
    pub fn new_backend_in(
        index: usize,
        scale: f64,
        backend: &str,
        environment: &DesktopEnvironment,
        resolution: Option<(u32, u32)>,
    ) -> Result<Self, String> {
        let mut environment = environment.clone();
        let automatic = requested_backend(backend) == "auto";
        let mut fallbacks = backend_candidates(backend, &environment);
        environment.backend = fallbacks.pop_front().unwrap_or_else(|| "gpu".into());
        let backend = environment.backend.clone();
        if backend == "windows" {
            return Err("Windows capture backend is unavailable on Linux".into());
        }
        if backend == "x11" && environment.display.is_none() {
            return Err("DISPLAY is not set; X11 capture is unavailable".into());
        }
        if backend == "wayland" && !environment.wayland() {
            return Err(
                "WAYLAND_DISPLAY/XDG_RUNTIME_DIR are not set; Wayland capture is unavailable"
                    .into(),
            );
        }
        Ok(Self {
            backend,
            fallbacks,
            automatic,
            monitor: index.max(1),
            scale: scale.clamp(0.1, 1.0),
            resolution,
            pixels: Vec::new(),
            width: 0,
            height: 0,
            environment,
            x11: None,
        })
    }
    pub fn frame(&mut self) -> Result<(&[u8], u32, u32), String> {
        let mut errors = Vec::new();
        loop {
            match self.capture_frame() {
                Ok(()) => {
                    if self.automatic {
                        remember_backend(&self.environment, &self.backend);
                    }
                    // Keep coordinates and input bound to this provider for
                    // the stream's lifetime. A later failure reconnects.
                    self.fallbacks.clear();
                    return Ok((&self.pixels, self.width, self.height));
                }
                Err(error) => {
                    errors.push(format!("{}: {error}", self.backend));
                    let Some(backend) = self.fallbacks.pop_front() else {
                        return Err(errors.join("; "));
                    };
                    self.x11 = None;
                    self.backend = backend;
                    self.environment.backend = self.backend.clone();
                }
            }
        }
    }
    fn capture_frame(&mut self) -> Result<(), String> {
        if self.backend == "gpu" {
            let (pixels, width, height) = super::remote_gpu::capture_bgra(
                &super::remote_gpu::GpuCaptureConfig {
                    card: self
                        .environment
                        .gpu_card
                        .clone()
                        .unwrap_or_else(|| "card0".into()),
                    scale: self.scale,
                    quality: 70,
                },
                self.resolution,
            )?;
            self.pixels = pixels;
            self.width = width;
            self.height = height;
            return Ok(());
        }
        if self.backend == "wayland" {
            let ppm = run_bounded(
                &self.environment,
                "grim",
                &["-t".into(), "ppm".into(), "-".into()],
                None,
            )?;
            let (rgb, w, h) = parse_ppm(&ppm)?;
            let scale = super::capture_scale(w, h, self.scale, self.resolution);
            let (pixels, out_w, out_h) = scale_rgb_to_bgra(rgb, w, h, scale);
            self.pixels = pixels;
            self.width = out_w;
            self.height = out_h;
        } else {
            if self.x11.is_none() {
                let monitors = monitors_in(&self.environment)?;
                let m = *monitors
                    .get(self.monitor - 1)
                    .ok_or("Display index is unavailable")?;
                let scale = super::capture_scale(m.width, m.height, self.scale, self.resolution);
                let width = ((m.width as f64 * scale).round() as u32).max(1);
                let height = ((m.height as f64 * scale).round() as u32).max(1);
                if width as u64 * height as u64 > MAX_CAPTURE_PIXELS {
                    return Err("Desktop stream exceeds 8 megapixels; reduce capture scale".into());
                }
                self.x11 = Some(
                    X11Capture::start(&self.environment, m, width, height)
                        .map_err(|e| format!("Open X11 capture: {e}"))?,
                );
                self.width = width;
                self.height = height;
            }
            self.x11
                .as_mut()
                .expect("X11 capture initialized")
                .read_frame(&mut self.pixels)
                .map_err(|e| format!("Read X11 frame: {e}"))?;
        }
        Ok(())
    }
}

fn coordinate(v: &Value, field: &str) -> f64 {
    v.get(field)
        .and_then(|n| n.as_f64().or_else(|| n.as_str()?.parse().ok()))
        .unwrap_or(0.5)
        .clamp(0., 1.)
}

fn x11_action_in(v: &Value, environment: &DesktopEnvironment) -> Result<(), String> {
    native_x11::action(v, environment)
}

fn wayland_action_in(v: &Value, environment: &DesktopEnvironment) -> Result<(), String> {
    let action = v["action"].as_str().unwrap_or_default();
    match action {
        "text" => {
            if !executable("wtype") {
                return Err("wtype is required for Wayland text input".into());
            }
            let text = v["text"].as_str().ok_or("text must be a string")?;
            run_bounded(environment, "wtype", &["--".into(), text.into()], None).map(|_| ())
        }
        "key" => {
            if !executable("wtype") {
                return Err("wtype is required for Wayland key input".into());
            }
            let key = v["key"].as_str().ok_or("key must be a string")?;
            run_bounded(environment, "wtype", &["-k".into(), key.into()], None).map(|_| ())
        }
        _ => {
            if !executable("ydotool") {
                return Err("ydotool is required for Wayland pointer input".into());
            }
            Err("Wayland pointer coordinates require a compositor input protocol; install ydotool and configure its daemon".into())
        }
    }
}

pub fn action_in(v: &Value, environment: &DesktopEnvironment) -> Result<(), String> {
    let backend = chosen_backend(&environment.backend, environment);
    match backend.as_str() {
        "wayland" => wayland_action_in(v, environment),
        "x11" => x11_action_in(v, environment),
        _ => Err("The selected capture backend does not support desktop input".into()),
    }
}

pub fn clipboard_get() -> Result<String, String> {
    clipboard_get_in(&DesktopEnvironment::default())
}
pub fn clipboard_get_in(environment: &DesktopEnvironment) -> Result<String, String> {
    match chosen_backend(&environment.backend, environment).as_str() {
        "x11" => native_x11::clipboard_get(environment),
        "wayland" => {
            if !executable("wl-paste") {
                return Err("wl-paste is required for Wayland clipboard access".into());
            }
            let output = run_bounded(environment, "wl-paste", &["--no-newline".into()], None)?;
            if output.len() > 4 * 1024 * 1024 {
                return Err("Clipboard exceeds 4 MiB".into());
            }
            String::from_utf8(output).map_err(|_| "Clipboard is not valid UTF-8".into())
        }
        _ => Err("The selected capture backend does not support clipboard access".into()),
    }
}

pub fn clipboard_set(text: &str) -> Result<(), String> {
    clipboard_set_in(text, &DesktopEnvironment::default())
}
pub fn clipboard_set_in(text: &str, environment: &DesktopEnvironment) -> Result<(), String> {
    if text.len() > 4 * 1024 * 1024 {
        return Err("Clipboard exceeds 4 MiB".into());
    }
    match chosen_backend(&environment.backend, environment).as_str() {
        "x11" => native_x11::clipboard_set(text, environment),
        "wayland" => {
            if !executable("wl-copy") {
                return Err("wl-copy is required for Wayland clipboard access".into());
            }
            run_bounded(
                environment,
                "wl-copy",
                &["--type".into(), "text/plain;charset=utf-8".into()],
                Some(text.as_bytes()),
            )
            .map(|_| ())
        }
        _ => Err("The selected capture backend does not support clipboard access".into()),
    }
}

pub fn capabilities_in(environment: &DesktopEnvironment) -> Value {
    let backend = chosen_backend(&environment.backend, environment);
    let gpu = (backend == "gpu").then(super::remote_gpu::capabilities);
    let native = if environment.display.is_some() {
        native_x11::probe(environment).ok()
    } else {
        None
    };
    serde_json::json!({
        "platform": "linux",
        "display": backend,
        "capture": {
            "x11": native.is_some(),
            "wayland": environment.wayland() && executable("grim"),
            "gpu": gpu.as_ref().is_some_and(|g| g.available),
            "gpu_detail": gpu.as_ref().map_or("GPU capture is not selected", |g| g.detail.as_str()),
            "gpu_devices": gpu.as_ref().map_or(&[][..], |g| g.devices.as_slice())
        },
        "input": { "x11": native.unwrap_or(false), "wayland": environment.wayland() && executable("wtype") },
        "clipboard": { "x11": native.is_some(), "wayland": environment.wayland() && executable("wl-copy") && executable("wl-paste") }
    })
}

pub fn audio(
    _: tokio::sync::mpsc::Sender<Result<Vec<u8>, std::io::Error>>,
    ready: tokio::sync::oneshot::Sender<Result<(), String>>,
) {
    let _ = ready.send(Err(
        "Linux microphone streaming is not configured; use PipeWire/PulseAudio integration".into(),
    ));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn automatic_provider_cache_is_shared_by_capture_input_and_clipboard() {
        let environment = DesktopEnvironment {
            display: Some(":42".into()),
            wayland_display: Some("wayland-stale".into()),
            runtime_dir: Some("/tmp/winmng-test-runtime".into()),
            ..Default::default()
        };
        assert_eq!(
            automatic_candidates(&environment),
            VecDeque::from(["x11".to_owned(), "wayland".to_owned()])
        );
        let input_environment = environment.clone();
        remember_backend(&environment, "x11");
        assert_eq!(
            automatic_candidates(&input_environment),
            VecDeque::from(["x11".to_owned(), "wayland".to_owned()])
        );
        let mut held_button_environment = input_environment.clone();
        held_button_environment.freeze_backend();
        remember_backend(&environment, "wayland");
        assert_eq!(
            automatic_candidates(&input_environment)
                .front()
                .map(String::as_str),
            Some("wayland")
        );
        assert_eq!(
            held_button_environment.backend, "x11",
            "releases retain the provider that accepted the button press"
        );
        assert_eq!(
            backend_candidates("wayland", &environment),
            VecDeque::from(["wayland".to_owned()])
        );
        assert_eq!(
            backend_candidates("gpu", &environment),
            VecDeque::from(["gpu".to_owned()])
        );
    }

    #[test]
    fn explicit_gpu_does_not_inject_into_an_unrelated_x11_desktop() {
        let environment = DesktopEnvironment {
            backend: "gpu".into(),
            display: Some(":42".into()),
            ..Default::default()
        };
        assert!(
            action_in(
                &serde_json::json!({"action":"key","key":"Enter"}),
                &environment
            )
            .unwrap_err()
            .contains("does not support desktop input")
        );
        assert!(
            clipboard_get_in(&environment)
                .unwrap_err()
                .contains("does not support clipboard")
        );
        assert!(
            clipboard_set_in("test", &environment)
                .unwrap_err()
                .contains("does not support clipboard")
        );
    }

    #[test]
    fn automatic_capture_without_desktop_environment_retains_gpu_fallback() {
        let environment = DesktopEnvironment {
            display: None,
            wayland_display: None,
            runtime_dir: None,
            ..Default::default()
        };
        assert_eq!(
            automatic_candidates(&environment),
            VecDeque::from(["gpu".to_owned()])
        );
    }

    #[test]
    fn automatic_x11_does_not_probe_drm_even_with_a_cached_gpu_selection() {
        let environment = DesktopEnvironment {
            display: Some(":42.1".into()),
            wayland_display: None,
            ..Default::default()
        };
        remember_backend(&environment, "gpu");
        assert_eq!(
            automatic_candidates(&environment),
            VecDeque::from(["x11".to_owned()])
        );
    }

    #[test]
    fn parses_ppm_and_limits_dimensions() {
        let ppm = b"P6\n2 1\n255\n\x01\x02\x03\x04\x05\x06";
        let (rgb, w, h) = parse_ppm(ppm).unwrap();
        assert_eq!((w, h, rgb), (2, 1, &[1, 2, 3, 4, 5, 6][..]));
    }
}
