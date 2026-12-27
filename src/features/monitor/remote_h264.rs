//! Built-in pure-Rust H.264, with optional explicitly selected FFmpeg encoders.
//!
//! Protocol 1 is explicitly requested with `video_protocol:1,codec:"h264"`.
//! Each binary message is `[x,y,width,height]` (four little-endian i32 values)
//! followed by exactly one Annex B access unit, bounded to 24 MiB including the
//! header. H.264 always has x=y=0. Immediately before it, `desktop_format` gives
//! `video_protocol`, `codec`, `encoder`, `preset`, `bitstream:"annexb"`, the
//! SPS-derived `codec_string`, visible `width,height`, even `coded_width,height`,
//! `stream_id`, `sequence`, monotonic `timestamp` in microseconds, `key`, and
//! `packet_bytes` (including the 16-byte header). SPS/PPS accompany each IDR.
//! `stream_id` changes whenever the encoder restarts; decode the first frame as
//! a key frame, without an AVCDecoderConfigurationRecord. Ordered `frame_ack`
//! acknowledges one successfully drawn binary frame for either codec. JPEG's
//! existing header, damage rectangles and metadata are unchanged. A
//! `codec_fallback` JSON message announces a switch to JPEG after encoder error.

use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::{Child, ChildStderr, ChildStdin, ChildStdout, Command},
    time::Instant,
};
#[path = "remote_h264_rust.rs"]
mod native;

const MAX_PACKET: usize = 24 * 1024 * 1024;
const MAX_METADATA: usize = 32 * 1024;
const MAX_PROBE: usize = 256 * 1024;
pub(super) const ENCODE_TIMEOUT: Duration = Duration::from_secs(4);
// Leave room for JPEG fallback and delivery before the browser's 12 s timer.
// All FFmpeg candidates share this budget, including cleanup between attempts.
const STARTUP_TIMEOUT: Duration = Duration::from_secs(6);
const REAP_TIMEOUT: Duration = Duration::from_secs(1);
const UI_PRESETS: &[&str] = &[
    "auto",
    "low-latency",
    "ultrafast",
    "veryfast",
    "faster",
    "fast",
    "medium",
    "slow",
    "slower",
    "veryslow",
];

/// Keep client preferences bounded and never forward arbitrary FFmpeg options.
pub(super) fn normalize_preset(preset: &str) -> &'static str {
    match preset {
        "fastest" => "ultrafast",
        "slowest" => "veryslow",
        "superfast" => "superfast",
        "speed" => "speed",
        "balanced" => "balanced",
        "quality" => "quality",
        "p1" => "p1",
        "p2" => "p2",
        "p3" => "p3",
        "p4" => "p4",
        "p5" => "p5",
        "p6" => "p6",
        "p7" => "p7",
        _ => UI_PRESETS
            .iter()
            .copied()
            .find(|&value| value == preset)
            .unwrap_or("auto"),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PresetIdentity {
    Encoder(&'static str),
    // GPU auto-selection can choose any supported family. Restart if the
    // effective setting changes for any candidate, without probing hardware.
    Gpu([&'static str; 4]),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum EncoderChoice {
    #[default]
    Auto,
    Cpu,
    Rust,
    Libx264,
    Gpu,
    Nvenc,
    Qsv,
    Amf,
    Vaapi,
}
impl EncoderChoice {
    pub(super) fn parse(name: &str) -> Option<Self> {
        match name {
            "auto" => Some(Self::Auto),
            "cpu" => Some(Self::Cpu),
            "rust" => Some(Self::Rust),
            "libx264" => Some(Self::Libx264),
            "gpu" => Some(Self::Gpu),
            "h264_nvenc" => Some(Self::Nvenc),
            "h264_qsv" => Some(Self::Qsv),
            "h264_amf" => Some(Self::Amf),
            "h264_vaapi" => Some(Self::Vaapi),
            _ => None,
        }
    }
    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Cpu | Self::Rust => "rust",
            Self::Libx264 => "libx264",
            Self::Gpu => "gpu",
            Self::Nvenc => "h264_nvenc",
            Self::Qsv => "h264_qsv",
            Self::Amf => "h264_amf",
            Self::Vaapi => "h264_vaapi",
        }
    }
    fn actual(self) -> Self {
        match self {
            Self::Auto | Self::Cpu => Self::Rust,
            other => other,
        }
    }
    fn effective_preset(self, requested: &str) -> &'static str {
        let preset = normalize_preset(requested);
        match self.actual() {
            Self::Rust => match preset {
                "superfast" | "veryfast" | "faster" => "veryfast",
                "fast" | "medium" | "balanced" | "slow" | "slower" | "veryslow" | "quality" => {
                    "fast"
                }
                _ => "ultrafast",
            },
            Self::Libx264 => match preset {
                value @ ("ultrafast" | "superfast" | "veryfast" | "faster" | "fast" | "medium"
                | "slow" | "slower" | "veryslow") => value,
                "balanced" => "medium",
                "quality" => "slow",
                _ => "ultrafast",
            },
            Self::Nvenc => match preset {
                value @ ("p1" | "p2" | "p3" | "p4" | "p5" | "p6" | "p7") => value,
                "superfast" | "veryfast" => "p2",
                "faster" | "fast" => "p3",
                "medium" | "balanced" => "p4",
                "slow" | "quality" => "p5",
                "slower" => "p6",
                "veryslow" => "p7",
                _ => "p1",
            },
            Self::Qsv => match preset {
                value @ ("veryfast" | "faster" | "fast" | "medium" | "slow" | "slower"
                | "veryslow") => value,
                "balanced" => "medium",
                "quality" => "slow",
                _ => "veryfast",
            },
            Self::Amf => match preset {
                "medium" | "balanced" => "balanced",
                "slow" | "slower" | "veryslow" | "quality" => "quality",
                _ => "speed",
            },
            // VAAPI has no portable speed preset; retain its low-delay options.
            Self::Vaapi | Self::Auto | Self::Cpu | Self::Gpu => "auto",
        }
    }
    pub(super) fn preset_identity(self, requested: &str) -> PresetIdentity {
        if self == Self::Gpu {
            PresetIdentity::Gpu([
                Self::Nvenc.effective_preset(requested),
                Self::Qsv.effective_preset(requested),
                Self::Amf.effective_preset(requested),
                Self::Vaapi.effective_preset(requested),
            ])
        } else {
            PresetIdentity::Encoder(self.effective_preset(requested))
        }
    }
    fn candidates(self) -> Vec<Self> {
        if self != Self::Gpu {
            return vec![self.actual()];
        }
        if let Ok(name) = std::env::var("WINMNG_H264_GPU_ENCODER") {
            return Self::parse(&name)
                .filter(|c| matches!(c, Self::Nvenc | Self::Qsv | Self::Amf | Self::Vaapi))
                .into_iter()
                .collect();
        }
        let mut candidates = vec![Self::Nvenc, Self::Qsv];
        if cfg!(windows) {
            candidates.push(Self::Amf);
        }
        if cfg!(target_os = "linux") {
            candidates.push(Self::Vaapi);
        }
        candidates
    }
}

fn executable() -> Option<PathBuf> {
    if std::env::var_os("WINMNG_FFMPEG").is_none_or(|v| v != "1") {
        return None;
    }
    // Only the service environment controls executable/device paths. Client
    // fields are allowlisted enums and bounded numbers, never shell arguments.
    if let Some(path) = std::env::var_os("WINMNG_FFMPEG_PATH") {
        let path = PathBuf::from(path);
        return (path.is_absolute() && is_executable(&path)).then_some(path);
    }
    let path = std::env::var_os("PATH")?;
    let name = if cfg!(windows) {
        "ffmpeg.exe"
    } else {
        "ffmpeg"
    };
    std::env::split_paths(&path)
        .take(128)
        .filter(|directory| directory.is_absolute())
        .map(|directory| directory.join(name))
        .find(|program| is_executable(program))
}
fn is_executable(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|metadata| {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            metadata.is_file() && metadata.permissions().mode() & 0o111 != 0
        }
        #[cfg(not(unix))]
        {
            metadata.is_file()
        }
    })
}

