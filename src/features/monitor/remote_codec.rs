//! Optional, persistent video encoders. JPEG remains the baseline when FFmpeg
//! or a matching browser decoder is unavailable. Output contains one complete
//! access unit per packet, never an arbitrary stdout read.
use serde::Serialize;
use std::{
    collections::VecDeque,
    io::{Read, Write},
    process::{Child, ChildStderr, ChildStdout, Command, Stdio},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

#[cfg(windows)]
use std::{
    os::windows::{io::AsRawHandle, process::CommandExt},
    sync::mpsc,
};
#[cfg(unix)]
use std::{
    os::{fd::AsRawFd, unix::process::CommandExt},
    process::ChildStdin,
};

const MAX_PACKET: usize = 24 * 1024 * 1024;
const MAX_QUEUED_BYTES: usize = 32 * 1024 * 1024;
const MAX_QUEUE: usize = 8;
const IO_TIMEOUT: Duration = Duration::from_secs(3);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Codec {
    H264,
    H265,
    Av1,
}
impl Codec {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "h264" => Some(Self::H264),
            "h265" | "hevc" => Some(Self::H265),
            "av1" => Some(Self::Av1),
            _ => None,
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Self::H264 => "h264",
            Self::H265 => "h265",
            Self::Av1 => "av1",
        }
    }
    pub fn codec_string(self) -> &'static str {
        match self {
            Self::H264 => "avc1.42E034",
            Self::H265 => "hev1.1.6.L153.B0",
            Self::Av1 => "av01.0.08M.08",
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct CodecInfo {
    pub codec: &'static str,
    pub encoder: &'static str,
    pub codec_string: &'static str,
    pub hardware: bool,
    pub device: &'static str,
    pub presets: &'static [&'static str],
    pub default_preset: &'static str,
}
const SOFTWARE_PRESETS: &[&str] = &[
    "ultrafast",
    "superfast",
    "veryfast",
    "faster",
    "fast",
    "medium",
    "slow",
    "slower",
    "veryslow",
    "placebo",
];
const AOM_PRESETS: &[&str] = &["0", "1", "2", "3", "4", "5", "6", "7", "8"];
const NVENC_PRESETS: &[&str] = &["p1", "p2", "p3", "p4", "p5", "p6", "p7"];
const QSV_PRESETS: &[&str] = &[
    "veryfast", "faster", "fast", "medium", "slow", "slower", "veryslow",
];
const AMF_PRESETS: &[&str] = &["speed", "balanced", "quality"];

fn implementations() -> Vec<CodecInfo> {
    let mut encoders = Vec::new();
    for codec in [Codec::H264, Codec::H265, Codec::Av1] {
        let (encoder, presets, default_preset) = match codec {
            Codec::H264 => ("libx264", SOFTWARE_PRESETS, "ultrafast"),
            Codec::H265 => ("libx265", SOFTWARE_PRESETS, "ultrafast"),
            Codec::Av1 => ("libaom-av1", AOM_PRESETS, "8"),
        };
        encoders.push(CodecInfo {
            codec: codec.name(),
            encoder,
            codec_string: codec.codec_string(),
            hardware: false,
            device: "cpu",
            presets,
            default_preset,
        });
        let hardware = match codec {
            Codec::H264 => ["h264_nvenc", "h264_qsv", "h264_amf", "h264_vaapi"],
            Codec::H265 => ["hevc_nvenc", "hevc_qsv", "hevc_amf", "hevc_vaapi"],
            Codec::Av1 => ["av1_nvenc", "av1_qsv", "av1_amf", "av1_vaapi"],
        };
        for (index, encoder) in hardware.into_iter().enumerate() {
            let (device, presets, default_preset) = match index {
                0 => ("nvidia", NVENC_PRESETS, "p1"),
                1 => ("intel", QSV_PRESETS, "veryfast"),
                2 => ("amd", AMF_PRESETS, "speed"),
                _ if cfg!(target_os = "linux") => ("vaapi", &["default"][..], "default"),
                _ => continue,
            };
            encoders.push(CodecInfo {
                codec: codec.name(),
                encoder,
                codec_string: codec.codec_string(),
                hardware: true,
                device,
                presets,
                default_preset,
            });
        }
    }
    encoders
}

pub fn available() -> Vec<CodecInfo> {
    static AVAILABLE: OnceLock<Vec<CodecInfo>> = OnceLock::new();
    AVAILABLE
        .get_or_init(|| {
            let names = probe_encoders().unwrap_or_default();
            implementations()
                .into_iter()
                .filter(|info| names.iter().any(|name| name == info.encoder))
                .collect()
        })
        .clone()
}

/// FFmpeg's compiled encoder list is not a promise of GPU/driver availability.
/// Startup and bounded IO report device failures to the existing JPEG fallback.
pub fn resolve(
    codec: Codec,
    encoder: &str,
    preset: &str,
) -> Result<(CodecInfo, &'static str), String> {
    resolve_from(&available(), codec, encoder, preset)
}
fn resolve_from(
    infos: &[CodecInfo],
    codec: Codec,
    encoder: &str,
    preset: &str,
) -> Result<(CodecInfo, &'static str), String> {
    let info = infos
        .iter()
        .find(|info| info.codec == codec.name() && (encoder == "auto" || encoder == info.encoder))
        .ok_or_else(|| format!("{} encoder {encoder:?} is unavailable", codec.name()))?;
    let selected = if preset == "auto" {
        info.default_preset
    } else {
        info.presets
            .iter()
            .copied()
            .find(|candidate| *candidate == preset)
            .ok_or_else(|| format!("Preset {preset:?} is not supported by {}", info.encoder))?
    };
    Ok((info.clone(), selected))
}

fn vaapi_device() -> Result<std::path::PathBuf, String> {
    // Never accept an arbitrary device/path from the network. Probe a bounded
    // set of render nodes; each ffmpeg stream owns its own hardware context.
    for index in 128..144 {
        let path = std::path::PathBuf::from(format!("/dev/dri/renderD{index}"));
        if std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&path)
            .is_ok()
        {
            return Ok(path);
        }
    }
    Err("VAAPI requires permission to access a /dev/dri/renderD* device".into())
}

