//! Optional, persistent video encoders. JPEG remains the baseline when FFmpeg
//! or a matching browser decoder is unavailable. Output contains one complete
//! access unit per packet, never an arbitrary stdout read.
use serde::Serialize;
use std::{
    collections::VecDeque,
    io::{Read, Write},
    os::{fd::AsRawFd, unix::process::CommandExt},
    process::{Child, ChildStdin, Command, Stdio},
    sync::{Arc, Mutex, OnceLock, atomic::{AtomicBool, Ordering}},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

const MAX_PACKET: usize = 24 * 1024 * 1024;
const MAX_QUEUED_BYTES: usize = 32 * 1024 * 1024;
const MAX_QUEUE: usize = 8;
const IO_TIMEOUT: Duration = Duration::from_secs(3);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Codec { H264, H265, Av1 }
impl Codec {
    pub fn parse(value: &str) -> Option<Self> {
        match value { "h264" => Some(Self::H264), "h265" | "hevc" => Some(Self::H265), "av1" => Some(Self::Av1), _ => None }
    }
    pub fn name(self) -> &'static str {
        match self { Self::H264 => "h264", Self::H265 => "h265", Self::Av1 => "av1" }
    }
    fn encoder(self) -> &'static str {
        match self { Self::H264 => "libx264", Self::H265 => "libx265", Self::Av1 => "libaom-av1" }
    }
    pub fn codec_string(self) -> &'static str {
        match self { Self::H264 => "avc1.42E034", Self::H265 => "hev1.1.6.L153.B0", Self::Av1 => "av01.0.08M.08" }
    }
}

#[derive(Clone, Serialize)]
pub struct CodecInfo {
    pub codec: &'static str,
    pub encoder: &'static str,
    pub codec_string: &'static str,
    pub hardware: bool,
}

pub fn available() -> Vec<CodecInfo> {
    static AVAILABLE: OnceLock<Vec<CodecInfo>> = OnceLock::new();
    AVAILABLE.get_or_init(|| {
        let names = probe_encoders().unwrap_or_default();
        [Codec::H264, Codec::H265, Codec::Av1].into_iter().filter(|codec| names.iter().any(|name| name == codec.encoder())).map(|codec| CodecInfo {
            codec: codec.name(), encoder: codec.encoder(), codec_string: codec.codec_string(), hardware: false,
        }).collect()
    }).clone()
}

fn nonblocking(fd: i32) -> Result<(), String> {
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    if flags < 0 || unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0 {
        return Err(format!("Prepare encoder pipe: {}", std::io::Error::last_os_error()));
    }
    Ok(())
}