/// One child per capture slot, no reader/writer tasks or unbounded channels.
/// Unix process groups and Windows kill-on-close jobs also own descendants.
struct Process {
    child: Child,
    #[cfg(unix)]
    group: Option<i32>,
    #[cfg(windows)]
    _job: windows_job::Job,
}
impl Process {
    fn spawn(mut command: Command) -> Result<Self, String> {
        command.kill_on_drop(true);
        #[cfg(unix)]
        command.process_group(0);
        #[cfg(windows)]
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        let child = command.spawn().map_err(|e| format!("Start FFmpeg: {e}"))?;
        #[cfg(unix)]
        let group = child.id().ok_or("FFmpeg has no process ID")? as i32;
        #[cfg(windows)]
        let job = windows_job::Job::attach(&child)?;
        Ok(Self {
            child,
            #[cfg(unix)]
            group: Some(group),
            #[cfg(windows)]
            _job: job,
        })
    }
    fn terminate(&mut self) {
        // Drop can follow a successful wait. Never signal a reaped group twice.
        #[cfg(unix)]
        if let Some(group) = self.group.take() {
            unsafe {
                libc::kill(-group, libc::SIGKILL);
            }
        }
        let _ = self.child.start_kill();
    }
    async fn stop(&mut self) {
        self.terminate();
        // Tokio also reaps kill_on_drop children if cancellation wins this wait.
        let _ = tokio::time::timeout(REAP_TIMEOUT, self.child.wait()).await;
    }
}
impl Drop for Process {
    fn drop(&mut self) {
        self.terminate();
    }
}

#[cfg(windows)]
mod windows_job {
    use super::Child;
    use std::ffi::c_void;
    type Handle = *mut c_void;
    #[repr(C)]
    #[derive(Default)]
    struct BasicLimits {
        process_time: i64,
        job_time: i64,
        flags: u32,
        min_working_set: usize,
        max_working_set: usize,
        process_limit: u32,
        affinity: usize,
        priority: u32,
        scheduling: u32,
    }
    #[repr(C)]
    #[derive(Default)]
    struct ExtendedLimits {
        basic: BasicLimits,
        io: [u64; 6],
        process_memory: usize,
        job_memory: usize,
        peak_process_memory: usize,
        peak_job_memory: usize,
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateJobObjectW(attributes: *mut c_void, name: *const u16) -> Handle;
        fn SetInformationJobObject(job: Handle, class: u32, data: *const c_void, size: u32) -> i32;
        fn AssignProcessToJobObject(job: Handle, process: Handle) -> i32;
        fn CloseHandle(handle: Handle) -> i32;
    }
    pub(super) struct Job(Handle);
    // The handle has a single owner and is never used after close.
    unsafe impl Send for Job {}
    impl Job {
        pub(super) fn attach(child: &Child) -> Result<Self, String> {
            let raw = child.raw_handle().ok_or("FFmpeg has no process handle")?;
            let handle = unsafe { CreateJobObjectW(std::ptr::null_mut(), std::ptr::null()) };
            if handle.is_null() {
                return Err(format!(
                    "Create FFmpeg job: {}",
                    std::io::Error::last_os_error()
                ));
            }
            let job = Self(handle);
            let mut limits = ExtendedLimits::default();
            limits.basic.flags = 0x2000; // JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
            if unsafe {
                SetInformationJobObject(
                    handle,
                    9,
                    (&limits as *const ExtendedLimits).cast(),
                    std::mem::size_of_val(&limits) as u32,
                )
            } == 0
                || unsafe { AssignProcessToJobObject(handle, raw.cast()) } == 0
            {
                return Err(format!(
                    "Own FFmpeg job: {}",
                    std::io::Error::last_os_error()
                ));
            }
            Ok(job)
        }
    }
    impl Drop for Job {
        fn drop(&mut self) {
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
}

pub(super) async fn capabilities() -> Value {
    let mut value = json!({"available":true,"encoders":[native_capability()],"detail":"Pure-Rust CPU H.264 is built in (auto/cpu/rust). Only explicit libx264/GPU choices require optional FFmpeg."});
    let Some(program) = executable() else {
        return value;
    };
    let result = async {
        let mut command = Command::new(program);
        command
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-nostdin",
                "-encoders",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut process = Process::spawn(command)?;
        let mut bytes = Vec::new();
        let result = tokio::time::timeout(Duration::from_secs(3), async {
            let stdout = process
                .child
                .stdout
                .take()
                .ok_or("FFmpeg has no probe output")?;
            stdout
                .take((MAX_PROBE + 1) as u64)
                .read_to_end(&mut bytes)
                .await
                .map_err(|e| e.to_string())?;
            if bytes.len() > MAX_PROBE {
                return Err("FFmpeg encoder list exceeds 256 KiB".into());
            }
            if !process
                .child
                .wait()
                .await
                .map_err(|e| e.to_string())?
                .success()
            {
                return Err("FFmpeg encoder probe failed".into());
            }
            Ok::<_, String>(listed_encoders(&String::from_utf8_lossy(&bytes)))
        })
        .await
        .map_err(|_| "FFmpeg encoder probe timed out".to_owned())
        .and_then(|r| r);
        process.stop().await;
        result
    }
    .await;
    match result {
        Ok(encoders) => {
            value["encoders"].as_array_mut().unwrap().extend(encoders);
            value["detail"] = json!(
                "Pure-Rust CPU H.264 is built in (auto/cpu/rust). Optional FFmpeg encoder names are compiled capabilities; GPU hardware is verified only when a stream starts. Restart after changing FFmpeg."
            );
        }
        Err(error) => value["ffmpeg_detail"] = json!(error),
    }
    value
}
fn native_capability() -> Value {
    json!({"codec":"h264","encoder":"rust","hardware":false,"device":"cpu","builtin":true,"verified":false,"codec_string":"avc1.42801F","bitstream":"annexb","video_protocol":1,"presets":UI_PRESETS,"default_preset":"low-latency"})
}
fn listed_encoders(text: &str) -> Vec<Value> {
    [EncoderChoice::Libx264, EncoderChoice::Nvenc, EncoderChoice::Qsv, EncoderChoice::Amf, EncoderChoice::Vaapi]
        .into_iter()
        .filter(|encoder| text.lines().any(|line| {
            let mut fields = line.split_whitespace();
            fields.next().is_some_and(|flags| flags.starts_with('V')) && fields.next() == Some(encoder.name())
        }))
        .map(|encoder| json!({"codec":"h264","encoder":encoder.name(),"hardware":encoder!=EncoderChoice::Libx264,"verified":false,"device":if encoder==EncoderChoice::Libx264 {"cpu"} else {"gpu"},"codec_string":"avc1.42E01F","bitstream":"annexb","video_protocol":1,"presets":UI_PRESETS,"default_preset":"low-latency"}))
        .collect()
}

fn vaapi_device() -> Result<PathBuf, String> {
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::FileTypeExt;
        let device = std::env::var_os("WINMNG_VAAPI_DEVICE")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("/dev/dri/renderD128"));
        let name = device.file_name().and_then(|n| n.to_str()).unwrap_or("");
        let valid = name
            .strip_prefix("renderD")
            .and_then(|n| n.parse::<u16>().ok())
            .is_some_and(|n| (128..=255).contains(&n));
        if device.parent() != Some(Path::new("/dev/dri"))
            || !valid
            || !std::fs::symlink_metadata(&device).is_ok_and(|m| m.file_type().is_char_device())
        {
            return Err(
                "VAAPI needs a /dev/dri/renderD128..255 character device (WINMNG_VAAPI_DEVICE)"
                    .into(),
            );
        }
        Ok(device)
    }
    #[cfg(not(target_os = "linux"))]
    {
        Err("VAAPI encoding is supported on Linux".into())
    }
}

