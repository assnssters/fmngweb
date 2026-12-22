//! GPU backed desktop capture.
//!
//! Linux capture uses ffmpeg's DRM/KMS grabber.  This deliberately remains a
//! small process adapter instead of linking a GPU stack into the manager: the
//! latter would make the four release targets considerably larger and would
//! still not grant DRM master access.  A KMS capture normally requires the
//! service account to have access to `/dev/dri/cardN` (and, on a compositor
//! managed desktop, may require a privileged capture session).
//!
//! The helper never invokes a shell.  The card name is validated before it is
//! used to construct the device path, all output is bounded, and a stuck
//! capture process is killed after a short deadline.

use serde::Serialize;
use std::time::Duration;
#[cfg(target_os = "linux")]
use std::{
    io::{self, Read},
    os::{
        fd::AsRawFd,
        unix::{
            fs::{FileTypeExt, PermissionsExt},
            process::CommandExt,
        },
    },
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::Mutex,
    thread,
    time::Instant,
};

/// Raw RGB output is larger than its JPEG equivalent, but is still bounded by
/// the same 8-megapixel capture limit used by the desktop protocol.
#[cfg(target_os = "linux")]
const MAX_GPU_RAW_BYTES: usize = 32 * 1024 * 1024;
#[cfg(target_os = "linux")]
const CAPTURE_TIMEOUT: Duration = Duration::from_secs(5);
#[cfg(target_os = "linux")]
const MAX_GPU_DEVICES: usize = 8;
#[cfg(target_os = "linux")]
static LAST_VERIFIED_CARD: Mutex<Option<(String, Instant)>> = Mutex::new(None);
const DEFAULT_CARD: &str = "card0";

#[derive(Clone, Debug)]
pub struct GpuCaptureConfig {
    /// DRM card name, for example `card0`.  The name is never interpreted as
    /// a filesystem path or passed through a shell.
    pub card: String,
    /// Output scale.  Values are clamped to a useful range by `normalized`.
    pub scale: f64,
    /// JPEG quality from 10 to 100.
    pub quality: u8,
}

impl Default for GpuCaptureConfig {
    fn default() -> Self {
        Self {
            card: DEFAULT_CARD.to_owned(),
            scale: 0.7,
            quality: 70,
        }
    }
}

impl GpuCaptureConfig {
    #[cfg(target_os = "linux")]
    fn normalized(&self) -> Result<Self, String> {
        let card = validate_card_name(&self.card)?;
        if !self.scale.is_finite() || self.scale <= 0.0 {
            return Err("GPU capture scale must be a finite positive number".into());
        }
        Ok(Self {
            card,
            scale: self.scale.clamp(0.1, 1.0),
            quality: self.quality.clamp(10, 100),
        })
    }
}

/// Devices are descriptive; `available` requires a recently validated frame.
/// DRM access can change again when another compositor takes DRM master.
#[derive(Clone, Debug, Serialize)]
pub struct GpuCapabilities {
    pub backend: &'static str,
    pub available: bool,
    pub devices: Vec<String>,
    pub detail: String,
}

