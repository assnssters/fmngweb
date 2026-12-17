//! Hardware H.264 decoding through an FFmpeg child process.
//!
//! The decoder runs FFmpeg with an explicit platform hardware acceleration
//! (`vaapi` on Linux, `d3d11va` on Windows) and downloads decoded frames to
//! tightly packed RGBA. If FFmpeg or the hardware device is unavailable,
//! initialization fails so the caller can fall back to OpenH264 in Auto mode
//! or report the failure in GPU mode. Hardware status is only marked verified
//! by the H.264 stream after this decoder returns a real frame.

use std::{
    io::{Read, Write},
    process::{Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
};

use crate::{DecodeError, DecoderBackend, RenderedFrame, Shared, lock, rgba_len};

const MAX_DIAGNOSTIC_BYTES: usize = 4096;

pub(crate) struct Ffmpeg {
    width: u32,
    height: u32,
    backend: DecoderBackend,
    name: &'static str,
    stdin: Option<std::process::ChildStdin>,
    latest: Arc<Mutex<Option<RenderedFrame>>>,
    diagnostic: Arc<Mutex<String>>,
    finished: Arc<AtomicBool>,
    reader: Option<JoinHandle<()>>,
    stderr: Option<JoinHandle<()>>,
    shared: Arc<Shared>,
}

fn executable() -> std::ffi::OsString {
    std::env::var_os("WINMNG_FFMPEG_PATH")
        .filter(|path| !path.is_empty())
        .unwrap_or_else(|| "ffmpeg".into())
}

impl Ffmpeg {
    pub(crate) fn new(dimensions: (u32, u32), shared: Arc<Shared>) -> Result<Self, DecodeError> {
        let (width, height) = dimensions;
        let frame_size = rgba_len(width, height)?;
        let mut command = Command::new(executable());
        command
            .arg("-hide_banner")
            .arg("-loglevel")
            .arg("error")
            .arg("-nostdin")
            .arg("-fflags")
            .arg("nobuffer")
            .arg("-flags")
            .arg("low_delay");
        #[cfg(target_os = "linux")]
        {
            let device = std::env::var_os("WINMNG_VAAPI_DEVICE")
                .filter(|path| !path.is_empty())
                .unwrap_or_else(|| "/dev/dri/renderD128".into());
            if !std::path::Path::new(&device).exists() {
                return Err(DecodeError::Unsupported(format!(
                    "VAAPI device {} is unavailable",
                    std::path::Path::new(&device).display()
                )));
            }
            command
                .arg("-hwaccel")
                .arg("vaapi")
                .arg("-hwaccel_device")
                .arg(&device)
                .arg("-hwaccel_output_format")
                .arg("vaapi");
        }
        #[cfg(target_os = "windows")]
        {
            command
                .arg("-hwaccel")
                .arg("d3d11va")
                .arg("-hwaccel_output_format")
                .arg("d3d11");
        }
        command
            .arg("-f")
            .arg("h264")
            .arg("-i")
            .arg("pipe:0")
            .arg("-an")
            .arg("-vf")
            .arg("hwdownload,format=nv12,format=rgba")
            .arg("-f")
            .arg("rawvideo")
            .arg("-pix_fmt")
            .arg("rgba")
            .arg("pipe:1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            command.creation_flags(CREATE_NO_WINDOW);
        }
        let mut child = command.spawn().map_err(|error| {
            DecodeError::Unsupported(format!(
                "start FFmpeg hardware decoder ({}): {error}",
                executable().to_string_lossy()
            ))
        })?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| DecodeError::Codec("FFmpeg decoder has no input pipe".into()))?;
        let mut stdout = child
            .stdout
            .take()
            .ok_or_else(|| DecodeError::Codec("FFmpeg decoder has no output pipe".into()))?;
        let mut stderr = child
            .stderr
            .take()
            .ok_or_else(|| DecodeError::Codec("FFmpeg decoder has no diagnostic pipe".into()))?;
        let latest: Arc<Mutex<Option<RenderedFrame>>> = Arc::new(Mutex::new(None));
        let diagnostic = Arc::new(Mutex::new(String::new()));
        let finished = Arc::new(AtomicBool::new(false));
        let reader_latest = Arc::clone(&latest);
        let reader_finished = Arc::clone(&finished);
        let reader = thread::Builder::new()
            .name("winmng-ffmpeg-video".into())
            .spawn(move || {
                let mut buffer = vec![0_u8; frame_size];
                loop {
                    if stdout.read_exact(&mut buffer).is_err() {
                        break;
                    }
                    // FFmpeg's RGBA output already carries opaque alpha, but
                    // enforce it so UI blending never depends on decoder quirks.
                    for pixel in buffer.as_chunks_mut::<4>().0 {
                        pixel[3] = 255;
                    }
                    *lock(&reader_latest) = Some(RenderedFrame {
                        width,
                        height,
                        rgba: buffer.clone(),
                    });
                }
                reader_finished.store(true, Ordering::Release);
            })
            .map_err(|error| DecodeError::Codec(format!("FFmpeg reader thread: {error}")))?;
        let diagnostic_text = Arc::clone(&diagnostic);
        let stderr_thread = thread::Builder::new()
            .name("winmng-ffmpeg-stderr".into())
            .spawn(move || {
                let mut chunk = [0_u8; 1024];
                while let Ok(read) = stderr.read(&mut chunk) {
                    if read == 0 {
                        break;
                    }
                    let mut text = lock(&diagnostic_text);
                    text.push_str(&String::from_utf8_lossy(&chunk[..read]));
                    if text.len() > MAX_DIAGNOSTIC_BYTES {
                        let mut start = text.len() - MAX_DIAGNOSTIC_BYTES;
                        while !text.is_char_boundary(start) {
                            start += 1;
                        }
                        text.drain(..start);
                    }
                }
            })
            .map_err(|error| DecodeError::Codec(format!("FFmpeg diagnostic thread: {error}")))?;
        *lock(&shared.child) = Some(child);
        #[cfg(target_os = "linux")]
        let (backend, name) = (DecoderBackend::FfmpegVaapi, "FFmpeg VAAPI (GPU)");
        #[cfg(target_os = "windows")]
        let (backend, name) = (DecoderBackend::FfmpegD3d11va, "FFmpeg D3D11VA (GPU)");
        Ok(Self {
            width,
            height,
            backend,
            name,
            stdin: Some(stdin),
            latest,
            diagnostic,
            finished,
            reader: Some(reader),
            stderr: Some(stderr_thread),
            shared,
        })
    }

    pub(crate) fn backend(&self) -> DecoderBackend {
        self.backend
    }

    pub(crate) fn name(&self) -> &str {
        self.name
    }

    pub(crate) fn feed(&mut self, data: &[u8]) -> Result<(), DecodeError> {
        if self.finished.load(Ordering::Acquire) {
            return Err(self.exited());
        }
        let stdin = self.stdin.as_mut().ok_or(DecodeError::Stopped)?;
        stdin
            .write_all(data)
            .and_then(|()| stdin.flush())
            .map_err(|error| {
                if self.finished.load(Ordering::Acquire) {
                    self.exited()
                } else {
                    DecodeError::Codec(format!("FFmpeg decoder input: {error}"))
                }
            })
    }

    pub(crate) fn poll(&mut self) -> Result<Option<RenderedFrame>, DecodeError> {
        if let Some(frame) = lock(&self.latest).take() {
            return Ok(Some(frame));
        }
        if self.finished.load(Ordering::Acquire) {
            return Err(self.exited());
        }
        Ok(None)
    }

    fn exited(&self) -> DecodeError {
        let diagnostic = lock(&self.diagnostic).trim().to_owned();
        let detail = if diagnostic.is_empty() {
            "FFmpeg hardware decoder exited without producing a frame".to_owned()
        } else {
            format!(
                "FFmpeg hardware decoder: {}",
                diagnostic.chars().take(1024).collect::<String>()
            )
        };
        DecodeError::Codec(detail)
    }
}

impl Drop for Ffmpeg {
    fn drop(&mut self) {
        self.stdin.take();
        if let Some(mut child) = lock(&self.shared.child).take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
        if let Some(stderr) = self.stderr.take() {
            let _ = stderr.join();
        }
        let _ = (self.width, self.height);
    }
}

/// Interrupt a worker blocked on the FFmpeg input pipe during decoder teardown.
pub(crate) fn kill_child(shared: &Shared) {
    if let Some(child) = lock(&shared.child).as_mut() {
        let _ = child.kill();
    }
}