fn dimensions(width: u32, height: u32) -> Result<(u32, u32), String> {
    let coded = (width.saturating_add(1) & !1, height.saturating_add(1) & !1);
    if width == 0
        || height == 0
        || coded.0 > 8192
        || coded.1 > 8192
        || coded.0 as u64 * coded.1 as u64 > 8_388_608
    {
        return Err(
            "H.264 dimensions exceed 8192 per edge or 8 megapixels after even padding".into(),
        );
    }
    Ok(coded)
}

#[derive(Clone, Copy)]
struct StreamFormat {
    choice: EncoderChoice,
    preset: &'static str,
    size: (u32, u32),
    coded: (u32, u32),
    fps: u32,
    quality: u8,
}
impl StreamFormat {
    fn new(
        choice: EncoderChoice,
        width: u32,
        height: u32,
        fps: u32,
        quality: u8,
        requested: &str,
    ) -> Result<Self, String> {
        let choice = choice.actual();
        if choice == EncoderChoice::Gpu {
            return Err("An encoder candidate must name CPU or a GPU backend".into());
        }
        Ok(Self {
            choice,
            preset: choice.effective_preset(requested),
            size: (width, height),
            coded: dimensions(width, height)?,
            fps: fps.clamp(1, 120),
            quality: quality.clamp(10, 100),
        })
    }
    fn metadata(
        &self,
        codec: &str,
        stream_id: u64,
        sequence: u64,
        timestamp: u64,
        key: bool,
        packet_bytes: usize,
    ) -> Value {
        let mut value = json!({"type":"desktop_format","codec":"h264","video_protocol":1,"encoder":self.choice.name(),"preset":self.preset,"quality":self.quality,"bitstream":"annexb","codec_string":codec,"width":self.size.0,"height":self.size.1,"coded_width":self.coded.0,"coded_height":self.coded.1,"stream_id":stream_id,"sequence":sequence,"timestamp":timestamp,"key":key,"packet_bytes":packet_bytes});
        if self.choice == EncoderChoice::Rust {
            value["color_space"] = json!({"primaries":"smpte170m","transfer":"smpte170m","matrix":"smpte170m","fullRange":false});
        }
        value
    }
}

pub(super) struct Encoder {
    backend: Backend,
    format: StreamFormat,
    codec: Option<String>,
}
enum Backend {
    Native(Box<native::NativeEncoder>),
    Ffmpeg(Box<FfmpegEncoder>),
}
struct FfmpegEncoder {
    process: Process,
    stdin: ChildStdin,
    stdout: ChildStdout,
    stderr: ChildStderr,
    metadata: Vec<u8>,
    diagnostic: String,
}
pub(super) struct Encoded {
    pub packet: Vec<u8>,
    pub format: Value,
}
#[derive(Clone)]
pub(super) struct EncodeConfig {
    pub choice: EncoderChoice,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub quality: u8,
    // Encoding preset: "auto" (server-chosen), "low-latency", "ultrafast",
    // "veryfast", "faster", "fast", "medium", "slow", "slower", "veryslow".
    // Fast mode forces the fastest preset for the selected encoder.
    pub preset: String,
}
impl Encoder {
    pub(super) fn new(
        choice: EncoderChoice,
        width: u32,
        height: u32,
        fps: u32,
        quality: u8,
        preset: &str,
    ) -> Result<Self, String> {
        let format = StreamFormat::new(choice, width, height, fps, quality, preset)?;
        let backend = if format.choice == EncoderChoice::Rust {
            let effort = match format.preset {
                "veryfast" => 1,
                "fast" => 2,
                _ => 0,
            };
            Backend::Native(Box::new(native::NativeEncoder::new(
                width,
                height,
                format.fps,
                format.quality,
                effort,
            )?))
        } else {
            Backend::Ffmpeg(Box::new(FfmpegEncoder::new(format)?))
        };
        Ok(Self {
            backend,
            format,
            codec: None,
        })
    }
    pub(super) fn size(&self) -> (u32, u32) {
        self.format.size
    }
    pub(super) fn choice(&self) -> EncoderChoice {
        self.format.choice
    }