/// Return visible DRM cards and the result of recent capture verification.
/// This never starts a helper; discovery probes devices before offering them.
pub fn capabilities() -> GpuCapabilities {
    #[cfg(target_os = "linux")]
    {
        let devices = device_candidates();
        let ffmpeg = ffmpeg_executable().is_some();
        let available = ffmpeg
            && LAST_VERIFIED_CARD.lock().ok().is_some_and(|verified| {
                verified.as_ref().is_some_and(|(card, at)| {
                    at.elapsed() < Duration::from_secs(15) && devices.contains(card)
                })
            });
        let detail = if !ffmpeg_enabled() {
            "Optional FFmpeg DRM capture is disabled".into()
        } else if available {
            "A complete GPU frame was captured recently; DRM permissions may change between sessions".into()
        } else if !ffmpeg {
            "GPU capture requires an executable ffmpeg with kmsgrab and image2pipe support".into()
        } else if !devices.is_empty() {
            "DRM devices are visible; a successful frame probe is required to verify capture".into()
        } else {
            "No /dev/dri/cardN device is visible to this service account".into()
        };
        GpuCapabilities {
            backend: "gpu",
            available,
            devices,
            detail,
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        GpuCapabilities {
            backend: "gpu",
            available: false,
            devices: Vec::new(),
            detail: "The ffmpeg DRM/KMS adapter is implemented for Linux; use the native Windows capture backend on Windows".into(),
        }
    }
}

/// Return real DRM card devices, preferring the configured card when present.
/// Merely finding a device does not imply permission to capture its pixels.
pub(super) fn device_candidates() -> Vec<String> {
    #[cfg(target_os = "linux")]
    {
        device_candidates_in(
            Path::new("/dev/dri"),
            std::env::var("WINMNG_GPU_CARD").ok().as_deref(),
        )
    }
    #[cfg(not(target_os = "linux"))]
    {
        Vec::new()
    }
}

/// Validate one complete native-size frame within the discovery deadline.
pub(super) fn probe_card(card: &str, timeout: Duration) -> Result<(u32, u32), String> {
    #[cfg(target_os = "linux")]
    {
        let config = GpuCaptureConfig {
            card: card.to_owned(),
            scale: 1.0,
            ..Default::default()
        };
        let bytes = capture_ppm(&config, None, timeout)?;
        let (_, width, height) = parse_ppm(&bytes)?;
        Ok((width, height))
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (card, timeout);
        Err("GPU DRM/KMS capture is only available on Linux".into())
    }
}

/// Capture one native RGBA frame from the selected DRM card.
pub fn capture_jpeg(config: &GpuCaptureConfig) -> Result<Vec<u8>, String> {
    let (pixels, width, height) = capture_bgra(config, None)?;
    let mut frame = super::encode_rect_native(
        &pixels,
        width,
        height,
        super::Rect {
            x: 0,
            y: 0,
            width,
            height,
        },
    )?;
    // HTTP serves raw bytes without the desktop protocol's rectangle header.
    frame.drain(..16);
    Ok(frame)
}

/// Capture one GPU frame as BGRA pixels for the existing damage/JPEG encoder.
/// The ffmpeg PPM muxer provides dimensions in a bounded header, avoiding a
/// guessed monitor size and preserving support for fractional output scale.
pub fn capture_bgra(
    config: &GpuCaptureConfig,
    resolution: Option<(u32, u32)>,
) -> Result<(Vec<u8>, u32, u32), String> {
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (config, resolution);
        return Err("GPU DRM/KMS capture is only available on Linux; use the Windows native capture backend".into());
    }
    #[cfg(target_os = "linux")]
    {
        let rgb = capture_ppm(config, resolution, CAPTURE_TIMEOUT)?;
        let (rgb, width, height) = parse_ppm(&rgb)?;
        let mut bgra = Vec::with_capacity(width as usize * height as usize * 4);
        for pixel in rgb.as_chunks::<3>().0 {
            bgra.extend_from_slice(&[pixel[2], pixel[1], pixel[0], 255]);
        }
        Ok((bgra, width, height))
    }
}

#[cfg(target_os = "linux")]
fn capture_ppm(
    config: &GpuCaptureConfig,
    resolution: Option<(u32, u32)>,
    timeout: Duration,
) -> Result<Vec<u8>, String> {
    let config = config.normalized()?;
    let result = (|| {
        let device = device_path(&config.card);
        if !is_card_device(&device) {
            return Err(format!("GPU device {} is not available", device.display()));
        }
        let ffmpeg = ffmpeg_executable().ok_or(
            "GPU capture requires WINMNG_FFMPEG=1 and an executable ffmpeg with kmsgrab support",
        )?;
        let bytes = run_ffmpeg_ppm(&ffmpeg, &device, config.scale, resolution, timeout)?;
        parse_ppm(&bytes)?;
        Ok(bytes)
    })();
    if let Ok(mut verified) = LAST_VERIFIED_CARD.lock() {
        if result.is_ok() {
            *verified = Some((config.card, Instant::now()));
        } else if verified
            .as_ref()
            .is_some_and(|(card, _)| *card == config.card)
        {
            *verified = None;
        }
    }
    result
}

