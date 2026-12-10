//! Linux desktop capture and input adapters.
//!
//! This module deliberately uses the desktop protocols' small, well-known
//! command line clients instead of pretending that an X11 or Wayland frame is
//! available from a headless process. Invocations have a deadline and bounded
//! output; each capture keeps its own display environment.
use super::{MAX_CAPTURE_PIXELS, Monitor};
use serde_json::Value;
use std::{
    collections::VecDeque,
    env,
    io::{Read, Write},
    os::{fd::AsRawFd, unix::process::CommandExt},
    process::{Child, ChildStderr, ChildStdout, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

const MAX_RAW_BYTES: usize = 32 * 1024 * 1024;
const COMMAND_TIMEOUT: Duration = Duration::from_secs(5);
const CAPTURE_FRAME_TIMEOUT: Duration = Duration::from_secs(3);
const MAX_CAPTURE_BACKLOG_FRAMES: usize = 1;
const MAX_CAPTURE_STDERR_LINES: usize = 32;

#[derive(Clone, Debug)]
pub struct DesktopEnvironment {
    pub backend: String,
    pub display: Option<String>,
    pub wayland_display: Option<String>,
    pub runtime_dir: Option<String>,
    pub xauthority: Option<String>,
    pub dimensions: Option<(u32, u32)>,
    pub uid: Option<u32>,
    pub gid: Option<u32>,
    pub home: Option<String>,
}

impl Default for DesktopEnvironment {
    fn default() -> Self {
        Self {
            backend: "auto".into(),
            display: env::var("DISPLAY").ok().filter(|v| !v.is_empty()),
            wayland_display: env::var("WAYLAND_DISPLAY").ok().filter(|v| !v.is_empty()),
            runtime_dir: env::var("XDG_RUNTIME_DIR").ok().filter(|v| !v.is_empty()),
            xauthority: env::var("XAUTHORITY").ok().filter(|v| !v.is_empty()),
            dimensions: None,
            uid: None,
            gid: None,
            home: env::var("HOME").ok().filter(|v| !v.is_empty()),
        }
    }
}

impl DesktopEnvironment {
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
        if let (Some(uid), Some(gid)) = (self.uid, self.gid) {
            // Run capture/input helpers as the desktop owner so wlroots
            // socket permissions work when winmng itself is a service/root.
            unsafe {
                command.pre_exec(move || {
                    let current_uid = libc::geteuid();
                    if current_uid == 0 && libc::setgroups(0, std::ptr::null()) != 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                    if libc::getegid() != gid && libc::setgid(gid) != 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                    if current_uid != uid && libc::setuid(uid) != 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                    Ok(())
                });
            }
        }
    }
}

fn chosen_backend(requested: &str, environment: &DesktopEnvironment) -> String {
    let value = if requested.trim().is_empty() || requested == "auto" {
        env::var("WINMNG_REMOTE_BACKEND").unwrap_or_else(|_| "auto".into())
    } else {
        requested.into()
    };
    match value.to_ascii_lowercase().as_str() {
        "x11" | "wayland" | "windows" => value.to_ascii_lowercase(),
        // GPU capture is provided by remote_gpu.rs.  The Linux platform
        // adapter reports it as unavailable rather than silently using X11.
        "gpu" => "gpu".into(),
        _ if environment.wayland() => "wayland".into(),
        _ => "x11".into(),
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
    if stdin.is_some_and(|input| input.len() > 4 * 1024 * 1024) {
        return Err("Input exceeds 4 MiB".into());
    }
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
        let deadline = Instant::now() + COMMAND_TIMEOUT;
        loop {
            let out_done = drain_pipe(&mut output, &mut stdout, MAX_RAW_BYTES)?;
            let err_done = drain_pipe(&mut errors, &mut stderr, 64 * 1024)?;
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
                drain_pipe(&mut output, &mut stdout, MAX_RAW_BYTES)?;
                drain_pipe(&mut errors, &mut stderr, 64 * 1024)?;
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
                    "{program} timed out after 5 seconds: {}",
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
    if result.is_err() {
        // The program and any helper it spawned must not outlive a failed
        // capture. Negative pid addresses the dedicated child process group.
        unsafe {
            libc::kill(-(child.id() as i32), libc::SIGKILL);
        }
        let _ = child.kill();
        let _ = child.wait();
    }
    result
}

fn drain_pipe(pipe: &mut impl Read, bytes: &mut Vec<u8>, limit: usize) -> Result<bool, String> {
    let mut buffer = [0; 16 * 1024];
    loop {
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

fn parse_size(value: &str) -> Option<(u32, u32)> {
    let geometry_end = value
        .char_indices()
        .skip(1)
        .find(|(_, c)| *c == '+' || *c == '-')
        .map(|(at, _)| at)
        .unwrap_or(value.len());
    let size = &value[..geometry_end];
    let (w, h) = size.split_once('x')?;
    let w = w.parse::<u32>().ok()?;
    let h = h.parse::<u32>().ok()?;
    if w == 0 || h == 0 || (w as u64 * h as u64) > MAX_CAPTURE_PIXELS {
        None
    } else {
        Some((w, h))
    }
}

fn parse_offset(value: &str) -> (i32, i32) {
    let Some(start) = value
        .char_indices()
        .skip(1)
        .find(|(_, c)| *c == '+' || *c == '-')
        .map(|(at, _)| at)
    else {
        return (0, 0);
    };
    let offset = &value[start..];
    let Some(next) = offset
        .char_indices()
        .skip(1)
        .find(|(_, c)| *c == '+' || *c == '-')
        .map(|(at, _)| at)
    else {
        return (0, 0);
    };
    (
        offset[..next].parse().unwrap_or(0),
        offset[next..].parse().unwrap_or(0),
    )
}

fn x11_monitors(environment: &DesktopEnvironment) -> Result<Vec<Monitor>, String> {
    if let Some((width, height)) = environment.dimensions {
        if width == 0 || height == 0 || width as u64 * height as u64 > MAX_CAPTURE_PIXELS {
            return Err("Invalid desktop session dimensions".into());
        }
        return Ok(vec![Monitor {
            left: 0,
            top: 0,
            width,
            height,
        }]);
    }
    let out = run_bounded(environment, "xrandr", &[], None).or_else(|randr_error| {
        let out = run_bounded(environment, "xdpyinfo", &[], None).map_err(|xdpy_error| {
            format!("Cannot query X11 geometry: {randr_error}; {xdpy_error}")
        })?;
        let text = String::from_utf8_lossy(&out);
        let size = text
            .lines()
            .find_map(|line| {
                line.trim()
                    .strip_prefix("dimensions:")
                    .and_then(|rest| rest.split_whitespace().next())
                    .and_then(parse_size)
            })
            .ok_or("X11 did not report display dimensions")?;
        Ok::<_, String>(format!("screen connected {}x{}+0+0", size.0, size.1).into_bytes())
    })?;
    let text = String::from_utf8_lossy(&out);
    let mut monitors = Vec::new();
    for line in text.lines() {
        let Some(pos) = line.find(" connected") else {
            continue;
        };
        let rest = &line[pos + " connected".len()..];
        for token in rest.split_whitespace() {
            if let Some((w, h)) = parse_size(token) {
                let (left, top) = parse_offset(token);
                monitors.push(Monitor {
                    left,
                    top,
                    width: w,
                    height: h,
                });
                break;
            }
        }
    }
    if monitors.is_empty() {
        // Xvfb and virtual X servers can report only the root screen, with
        // no RandR connector. That root geometry is still capturable.
        if let Some((width, height)) = text.lines().find_map(|line| {
            let rest = line.split_once(" current ")?.1;
            let mut tokens = rest.split_whitespace();
            let width: u32 = tokens.next()?.parse().ok()?;
            if tokens.next()? != "x" {
                return None;
            }
            let height: u32 = tokens.next()?.trim_end_matches(',').parse().ok()?;
            parse_size(&format!("{width}x{height}"))
        }) {
            return Ok(vec![Monitor {
                left: 0,
                top: 0,
                width,
                height,
            }]);
        }
        return Err("X11 did not report a capturable screen".into());
    }
    Ok(monitors)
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
    let mut environment = environment.clone();
    environment.backend = chosen_backend(&environment.backend, &environment);
    match environment.backend.as_str() {
        "wayland" => wayland_monitors(&environment),
        "gpu" => {
            let (_, width, height) =
                super::remote_gpu::capture_bgra(&super::remote_gpu::GpuCaptureConfig {
                    scale: 1.0,
                    ..Default::default()
                })?;
            Ok(vec![Monitor {
                left: 0,
                top: 0,
                width,
                height,
            }])
        }
        "windows" => Err("Windows capture backend is unavailable on Linux".into()),
        _ => x11_monitors(&environment),
    }
}

fn parse_ppm(bytes: &[u8]) -> Result<(&[u8], u32, u32), String> {
    if !bytes.starts_with(b"P6") {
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
    monitor: usize,
    scale: f64,
    fps: u32,
    pixels: Vec<u8>,
    width: u32,
    height: u32,
    environment: DesktopEnvironment,
    x11: Option<X11Capture>,
}

/// One persistent FFmpeg process per X11 stream avoids paying process startup,
/// X connection setup, and filter initialization on every video frame.
struct X11Capture {
    child: Child,
    stdout: ChildStdout,
    stderr: ChildStderr,
    stderr_lines: VecDeque<String>,
    stderr_partial: Vec<u8>,
    pending: Vec<u8>,
    frame_bytes: usize,
}

impl X11Capture {
    fn start(
        environment: &DesktopEnvironment,
        display_input: String,
        source_width: u32,
        source_height: u32,
        width: u32,
        height: u32,
        fps: u32,
    ) -> Result<Self, String> {
        let mut command = Command::new("ffmpeg");
        command
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-nostdin",
                "-fflags",
                "nobuffer",
                "-flags",
                "low_delay",
                "-thread_queue_size",
                "1",
                "-f",
                "x11grab",
                "-framerate",
                &fps.clamp(1, 60).to_string(),
                "-draw_mouse",
                "1",
                "-video_size",
                &format!("{source_width}x{source_height}"),
                "-i",
                &display_input,
                "-vf",
                &format!("scale={width}:{height}"),
                "-fps_mode",
                "passthrough",
                "-pix_fmt",
                "bgra",
                "-f",
                "rawvideo",
                "pipe:1",
            ])
            .process_group(0)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        environment.apply(&mut command);
        let mut child = command
            .spawn()
            .map_err(|error| format!("Start persistent X11 capture: {error}"))?;
        let stdout = child.stdout.take().ok_or("Missing FFmpeg capture output")?;
        let stderr = child.stderr.take().ok_or("Missing FFmpeg capture log")?;
        for fd in [stdout.as_raw_fd(), stderr.as_raw_fd()] {
            let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
            if flags < 0
                || unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0
            {
                let error = std::io::Error::last_os_error();
                unsafe { libc::kill(-(child.id() as i32), libc::SIGKILL) };
                let _ = child.wait();
                return Err(format!("Prepare FFmpeg capture pipe: {error}"));
            }
        }
        let frame_bytes = (width as usize)
            .checked_mul(height as usize)
            .and_then(|pixels| pixels.checked_mul(4))
            .filter(|bytes| *bytes > 0 && *bytes <= MAX_RAW_BYTES)
            .ok_or("X11 capture frame exceeds the 32 MiB buffer limit")?;
        Ok(Self {
            child,
            stdout,
            stderr,
            stderr_lines: VecDeque::with_capacity(MAX_CAPTURE_STDERR_LINES),
            stderr_partial: Vec::with_capacity(2048),
            pending: Vec::with_capacity(frame_bytes),
            frame_bytes,
        })
    }

    fn read_latest(&mut self, pixels: &mut Vec<u8>) -> Result<(), String> {
        let deadline = Instant::now() + CAPTURE_FRAME_TIMEOUT;
        let mut ready_until = None;
        let mut scratch = [0u8; 64 * 1024];
        loop {
            self.drain_stderr();
            let ready = self.pending.len() >= self.frame_bytes;
            if ready && ready_until.is_none() {
                // Drain immediately queued output and keep the newest complete
                // frame, rather than allowing a slow client to build latency.
                ready_until = Some(Instant::now() + Duration::from_millis(2));
            }
            let now = Instant::now();
            if ready && ready_until.is_some_and(|at| now >= at) {
                break;
            }
            if now >= deadline {
                return Err(format!(
                    "Timed out waiting for X11 capture frame: {}",
                    self.stderr_text()
                ));
            }
            let wait = if ready {
                ready_until
                    .unwrap_or(now)
                    .saturating_duration_since(now)
                    .min(Duration::from_millis(2))
            } else {
                Duration::from_millis(20)
            };
            let mut pollfd = libc::pollfd {
                fd: self.stdout.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            let timeout_ms = wait.as_millis().clamp(1, 20) as i32;
            let polled = unsafe { libc::poll(&mut pollfd, 1, timeout_ms) };
            if polled < 0 {
                let error = std::io::Error::last_os_error();
                if error.kind() == std::io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(format!("Wait for X11 capture frame: {error}"));
            }
            if polled == 0 {
                if !ready {
                    if let Some(status) = self
                        .child
                        .try_wait()
                        .map_err(|error| format!("Check FFmpeg capture process: {error}"))?
                    {
                        return Err(format!(
                            "FFmpeg capture process exited ({status}): {}",
                            self.stderr_text()
                        ));
                    }
                }
                continue;
            }
            if pollfd.revents & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL) != 0
                && pollfd.revents & libc::POLLIN == 0
            {
                return Err(format!(
                    "FFmpeg capture pipe closed: {}",
                    self.stderr_text()
                ));
            }
            loop {
                match self.stdout.read(&mut scratch) {
                    Ok(0) => {
                        return Err(format!(
                            "FFmpeg capture stream ended: {}",
                            self.stderr_text()
                        ));
                    }
                    Ok(count) => {
                        self.pending.extend_from_slice(&scratch[..count]);
                        self.trim_backlog();
                        if self.pending.len() >= self.frame_bytes && ready_until.is_none() {
                            ready_until = Some(Instant::now() + Duration::from_millis(2));
                        }
                        if ready_until.is_some_and(|at| Instant::now() >= at) {
                            break;
                        }
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => break,
                    Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(error) => return Err(format!("Read X11 capture frame: {error}")),
                }
            }
        }
        let complete_frames = self.pending.len() / self.frame_bytes;
        if complete_frames == 0 {
            return Err("FFmpeg returned an incomplete X11 frame".into());
        }
        let latest = (complete_frames - 1) * self.frame_bytes;
        pixels.clear();
        pixels.extend_from_slice(&self.pending[latest..latest + self.frame_bytes]);
        // Retain only bytes from the incomplete tail, if any.
        self.pending.drain(..latest + self.frame_bytes);
        Ok(())
    }

    fn trim_backlog(&mut self) {
        let limit = self.frame_bytes.saturating_mul(MAX_CAPTURE_BACKLOG_FRAMES + 1);
        if self.pending.len() > limit {
            let complete = self.pending.len() / self.frame_bytes;
            let drop_bytes = complete.saturating_sub(MAX_CAPTURE_BACKLOG_FRAMES) * self.frame_bytes;
            if drop_bytes > 0 {
                self.pending.drain(..drop_bytes);
            }
        }
    }

    fn stderr_text(&self) -> String {
        self.stderr_lines.iter().cloned().collect::<Vec<_>>().join("\n")
    }

    fn drain_stderr(&mut self) {
        let mut bytes = [0u8; 2048];
        let mut drained = 0usize;
        loop {
            let count = match self.stderr.read(&mut bytes) {
                Ok(0) | Err(_) => break,
                Ok(count) => count,
            };
            for byte in &bytes[..count] {
                if *byte == b'\n' {
                    let line = String::from_utf8_lossy(&self.stderr_partial).trim().to_owned();
                    if !line.is_empty() {
                        if self.stderr_lines.len() == MAX_CAPTURE_STDERR_LINES {
                            self.stderr_lines.pop_front();
                        }
                        self.stderr_lines.push_back(line);
                    }
                    self.stderr_partial.clear();
                } else if self.stderr_partial.len() < 2048 {
                    self.stderr_partial.push(*byte);
                }
            }
            drained += count;
            if drained >= 64 * 1024 {
                break;
            }
        }
    }
}

impl Drop for X11Capture {
    fn drop(&mut self) {
        unsafe {
            libc::kill(-(self.child.id() as i32), libc::SIGTERM);
        }
        let until = Instant::now() + Duration::from_millis(150);
        while Instant::now() < until {
            if self.child.try_wait().ok().flatten().is_some() {
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }
        unsafe {
            libc::kill(-(self.child.id() as i32), libc::SIGKILL);
        }
        let _ = self.child.wait();
    }
}

impl Capturer {
    pub fn new_backend(index: usize, scale: f64, backend: &str) -> Result<Self, String> {
        Self::new_backend_in_fps(index, scale, backend, &DesktopEnvironment::default(), 25)
    }
    pub fn new_backend_in(
        index: usize,
        scale: f64,
        backend: &str,
        environment: &DesktopEnvironment,
    ) -> Result<Self, String> {
        Self::new_backend_in_fps(index, scale, backend, environment, 25)
    }
    pub fn new_backend_in_fps(
        index: usize,
        scale: f64,
        backend: &str,
        environment: &DesktopEnvironment,
        fps: u32,
    ) -> Result<Self, String> {
        let mut environment = environment.clone();
        environment.backend = chosen_backend(backend, &environment);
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
            monitor: index.max(1),
            scale: scale.clamp(0.1, 1.0),
            fps: fps.clamp(1, 60),
            pixels: Vec::new(),
            width: 0,
            height: 0,
            environment,
            x11: None,
        })
    }
    pub fn frame(&mut self) -> Result<(&[u8], u32, u32), String> {
        if self.backend == "gpu" {
            let (pixels, width, height) =
                super::remote_gpu::capture_bgra(&super::remote_gpu::GpuCaptureConfig {
                    card: env::var("WINMNG_GPU_CARD").unwrap_or_else(|_| "card0".into()),
                    scale: self.scale,
                    quality: 70,
                })?;
            self.pixels = pixels;
            self.width = width;
            self.height = height;
            return Ok((&self.pixels, self.width, self.height));
        }
        if self.backend == "wayland" {
            let ppm = run_bounded(
                &self.environment,
                "grim",
                &["-t".into(), "ppm".into(), "-".into()],
                None,
            )?;
            let (rgb, w, h) = parse_ppm(&ppm)?;
            let (pixels, out_w, out_h) = scale_rgb_to_bgra(rgb, w, h, self.scale);
            self.pixels = pixels;
            self.width = out_w;
            self.height = out_h;
        } else {
            if self.x11.is_none() {
                let monitors = x11_monitors(&self.environment)?;
                let m = *monitors
                    .get(self.monitor - 1)
                    .ok_or("Display index is unavailable")?;
                let width = ((m.width as f64 * self.scale).round() as u32).max(1);
                let height = ((m.height as f64 * self.scale).round() as u32).max(1);
                if width as u64 * height as u64 > MAX_CAPTURE_PIXELS {
                    return Err("Desktop stream exceeds 8 megapixels; reduce capture scale".into());
                }
                let display = self
                    .environment
                    .display
                    .as_deref()
                    .ok_or("DISPLAY is not set")?;
                let input = format!("{display}+{},{}", m.left, m.top);
                self.x11 = Some(X11Capture::start(
                    &self.environment,
                    input,
                    m.width,
                    m.height,
                    width,
                    height,
                    self.fps,
                )?);
                self.width = width;
                self.height = height;
            }
            self.x11
                .as_mut()
                .expect("X11 capture initialized")
                .read_latest(&mut self.pixels)?;
        }
        Ok((&self.pixels, self.width, self.height))
    }
}

fn coordinate(v: &Value, field: &str) -> f64 {
    v.get(field)
        .and_then(|n| n.as_f64().or_else(|| n.as_str()?.parse().ok()))
        .unwrap_or(0.5)
        .clamp(0., 1.)
}

fn x11_action_in(v: &Value, environment: &DesktopEnvironment) -> Result<(), String> {
    if !executable("xdotool") {
        return Err("xdotool is required for X11 input".into());
    }
    let action = v["action"].as_str().unwrap_or_default();
    if action == "text" {
        let text = v["text"].as_str().ok_or("text must be a string")?;
        run_bounded(
            environment,
            "xdotool",
            &[
                "type".into(),
                "--clearmodifiers".into(),
                "--delay".into(),
                "0".into(),
                "--".into(),
                text.into(),
            ],
            None,
        )?;
        return Ok(());
    }
    if action == "key" {
        let key = v["key"].as_str().ok_or("key must be a string")?;
        run_bounded(
            environment,
            "xdotool",
            &[
                "key".into(),
                "--clearmodifiers".into(),
                "--".into(),
                key.into(),
            ],
            None,
        )?;
        return Ok(());
    }
    if action == "scroll" {
        let delta = v["delta"].as_f64().unwrap_or(0.).clamp(-12000., 12000.);
        let button = if delta < 0. { "5" } else { "4" };
        let count = (delta.abs() / 120.).ceil().clamp(1., 100.) as usize;
        let mut args = vec![
            "click".into(),
            "--repeat".into(),
            count.to_string(),
            "--".into(),
            button.into(),
        ];
        run_bounded(environment, "xdotool", &args, None)?;
        args.clear();
        return Ok(());
    }
    let monitors = x11_monitors(environment)?;
    let index = v["monitor"].as_u64().unwrap_or(1).clamp(1, 256) as usize;
    let m = *monitors
        .get(index - 1)
        .ok_or("Display index is unavailable")?;
    let x = m.left + (coordinate(v, "x_percent") * m.width.saturating_sub(1) as f64).round() as i32;
    let y = m.top + (coordinate(v, "y_percent") * m.height.saturating_sub(1) as f64).round() as i32;
    run_bounded(
        environment,
        "xdotool",
        &[
            "mousemove".into(),
            "--sync".into(),
            x.to_string(),
            y.to_string(),
        ],
        None,
    )?;
    match action {
        "mousemove" => Ok(()),
        "mousedown" => run_bounded(
            environment,
            "xdotool",
            &["mousedown".into(), button(v).into()],
            None,
        )
        .map(|_| ()),
        "mouseup" => run_bounded(
            environment,
            "xdotool",
            &["mouseup".into(), button(v).into()],
            None,
        )
        .map(|_| ()),
        "click" => run_bounded(
            environment,
            "xdotool",
            &["click".into(), button(v).into()],
            None,
        )
        .map(|_| ()),
        _ => Err("Unsupported input action".into()),
    }
}
fn button(v: &Value) -> &'static str {
    match v["button"].as_str().unwrap_or("left") {
        "right" => "3",
        "middle" => "2",
        _ => "1",
    }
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

pub fn action(v: &Value) -> Result<(), String> {
    action_in(v, &DesktopEnvironment::default())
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
    let wayland = chosen_backend(&environment.backend, environment) == "wayland";
    let program = if wayland { "wl-paste" } else { "xclip" };
    if !executable(program) {
        return Err(format!("{program} is required for clipboard access"));
    }
    let args = if wayland {
        vec!["--no-newline".into()]
    } else {
        vec!["-selection".into(), "clipboard".into(), "-o".into()]
    };
    let output = run_bounded(environment, program, &args, None)?;
    if output.len() > 4 * 1024 * 1024 {
        return Err("Clipboard exceeds 4 MiB".into());
    }
    String::from_utf8(output).map_err(|_| "Clipboard is not valid UTF-8".into())
}
pub fn clipboard_set(text: &str) -> Result<(), String> {
    clipboard_set_in(text, &DesktopEnvironment::default())
}
pub fn clipboard_set_in(text: &str, environment: &DesktopEnvironment) -> Result<(), String> {
    if text.len() > 4 * 1024 * 1024 {
        return Err("Clipboard exceeds 4 MiB".into());
    }
    let wayland = chosen_backend(&environment.backend, environment) == "wayland";
    let program = if wayland { "wl-copy" } else { "xclip" };
    if !executable(program) {
        return Err(format!("{program} is required for clipboard access"));
    }
    let args = if wayland {
        vec!["--type".into(), "text/plain;charset=utf-8".into()]
    } else {
        vec!["-selection".into(), "clipboard".into()]
    };
    run_bounded(environment, program, &args, Some(text.as_bytes())).map(|_| ())
}

pub fn capabilities() -> Value {
    let gpu = super::remote_gpu::capabilities();
    serde_json::json!({
        "platform": "linux",
        "display": if DesktopEnvironment::default().wayland() { "wayland" } else { "x11" },
        "capture": { "x11": executable("ffmpeg") && env::var_os("DISPLAY").is_some(), "wayland": executable("grim") && DesktopEnvironment::default().wayland(), "gpu": gpu.available, "gpu_detail": gpu.detail, "gpu_devices": gpu.devices },
        "input": { "x11": executable("xdotool") && env::var_os("DISPLAY").is_some(), "wayland": executable("wtype") && DesktopEnvironment::default().wayland() },
        "clipboard": { "x11": executable("xclip") && env::var_os("DISPLAY").is_some(), "wayland": executable("wl-copy") && DesktopEnvironment::default().wayland() }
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
    fn parses_x11_geometry() {
        assert_eq!(parse_size("1920x1080+10+20"), Some((1920, 1080)));
        assert_eq!(parse_offset("1920x1080+10+20"), (10, 20));
        assert!(parse_size("0x100+0+0").is_none());
    }
    #[test]
    fn parses_ppm_and_limits_dimensions() {
        let ppm = b"P6\n2 1\n255\n\x01\x02\x03\x04\x05\x06";
        let (rgb, w, h) = parse_ppm(ppm).unwrap();
        assert_eq!((w, h, rgb), (2, 1, &[1, 2, 3, 4, 5, 6][..]));
    }
}