    pub(super) async fn start(
        config: EncodeConfig,
        pixels: &[u8],
        stream_id: u64,
        sequence: u64,
        timestamp: u64,
    ) -> Result<(Self, Encoded), String> {
        let EncodeConfig {
            choice,
            width,
            height,
            fps,
            quality,
            preset,
        } = config;
        let deadline = Instant::now() + STARTUP_TIMEOUT;
        Self::start_candidates(
            choice.candidates(),
            |candidate| Self::new(candidate, width, height, fps, quality, &preset),
            deadline,
            pixels,
            stream_id,
            sequence,
            timestamp,
        )
        .await
        .map_err(|detail| format!("H.264 {} unavailable: {detail}", choice.name()))
    }

    async fn start_candidates(
        candidates: impl IntoIterator<Item = EncoderChoice>,
        mut open: impl FnMut(EncoderChoice) -> Result<Self, String>,
        deadline: Instant,
        pixels: &[u8],
        stream_id: u64,
        sequence: u64,
        timestamp: u64,
    ) -> Result<(Self, Encoded), String> {
        let mut errors = Vec::new();
        for candidate in candidates {
            let now = Instant::now();
            if now >= deadline {
                errors.push("H.264 startup timed out".to_owned());
                break;
            }
            let mut encoder = match open(candidate) {
                Ok(encoder) => encoder,
                Err(error) => {
                    errors.push(error);
                    continue;
                }
            };
            let result = tokio::time::timeout_at(
                deadline.min(now + ENCODE_TIMEOUT),
                encoder.encode(pixels, stream_id, sequence, timestamp),
            )
            .await
            .map_err(|_| "H.264 encoder timed out".to_owned())
            .and_then(|r| r);
            match result {
                Ok(frame) => return Ok((encoder, frame)),
                Err(error) => {
                    errors.push(format!("{}: {error}", candidate.name()));
                    // Even the last timed-out process gets a bounded wait for
                    // reaping. Cancellation still runs Process::drop.
                    encoder.stop().await;
                }
            }
        }
        Err(errors.join("; ").chars().take(1024).collect())
    }

    pub(super) async fn encode(
        &mut self,
        pixels: &[u8],
        stream_id: u64,
        sequence: u64,
        timestamp: u64,
    ) -> Result<Encoded, String> {
        let (width, height) = self.size();
        if pixels.len() as u64 != width as u64 * height as u64 * 4 {
            return Err("Invalid H.264 BGRA frame length".into());
        }
        // The caller is the existing bounded capture worker, not a Tokio I/O
        // worker. Native work is synchronous: never queue detached CPU jobs or
        // pretend an async timeout can preempt an already running encode.
        let mut packet = match &mut self.backend {
            Backend::Native(encoder) => {
                let mut packet = encoder.encode(pixels)?;
                raise_native_sps_level(&mut packet, self.format.coded, self.format.fps)?;
                packet
            }
            Backend::Ffmpeg(encoder) => encoder.encode(pixels).await?,
        };
        if packet.is_empty() || packet.len() > MAX_PACKET - 16 {
            return Err("H.264 access unit exceeds 24 MiB or is empty".into());
        }
        let (key, codec, parameters) = annex_b_info(&packet)?;
        if self.codec.is_none() && !key {
            return Err("H.264 stream did not start with an IDR".into());
        }
        if key && !parameters {
            return Err("H.264 IDR is missing inline SPS/PPS".into());
        }
        if let Some(codec) = codec {
            self.codec = Some(codec);
        }
        let codec = self
            .codec
            .as_ref()
            .ok_or("H.264 stream did not start with SPS")?;
        let mut framed = Vec::with_capacity(packet.len() + 16);
        for n in [0, 0, width, height] {
            framed.extend_from_slice(&(n as i32).to_le_bytes());
        }
        framed.append(&mut packet);
        let format = self
            .format
            .metadata(codec, stream_id, sequence, timestamp, key, framed.len());
        Ok(Encoded {
            packet: framed,
            format,
        })
    }
    pub(super) async fn stop(&mut self) {
        if let Backend::Ffmpeg(encoder) = &mut self.backend {
            encoder.process.stop().await;
        }
    }
}