#[cfg(target_os = "linux")]
fn validate_card_name(card: &str) -> Result<String, String> {
    // Keep this strict even though Command does not use a shell.  It prevents
    // accidentally accepting a path that could target an unrelated device.
    let suffix = card
        .strip_prefix("card")
        .ok_or("GPU card must be named cardN (for example card0)")?;
    if suffix.is_empty() || !suffix.bytes().all(|b| b.is_ascii_digit()) {
        return Err("GPU card must be named cardN (for example card0)".into());
    }
    let number = suffix
        .parse::<u16>()
        .map_err(|_| "GPU card number is out of range")?;
    if number > 255 {
        return Err("GPU card number is out of range".into());
    }
    Ok(format!("card{number}"))
}

#[cfg(target_os = "linux")]
fn device_path(card: &str) -> PathBuf {
    Path::new("/dev/dri").join(card)
}

#[cfg(target_os = "linux")]
fn is_card_device(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|metadata| metadata.file_type().is_char_device())
}

#[cfg(target_os = "linux")]
fn device_candidates_in(directory: &Path, preferred: Option<&str>) -> Vec<String> {
    let preferred = preferred
        .and_then(|card| validate_card_name(card).ok())
        .filter(|card| is_card_device(&directory.join(card)));
    let mut devices = preferred.iter().cloned().collect::<Vec<_>>();
    for entry in std::fs::read_dir(directory)
        .ok()
        .into_iter()
        .flatten()
        .take(256)
        .flatten()
    {
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        let Ok(card) = validate_card_name(name) else {
            continue;
        };
        if card != name
            || preferred.as_ref() == Some(&card)
            || !entry.file_type().is_ok_and(|kind| kind.is_char_device())
        {
            continue;
        }
        devices.push(card);
        // Keep memory bounded even if /dev/dri contains unexpected entries.
        devices.sort_by_key(|card| {
            (
                preferred.as_ref() != Some(card),
                card[4..].parse::<u16>().unwrap_or(u16::MAX),
            )
        });
        devices.truncate(MAX_GPU_DEVICES);
    }
    devices
}

#[cfg(target_os = "linux")]
fn ffmpeg_enabled() -> bool {
    std::env::var_os("WINMNG_FFMPEG").is_some_and(|v| v == "1")
}

#[cfg(target_os = "linux")]
fn ffmpeg_executable() -> Option<PathBuf> {
    if !ffmpeg_enabled() {
        return None;
    }
    // Resolve PATH without spawning a shell or an unbounded `ffmpeg -version`.
    // Ignore relative entries so a service working directory cannot supply it.
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .take(128)
        .filter(|directory| directory.is_absolute())
        .map(|directory| directory.join("ffmpeg"))
        .find(|program| {
            std::fs::metadata(program).is_ok_and(|metadata| {
                metadata.is_file() && metadata.permissions().mode() & 0o111 != 0
            })
        })
}

#[cfg(target_os = "linux")]
fn parse_ppm(bytes: &[u8]) -> Result<(&[u8], u32, u32), String> {
    if !bytes.starts_with(b"P6") || !bytes.get(2).is_some_and(u8::is_ascii_whitespace) {
        return Err("ffmpeg returned a non-PPM GPU frame".into());
    }
    let header = &bytes[..bytes.len().min(4096)];
    let mut at = 2usize;
    let mut fields = Vec::with_capacity(3);
    while fields.len() < 3 {
        while at < header.len() && header[at].is_ascii_whitespace() {
            at += 1;
        }
        if at < header.len() && header[at] == b'#' {
            while at < header.len() && header[at] != b'\n' {
                at += 1;
            }
            continue;
        }
        let start = at;
        while at < header.len() && !header[at].is_ascii_whitespace() {
            at += 1;
        }
        if start == at {
            return Err("Malformed GPU PPM header".into());
        }
        fields.push(&header[start..at]);
    }
    let parse = |field: &[u8], name: &str| {
        std::str::from_utf8(field)
            .ok()
            .and_then(|value| value.parse::<u32>().ok())
            .ok_or_else(|| format!("Invalid GPU PPM {name}"))
    };
    let width = parse(fields[0], "width")?;
    let height = parse(fields[1], "height")?;
    if parse(fields[2], "max value")? != 255
        || width == 0
        || height == 0
        || width as u64 * height as u64 > 8_388_608
    {
        return Err("GPU PPM dimensions exceed the capture limit".into());
    }
    // Consume the header's single delimiter only. Pixel bytes are arbitrary
    // binary data and may themselves be ASCII whitespace.
    if at >= header.len() || !header[at].is_ascii_whitespace() {
        return Err("GPU PPM header has no pixel delimiter".into());
    }
    let delimiter = bytes[at];
    at += 1;
    if delimiter == b'\r' && at < bytes.len() && bytes[at] == b'\n' {
        at += 1;
    }
    let expected = width as usize * height as usize * 3;
    if bytes.len().saturating_sub(at) != expected {
        return Err("Truncated GPU PPM frame".into());
    }
    Ok((&bytes[at..], width, height))
}