fn probe_encoders() -> Result<Vec<String>, String> {
    let mut child = Command::new("ffmpeg").args(["-hide_banner", "-encoders"]).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().map_err(|e| format!("Probe ffmpeg: {e}"))?;
    let result = (|| {
        let mut pipe = child.stdout.take().ok_or("Missing encoder probe stdout")?;
        nonblocking(pipe.as_raw_fd())?;
        let until = Instant::now() + IO_TIMEOUT;
        let mut bytes = Vec::new();
        let mut buf = [0; 8192];
        loop {
            loop {
                match pipe.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => { if bytes.len() + n > 256 * 1024 { return Err("Encoder probe output exceeds limit".into()); } bytes.extend_from_slice(&buf[..n]); },
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(e) => return Err(format!("Read encoder probe: {e}")),
                }
            }
            if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
                if !status.success() { return Err("ffmpeg encoder probe failed".into()); }
                return Ok(String::from_utf8_lossy(&bytes).lines().filter_map(|line| line.split_whitespace().nth(1)).map(str::to_owned).collect());
            }
            if Instant::now() >= until { return Err("ffmpeg encoder probe timed out".into()); }
            thread::sleep(Duration::from_millis(5));
        }
    })();
    if result.is_err() { let _ = child.kill(); let _ = child.wait(); }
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
pub struct Encoder {
    child: Child,
    input: ChildStdin,
    width: u32,
    height: u32,
    shared: Arc<Mutex<Shared>>,
    stop: Arc<AtomicBool>,
    reader: Option<JoinHandle<()>>,
}
impl Encoder {
    pub fn new(codec: Codec, width: u32, height: u32, fps: u32, quality: u8) -> Result<Self, String> {
        if width == 0 || height == 0 || width as u64 * height as u64 > 8_388_608 || !width.is_multiple_of(2) || !height.is_multiple_of(2) {
            return Err("Video encoder requires even dimensions within 8 megapixels; use JPEG for other dimensions".into());
        }
        if !available().iter().any(|info| info.codec == codec.name()) { return Err(format!("{} encoder is unavailable", codec.name())); }
        let fps = fps.clamp(1, 60);
        // Keep the user's quality setting. CRF is an encoder-specific mapping,
        // not an automatic bandwidth downgrade, and resolution stays exact.
        let crf = ((100 - quality.clamp(10, 100)) as u32 * 35 / 90).to_string();
        let mut cmd = Command::new("ffmpeg");
        cmd.args(["-hide_banner", "-loglevel", "warning", "-nostdin", "-f", "rawvideo", "-pixel_format", "bgra", "-video_size", &format!("{width}x{height}"), "-framerate", &fps.to_string(), "-i", "pipe:0", "-an", "-c:v", codec.encoder(), "-pix_fmt", "yuv420p", "-threads", "2", "-crf", &crf, "-g", &fps.to_string()]);
        match codec {
            Codec::H264 => { cmd.args(["-preset", "ultrafast", "-tune", "zerolatency", "-profile:v", "baseline", "-x264-params", "repeat-headers=1:aud=1:scenecut=0:bframes=0", "-f", "h264"]); },
            Codec::H265 => { cmd.args(["-preset", "ultrafast", "-tune", "zerolatency", "-x265-params", "repeat-headers=1:aud=1:bframes=0:rc-lookahead=0:scenecut=0:pools=1:frame-threads=1:log-level=error", "-f", "hevc"]); },
            Codec::Av1 => { cmd.args(["-usage", "realtime", "-cpu-used", "8", "-lag-in-frames", "0", "-row-mt", "1", "-f", "ivf"]); },
        }
        cmd.args(["-flush_packets", "1", "pipe:1"]).process_group(0).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut child = cmd.spawn().map_err(|e| format!("Start {} encoder: {e}", codec.name()))?;
        let input = child.stdin.take().ok_or("Missing encoder stdin")?;
        let stdout = child.stdout.take().ok_or("Missing encoder stdout")?;
        let stderr = child.stderr.take().ok_or("Missing encoder stderr")?;
        if let Err(e) = nonblocking(input.as_raw_fd()).and_then(|_| nonblocking(stdout.as_raw_fd())).and_then(|_| nonblocking(stderr.as_raw_fd())) {
            let _ = child.kill(); let _ = child.wait(); return Err(e);
        }
        let shared = Arc::new(Mutex::new(Shared { frames: VecDeque::new(), timestamps: VecDeque::new(), queued_bytes: 0, error: None, diagnostics: Vec::new() }));
        let stop = Arc::new(AtomicBool::new(false));
        let reader_shared = shared.clone();
        let reader_stop = stop.clone();
        let reader = match thread::Builder::new().name("video-encoder".into()).spawn(move || read_output(codec, stdout, stderr, reader_shared, reader_stop)) {
            Ok(reader) => reader,
            Err(error) => { let _ = child.kill(); let _ = child.wait(); return Err(format!("Start encoder reader: {error}")); },
        };
        Ok(Self { child, input, width, height, shared, stop, reader: Some(reader) })
    }
    pub fn submit(&mut self, pixels: &[u8], timestamp_us: u64) -> Result<(), String> {
        if pixels.len() != self.width as usize * self.height as usize * 4 { return Err("Invalid video input frame length".into()); }
        {
            let mut shared = self.shared.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(error) = &shared.error { return Err(error.clone()); }
            if shared.timestamps.len() >= MAX_QUEUE { return Err("Video encoder input backlog exceeds eight frames".into()); }
            shared.timestamps.push_back(timestamp_us);
        }
        let until = Instant::now() + IO_TIMEOUT;
        let mut at = 0;
        while at < pixels.len() {
            match self.input.write(&pixels[at..]) {
                Ok(0) => return Err("Video encoder closed its input".into()),
                Ok(n) => at += n,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    if Instant::now() >= until { return Err("Video encoder input timed out".into()); }
                    if let Some(error) = &self.shared.lock().unwrap_or_else(|e| e.into_inner()).error { return Err(error.clone()); }
                    if self.child.try_wait().map_err(|e| e.to_string())?.is_some() { return Err(self.failure("Video encoder exited")); }
                    thread::sleep(Duration::from_millis(1));
                },
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(self.failure(&format!("Write video encoder: {e}"))),
            }
        }
        Ok(())
    }
    pub fn poll(&mut self) -> Result<Option<EncodedFrame>, String> {
        let mut shared = self.shared.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(frame) = shared.frames.pop_front() { shared.queued_bytes -= frame.data.len(); return Ok(Some(frame)); }
        if let Some(error) = &shared.error { return Err(error.clone()); }
        drop(shared);
        if self.child.try_wait().map_err(|e| e.to_string())?.is_some() { return Err(self.failure("Video encoder exited")); }
        Ok(None)
    }
    fn failure(&self, prefix: &str) -> String {
        let shared = self.shared.lock().unwrap_or_else(|e| e.into_inner());
        let detail = String::from_utf8_lossy(&shared.diagnostics);
        if detail.trim().is_empty() { prefix.into() } else { format!("{prefix}: {}", detail.trim()) }
    }
}
impl Drop for Encoder {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        unsafe { libc::kill(-(self.child.id() as i32), libc::SIGKILL); }
        let _ = self.child.kill();
        let _ = self.child.wait();
        if let Some(reader) = self.reader.take() { let _ = reader.join(); }
    }
}