impl FfmpegEncoder {
    fn new(format: StreamFormat) -> Result<Self, String> {
        let program = executable().ok_or("The selected libx264/GPU H.264 encoder requires WINMNG_FFMPEG=1 and an executable FFmpeg; choose Rust CPU for built-in encoding")?;
        let (width, height) = format.size;
        let (choice, preset, fps, quality) =
            (format.choice, format.preset, format.fps, format.quality);
        let mut command = Command::new(program);
        command.args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-nostdin",
            "-threads",
            "1",
            "-filter_threads",
            "1",
        ]);
        if choice == EncoderChoice::Vaapi {
            command.arg("-vaapi_device").arg(vaapi_device()?);
        }
        let quantizer = (40u32 - (quality as u32 - 10) * 28 / 90).to_string();
        command.args([
            "-f",
            "rawvideo",
            "-pixel_format",
            "bgra",
            "-video_size",
            &format!("{width}x{height}"),
            "-framerate",
            &fps.to_string(),
            "-i",
            "pipe:0",
            "-an",
            "-map",
            "0:v:0",
            "-c:v",
            choice.name(),
            "-threads",
            "1",
            "-bf",
            "0",
            "-g",
            &(fps * 2).to_string(),
            "-flags",
            "-global_header",
        ]);
        let mut filter = "pad=ceil(iw/2)*2:ceil(ih/2)*2,format=yuv420p".to_owned();
        match choice {
            EncoderChoice::Auto | EncoderChoice::Cpu | EncoderChoice::Rust | EncoderChoice::Gpu => {
                return Err("An FFmpeg encoder must name libx264 or a GPU backend".into());
            }
            EncoderChoice::Libx264 => {
                command.args([
                    "-preset",
                    preset,
                    "-tune",
                    "zerolatency",
                    "-profile:v",
                    "baseline",
                    "-crf",
                    &quantizer,
                    "-x264-params",
                    "repeat-headers=1:aud=1:scenecut=0:sync-lookahead=0:rc-lookahead=0",
                ]);
            }
            EncoderChoice::Nvenc => {
                command.args([
                    "-preset",
                    preset,
                    "-tune",
                    "ull",
                    "-profile:v",
                    "baseline",
                    "-rc",
                    "constqp",
                    "-qp",
                    &quantizer,
                    "-delay",
                    "0",
                    "-zerolatency",
                    "1",
                    "-rc-lookahead",
                    "0",
                    "-surfaces",
                    "2",
                ]);
            }
            EncoderChoice::Qsv => {
                command.args([
                    "-preset",
                    preset,
                    "-profile:v",
                    "baseline",
                    "-async_depth",
                    "1",
                    "-look_ahead",
                    "0",
                    "-global_quality",
                    &quantizer,
                ]);
                filter = "pad=ceil(iw/2)*2:ceil(ih/2)*2,format=nv12".into();
            }
            EncoderChoice::Amf => {
                command.args([
                    "-usage",
                    "ultralowlatency",
                    "-quality",
                    preset,
                    "-profile:v",
                    "baseline",
                    "-rc",
                    "cqp",
                    "-qp_i",
                    &quantizer,
                    "-qp_p",
                    &quantizer,
                    "-header_insertion_mode",
                    "gop",
                ]);
            }
            EncoderChoice::Vaapi => {
                command.args([
                    "-profile:v",
                    "constrained_baseline",
                    "-async_depth",
                    "1",
                    "-qp",
                    &quantizer,
                ]);
                filter = "pad=ceil(iw/2)*2:ceil(ih/2)*2,format=nv12,hwupload".into();
            }
        }
        // tee identifies access-unit boundaries without waiting for another
        // input frame, including with frame_window=1. Drain both pipes together.
        command.args([
            "-vf",
            &filter,
            "-flush_packets",
            "1",
            "-f",
            "tee",
            "[f=h264:flush_packets=1]pipe:1|[f=framecrc:flush_packets=1]pipe:2",
        ]);
        Self::spawn(command)
    }
    fn spawn(mut command: Command) -> Result<Self, String> {
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut process = Process::spawn(command)?;
        Ok(Self {
            stdin: process
                .child
                .stdin
                .take()
                .ok_or("FFmpeg has no input pipe")?,
            stdout: process
                .child
                .stdout
                .take()
                .ok_or("FFmpeg has no video pipe")?,
            stderr: process
                .child
                .stderr
                .take()
                .ok_or("FFmpeg has no metadata pipe")?,
            process,
            metadata: Vec::new(),
            diagnostic: String::new(),
        })
    }
    async fn encode(&mut self, pixels: &[u8]) -> Result<Vec<u8>, String> {
        let read = read_packet(
            &mut self.stdout,
            &mut self.stderr,
            &mut self.metadata,
            &mut self.diagnostic,
        );
        let ((), packet) = tokio::try_join!(
            async {
                self.stdin
                    .write_all(pixels)
                    .await
                    .map_err(|e| format!("FFmpeg input: {e}"))
            },
            read
        )?;
        Ok(packet)
    }
}

async fn read_packet(
    stdout: &mut ChildStdout,
    stderr: &mut ChildStderr,
    metadata: &mut Vec<u8>,
    diagnostic: &mut String,
) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::with_capacity(64 * 1024);
    let (mut output, mut errors) = ([0; 16 * 1024], [0; 4096]);
    let mut expected = None;
    let mut output_closed = false;
    loop {
        while let Some(end) = metadata.iter().position(|&b| b == b'\n') {
            let line = String::from_utf8_lossy(&metadata[..end]);
            if let Some(size) = packet_size(&line)? {
                if expected.replace(size).is_some() {
                    return Err("FFmpeg returned reordered or extra packets".into());
                }
            } else if !line.starts_with('#') && !line.trim().is_empty() {
                *diagnostic = line.chars().take(512).collect();
            }
            metadata.drain(..=end);
        }
        if let Some(size) = expected {
            if bytes.len() == size {
                return Ok(bytes);
            }
            if bytes.len() > size || output_closed {
                return Err("FFmpeg access unit length differs from its packet metadata".into());
            }
        }
        tokio::select! {
            count = stdout.read(&mut output), if !output_closed => {
                let count = count.map_err(|e| format!("FFmpeg video: {e}"))?;
                if count == 0 { output_closed = true; }
                if bytes.len().saturating_add(count) > MAX_PACKET - 16 { return Err("H.264 access unit exceeds 24 MiB".into()); }
                bytes.extend_from_slice(&output[..count]);
            }
            count = stderr.read(&mut errors) => {
                let count = count.map_err(|e| format!("FFmpeg metadata: {e}"))?;
                if count == 0 { return Err(format!("FFmpeg encoder stopped: {}", if diagnostic.is_empty() { "no complete access unit" } else { diagnostic })); }
                if metadata.len().saturating_add(count) > MAX_METADATA { return Err("FFmpeg metadata exceeds 32 KiB".into()); }
                metadata.extend_from_slice(&errors[..count]);
            }
        }
    }
}
fn packet_size(line: &str) -> Result<Option<usize>, String> {
    let mut fields = line.split(',').map(str::trim);
    if fields.next() != Some("0") {
        return Ok(None);
    }
    let fields: Vec<_> = fields.take(5).collect();
    if fields.len() < 5 || fields[..3].iter().any(|v| v.parse::<i64>().is_err()) {
        return Err("Invalid FFmpeg framecrc metadata".into());
    }
    let size = fields[3]
        .parse::<usize>()
        .ok()
        .filter(|&n| n > 0 && n <= MAX_PACKET - 16)
        .ok_or("Invalid FFmpeg access unit size")?;
    Ok(Some(size))
}

// oxideav-h264 0.2.1 selects an SPS level from picture size alone. Account
// for the requested macroblock rate and long/narrow pictures as well (Annex A,
// Table A-1). This is not a bitrate guarantee: CQP has no fixed bitrate cap.
fn native_level(coded: (u32, u32), fps: u32) -> u8 {
    let (columns, rows) = (coded.0.div_ceil(16) as u64, coded.1.div_ceil(16) as u64);
    let size = columns * rows;
    let rate = size * fps.clamp(1, 120) as u64;
    for (level, max_size, max_rate) in [
        (30, 1_620, 40_500),
        (31, 3_600, 108_000),
        (32, 5_120, 216_000),
        (40, 8_192, 245_760),
        (42, 8_704, 522_240),
        (50, 22_080, 589_824),
        (51, 36_864, 983_040),
        (52, 36_864, 2_073_600),
        (60, 139_264, 4_177_920),
    ] {
        if size <= max_size
            && rate <= max_rate
            && columns * columns <= max_size * 8
            && rows * rows <= max_size * 8
        {
            return level;
        }
    }
    // Validated captures are at most 8 MP / 8192 per edge / 120 FPS, fitting 6.0.
    60
}