fn configure_encoder(cmd: &mut Command, codec: Codec, info: &CodecInfo, preset: &str, quality: u8) {
    // Preserve quality and exact dimensions. Quantizer scales differ by codec
    // and hardware; all command words below are application-owned/allowlisted.
    // QSV and VAAPI treat global_quality=0 as unspecified and fall back to
    // their default quality. Keep their best setting positive; explicit QP
    // controls on NVENC/AMF can use zero. CPU baseline H.264 rejects CRF=0.
    let minimum = u32::from(
        matches!(info.device, "intel" | "vaapi") || (codec == Codec::H264 && info.device == "cpu"),
    );
    let quantizer = ((100 - quality.clamp(10, 100)) as u32 * 35 / 90)
        .max(minimum)
        .to_string();
    if info.device == "vaapi" {
        cmd.args([
            "-vf",
            "format=nv12,hwupload",
            "-rc_mode",
            "CQP",
            "-global_quality",
            &quantizer,
            "-async_depth",
            "1",
            "-bf",
            "0",
        ]);
        // VAAPI speed levels depend on the driver, so only its default is
        // advertised rather than inventing a portable preset range.
    } else {
        cmd.args([
            "-pix_fmt",
            if info.device == "intel" || info.device == "amd" {
                "nv12"
            } else {
                "yuv420p"
            },
        ]);
        match info.device {
            "cpu" => {
                cmd.args(["-crf", &quantizer]);
                match codec {
                    Codec::H264 => {
                        cmd.args([
                            "-preset",
                            preset,
                            "-tune",
                            "zerolatency",
                            "-profile:v",
                            "baseline",
                            "-x264-params",
                            "repeat-headers=1:aud=1:scenecut=0:bframes=0",
                        ]);
                    }
                    Codec::H265 => {
                        cmd.args(["-preset", preset, "-tune", "zerolatency", "-x265-params", "repeat-headers=1:aud=1:bframes=0:rc-lookahead=0:scenecut=0:pools=1:frame-threads=1:log-level=error"]);
                    }
                    Codec::Av1 => {
                        // Realtime mode supports cpu-used 5..8 consistently;
                        // slower presets use good mode with lookahead disabled.
                        let usage = if matches!(preset, "0" | "1" | "2" | "3" | "4") {
                            "good"
                        } else {
                            "realtime"
                        };
                        cmd.args([
                            "-usage",
                            usage,
                            "-cpu-used",
                            preset,
                            "-lag-in-frames",
                            "0",
                            "-auto-alt-ref",
                            "0",
                            "-row-mt",
                            "1",
                        ]);
                    }
                }
            }
            "nvidia" => {
                cmd.args([
                    "-preset",
                    preset,
                    "-tune",
                    "ull",
                    "-zerolatency",
                    "1",
                    "-delay",
                    "0",
                    "-rc-lookahead",
                    "0",
                    "-bf",
                    "0",
                    "-rc",
                    "constqp",
                    "-qp",
                    &quantizer,
                ]);
            }
            "intel" => {
                cmd.args([
                    "-preset",
                    preset,
                    "-async_depth",
                    "1",
                    "-bf",
                    "0",
                    "-global_quality",
                    &quantizer,
                    "-look_ahead_depth",
                    "0",
                ]);
                if codec == Codec::H264 {
                    cmd.args(["-look_ahead", "0", "-repeat_pps", "1"]);
                }
            }
            "amd" => {
                cmd.args([
                    "-quality",
                    preset,
                    "-usage",
                    "ultralowlatency",
                    "-async_depth",
                    "1",
                    "-flags",
                    "+low_delay",
                    "-bf",
                    "0",
                    "-rc",
                    "cqp",
                    "-qp_i",
                    &quantizer,
                    "-qp_p",
                    &quantizer,
                ]);
                match codec {
                    Codec::H264 => {
                        cmd.args(["-header_spacing", "1"]);
                    }
                    Codec::H265 => {
                        cmd.args(["-header_insertion_mode", "idr"]);
                    }
                    Codec::Av1 => {
                        cmd.args(["-header_insertion_mode", "frame"]);
                    }
                }
            }
            _ => unreachable!("encoder device is allowlisted"),
        }
    }
    if info.hardware {
        match codec {
            Codec::H264 => {
                cmd.args(["-bsf:v", "h264_metadata=aud=insert"]);
            }
            Codec::H265 => {
                cmd.args(["-bsf:v", "hevc_metadata=aud=insert"]);
            }
            Codec::Av1 => {}
        }
    }
}

// Reading the pipes must stay nonblocking so shutdown can join the reader even
// when an encoder is stalled. Anonymous Windows pipes support PeekNamedPipe;
// do not issue ReadFile until bytes are actually available.
#[cfg(unix)]
fn prepare_read(pipe: &impl AsRawFd) -> Result<(), String> {
    let fd = pipe.as_raw_fd();
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    if flags < 0 || unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0 {
        return Err(format!(
            "Prepare encoder pipe: {}",
            std::io::Error::last_os_error()
        ));
    }
    Ok(())
}
#[cfg(unix)]
fn read_pipe(pipe: &mut (impl Read + AsRawFd), buffer: &mut [u8]) -> std::io::Result<usize> {
    pipe.read(buffer)
}
#[cfg(windows)]
fn prepare_read(_pipe: &impl AsRawHandle) -> Result<(), String> {
    Ok(())
}
#[cfg(windows)]
#[link(name = "kernel32")]
unsafe extern "system" {
    fn PeekNamedPipe(
        handle: *mut std::ffi::c_void,
        buffer: *mut std::ffi::c_void,
        size: u32,
        read: *mut u32,
        available: *mut u32,
        left: *mut u32,
    ) -> i32;
    fn CancelSynchronousIo(thread: *mut std::ffi::c_void) -> i32;
}
#[cfg(windows)]
fn read_pipe(pipe: &mut (impl Read + AsRawHandle), buffer: &mut [u8]) -> std::io::Result<usize> {
    let mut available = 0;
    if unsafe {
        PeekNamedPipe(
            pipe.as_raw_handle(),
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            &mut available,
            std::ptr::null_mut(),
        )
    } == 0
    {
        let error = std::io::Error::last_os_error();
        return if matches!(error.raw_os_error(), Some(109 | 232)) {
            Ok(0)
        } else {
            Err(error)
        };
    }
    if available == 0 {
        return Err(std::io::ErrorKind::WouldBlock.into());
    }
    let count = buffer.len().min(available as usize);
    pipe.read(&mut buffer[..count])
}
fn prepare_command(command: &mut Command) {
    #[cfg(unix)]
    command.process_group(0);
    #[cfg(windows)]
    command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
}
fn stop_process(child: &mut Child) {
    #[cfg(unix)]
    unsafe {
        libc::kill(-(child.id() as i32), libc::SIGKILL);
    }
    let _ = child.kill();
    let _ = child.wait();
}