#[cfg(target_os = "linux")]
fn run_ffmpeg_ppm(
    program: &Path,
    device: &Path,
    scale: f64,
    resolution: Option<(u32, u32)>,
    timeout: Duration,
) -> Result<Vec<u8>, String> {
    let factor = resolution.map_or_else(
        || format!("{scale:.6}"),
        |(w, h)| format!("min(1,min({w}/iw,{h}/ih))"),
    );
    let scale_filter = if scale == 1.0 && resolution.is_none() {
        "hwdownload,format=bgr0".to_owned()
    } else {
        format!(
            "hwdownload,format=bgr0,scale='max(1,trunc(iw*{factor}))':'max(1,trunc(ih*{factor}))':flags=bilinear"
        )
    };
    let mut command = Command::new(program);
    command
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-nostdin",
            "-threads",
            "1",
            "-filter_threads",
            "1",
            "-f",
            "kmsgrab",
            "-device",
        ])
        .arg(device)
        .args([
            "-i",
            "-",
            "-vf",
            &scale_filter,
            "-frames:v",
            "1",
            "-threads",
            "1",
            "-f",
            "image2pipe",
            "-vcodec",
            "ppm",
            "pipe:1",
        ]);
    run_capture_command(command, timeout, MAX_GPU_RAW_BYTES)
}