fn raise_native_sps_level(packet: &mut [u8], coded: (u32, u32), fps: u32) -> Result<(), String> {
    let level = native_level(coded, fps);
    let mut at = 0;
    while at + 3 < packet.len() {
        let start = if packet[at..].starts_with(&[0, 0, 0, 1]) {
            Some(at + 4)
        } else if packet[at..].starts_with(&[0, 0, 1]) {
            Some(at + 3)
        } else {
            None
        };
        if let Some(start) = start {
            let header = *packet.get(start).ok_or("Truncated native H.264 NAL unit")?;
            if header & 31 == 7 {
                let fields = packet
                    .get_mut(start + 1..start + 4)
                    .ok_or("Truncated native H.264 SPS")?;
                // profile_idc is 66, hence these three nonzero-leading fixed
                // bytes contain no emulation-prevention escape. Raising level
                // cannot invalidate the encoder's more restrictive settings.
                if fields[0] != 66 {
                    return Err("Unexpected native H.264 profile".into());
                }
                fields[2] = fields[2].max(level);
            }
            at = start + 1;
        } else {
            at += 1;
        }
    }
    Ok(())
}

/// Inspect start codes, not byte patterns inside escaped RBSP data.
fn annex_b_info(packet: &[u8]) -> Result<(bool, Option<String>, bool), String> {
    let mut at = 0;
    let (mut key, mut codec, mut sps, mut pps, mut slice) = (false, None, false, false, false);
    while at + 3 < packet.len() {
        let start = if packet[at..].starts_with(&[0, 0, 0, 1]) {
            Some(at + 4)
        } else if packet[at..].starts_with(&[0, 0, 1]) {
            Some(at + 3)
        } else {
            None
        };
        if let Some(start) = start {
            let Some(&header) = packet.get(start) else {
                return Err("Truncated H.264 NAL unit".into());
            };
            if header & 0x80 != 0 {
                return Err("Invalid H.264 NAL header".into());
            }
            match header & 31 {
                1 => slice = true,
                5 => {
                    key = true;
                    slice = true;
                }
                7 => {
                    let profile = packet
                        .get(start + 1..start + 4)
                        .ok_or("Truncated H.264 SPS")?;
                    codec = Some(format!(
                        "avc1.{:02X}{:02X}{:02X}",
                        profile[0], profile[1], profile[2]
                    ));
                    sps = true;
                }
                8 => pps = true,
                _ => {}
            }
            at = start + 1;
        } else {
            at += 1;
        }
    }
    if !slice || !(packet.starts_with(&[0, 0, 0, 1]) || packet.starts_with(&[0, 0, 1])) {
        return Err("Encoder did not return an Annex B H.264 access unit".into());
    }
    Ok((key, codec, sps && pps))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "linux")]
    fn fake_encoder(
        choice: EncoderChoice,
        script: &str,
        children: &mut Vec<u32>,
    ) -> Result<Encoder, String> {
        let mut command = Command::new("sh");
        command.args(["-c", script]);
        let encoder = FfmpegEncoder::spawn(command)?;
        children.push(encoder.process.child.id().unwrap());
        Ok(Encoder {
            backend: Backend::Ffmpeg(Box::new(encoder)),
            format: StreamFormat::new(choice, 2, 2, 30, 70, "auto")?,
            codec: None,
        })
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn gpu_startup_shares_one_deadline_and_reaps_failed_candidates() {
        use EncoderChoice::{Nvenc, Qsv, Vaapi};
        assert!(STARTUP_TIMEOUT + REAP_TIMEOUT < Duration::from_secs(12));
        // First helper echoes the 16 input bytes as SPS, PPS and a non-IDR
        // slice. The second never responds. Neither process exits on its own.
        let pixels = [
            0, 0, 1, 0x67, 66, 128, 31, 0, 0, 1, 0x68, 0, 0, 1, 0x41, 0x80,
        ];
        let mut children = Vec::new();
        let open = |choice| {
            let script = match choice {
                Nvenc => "printf '0, 0, 0, 1, 16, 0\\n' >&2; exec cat",
                _ => "exec sleep 30",
            };
            fake_encoder(choice, script, &mut children)
        };
        let deadline = Instant::now() + Duration::from_millis(500);
        let startup =
            Encoder::start_candidates([Nvenc, Qsv, Vaapi], open, deadline, &pixels, 1, 1, 0);
        let error = tokio::time::timeout(Duration::from_secs(2), startup)
            .await
            .expect("startup exceeded its shared budget and cleanup allowance")
            .err()
            .expect("no candidate should succeed");
        assert!(error.contains("did not start with an IDR"), "{error}");
        assert!(
            error.contains("h264_qsv: H.264 encoder timed out"),
            "{error}"
        );
        assert_eq!(
            children.len(),
            2,
            "started another encoder after the deadline"
        );
        for pid in children {
            assert!(
                !Path::new(&format!("/proc/{pid}")).exists(),
                "unreaped encoder {pid}"
            );
        }
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn cancelling_startup_releases_the_running_process() {
        let mut children = Vec::new();
        // Poll once to launch the child, then drop startup as on disconnect.
        tokio::select! {
            biased;
            _ = Encoder::start_candidates(
                [EncoderChoice::Nvenc],
                |choice| fake_encoder(choice, "exec sleep 30", &mut children),
                Instant::now() + STARTUP_TIMEOUT, &[0; 16], 1, 1, 0,
            ) => panic!("expected a pending encoder"),
            _ = std::future::ready(()) => {}
        }
        assert_eq!(children.len(), 1);
        let process = PathBuf::from(format!("/proc/{}", children[0]));
        tokio::time::timeout(Duration::from_secs(2), async {
            while process.exists() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("cancelled encoder was not reaped");
    }

    #[test]
    fn generic_speed_presets_map_to_legal_encoder_specific_values() {
        let choices = [
            EncoderChoice::Libx264,
            EncoderChoice::Nvenc,
            EncoderChoice::Qsv,
            EncoderChoice::Amf,
            EncoderChoice::Vaapi,
        ];
        for (requested, expected) in [
            ("auto", ["ultrafast", "p1", "veryfast", "speed", "auto"]),
            (
                "low-latency",
                ["ultrafast", "p1", "veryfast", "speed", "auto"],
            ),
            (
                "ultrafast",
                ["ultrafast", "p1", "veryfast", "speed", "auto"],
            ),
            ("fastest", ["ultrafast", "p1", "veryfast", "speed", "auto"]),
            (
                "superfast",
                ["superfast", "p2", "veryfast", "speed", "auto"],
            ),
            ("veryfast", ["veryfast", "p2", "veryfast", "speed", "auto"]),
            ("faster", ["faster", "p3", "faster", "speed", "auto"]),
            ("fast", ["fast", "p3", "fast", "speed", "auto"]),
            ("medium", ["medium", "p4", "medium", "balanced", "auto"]),
            ("slow", ["slow", "p5", "slow", "quality", "auto"]),
            ("slower", ["slower", "p6", "slower", "quality", "auto"]),
            (
                "veryslow",
                ["veryslow", "p7", "veryslow", "quality", "auto"],
            ),
            ("slowest", ["veryslow", "p7", "veryslow", "quality", "auto"]),
            ("speed", ["ultrafast", "p1", "veryfast", "speed", "auto"]),
            ("balanced", ["medium", "p4", "medium", "balanced", "auto"]),
            ("quality", ["slow", "p5", "slow", "quality", "auto"]),
        ] {
            for (choice, preset) in choices.into_iter().zip(expected) {
                assert_eq!(
                    choice.effective_preset(requested),
                    preset,
                    "{choice:?}: {requested}"
                );
            }
        }
        for preset in ["p1", "p2", "p3", "p4", "p5", "p6", "p7"] {
            assert_eq!(EncoderChoice::Nvenc.effective_preset(preset), preset);
            assert_eq!(EncoderChoice::Qsv.effective_preset(preset), "veryfast");
        }
    }
    #[test]
    fn unknown_preset_names_fall_back_instead_of_reaching_ffmpeg() {
        for requested in [
            "",
            "p0",
            "p8",
            "ULTRAFAST",
            "ultrafast -threads 100",
            "slow;other",
            "/tmp/preset",
        ] {
            assert_eq!(normalize_preset(requested), "auto");
            for choice in [
                EncoderChoice::Auto,
                EncoderChoice::Cpu,
                EncoderChoice::Rust,
                EncoderChoice::Libx264,
                EncoderChoice::Nvenc,
                EncoderChoice::Qsv,
                EncoderChoice::Amf,
                EncoderChoice::Vaapi,
            ] {
                assert_eq!(
                    choice.effective_preset(requested),
                    choice.effective_preset("auto")
                );
            }
        }
        assert_eq!(normalize_preset(&"x".repeat(32 * 1024)), "auto");
    }
    #[test]
    fn stream_metadata_describes_the_actual_encoder_preset() {
        for (choice, requested, actual, preset) in [
            (EncoderChoice::Auto, "low-latency", "rust", "ultrafast"),
            (EncoderChoice::Cpu, "slow", "rust", "fast"),
            (EncoderChoice::Rust, "veryfast", "rust", "veryfast"),
            (EncoderChoice::Libx264, "slow", "libx264", "slow"),
            (EncoderChoice::Nvenc, "ultrafast", "h264_nvenc", "p1"),
            (EncoderChoice::Nvenc, "medium", "h264_nvenc", "p4"),
            (EncoderChoice::Qsv, "ultrafast", "h264_qsv", "veryfast"),
            (EncoderChoice::Amf, "medium", "h264_amf", "balanced"),
            (EncoderChoice::Vaapi, "slow", "h264_vaapi", "auto"),
        ] {
            let format = StreamFormat::new(choice, 641, 481, 60, 88, requested).unwrap();
            let metadata = format.metadata("avc1.42C01F", 3, 7, 900, true, 1024);
            assert_eq!(metadata["type"], "desktop_format");
            assert_eq!(metadata["encoder"], actual);
            assert_eq!(metadata["preset"], preset);
            assert_eq!(
                (metadata["width"].as_u64(), metadata["coded_width"].as_u64()),
                (Some(641), Some(642))
            );
            assert_eq!(
                (
                    metadata["height"].as_u64(),
                    metadata["coded_height"].as_u64()
                ),
                (Some(481), Some(482))
            );
            assert_eq!(metadata["sequence"], 7);
            assert_eq!(metadata["timestamp"], 900);
            assert_eq!(metadata["packet_bytes"], 1024);
            assert_eq!(metadata["key"], true);
            assert_eq!(metadata["quality"], 88);
            assert_eq!(metadata.get("color_space").is_some(), actual == "rust");
        }
        assert!(StreamFormat::new(EncoderChoice::Gpu, 640, 480, 30, 70, "auto").is_err());
    }
    #[test]
    fn gpu_preset_identity_covers_all_candidates_without_runtime_probing() {
        assert_eq!(
            EncoderChoice::Gpu.preset_identity("ultrafast"),
            PresetIdentity::Gpu(["p1", "veryfast", "speed", "auto"])
        );
        assert_eq!(
            EncoderChoice::Gpu.preset_identity("medium"),
            PresetIdentity::Gpu(["p4", "medium", "balanced", "auto"])
        );
        assert_eq!(
            EncoderChoice::Gpu.preset_identity("unknown"),
            EncoderChoice::Gpu.preset_identity("low-latency")
        );
        assert_eq!(
            EncoderChoice::Vaapi.preset_identity("slow"),
            EncoderChoice::Vaapi.preset_identity("auto")
        );
    }
    #[test]
    fn encoder_names_never_accept_arguments_or_paths() {
        for name in [
            "auto",
            "cpu",
            "rust",
            "gpu",
            "libx264",
            "h264_nvenc",
            "h264_qsv",
            "h264_amf",
            "h264_vaapi",
        ] {
            assert!(EncoderChoice::parse(name).is_some());
        }
        for name in [
            "",
            "ffmpeg",
            "/tmp/libx264",
            "libx264 -threads 100",
            "h264_nvenc;id",
            "builtin",
        ] {
            assert!(EncoderChoice::parse(name).is_none());
        }
    }
    #[test]
    fn packet_lengths_accept_side_data_but_reject_unbounded_or_malformed_metadata() {
        assert_eq!(packet_size("#tb 0: 1/25").unwrap(), None);
        assert_eq!(
            packet_size("0, 0, 0, 1, 643, 0xbf3dd638, S=1, Quality stats, 8").unwrap(),
            Some(643)
        );
        for line in [
            "0, 0, 0",
            "0, 0, 0, 1, -1, 0",
            "0, 0, 0, 1, 0, 0",
            "0, x, 0, 1, 20, 0",
            "0, 0, 0, 1, 25165824, 0",
        ] {
            assert!(packet_size(line).is_err(), "{line}");
        }
    }
    #[test]
    fn annex_b_reports_actual_sps_codec_and_idr_with_both_start_code_lengths() {
        let bytes = [
            0, 0, 0, 1, 0x67, 0x42, 0xc0, 0x1f, 0, 0, 1, 0x68, 0x80, 0, 0, 0, 1, 0x65, 0x80,
        ];
        assert_eq!(
            annex_b_info(&bytes).unwrap(),
            (true, Some("avc1.42C01F".into()), true)
        );
        assert_eq!(
            annex_b_info(&[0, 0, 1, 0x41, 0x80]).unwrap(),
            (false, None, false)
        );
        for invalid in [
            &b"not h264"[..],
            &[0, 0, 0, 1, 0x67, 0x42][..],
            &[0, 0, 1, 0xc1, 0x80][..],
        ] {
            assert!(annex_b_info(invalid).is_err());
        }
    }
    #[test]
    fn even_padding_is_bounded_and_preserves_visible_dimensions() {
        assert_eq!(dimensions(641, 481).unwrap(), (642, 482));
        assert_eq!(dimensions(1, 1).unwrap(), (2, 2));
        for (width, height) in [(0, 1), (8193, 1), (4096, 4096), (u32::MAX, 1)] {
            assert!(dimensions(width, height).is_err());
        }
    }
    #[test]
    fn compiled_gpu_encoders_are_never_reported_as_verified_hardware() {
        let encoders = listed_encoders(
            " V....D libx264 software\n V....D h264_nvenc NVIDIA\n A..... h264_amf wrong media\n V....D h264_nvenc_extra bad name",
        );
        assert_eq!(encoders.len(), 2);
        assert_eq!(encoders[0]["encoder"], "libx264");
        assert_eq!(encoders[1]["hardware"], true);
        assert_eq!(encoders[1]["verified"], false);
    }
    #[test]
    fn native_aliases_and_presets_are_bounded_and_never_select_ffmpeg() {
        for name in ["auto", "cpu", "rust"] {
            let choice = EncoderChoice::parse(name).unwrap();
            assert_eq!(choice.candidates(), [EncoderChoice::Rust]);
            for requested in ["auto", "low-latency", "ultrafast", "speed", "p7"] {
                assert_eq!(choice.effective_preset(requested), "ultrafast");
            }
            for requested in ["superfast", "veryfast", "faster"] {
                assert_eq!(choice.effective_preset(requested), "veryfast");
            }
            for requested in [
                "fast", "medium", "balanced", "slow", "slower", "veryslow", "quality",
            ] {
                assert_eq!(choice.effective_preset(requested), "fast");
            }
        }
        assert_eq!(
            EncoderChoice::parse("libx264").unwrap().candidates(),
            [EncoderChoice::Libx264]
        );
        let native = native_capability();
        assert_eq!(native["encoder"], "rust");
        assert_eq!(native["builtin"], true);
        assert_eq!(native["hardware"], false);
    }
    #[test]
    fn native_levels_include_macroblock_rate_and_long_narrow_pictures() {
        for (size, fps, expected) in [
            ((640, 480), 25, 30),
            ((1280, 720), 30, 31),
            ((1280, 720), 60, 32),
            ((1920, 1080), 30, 40),
            ((1920, 1080), 60, 42),
            ((1920, 1080), 120, 51),
            ((3840, 2160), 60, 52),
            ((3840, 2160), 120, 60),
            ((8192, 2), 1, 51),
            ((8192, 1024), 120, 60),
        ] {
            assert_eq!(native_level(size, fps), expected, "{size:?}@{fps}");
        }
        let original = [
            0, 0, 0, 1, 0x67, 66, 128, 31, 0, 0, 3, 1, 0, 0, 1, 0x68, 0x80, 0, 0, 1, 0x65, 0x80,
        ];
        let mut packet = original;
        raise_native_sps_level(&mut packet, (1920, 1080), 60).unwrap();
        assert_eq!(packet[7], 42);
        packet[7] = 31;
        assert_eq!(
            packet, original,
            "only the fixed-width SPS level byte changes"
        );
        assert!(raise_native_sps_level(&mut [0, 0, 1, 0x67, 66], (640, 480), 25).is_err());
        assert!(raise_native_sps_level(&mut [0, 0, 1, 0x67, 100, 0, 31], (640, 480), 25).is_err());
    }
    #[tokio::test]
    async fn native_frames_share_the_bounded_protocol_and_expose_actual_quality() {
        for quality in [10, 70, 100] {
            let (width, height) = (33, 35);
            let pixels = [19, 80, 210, 0].repeat(width * height);
            let mut encoder = Encoder::new(
                EncoderChoice::Rust,
                width as u32,
                height as u32,
                2,
                quality,
                "ultrafast",
            )
            .unwrap();
            assert!(matches!(encoder.backend, Backend::Native(_)));
            for i in 0..5 {
                let frame = encoder
                    .encode(&pixels, 3, i + 1, 1000 + i * 500_000)
                    .await
                    .unwrap();
                assert!(frame.packet.len() <= MAX_PACKET);
                let headers: Vec<_> = frame.packet[..16]
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .map(|s| i32::from_le_bytes(*s))
                    .collect();
                assert_eq!(headers, [0, 0, width as i32, height as i32]);
                assert_eq!(frame.format["encoder"], "rust");
                assert_eq!(frame.format["quality"], quality);
                assert_eq!(frame.format["key"], i % 4 == 0);
                assert_eq!(frame.format["stream_id"], 3);
                assert_eq!(frame.format["sequence"], i + 1);
                assert_eq!(frame.format["coded_width"], 34);
                assert_eq!(frame.format["coded_height"], 36);
                assert_eq!(frame.format["color_space"]["matrix"], "smpte170m");
                assert_eq!(frame.format["color_space"]["fullRange"], false);
            }
            assert!(
                encoder
                    .encode(&pixels[..pixels.len() - 1], 3, 6, 9_000_000)
                    .await
                    .is_err()
            );
            encoder.stop().await;
        }
    }
}