fn probe_encoders() -> Result<Vec<String>, String> {
    let mut command = Command::new("ffmpeg");
    command
        .args(["-hide_banner", "-encoders"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    probe_command(&mut command)
}
fn probe_command(command: &mut Command) -> Result<Vec<String>, String> {
    prepare_command(command);
    let mut child = command.spawn().map_err(|e| format!("Probe ffmpeg: {e}"))?;
    let result = (|| {
        let mut pipe = child.stdout.take().ok_or("Missing encoder probe stdout")?;
        prepare_read(&pipe)?;
        let until = Instant::now() + IO_TIMEOUT;
        let mut bytes = Vec::new();
        let mut buf = [0; 8192];
        loop {
            loop {
                match read_pipe(&mut pipe, &mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        if bytes.len() + n > 256 * 1024 {
                            return Err("Encoder probe output exceeds limit".into());
                        }
                        bytes.extend_from_slice(&buf[..n]);
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(e) => return Err(format!("Read encoder probe: {e}")),
                }
            }
            if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
                if !status.success() {
                    return Err("ffmpeg encoder probe failed".into());
                }
                return Ok(String::from_utf8_lossy(&bytes)
                    .lines()
                    .filter_map(|line| line.split_whitespace().nth(1))
                    .map(str::to_owned)
                    .collect());
            }
            if Instant::now() >= until {
                return Err("ffmpeg encoder probe timed out".into());
            }
            thread::sleep(Duration::from_millis(5));
        }
    })();
    if result.is_err() {
        stop_process(&mut child);
    }
    result
}

pub struct EncodedFrame {
    pub data: Vec<u8>,
    pub keyframe: bool,
    pub timestamp_us: u64,
    pub codec_string: String,
}
struct Shared {
    frames: VecDeque<EncodedFrame>,
    timestamps: VecDeque<u64>,
    queued_bytes: usize,
    error: Option<String>,
    diagnostics: Vec<u8>,
}
#[cfg(windows)]
struct WriteFrame {
    pixels: Vec<u8>,
    complete: mpsc::Sender<std::io::Result<()>>,
}
pub struct Encoder {
    child: Child,
    #[cfg(unix)]
    input: ChildStdin,
    #[cfg(windows)]
    input: Option<mpsc::SyncSender<WriteFrame>>,
    #[cfg(windows)]
    writer: Option<JoinHandle<()>>,
    width: u32,
    height: u32,
    shared: Arc<Mutex<Shared>>,
    stop: Arc<AtomicBool>,
    reader: Option<JoinHandle<()>>,
}
impl Encoder {
    fn rollback_timestamp(&self, timestamp_us: u64) {
        let mut shared = self.shared.lock().unwrap_or_else(|e| e.into_inner());
        if shared.timestamps.back().copied() == Some(timestamp_us) {
            shared.timestamps.pop_back();
        }
    }
    pub fn new(
        codec: Codec,
        width: u32,
        height: u32,
        fps: u32,
        quality: u8,
        encoder: &str,
        preset: &str,
    ) -> Result<Self, String> {
        if width == 0
            || height == 0
            || width as u64 * height as u64 > 8_388_608
            || !width.is_multiple_of(2)
            || !height.is_multiple_of(2)
        {
            return Err("Video encoder requires even dimensions within 8 megapixels; use JPEG for other dimensions".into());
        }
        let (info, preset) = resolve(codec, encoder, preset)?;
        let fps = fps.clamp(1, 60);
        let mut cmd = Command::new("ffmpeg");
        if info.device == "vaapi" {
            let device = vaapi_device()?;
            cmd.arg("-vaapi_device").arg(device);
        }
        cmd.args([
            "-hide_banner",
            "-loglevel",
            "warning",
            "-nostdin",
            "-filter_threads",
            "2",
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
            "-c:v",
            info.encoder,
            "-threads",
            "2",
            "-g",
            &fps.to_string(),
        ]);
        configure_encoder(&mut cmd, codec, &info, preset, quality);
        cmd.args([
            "-f",
            match codec {
                // AVI supplies exact packet lengths even on a nonseekable
                // pipe. Raw Annex-B needs the next picture's AUD to finish
                // the current one, retaining an old picture across each ACK.
                Codec::H264 | Codec::H265 => "avi",
                Codec::Av1 => "ivf",
            },
        ]);
        cmd.args(["-flush_packets", "1", "pipe:1"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        prepare_command(&mut cmd);
        let mut child = cmd
            .spawn()
            .map_err(|e| format!("Start {} encoder: {e}", codec.name()))?;
        let input = child.stdin.take().ok_or("Missing encoder stdin")?;
        let stdout = child.stdout.take().ok_or("Missing encoder stdout")?;
        let stderr = child.stderr.take().ok_or("Missing encoder stderr")?;
        let prepared = prepare_read(&stdout).and_then(|_| prepare_read(&stderr));
        #[cfg(unix)]
        let prepared = prepared.and_then(|_| prepare_read(&input));
        if let Err(error) = prepared {
            stop_process(&mut child);
            return Err(error);
        }
        #[cfg(windows)]
        let (input, writer) = {
            let (sender, receiver) = mpsc::sync_channel::<WriteFrame>(1);
            let writer = match thread::Builder::new()
                .name("video-encoder-input".into())
                .spawn(move || {
                    let mut input = input;
                    while let Ok(frame) = receiver.recv() {
                        let result = input.write_all(&frame.pixels);
                        let failed = result.is_err();
                        let _ = frame.complete.send(result);
                        if failed {
                            break;
                        }
                    }
                }) {
                Ok(writer) => writer,
                Err(error) => {
                    stop_process(&mut child);
                    return Err(format!("Start encoder writer: {error}"));
                }
            };
            (Some(sender), Some(writer))
        };
        let shared = Arc::new(Mutex::new(Shared {
            frames: VecDeque::new(),
            timestamps: VecDeque::new(),
            queued_bytes: 0,
            error: None,
            diagnostics: Vec::new(),
        }));
        let stop = Arc::new(AtomicBool::new(false));
        let reader_shared = shared.clone();
        let reader_stop = stop.clone();
        let reader = match thread::Builder::new()
            .name("video-encoder".into())
            .spawn(move || read_output(codec, stdout, stderr, reader_shared, reader_stop))
        {
            Ok(reader) => reader,
            Err(error) => {
                stop_process(&mut child);
                #[cfg(windows)]
                {
                    drop(input);
                    if let Some(writer) = writer {
                        unsafe {
                            CancelSynchronousIo(writer.as_raw_handle());
                        }
                        let _ = writer.join();
                    }
                }
                return Err(format!("Start encoder reader: {error}"));
            }
        };
        Ok(Self {
            child,
            input,
            width,
            height,
            shared,
            stop,
            reader: Some(reader),
            #[cfg(windows)]
            writer,
        })
    }
    pub fn submit(&mut self, pixels: &[u8], timestamp_us: u64) -> Result<(), String> {
        if pixels.len() != self.width as usize * self.height as usize * 4 {
            return Err("Invalid video input frame length".into());
        }
        {
            let mut shared = self.shared.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(error) = &shared.error {
                return Err(error.clone());
            }
            if shared.timestamps.len() >= MAX_QUEUE {
                return Err("Video encoder input backlog exceeds eight frames".into());
            }
            shared.timestamps.push_back(timestamp_us);
        }
        #[cfg(windows)]
        {
            let (complete, receiver) = mpsc::channel();
            let request = WriteFrame {
                pixels: pixels.to_vec(),
                complete,
            };
            if let Err(error) = self
                .input
                .as_ref()
                .ok_or("Video encoder input is closed")?
                .try_send(request)
            {
                self.rollback_timestamp(timestamp_us);
                return Err(format!("Video encoder input queue is unavailable: {error}"));
            }
            return match receiver.recv_timeout(IO_TIMEOUT) {
                Ok(Ok(())) => Ok(()),
                Ok(Err(error)) => {
                    self.rollback_timestamp(timestamp_us);
                    Err(self.failure(&format!("Write video encoder: {error}")))
                }
                Err(_) => {
                    self.rollback_timestamp(timestamp_us);
                    stop_process(&mut self.child);
                    if let Some(writer) = &self.writer {
                        unsafe {
                            CancelSynchronousIo(writer.as_raw_handle());
                        }
                    }
                    Err(self.failure("Video encoder input timed out"))
                }
            };
        }
        #[cfg(unix)]
        {
            let until = Instant::now() + IO_TIMEOUT;
            let mut at = 0;
            while at < pixels.len() {
                match self.input.write(&pixels[at..]) {
                    Ok(0) => {
                        self.rollback_timestamp(timestamp_us);
                        return Err("Video encoder closed its input".into());
                    }
                    Ok(n) => at += n,
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        if Instant::now() >= until {
                            self.rollback_timestamp(timestamp_us);
                            return Err("Video encoder input timed out".into());
                        }
                        let error = {
                            self.shared
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .error
                                .clone()
                        };
                        if let Some(error) = error {
                            self.rollback_timestamp(timestamp_us);
                            return Err(error);
                        }
                        if self.child.try_wait().map_err(|e| e.to_string())?.is_some() {
                            self.rollback_timestamp(timestamp_us);
                            return Err(self.failure("Video encoder exited"));
                        }
                        thread::sleep(Duration::from_millis(1));
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(e) => {
                        self.rollback_timestamp(timestamp_us);
                        return Err(self.failure(&format!("Write video encoder: {e}")));
                    }
                }
            }
            Ok(())
        }
    }
    /// Wait for the submitted picture, never feeding a later capture merely
    /// to obtain output. A stalled/buffering encoder falls back after 3 s.
    pub fn poll(&mut self) -> Result<Option<EncodedFrame>, String> {
        let deadline = Instant::now() + IO_TIMEOUT;
        loop {
            let mut shared = self.shared.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(frame) = shared.frames.pop_front() {
                shared.queued_bytes -= frame.data.len();
                return Ok(Some(frame));
            }
            if let Some(error) = &shared.error {
                return Err(error.clone());
            }
            let pending = !shared.timestamps.is_empty();
            drop(shared);
            if self.child.try_wait().map_err(|e| e.to_string())?.is_some() {
                return Err(self.failure("Video encoder exited"));
            }
            if !pending {
                return Ok(None);
            }
            if Instant::now() >= deadline {
                return Err(self.failure("Video encoder output timed out"));
            }
            thread::sleep(Duration::from_millis(1));
        }
    }
    pub fn has_pending_input(&self) -> bool {
        let shared = self.shared.lock().unwrap_or_else(|e| e.into_inner());
        !shared.timestamps.is_empty() || !shared.frames.is_empty()
    }
    fn failure(&self, prefix: &str) -> String {
        let shared = self.shared.lock().unwrap_or_else(|e| e.into_inner());
        let detail = String::from_utf8_lossy(&shared.diagnostics);
        if detail.trim().is_empty() {
            prefix.into()
        } else {
            format!("{prefix}: {}", detail.trim())
        }
    }
}
impl Drop for Encoder {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        stop_process(&mut self.child);
        #[cfg(windows)]
        {
            drop(self.input.take());
            if let Some(writer) = self.writer.take() {
                unsafe {
                    CancelSynchronousIo(writer.as_raw_handle());
                }
                let _ = writer.join();
            }
        }
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
    }
}

fn read_output(
    codec: Codec,
    mut output: ChildStdout,
    mut errors: ChildStderr,
    shared: Arc<Mutex<Shared>>,
    stop: Arc<AtomicBool>,
) {
    let mut parser = Parser::new(codec);
    let mut buf = [0u8; 16 * 1024];
    let mut ended = false;
    while !stop.load(Ordering::Acquire) {
        let mut progressed = false;
        loop {
            match read_pipe(&mut errors, &mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    let mut data = shared.lock().unwrap_or_else(|e| e.into_inner());
                    let room = (16 * 1024usize).saturating_sub(data.diagnostics.len());
                    data.diagnostics.extend_from_slice(&buf[..n.min(room)]);
                    progressed = true;
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
        loop {
            match read_pipe(&mut output, &mut buf) {
                Ok(0) => {
                    ended = true;
                    break;
                }
                Ok(n) => {
                    progressed = true;
                    if let Err(error) = parser.push(&buf[..n]).and_then(|_| {
                        while let Some((bytes, keyframe, codec_string)) = parser.next(false)? {
                            let mut data = shared.lock().unwrap_or_else(|e| e.into_inner());
                            enqueue(&mut data, bytes, keyframe, codec_string)?;
                        }
                        Ok(())
                    }) {
                        shared.lock().unwrap_or_else(|e| e.into_inner()).error = Some(error);
                        return;
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => {
                    shared.lock().unwrap_or_else(|e| e.into_inner()).error =
                        Some(format!("Read video encoder: {e}"));
                    return;
                }
            }
        }
        if ended {
            let mut data = shared.lock().unwrap_or_else(|e| e.into_inner());
            match parser.next(true) {
                Ok(Some((bytes, keyframe, codec_string))) => {
                    if let Err(error) = enqueue(&mut data, bytes, keyframe, codec_string) {
                        data.error = Some(error);
                    }
                }
                Ok(None) => {}
                Err(error) => data.error = Some(error),
            }
            return;
        }
        if !progressed {
            thread::sleep(Duration::from_millis(1));
        }
    }
}
fn enqueue(
    shared: &mut Shared,
    bytes: Vec<u8>,
    keyframe: bool,
    codec_string: String,
) -> Result<(), String> {
    if shared.frames.len() >= MAX_QUEUE
        || shared.queued_bytes.saturating_add(bytes.len()) > MAX_QUEUED_BYTES
    {
        return Err("Video encoder output backlog exceeds limit".into());
    }
    let timestamp_us = shared
        .timestamps
        .pop_front()
        .ok_or("Video encoder produced an unexpected frame")?;
    shared.queued_bytes += bytes.len();
    shared.frames.push_back(EncodedFrame {
        data: bytes,
        keyframe,
        timestamp_us,
        codec_string,
    });
    Ok(())
}

struct Parser {
    codec: Codec,
    bytes: Vec<u8>,
    ivf_header: bool,
    avi_header: bool,
    avi_movi: bool,
    reduced_still: bool,
    codec_string: String,
}
impl Parser {
    fn new(codec: Codec) -> Self {
        Self {
            codec,
            bytes: Vec::new(),
            ivf_header: false,
            avi_header: false,
            avi_movi: false,
            reduced_still: false,
            codec_string: codec.codec_string().into(),
        }
    }
    fn push(&mut self, bytes: &[u8]) -> Result<(), String> {
        if self.bytes.len().saturating_add(bytes.len()) > MAX_PACKET + 64 * 1024 {
            return Err("Encoded video frame exceeds 24 MiB".into());
        }
        self.bytes.extend_from_slice(bytes);
        Ok(())
    }
    fn next(&mut self, eof: bool) -> Result<Option<(Vec<u8>, bool, String)>, String> {
        let frame = if self.codec == Codec::Av1 {
            self.next_ivf()?
        } else {
            self.next_avi()?
        };
        if frame.is_none() && eof && !self.bytes.is_empty() {
            return Err("Truncated encoded video container".into());
        }
        Ok(frame)
    }
    fn next_avi(&mut self) -> Result<Option<(Vec<u8>, bool, String)>, String> {
        loop {
            if !self.avi_header || self.bytes.starts_with(b"RIFF") {
                if self.bytes.len() < 12 {
                    return Ok(None);
                }
                if &self.bytes[..4] != b"RIFF" || !matches!(&self.bytes[8..12], b"AVI " | b"AVIX") {
                    return Err("Invalid AVI stream header".into());
                }
                // Streaming RIFF/movi lengths may be 0xffffffff. Finite RIFF
                // segments can also roll over to OpenDML RIFF/AVIX segments.
                self.bytes.drain(..12);
                self.avi_header = true;
                self.avi_movi = false;
            }
            if self.bytes.len() < 8 {
                return Ok(None);
            }
            let size = u32::from_le_bytes(self.bytes[4..8].try_into().unwrap()) as usize;
            if &self.bytes[..4] == b"LIST" {
                if self.bytes.len() < 12 {
                    return Ok(None);
                }
                if size < 4 {
                    return Err("Invalid AVI list length".into());
                }
                if &self.bytes[8..12] == b"movi" || self.avi_movi && &self.bytes[8..12] == b"rec " {
                    self.bytes.drain(..12);
                    self.avi_movi = true;
                    continue;
                }
            }
            let video = self.avi_movi && matches!(&self.bytes[..4], b"00dc" | b"00db");
            // Metadata is small for a single video stream. Reject malicious
            // lengths before buffering, and never search media for chunk IDs.
            if size > if video { MAX_PACKET } else { 64 * 1024 } {
                return Err("AVI chunk exceeds video or metadata limit".into());
            }
            let end = 8 + size;
            let padded_end = end + (size & 1);
            if self.bytes.len() < padded_end {
                return Ok(None);
            }
            if video && size > 0 {
                let frame = self.bytes[8..end].to_vec();
                self.bytes.drain(..padded_end);
                return self.annexb_frame(frame).map(Some);
            }
            self.bytes.drain(..padded_end);
        }
    }
    fn annexb_frame(&mut self, frame: Vec<u8>) -> Result<(Vec<u8>, bool, String), String> {
        let mut key = false;
        let mut picture = false;
        for (at, len) in start_codes(&frame) {
            let Some(header) = frame.get(at + len) else {
                continue;
            };
            if self.codec == Codec::H264 {
                picture |= (1..=5).contains(&(header & 31));
                key |= header & 31 == 5;
                if header & 31 == 7 && frame.len() >= at + len + 4 {
                    self.codec_string = format!(
                        "avc1.{:02X}{:02X}{:02X}",
                        frame[at + len + 1],
                        frame[at + len + 2],
                        frame[at + len + 3]
                    );
                }
            } else {
                picture |= ((header >> 1) & 63) <= 31;
                key |= (16..=21).contains(&((header >> 1) & 63));
            }
        }
        if !picture {
            return Err("AVI packet contains no Annex-B picture".into());
        }
        Ok((frame, key, self.codec_string.clone()))
    }
    fn next_ivf(&mut self) -> Result<Option<(Vec<u8>, bool, String)>, String> {
        if !self.ivf_header {
            if self.bytes.len() < 32 {
                return Ok(None);
            }
            if &self.bytes[..4] != b"DKIF" || &self.bytes[8..12] != b"AV01" {
                return Err("Invalid AV1 IVF header".into());
            }
            let header_len = u16::from_le_bytes([self.bytes[6], self.bytes[7]]) as usize;
            if !(32..=1024).contains(&header_len) {
                return Err("Invalid IVF header length".into());
            }
            if self.bytes.len() < header_len {
                return Ok(None);
            }
            self.bytes.drain(..header_len);
            self.ivf_header = true;
        }
        if self.bytes.len() < 12 {
            return Ok(None);
        }
        let size = u32::from_le_bytes(self.bytes[..4].try_into().unwrap()) as usize;
        if size == 0 || size > MAX_PACKET {
            return Err("Invalid AV1 IVF frame size".into());
        }
        if self.bytes.len() < size + 12 {
            return Ok(None);
        }
        let frame: Vec<_> = self.bytes.drain(..size + 12).skip(12).collect();
        let key = av1_keyframe(&frame, &mut self.reduced_still)?;
        Ok(Some((frame, key, self.codec_string.clone())))
    }
}
fn start_codes(bytes: &[u8]) -> Vec<(usize, usize)> {
    let mut result = Vec::new();
    let mut at = 0;
    while at + 3 <= bytes.len() {
        if bytes[at..at + 3] == [0, 0, 1] {
            result.push((at, 3));
            at += 3;
        } else if at + 4 <= bytes.len() && bytes[at..at + 4] == [0, 0, 0, 1] {
            result.push((at, 4));
            at += 4;
        } else {
            at += 1;
        }
    }
    result
}
fn av1_keyframe(bytes: &[u8], reduced_still: &mut bool) -> Result<bool, String> {
    let mut at = 0;
    while at < bytes.len() {
        let header = bytes[at];
        at += 1;
        if header & 0x81 != 0 {
            return Err("Invalid AV1 OBU header".into());
        }
        let kind = (header >> 3) & 15;
        if header & 4 != 0 {
            at = at.checked_add(1).ok_or("AV1 OBU offset overflow")?;
        }
        if header & 2 == 0 {
            return Err("AV1 OBU is missing size field".into());
        }
        let mut size = 0usize;
        let mut done = false;
        for shift in (0..56).step_by(7) {
            let byte = *bytes.get(at).ok_or("Truncated AV1 OBU size")?;
            at += 1;
            size = size
                .checked_add(
                    ((byte & 127) as usize)
                        .checked_shl(shift)
                        .ok_or("AV1 OBU size overflow")?,
                )
                .ok_or("AV1 OBU size overflow")?;
            if byte & 128 == 0 {
                done = true;
                break;
            }
        }
        if !done {
            return Err("Invalid AV1 OBU size".into());
        }
        let end = at
            .checked_add(size)
            .filter(|end| *end <= bytes.len())
            .ok_or("Truncated AV1 OBU payload")?;
        if kind == 1 {
            let first = *bytes.get(at).ok_or("Missing AV1 sequence header")?;
            *reduced_still = first & 8 != 0;
        }
        if kind == 3 || kind == 6 {
            let first = *bytes.get(at).ok_or("Missing AV1 frame header")?;
            return Ok(*reduced_still || first & 0x80 == 0 && (first >> 5) & 3 == 0);
        }
        at = end;
    }
    Err("AV1 packet contains no frame header".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encoder_and_preset_selection_is_allowlisted_and_cpu_first() {
        let infos = implementations();
        for codec in [Codec::H264, Codec::H265, Codec::Av1] {
            let (info, preset) = resolve_from(&infos, codec, "auto", "auto").unwrap();
            assert_eq!(info.device, "cpu");
            assert!(!info.hardware);
            assert_eq!(preset, info.default_preset);
            for info in infos.iter().filter(|info| info.codec == codec.name()) {
                for preset in info.presets {
                    let (chosen, actual) =
                        resolve_from(&infos, codec, info.encoder, preset).unwrap();
                    assert_eq!(chosen.encoder, info.encoder);
                    assert_eq!(actual, *preset);
                }
            }
            for value in ["-i", "; touch /tmp/encode", "libx264 -f tee", "", "p8"] {
                assert!(resolve_from(&infos, codec, value, "auto").is_err());
                assert!(resolve_from(&infos, codec, "auto", value).is_err());
            }
        }
        assert!(resolve_from(&infos, Codec::Av1, "libx264", "auto").is_err());
        assert!(resolve_from(&infos, Codec::H264, "h264_qsv", "p1").is_err());
        let gpu_only: Vec<_> = infos.into_iter().filter(|info| info.hardware).collect();
        let (info, _) = resolve_from(&gpu_only, Codec::H264, "auto", "auto").unwrap();
        assert_eq!(info.encoder, "h264_nvenc");
    }

    #[test]
    fn hardware_commands_keep_quality_no_reorder_and_access_unit_framing() {
        for info in implementations().into_iter().filter(|info| info.hardware) {
            let codec = Codec::parse(info.codec).unwrap();
            for preset in info.presets {
                let mut command = Command::new("ffmpeg");
                configure_encoder(&mut command, codec, &info, preset, 70);
                let args: Vec<_> = command
                    .get_args()
                    .map(|arg| arg.to_str().unwrap())
                    .collect();
                assert!(args.windows(2).any(|pair| pair == ["-bf", "0"]));
                assert!(
                    !args.contains(&"-crf"),
                    "GPU quality uses device's quantizer"
                );
                if codec != Codec::Av1 {
                    assert!(
                        args.windows(2)
                            .any(|pair| pair[0] == "-bsf:v" && pair[1].ends_with("aud=insert"))
                    );
                }
                if info.device == "vaapi" {
                    assert!(args.contains(&"format=nv12,hwupload"));
                    assert!(args.contains(&"-global_quality"));
                }
            }
        }
    }

    #[test]
    fn highest_hardware_quality_does_not_select_ffmpeg_default_quality() {
        for info in implementations()
            .into_iter()
            .filter(|info| matches!(info.device, "intel" | "vaapi"))
        {
            let codec = Codec::parse(info.codec).unwrap();
            for quality in 98..=100 {
                let mut command = Command::new("ffmpeg");
                configure_encoder(&mut command, codec, &info, info.default_preset, quality);
                let args: Vec<_> = command
                    .get_args()
                    .map(|arg| arg.to_str().unwrap())
                    .collect();
                assert!(
                    args.windows(2).any(|pair| pair == ["-global_quality", "1"]),
                    "{} quality {} must avoid the unspecified quality sentinel",
                    info.encoder,
                    quality
                );
            }
        }
    }

    fn avi_chunk(kind: &[u8; 4], bytes: &[u8]) -> Vec<u8> {
        let mut chunk = kind.to_vec();
        chunk.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
        chunk.extend_from_slice(bytes);
        if bytes.len() & 1 != 0 {
            chunk.push(0);
        }
        chunk
    }

    fn avi_stream(frame: &[u8]) -> Vec<u8> {
        let mut bytes = b"RIFF\xff\xff\xff\xffAVI ".to_vec();
        bytes.extend(avi_chunk(b"LIST", b"hdrl00dc"));
        bytes.extend_from_slice(b"LIST\xff\xff\xff\xffmovi");
        bytes.extend(avi_chunk(b"00dc", frame));
        bytes
    }

    #[test]
    fn avi_annexb_delivers_a_single_frame_across_pipe_chunks() {
        let first = [
            0, 0, 0, 1, 0x09, 0xf0, 0, 0, 1, 0x67, 0x42, 0xc0, 0x1e, 0, 0, 1, 0x65, 0xab, 0xcd,
        ];
        let second = [0, 0, 0, 1, 0x09, 0xf0, 0, 0, 1, 0x41, 0x12];
        let mut parser = Parser::new(Codec::H264);
        let stream = avi_stream(&first);
        for byte in &stream[..stream.len() - 1] {
            parser.push(&[*byte]).unwrap();
            assert!(parser.next(false).unwrap().is_none());
        }
        parser.push(&stream[stream.len() - 1..]).unwrap();
        let (bytes, key, codec) = parser.next(false).unwrap().unwrap();
        assert_eq!(bytes, first);
        assert!(key);
        assert_eq!(codec, "avc1.42C01E");
        assert!(parser.next(false).unwrap().is_none());
        parser.push(&avi_chunk(b"JUNK", b"00dcLISTRIFF")).unwrap();
        parser.push(&avi_chunk(b"00dc", &second)).unwrap();
        let (bytes, key, _) = parser.next(false).unwrap().unwrap();
        assert_eq!(bytes, second);
        assert!(!key);
        assert!(parser.next(true).unwrap().is_none());
    }

    #[test]
    fn hevc_irap_is_a_keyframe_and_pictures_remain_ordered() {
        let first = [0, 0, 0, 1, 70, 1, 0x50, 0, 0, 1, 38, 1, 0x80];
        let second = [0, 0, 1, 70, 1, 0x50, 0, 0, 1, 2, 1, 0x80];
        let mut parser = Parser::new(Codec::H265);
        parser.push(&avi_stream(&first)).unwrap();
        let (bytes, key, _) = parser.next(false).unwrap().unwrap();
        assert_eq!(bytes, first);
        assert!(key);
        // Long running AVI streams may start a new OpenDML RIFF/AVIX
        // segment. Ignore indexes without mistaking their bytes for video.
        parser.push(&avi_chunk(b"idx1", b"00dc")).unwrap();
        let mut next_segment = avi_stream(&second);
        next_segment[8..12].copy_from_slice(b"AVIX");
        for byte in next_segment {
            parser.push(&[byte]).unwrap();
            if let Some((bytes, key, _)) = parser.next(false).unwrap() {
                assert_eq!(bytes, second);
                assert!(!key);
                return;
            }
        }
        panic!("A complete AVIX packet is delivered without another picture");
    }

    #[test]
    fn avi_rejects_oversize_metadata_video_and_truncated_packets() {
        let frame = [0, 0, 1, 0x65, 0x80];
        for (kind, length) in [(b"JUNK", 65537u32), (b"00dc", MAX_PACKET as u32 + 1)] {
            let mut parser = Parser::new(Codec::H264);
            let mut stream = avi_stream(&frame);
            stream.truncate(stream.len() - avi_chunk(b"00dc", &frame).len());
            stream.extend_from_slice(kind);
            stream.extend_from_slice(&length.to_le_bytes());
            parser.push(&stream).unwrap();
            assert!(parser.next(false).is_err());
        }
        let mut parser = Parser::new(Codec::H264);
        let mut stream = avi_stream(&frame);
        stream.pop();
        parser.push(&stream).unwrap();
        assert!(parser.next(false).unwrap().is_none());
        assert!(parser.next(true).is_err());
        let mut parser = Parser::new(Codec::H264);
        parser.push(&avi_stream(b"00dcRIFFLIST")).unwrap();
        assert!(parser.next(false).is_err());
    }

    fn ivf_frame(frame: &[u8]) -> Vec<u8> {
        let mut bytes = vec![0; 32];
        bytes[..4].copy_from_slice(b"DKIF");
        bytes[6..8].copy_from_slice(&32u16.to_le_bytes());
        bytes[8..12].copy_from_slice(b"AV01");
        bytes.extend_from_slice(&(frame.len() as u32).to_le_bytes());
        bytes.extend_from_slice(&0u64.to_le_bytes());
        bytes.extend_from_slice(frame);
        bytes
    }

    #[test]
    fn av1_ivf_delimits_frames_without_waiting_for_the_next_capture() {
        // Sequence header: main profile, not a reduced still picture; a key
        // frame header follows with show_existing_frame=0 and frame_type=0.
        let frame = [0x0a, 1, 0, 0x32, 1, 0x10];
        let stream = ivf_frame(&frame);
        let mut parser = Parser::new(Codec::Av1);
        for byte in &stream[..stream.len() - 1] {
            parser.push(&[*byte]).unwrap();
            assert!(parser.next(false).unwrap().is_none());
        }
        parser.push(&stream[stream.len() - 1..]).unwrap();
        let (bytes, key, _) = parser.next(false).unwrap().unwrap();
        assert_eq!(bytes, frame);
        assert!(key);
        let delta = [0x32, 1, 0x30];
        let stream = ivf_frame(&delta);
        parser.push(&stream[32..]).unwrap();
        let (_, key, _) = parser.next(false).unwrap().unwrap();
        assert!(!key);
    }

    #[test]
    fn malformed_or_oversized_video_is_rejected_before_allocation() {
        let mut parser = Parser::new(Codec::Av1);
        let mut bytes = ivf_frame(&[0x32, 1, 0]);
        bytes[32..36].copy_from_slice(&((MAX_PACKET + 1) as u32).to_le_bytes());
        parser.push(&bytes).unwrap();
        assert!(parser.next(false).is_err());
        assert!(av1_keyframe(&[0x32, 0xff], &mut false).is_err());
        assert!(av1_keyframe(&[0x80], &mut false).is_err());
        let shared = &mut Shared {
            frames: VecDeque::new(),
            timestamps: VecDeque::new(),
            queued_bytes: 0,
            error: None,
            diagnostics: Vec::new(),
        };
        assert!(enqueue(shared, vec![1], true, String::new()).is_err());
        shared.timestamps.extend(0..MAX_QUEUE as u64 + 1);
        for _ in 0..MAX_QUEUE {
            enqueue(shared, vec![1], true, String::new()).unwrap();
        }
        assert!(enqueue(shared, vec![1], false, String::new()).is_err());
    }

    #[test]
    fn ffmpeg_optional_encoders_produce_key_and_delta_frames_and_exit_on_drop() {
        for codec in [Codec::H264, Codec::H265, Codec::Av1] {
            let Some(info) = available()
                .into_iter()
                .find(|info| info.codec == codec.name() && !info.hardware)
            else {
                continue;
            };
            for (preset, quality) in info
                .presets
                .iter()
                .map(|preset| (*preset, 70))
                .chain([(info.default_preset, 100)])
            {
                let mut encoder =
                    Encoder::new(codec, 64, 64, 10, quality, info.encoder, preset).unwrap();
                let pid = encoder.child.id();
                let mut pixels = vec![0u8; 64 * 64 * 4];
                for pixel in pixels.as_chunks_mut::<4>().0 {
                    pixel.copy_from_slice(&[50, 100, 150, 255]);
                }
                let mut frames = Vec::new();
                for at in 0..3 {
                    assert!(!encoder.has_pending_input());
                    assert!(encoder.poll().unwrap().is_none());
                    encoder.submit(&pixels, at * 100_000).unwrap();
                    assert!(encoder.has_pending_input());
                    let frame = encoder.poll().unwrap().unwrap_or_else(|| {
                        panic!(
                            "{} emits one picture without submitting another",
                            codec.name()
                        )
                    });
                    frames.push(frame);
                    assert!(!encoder.has_pending_input());
                }
                assert_eq!(
                    frames.len(),
                    3,
                    "{} emitted three complete frames",
                    codec.name()
                );
                assert!(
                    frames[0].keyframe,
                    "{} starts with a keyframe",
                    codec.name()
                );
                assert!(
                    frames.iter().skip(1).any(|frame| !frame.keyframe),
                    "{} preserves inter-frame compression",
                    codec.name()
                );
                for (at, frame) in frames.iter().enumerate() {
                    assert_eq!(frame.timestamp_us, at as u64 * 100_000);
                    assert!(!frame.data.is_empty());
                }
                let dropped = Instant::now();
                drop(encoder);
                assert!(
                    dropped.elapsed() < IO_TIMEOUT,
                    "{} exits promptly",
                    codec.name()
                );
                #[cfg(unix)]
                assert_eq!(
                    unsafe { libc::kill(pid as i32, 0) },
                    -1,
                    "owned encoder was reaped"
                );
                #[cfg(windows)]
                let _ = pid;
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn accepted_input_without_encoder_output_times_out() {
        let mut command = Command::new("sleep");
        command
            .arg("10")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        prepare_command(&mut command);
        let mut child = command.spawn().unwrap();
        let input = child.stdin.take().unwrap();
        prepare_read(&input).unwrap();
        let mut encoder = Encoder {
            child,
            input,
            width: 2,
            height: 2,
            shared: Arc::new(Mutex::new(Shared {
                frames: VecDeque::new(),
                timestamps: VecDeque::new(),
                queued_bytes: 0,
                error: None,
                diagnostics: Vec::new(),
            })),
            stop: Arc::new(AtomicBool::new(false)),
            reader: None,
        };
        encoder.submit(&[0; 16], 123).unwrap();
        assert!(encoder.has_pending_input());
        let started = Instant::now();
        assert_eq!(
            encoder.poll().err().unwrap(),
            "Video encoder output timed out"
        );
        assert!(started.elapsed() >= IO_TIMEOUT);
        assert!(started.elapsed() < IO_TIMEOUT + Duration::from_secs(1));
    }

    #[cfg(unix)]
    #[test]
    fn stalled_input_reports_reader_failure_without_relocking_shared_state() {
        let mut command = Command::new("sleep");
        command
            .arg("10")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        prepare_command(&mut command);
        let mut child = command.spawn().unwrap();
        let input = child.stdin.take().unwrap();
        prepare_read(&input).unwrap();
        let shared = Arc::new(Mutex::new(Shared {
            frames: VecDeque::new(),
            timestamps: VecDeque::new(),
            queued_bytes: 0,
            error: None,
            diagnostics: Vec::new(),
        }));
        let mut encoder = Encoder {
            child,
            input,
            width: 512,
            height: 512,
            shared: shared.clone(),
            stop: Arc::new(AtomicBool::new(false)),
            reader: None,
        };
        let signal = thread::spawn(move || {
            thread::sleep(Duration::from_millis(20));
            shared.lock().unwrap().error = Some("fixture encoder failure".into());
        });
        let started = Instant::now();
        assert_eq!(
            encoder.submit(&vec![0; 512 * 512 * 4], 123).unwrap_err(),
            "fixture encoder failure"
        );
        assert!(started.elapsed() < IO_TIMEOUT);
        assert!(encoder.shared.lock().unwrap().timestamps.is_empty());
        signal.join().unwrap();
    }
}