#[cfg(target_os = "linux")]
fn run_capture_command(
    mut command: Command,
    timeout: Duration,
    limit: usize,
) -> Result<Vec<u8>, String> {
    if timeout.is_zero() {
        return Err("GPU capture timed out before starting".into());
    }
    let deadline = Instant::now() + timeout.min(CAPTURE_TIMEOUT);
    let mut child = command
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| format!("cannot start ffmpeg GPU capture: {error}"))?;
    let result = (|| {
        let mut stdout = child
            .stdout
            .take()
            .ok_or("ffmpeg did not provide a capture stream")?;
        let fd = stdout.as_raw_fd();
        // This invocation owns the pipe. Nonblocking reads enforce one deadline
        // even when a descendant inherits stdout or continuously writes to it.
        let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
        if flags < 0 || unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0 {
            return Err(format!(
                "cannot make GPU capture stream nonblocking: {}",
                io::Error::last_os_error()
            ));
        }
        let mut bytes = Vec::with_capacity(limit.min(256 * 1024));
        let mut buffer = [0; 16 * 1024];
        let mut status: Option<std::process::ExitStatus> = None;
        loop {
            let mut eof = false;
            loop {
                if Instant::now() >= deadline {
                    return Err(
                        "GPU capture timed out (DRM may be owned by another session)".into(),
                    );
                }
                match stdout.read(&mut buffer) {
                    Ok(0) => {
                        eof = true;
                        break;
                    }
                    Ok(count) => {
                        if bytes.len().saturating_add(count) > limit {
                            return Err(format!("GPU capture frame exceeds {limit} bytes"));
                        }
                        bytes.extend_from_slice(&buffer[..count]);
                    }
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                    Err(error) => return Err(format!("cannot read GPU capture stream: {error}")),
                }
            }
            if let Some(status) = status {
                if !status.success() {
                    return Err("ffmpeg could not capture the GPU framebuffer; check DRM permissions and kmsgrab support".into());
                }
                // Do not wait for EOF: a helper descendant might still own the
                // pipe. The caller validates a complete frame before using it.
                return Ok(bytes);
            }
            status = child
                .try_wait()
                .map_err(|error| format!("cannot wait for ffmpeg GPU capture: {error}"))?;
            if status.is_some() {
                // Drain again after observing exit; the process may have
                // written its final bytes between our last read and try_wait.
                continue;
            }
            let pause = deadline
                .saturating_duration_since(Instant::now())
                .min(Duration::from_millis(5));
            if eof {
                thread::sleep(pause);
            } else {
                let mut poll = libc::pollfd {
                    fd,
                    events: libc::POLLIN,
                    revents: 0,
                };
                if unsafe { libc::poll(&mut poll, 1, pause.as_millis().max(1) as i32) } < 0 {
                    let error = io::Error::last_os_error();
                    if error.kind() != io::ErrorKind::Interrupted {
                        return Err(format!("cannot poll GPU capture stream: {error}"));
                    }
                }
            }
        }
    })();
    // The helper has its own process group. Kill descendants on success too:
    // ffmpeg wrappers must not leave a background owner of the capture pipe.
    unsafe { libc::kill(-(child.id() as i32), libc::SIGKILL) };
    let _ = child.kill();
    let _ = child.wait();
    result
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[cfg(target_os = "linux")]
    #[test]
    fn card_names_are_strict_and_normalized() {
        assert_eq!(validate_card_name("card0").unwrap(), "card0");
        assert_eq!(validate_card_name("card07").unwrap(), "card7");
        for invalid in [
            "",
            "renderD128",
            "card",
            "card-1",
            "card0/../shadow",
            "card999",
        ] {
            assert!(validate_card_name(invalid).is_err(), "accepted {invalid}");
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn config_bounds_scale_and_quality() {
        let normalized = GpuCaptureConfig {
            card: "card0".into(),
            scale: 3.0,
            quality: 1,
        }
        .normalized()
        .unwrap();
        assert_eq!(normalized.scale, 1.0);
        assert_eq!(normalized.quality, 10);
        assert!(
            GpuCaptureConfig {
                scale: f64::NAN,
                ..Default::default()
            }
            .normalized()
            .is_err()
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn ppm_parser_preserves_whitespace_pixel_bytes() {
        let ppm = b"P6\n1 1\n255\n \t\n";
        let (pixels, width, height) = parse_ppm(ppm).unwrap();
        assert_eq!((width, height), (1, 1));
        assert_eq!(pixels, b" \t\n");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn ppm_parser_requires_bounded_header_dimensions_and_complete_pixels() {
        for invalid in [
            &b"P6\n1 1\n255\n\0\0"[..],
            &b"P6\n1 1\n255\n\0\0\0\0"[..],
            &b"P6\n0 1\n255\n"[..],
            &b"P6\n8388609 1\n255\n"[..],
            &b"P6\n4294967295 4294967295\n255\n"[..],
            &b"P6\n1 1\n65535\n\0\0\0"[..],
            &b"P61 1\n255\n\0\0\0"[..],
        ] {
            assert!(parse_ppm(invalid).is_err());
        }
        let mut long_header = b"P6\n#".to_vec();
        long_header.extend(std::iter::repeat_n(b'x', 4096));
        long_header.extend_from_slice(b"\n1 1\n255\n\0\0\0");
        assert!(parse_ppm(&long_header).is_err());
    }

    #[cfg(target_os = "linux")]
    fn temporary_directory() -> PathBuf {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let temp = if Path::new("/tmp/opencode").is_dir() {
            PathBuf::from("/tmp/opencode")
        } else {
            std::env::temp_dir()
        };
        let directory = temp.join(format!("winmng-gpu-test-{}-{nonce}", std::process::id()));
        std::fs::create_dir(&directory).unwrap();
        directory
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn candidates_do_not_invent_missing_cards_or_accept_regular_files() {
        let directory = temporary_directory();
        assert!(device_candidates_in(&directory, Some("card0")).is_empty());
        std::fs::write(directory.join("card0"), []).unwrap();
        std::os::unix::fs::symlink("/dev/null", directory.join("card1")).unwrap();
        assert!(device_candidates_in(&directory, Some("card0")).is_empty());
        assert!(device_candidates_in(&directory, Some("card1")).is_empty());
        assert!(device_candidates_in(&directory.join("missing"), None).is_empty());
        std::fs::remove_dir_all(&directory).unwrap();
    }

    #[cfg(target_os = "linux")]
    fn assert_helper_stopped(pid: u32) {
        let deadline = Instant::now() + Duration::from_secs(1);
        loop {
            let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
                return;
            };
            // An orphan can await init's reaper briefly; a zombie owns no
            // pipe, memory or running task and cannot delay the capture.
            if stat
                .rsplit_once(") ")
                .is_some_and(|(_, fields)| fields.starts_with(['Z', 'X']))
            {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "GPU helper {pid} is still running"
            );
            thread::sleep(Duration::from_millis(5));
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn capture_timeout_kills_helper_descendants() {
        let directory = temporary_directory();
        let pid_file = directory.join("helper.pid");
        let mut command = Command::new("sh");
        command
            .args([
                "-c",
                "sleep 30 & printf '%s' \"$!\" > \"$1\"; wait",
                "gpu-test",
            ])
            .arg(&pid_file);
        let started = Instant::now();
        let error = run_capture_command(command, Duration::from_millis(150), 4096).unwrap_err();
        assert!(error.contains("timed out"), "{error}");
        assert!(started.elapsed() < Duration::from_secs(2));
        let pid = std::fs::read_to_string(&pid_file)
            .unwrap()
            .parse::<u32>()
            .unwrap();
        assert_helper_stopped(pid);
        std::fs::remove_dir_all(&directory).unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn completed_capture_does_not_wait_for_inherited_stdout() {
        let mut command = Command::new("sh");
        command.args([
            "-c",
            "sleep 30 & printf '%s\\n' \"$!\"; printf 'P6\\n1 1\\n255\\nABC'",
        ]);
        let started = Instant::now();
        let bytes = run_capture_command(command, Duration::from_millis(500), 4096).unwrap();
        assert!(started.elapsed() < Duration::from_secs(2));
        let at = bytes.iter().position(|byte| *byte == b'\n').unwrap();
        let pid = std::str::from_utf8(&bytes[..at])
            .unwrap()
            .parse::<u32>()
            .unwrap();
        assert_helper_stopped(pid);
        let (pixels, width, height) = parse_ppm(&bytes[at + 1..]).unwrap();
        assert_eq!((width, height), (1, 1));
        assert_eq!(pixels, b"ABC");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn native_size_probe_preserves_odd_dimensions_and_validates_pixels() {
        let directory = temporary_directory();
        let helper = directory.join("ffmpeg");
        std::fs::write(
            &helper,
            b"#!/bin/sh\nwhile [ \"$#\" -gt 0 ]; do\n case \"$1\" in\n -vf) [ \"$2\" = 'hwdownload,format=bgr0' ] || exit 2;;\n -device) [ \"$2\" = '/dev/dri/card3' ] || exit 3;;\n esac\n shift\ndone\nprintf 'P6\\n3 1\\n255\\nABCDEFGHI'\n",
        )
        .unwrap();
        std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o700)).unwrap();
        let bytes = run_ffmpeg_ppm(
            &helper,
            Path::new("/dev/dri/card3"),
            1.0,
            None,
            Duration::from_millis(500),
        )
        .unwrap();
        let (pixels, width, height) = parse_ppm(&bytes).unwrap();
        assert_eq!((width, height), (3, 1));
        assert_eq!(pixels, b"ABCDEFGHI");
        std::fs::remove_dir_all(&directory).unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn capture_stops_when_helper_output_exceeds_limit() {
        let mut command = Command::new("sh");
        command.args(["-c", "while :; do printf '0123456789abcdef'; done"]);
        let started = Instant::now();
        let error = run_capture_command(command, Duration::from_millis(500), 64).unwrap_err();
        assert!(error.contains("exceeds 64 bytes"), "{error}");
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn zero_budget_does_not_start_capture_process() {
        let directory = temporary_directory();
        let marker = directory.join("started");
        let mut command = Command::new("sh");
        command
            .args(["-c", "printf started > \"$1\"", "gpu-test"])
            .arg(&marker);
        let error = run_capture_command(command, Duration::ZERO, 4096).unwrap_err();
        assert!(error.contains("timed out"), "{error}");
        assert!(!marker.exists());
        std::fs::remove_dir_all(&directory).unwrap();
    }
}
