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
//! encoder is killed after a short deadline.

use serde::Serialize;
#[cfg(target_os = "linux")]
use std::{
    io::{self, Read},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

/// Maximum encoded frame accepted from ffmpeg.  This also protects the HTTP
/// frame path from an accidentally unbounded image2pipe encoder.
pub const MAX_GPU_JPEG_BYTES: usize = 24 * 1024 * 1024;
/// Raw RGB output is larger than its JPEG equivalent, but is still bounded by
/// the same 8-megapixel capture limit used by the desktop protocol.
const MAX_GPU_RAW_BYTES: usize = 32 * 1024 * 1024;
const CAPTURE_TIMEOUT: Duration = Duration::from_secs(5);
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

/// Capability information is intentionally descriptive: `available` means
/// ffmpeg and at least one DRM card are visible, while capture can still fail
/// when another compositor owns DRM master.
#[derive(Clone, Debug, Serialize)]
pub struct GpuCapabilities {
    pub backend: &'static str,
    pub available: bool,
    pub devices: Vec<String>,
    pub detail: String,
}

/// Return the currently visible DRM cards and whether the ffmpeg adapter can
/// be selected.  This is cheap enough for a capabilities endpoint but callers
/// should cache it rather than poll on every frame.
pub fn capabilities() -> GpuCapabilities {
    #[cfg(target_os = "linux")]
    {
        let devices = drm_cards();
        let ffmpeg = ffmpeg_available();
        let available = ffmpeg && !devices.is_empty();
        let detail = if !ffmpeg_enabled() {
            "Optional FFmpeg DRM capture is disabled".into()
        } else if available {
            "ffmpeg kmsgrab is available; DRM master or capture-session permission may still be required".into()
        } else if !ffmpeg {
            "GPU capture requires ffmpeg built with kmsgrab and image2pipe support".into()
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

/// Capture one JPEG frame from the selected DRM card.
pub fn capture_jpeg(config: &GpuCaptureConfig) -> Result<Vec<u8>, String> {
    #[cfg(not(target_os = "linux"))]
    {
        let _ = config;
        return Err("GPU DRM/KMS capture is only available on Linux; use the Windows native capture backend".into());
    }
    #[cfg(target_os = "linux")]
    {
        let config = config.normalized()?;
        let device = device_path(&config.card);
        if !device.exists() {
            return Err(format!("GPU device {} is not available", device.display()));
        }
        if !ffmpeg_available() {
            return Err("GPU capture requires ffmpeg with the kmsgrab demuxer".into());
        }
        run_ffmpeg(&device, config.scale, config.quality)
    }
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
        let config = config.normalized()?;
        let device = device_path(&config.card);
        if !device.exists() {
            return Err(format!("GPU device {} is not available", device.display()));
        }
        if !ffmpeg_available() {
            return Err("GPU capture requires ffmpeg with the kmsgrab demuxer".into());
        }
        let rgb = run_ffmpeg_ppm(&device, config.scale, resolution)?;
        let (rgb, width, height) = parse_ppm(&rgb)?;
        let expected = width
            .checked_mul(height)
            .and_then(|pixels| pixels.checked_mul(3))
            .ok_or("GPU frame dimensions overflow")? as usize;
        if expected != rgb.len() {
            return Err("ffmpeg returned a truncated GPU PPM frame".into());
        }
        let mut bgra = Vec::with_capacity(width as usize * height as usize * 4);
        for pixel in rgb.as_chunks::<3>().0 {
            bgra.extend_from_slice(&[pixel[2], pixel[1], pixel[0], 255]);
        }
        Ok((bgra, width, height))
    }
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
fn drm_cards() -> Vec<String> {
    let mut devices = std::fs::read_dir("/dev/dri")
        .ok()
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            let card = validate_card_name(&name).ok()?;
            let metadata = entry.metadata().ok()?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::FileTypeExt;
                if !metadata.file_type().is_char_device() {
                    return None;
                }
            }
            Some(card)
        })
        .collect::<Vec<_>>();
    devices.sort();
    devices
}

#[cfg(target_os = "linux")]
fn ffmpeg_enabled() -> bool {
    std::env::var_os("WINMNG_FFMPEG").is_some_and(|v| v == "1")
}

#[cfg(target_os = "linux")]
fn ffmpeg_available() -> bool {
    ffmpeg_enabled()
        && Command::new("ffmpeg")
            .args(["-hide_banner", "-version"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
}

#[cfg(target_os = "linux")]
fn jpeg_quantizer(quality: u8) -> String {
    // ffmpeg's qscale is inverted: 2 is best and 31 is worst.
    let quality = quality.clamp(10, 100) as u16;
    let q = 31 - ((quality - 10) * 29 / 90);
    q.to_string()
}

#[cfg(target_os = "linux")]
fn parse_ppm(bytes: &[u8]) -> Result<(&[u8], u32, u32), String> {
    if !bytes.starts_with(b"P6") {
        return Err("ffmpeg returned a non-PPM GPU frame".into());
    }
    let mut at = 2usize;
    let mut fields = Vec::with_capacity(3);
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
            return Err("Malformed GPU PPM header".into());
        }
        fields.push(&bytes[start..at]);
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
    if at >= bytes.len() || !bytes[at].is_ascii_whitespace() {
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
fn spawn_ffmpeg(device: &Path, scale: f64, quality: u8) -> io::Result<Child> {
    // `scale=iw*0.7:ih*0.7` is evaluated by ffmpeg, so no guessed monitor
    // dimensions or extra DRM queries are needed.  The even rounding keeps
    // yuvj420p encoders happy for odd-sized displays.
    let scale_filter = format!(
        "hwdownload,format=bgr0,scale=trunc(iw*{scale:.6}/2)*2:trunc(ih*{scale:.6}/2)*2:flags=bilinear"
    );
    Command::new("ffmpeg")
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-nostdin",
            "-f",
            "kmsgrab",
            "-device",
            device.to_str().unwrap_or("/dev/dri/card0"),
            "-i",
            "-",
            "-vf",
            &scale_filter,
            "-frames:v",
            "1",
            "-f",
            "image2pipe",
            "-vcodec",
            "mjpeg",
            "-q:v",
            &jpeg_quantizer(quality),
            "pipe:1",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        // Do not pipe stderr: it is diagnostic only and could fill a pipe if
        // ffmpeg emits repeated DRM errors while the compositor owns KMS.
        .stderr(Stdio::null())
        .spawn()
}

#[cfg(target_os = "linux")]
fn spawn_ffmpeg_ppm(
    device: &Path,
    scale: f64,
    resolution: Option<(u32, u32)>,
) -> io::Result<Child> {
    let factor = resolution.map_or_else(
        || format!("{scale:.6}"),
        |(w, h)| format!("min(1,min({w}/iw,{h}/ih))"),
    );
    let scale_filter = format!(
        "hwdownload,format=bgr0,scale='trunc(iw*{factor}/2)*2':'trunc(ih*{factor}/2)*2':flags=bilinear"
    );
    Command::new("ffmpeg")
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-nostdin",
            "-f",
            "kmsgrab",
            "-device",
            device.to_str().unwrap_or("/dev/dri/card0"),
            "-i",
            "-",
            "-vf",
            &scale_filter,
            "-frames:v",
            "1",
            "-f",
            "image2pipe",
            "-vcodec",
            "ppm",
            "pipe:1",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
}

#[cfg(target_os = "linux")]
fn run_ffmpeg(device: &Path, scale: f64, quality: u8) -> Result<Vec<u8>, String> {
    let mut child = spawn_ffmpeg(device, scale, quality)
        .map_err(|error| format!("cannot start ffmpeg GPU capture: {error}"))?;
    let stdout = child
        .stdout
        .take()
        .ok_or("ffmpeg did not provide a capture stream")?;
    let overflow = Arc::new(AtomicBool::new(false));
    let reader_overflow = Arc::clone(&overflow);
    let reader = thread::spawn(move || read_bounded(stdout, reader_overflow));
    let deadline = Instant::now() + CAPTURE_TIMEOUT;
    let mut status = None;
    loop {
        match child.try_wait() {
            Ok(Some(exit)) => {
                status = Some(exit);
                break;
            }
            Ok(None) => {
                if overflow.load(Ordering::Acquire) || Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    break;
                }
                thread::sleep(Duration::from_millis(10));
            }
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("cannot wait for ffmpeg GPU capture: {error}"));
            }
        }
    }
    let bytes = reader
        .join()
        .map_err(|_| "GPU capture reader thread panicked".to_owned())??;
    if overflow.load(Ordering::Acquire) {
        return Err("GPU capture frame exceeds 24 MiB".into());
    }
    if status.is_none() {
        return Err("GPU capture timed out (DRM may be owned by another session)".into());
    }
    if !status.expect("checked above").success() {
        return Err("ffmpeg could not capture the GPU framebuffer; check DRM permissions and kmsgrab support".into());
    }
    if bytes.len() < 4
        || bytes[0] != 0xff
        || bytes[1] != 0xd8
        || bytes[bytes.len() - 2..] != [0xff, 0xd9]
    {
        return Err("ffmpeg returned an invalid JPEG GPU frame".into());
    }
    Ok(bytes)
}

#[cfg(target_os = "linux")]
fn run_ffmpeg_ppm(
    device: &Path,
    scale: f64,
    resolution: Option<(u32, u32)>,
) -> Result<Vec<u8>, String> {
    let mut child = spawn_ffmpeg_ppm(device, scale, resolution)
        .map_err(|error| format!("cannot start ffmpeg GPU capture: {error}"))?;
    let stdout = child
        .stdout
        .take()
        .ok_or("ffmpeg did not provide a capture stream")?;
    let overflow = Arc::new(AtomicBool::new(false));
    let reader_overflow = Arc::clone(&overflow);
    let reader =
        thread::spawn(move || read_bounded_limit(stdout, reader_overflow, MAX_GPU_RAW_BYTES));
    let deadline = Instant::now() + CAPTURE_TIMEOUT;
    let mut status = None;
    loop {
        match child.try_wait() {
            Ok(Some(exit)) => {
                status = Some(exit);
                break;
            }
            Ok(None) => {
                if overflow.load(Ordering::Acquire) || Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    break;
                }
                thread::sleep(Duration::from_millis(10));
            }
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("cannot wait for ffmpeg GPU capture: {error}"));
            }
        }
    }
    let bytes = reader
        .join()
        .map_err(|_| "GPU capture reader thread panicked".to_owned())??;
    if overflow.load(Ordering::Acquire) {
        return Err("GPU raw frame exceeds 32 MiB".into());
    }
    if status.is_none() {
        return Err("GPU capture timed out (DRM may be owned by another session)".into());
    }
    if !status.expect("checked above").success() {
        return Err("ffmpeg could not capture the GPU framebuffer; check DRM permissions and kmsgrab support".into());
    }
    Ok(bytes)
}

#[cfg(target_os = "linux")]
fn read_bounded(stdout: impl Read, overflow: Arc<AtomicBool>) -> Result<Vec<u8>, String> {
    read_bounded_limit(stdout, overflow, MAX_GPU_JPEG_BYTES)
}

#[cfg(target_os = "linux")]
fn read_bounded_limit(
    mut stdout: impl Read,
    overflow: Arc<AtomicBool>,
    limit: usize,
) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::with_capacity(256 * 1024);
    let mut buf = [0u8; 16 * 1024];
    loop {
        let count = stdout
            .read(&mut buf)
            .map_err(|error| format!("cannot read GPU capture stream: {error}"))?;
        if count == 0 {
            return Ok(bytes);
        }
        if bytes.len().saturating_add(count) > limit {
            overflow.store(true, Ordering::Release);
            return Err("GPU capture frame exceeds 24 MiB".into());
        }
        bytes.extend_from_slice(&buf[..count]);
    }
}

#[cfg(test)]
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
    fn quantizer_is_inverted_and_bounded() {
        assert_eq!(jpeg_quantizer(100), "2");
        assert_eq!(jpeg_quantizer(10), "31");
        assert_eq!(jpeg_quantizer(70), "12");
    }
}