fn read_output(codec: Codec, mut output: impl Read, mut errors: impl Read, shared: Arc<Mutex<Shared>>, stop: Arc<AtomicBool>) {
    let mut parser = Parser::new(codec);
    let mut buf = [0u8; 16 * 1024];
    let mut ended = false;
    while !stop.load(Ordering::Acquire) {
        let mut progressed = false;
        loop {
            match errors.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => { let mut data = shared.lock().unwrap_or_else(|e| e.into_inner()); let room = (16 * 1024usize).saturating_sub(data.diagnostics.len()); data.diagnostics.extend_from_slice(&buf[..n.min(room)]); progressed = true; },
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
        loop {
            match output.read(&mut buf) {
                Ok(0) => { ended = true; break; },
                Ok(n) => {
                    progressed = true;
                    if let Err(error) = parser.push(&buf[..n]).and_then(|_| {
                        while let Some((bytes, keyframe, codec_string)) = parser.next(false)? {
                            let mut data = shared.lock().unwrap_or_else(|e| e.into_inner());
                            enqueue(&mut data, bytes, keyframe, codec_string)?;
                        }
                        Ok(())
                    }) { shared.lock().unwrap_or_else(|e| e.into_inner()).error = Some(error); return; }
                },
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => { shared.lock().unwrap_or_else(|e| e.into_inner()).error = Some(format!("Read video encoder: {e}")); return; },
            }
        }
        if ended {
            let mut data = shared.lock().unwrap_or_else(|e| e.into_inner());
            match parser.next(true) { Ok(Some((bytes,keyframe,codec_string))) => { if let Err(error) = enqueue(&mut data,bytes,keyframe,codec_string) { data.error = Some(error); } }, Ok(None) => {}, Err(error) => data.error = Some(error) }
            return;
        }
        if !progressed { thread::sleep(Duration::from_millis(1)); }
    }
}
fn enqueue(shared: &mut Shared, bytes: Vec<u8>, keyframe: bool, codec_string: String) -> Result<(), String> {
    if shared.frames.len() >= MAX_QUEUE || shared.queued_bytes.saturating_add(bytes.len()) > MAX_QUEUED_BYTES { return Err("Video encoder output backlog exceeds limit".into()); }
    let timestamp_us = shared.timestamps.pop_front().ok_or("Video encoder produced an unexpected frame")?;
    shared.queued_bytes += bytes.len();
    shared.frames.push_back(EncodedFrame { data: bytes, keyframe, timestamp_us, codec_string });
    Ok(())
}

struct Parser { codec: Codec, bytes: Vec<u8>, ivf_header: bool, reduced_still: bool, codec_string: String }
impl Parser {
    fn new(codec: Codec) -> Self { Self { codec, bytes: Vec::new(), ivf_header: false, reduced_still: false, codec_string: codec.codec_string().into() } }
    fn push(&mut self, bytes: &[u8]) -> Result<(), String> {
        if self.bytes.len().saturating_add(bytes.len()) > MAX_PACKET + 64 * 1024 { return Err("Encoded video frame exceeds 24 MiB".into()); }
        self.bytes.extend_from_slice(bytes); Ok(())
    }
    fn next(&mut self, eof: bool) -> Result<Option<(Vec<u8>, bool, String)>, String> {
        if self.codec == Codec::Av1 { return self.next_ivf(); }
        let mut aud = None;
        let mut second = None;
        let starts = start_codes(&self.bytes);
        for &(at, len) in &starts {
            let Some(header) = self.bytes.get(at + len) else { break; };
            let kind = if self.codec == Codec::H264 { header & 31 } else { (header >> 1) & 63 };
            if kind == if self.codec == Codec::H264 { 9 } else { 35 } {
                if aud.is_some() { second = Some(at); break; }
                aud = Some(at);
            }
        }
        let end = match second { Some(at) => at, None if eof && aud.is_some() => self.bytes.len(), _ => return Ok(None) };
        if end == 0 || end > MAX_PACKET { return Err("Invalid encoded access unit length".into()); }
        let frame: Vec<_> = self.bytes.drain(..end).collect();
        let mut key = false;
        for (at,len) in start_codes(&frame) {
            let Some(header) = frame.get(at+len) else { continue; };
            if self.codec == Codec::H264 {
                key |= header & 31 == 5;
                if header & 31 == 7 && frame.len() >= at + len + 4 { self.codec_string = format!("avc1.{:02X}{:02X}{:02X}",frame[at+len+1],frame[at+len+2],frame[at+len+3]); }
            } else { key |= (16..=21).contains(&((header >> 1) & 63)); }
        }
        Ok(Some((frame,key,self.codec_string.clone())))
    }
    fn next_ivf(&mut self) -> Result<Option<(Vec<u8>,bool,String)>,String> {
        if !self.ivf_header {
            if self.bytes.len() < 32 { return Ok(None); }
            if &self.bytes[..4] != b"DKIF" || &self.bytes[8..12] != b"AV01" { return Err("Invalid AV1 IVF header".into()); }
            let header_len = u16::from_le_bytes([self.bytes[6],self.bytes[7]]) as usize;
            if !(32..=1024).contains(&header_len) { return Err("Invalid IVF header length".into()); }
            if self.bytes.len() < header_len { return Ok(None); }
            self.bytes.drain(..header_len); self.ivf_header = true;
        }
        if self.bytes.len() < 12 { return Ok(None); }
        let size = u32::from_le_bytes(self.bytes[..4].try_into().unwrap()) as usize;
        if size == 0 || size > MAX_PACKET { return Err("Invalid AV1 IVF frame size".into()); }
        if self.bytes.len() < size + 12 { return Ok(None); }
        let frame: Vec<_> = self.bytes.drain(..size+12).skip(12).collect();
        let key = av1_keyframe(&frame,&mut self.reduced_still)?;
        Ok(Some((frame,key,self.codec_string.clone())))
    }
}
fn start_codes(bytes: &[u8]) -> Vec<(usize,usize)> {
    let mut result = Vec::new(); let mut at = 0;
    while at + 3 <= bytes.len() {
        if bytes[at..at+3] == [0,0,1] { result.push((at,3)); at+=3; }
        else if at + 4 <= bytes.len() && bytes[at..at+4] == [0,0,0,1] { result.push((at,4)); at+=4; }
        else { at+=1; }
    }
    result
}
fn av1_keyframe(bytes: &[u8], reduced_still: &mut bool) -> Result<bool,String> {
    let mut at = 0;
    while at < bytes.len() {
        let header = bytes[at]; at += 1;
        if header & 0x81 != 0 { return Err("Invalid AV1 OBU header".into()); }
        let kind = (header >> 3) & 15;
        if header & 4 != 0 { at = at.checked_add(1).ok_or("AV1 OBU offset overflow")?; }
        if header & 2 == 0 { return Err("AV1 OBU is missing size field".into()); }
        let mut size = 0usize; let mut done = false;
        for shift in (0..56).step_by(7) {
            let byte = *bytes.get(at).ok_or("Truncated AV1 OBU size")?; at += 1;
            size = size.checked_add(((byte & 127) as usize).checked_shl(shift).ok_or("AV1 OBU size overflow")?).ok_or("AV1 OBU size overflow")?;
            if byte & 128 == 0 { done = true; break; }
        }
        if !done { return Err("Invalid AV1 OBU size".into()); }
        let end = at.checked_add(size).filter(|end| *end <= bytes.len()).ok_or("Truncated AV1 OBU payload")?;
        if kind == 1 { let first = *bytes.get(at).ok_or("Missing AV1 sequence header")?; *reduced_still = first & 8 != 0; }
        if kind == 3 || kind == 6 {
            let first = *bytes.get(at).ok_or("Missing AV1 frame header")?;
            return Ok(*reduced_still || first & 0x80 == 0 && (first >> 5) & 3 == 0);
        }
        at = end;
    }
    Err("AV1 packet contains no frame header".into())
}
