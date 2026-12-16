//! One independent, on-demand X11 stream per viewer. Use x11rb's protocol
//! types directly so GetImage can be read into the output buffer or two
//! scanlines without allocating and copying a full unscaled reply each frame.
use super::{
    DesktopEnvironment, MAX_RAW_BYTES, Monitor,
    native_x11::{MAX_MONITOR_REPLY_BYTES, MAX_MONITORS, monitor_layout},
};
use std::{
    fs::OpenOptions,
    io::{self, BufReader, Read, Write},
    net::{Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream, ToSocketAddrs},
    os::{
        fd::{AsRawFd, FromRawFd, OwnedFd},
        unix::{fs::OpenOptionsExt, net::UnixStream},
    },
    path::PathBuf,
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};
use x11rb::{
    protocol::{randr, xfixes, xproto},
    reexports::x11rb_protocol::{
        connect::Connect,
        parse_display::{ConnectAddress, ParsedDisplay, parse_display},
        xauth::Family,
    },
    rust_connection::{DefaultStream, Stream},
    x11_utils::{Request, TryParse},
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
const TIMEOUT: Duration = Duration::from_secs(3);
const MAX_CURSOR_PIXELS: usize = 512 * 512;
const MAX_SETUP_BYTES: usize = 256 * 1024;
const MAX_PROBE_SCREENS: usize = 8;

fn remaining(deadline: Instant) -> io::Result<Duration> {
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "X11 server timed out",
        ))
    } else {
        Ok(remaining)
    }
}

fn poll_timeout(remaining: Duration) -> i32 {
    remaining.as_millis().clamp(1, i32::MAX as u128) as i32
}

fn validate_setup(mut tail: &[u8]) -> Result<()> {
    // Check every variable-length list before x11rb reserves vectors using
    // untrusted counts. The complete wire response is already capped above.
    if tail.len() < 32 {
        return Err("Truncated X11 setup header".into());
    }
    let vendor = usize::from(u16::from_ne_bytes([tail[16], tail[17]])).next_multiple_of(4);
    let roots = usize::from(tail[20]);
    let formats = usize::from(tail[21]);
    tail = tail
        .get(32 + vendor + formats * 8..)
        .ok_or("Truncated X11 setup formats")?;
    for _ in 0..roots {
        let screen = tail.get(..40).ok_or("Truncated X11 setup root")?;
        let depths = screen[39];
        tail = &tail[40..];
        for _ in 0..depths {
            let depth = tail.get(..8).ok_or("Truncated X11 setup depth")?;
            let visuals = usize::from(u16::from_ne_bytes([depth[2], depth[3]]));
            tail = tail
                .get(8 + visuals * 24..)
                .ok_or("Truncated X11 setup visuals")?;
        }
    }
    if roots == 0 || !tail.is_empty() {
        return Err("Empty or invalid X11 setup roots".into());
    }
    Ok(())
}

// Unix connect can block indefinitely when a listener's backlog is full.
// Start nonblocking so abandoned scans never leave a connect thread behind.
fn connect_unix(path: &str, abstract_name: bool, deadline: Instant) -> io::Result<UnixStream> {
    remaining(deadline)?;
    let mut address: libc::sockaddr_un = unsafe { std::mem::zeroed() };
    address.sun_family = libc::AF_UNIX as libc::sa_family_t;
    let offset = usize::from(abstract_name);
    if path.as_bytes().contains(&0) || path.len() + 1 > address.sun_path.len() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Invalid X11 Unix socket path",
        ));
    }
    for (dst, src) in address.sun_path[offset..].iter_mut().zip(path.bytes()) {
        *dst = src as libc::c_char;
    }
    let address_len = std::mem::offset_of!(libc::sockaddr_un, sun_path) + path.len() + 1;
    #[cfg(any(target_os = "linux", target_os = "android"))]
    let flags = libc::SOCK_CLOEXEC | libc::SOCK_NONBLOCK;
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    let flags = 0;
    let fd = unsafe { libc::socket(libc::AF_UNIX, libc::SOCK_STREAM | flags, 0) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    let fd = unsafe { OwnedFd::from_raw_fd(fd) };
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    if unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) } < 0
        || unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) } < 0
    {
        return Err(io::Error::last_os_error());
    }
    let result = unsafe {
        libc::connect(
            fd.as_raw_fd(),
            (&raw const address).cast(),
            address_len as libc::socklen_t,
        )
    };
    let socket = UnixStream::from(fd);
    if result == 0 {
        return Ok(socket);
    }
    let error = io::Error::last_os_error();
    if !matches!(
        error.raw_os_error(),
        Some(libc::EINPROGRESS | libc::EALREADY | libc::EINTR)
    ) {
        // In particular EAGAIN means a full Unix backlog, not an in-progress
        // connection. Polling that unconnected socket could report success.
        return Err(error);
    }
    let mut poll = libc::pollfd {
        fd: socket.as_raw_fd(),
        events: libc::POLLOUT,
        revents: 0,
    };
    loop {
        let timeout = poll_timeout(remaining(deadline)?);
        match unsafe { libc::poll(&mut poll, 1, timeout) } {
            0 => continue,
            value if value < 0 => {
                let error = io::Error::last_os_error();
                if error.kind() != io::ErrorKind::Interrupted {
                    return Err(error);
                }
            }
            _ => {
                if let Some(error) = socket.take_error()? {
                    return Err(error);
                }
                socket.peer_addr()?;
                return Ok(socket);
            }
        }
    }
}

// Use the same per-desktop lookup as the input worker. x11rb's default
// get_auth() only accepts the process-wide XAUTHORITY and HOME.
fn authorization(
    env: &DesktopEnvironment,
    family: Family,
    address: &[u8],
    display: u16,
) -> Option<(Vec<u8>, Vec<u8>)> {
    let path = env.xauthority.as_ref().map(PathBuf::from).or_else(|| {
        env.home
            .as_ref()
            .map(|h| PathBuf::from(h).join(".Xauthority"))
    })?;
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)
        .ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(1024 * 1024 + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() > 1024 * 1024 {
        return None;
    }
    fn field<'a>(bytes: &mut &'a [u8]) -> Option<&'a [u8]> {
        let size = u16::from_be_bytes(bytes.split_off(..2)?.try_into().ok()?);
        bytes.split_off(..usize::from(size))
    }
    let mut bytes = bytes.as_slice();
    let number = display.to_string();
    while let Some(kind) = bytes.split_off(..2) {
        let kind = Family::from(u16::from_be_bytes(kind.try_into().ok()?));
        let host = field(&mut bytes)?;
        let n = field(&mut bytes)?;
        let name = field(&mut bytes)?;
        let data = field(&mut bytes)?;
        if (kind == Family::WILD || (kind == family && host == address))
            && (n.is_empty() || n == number.as_bytes())
            && name == b"MIT-MAGIC-COOKIE-1"
        {
            return Some((name.to_vec(), data.to_vec()));
        }
    }
    None
}

struct Socket {
    stream: DefaultStream,
    deadline: Instant,
}

impl Socket {
    fn open(env: &DesktopEnvironment) -> Result<(Self, xproto::Setup, usize)> {
        Self::open_until(env, Instant::now() + TIMEOUT)
    }

    fn open_until(
        env: &DesktopEnvironment,
        deadline: Instant,
    ) -> Result<(Self, xproto::Setup, usize)> {
        remaining(deadline)?;
        // Only DNS resolution can outlive this deadline. Keep any blocked
        // resolver threads bounded across both scans and normal captures.
        static OPENING: tokio::sync::Semaphore =
            tokio::sync::Semaphore::const_new(super::super::MAX_CAPTURES);
        let permit = OPENING
            .try_acquire()
            .map_err(|_| "X11 connection setup is busy")?;
        let (sender, receiver) = mpsc::sync_channel(1);
        let env = env.clone();
        thread::Builder::new()
            .name("winmng-x11-connect".into())
            .spawn(move || {
                let result = Self::connect(&env, deadline).map_err(|e| e.to_string());
                drop(permit);
                let _ = sender.send(result);
            })?;
        Ok(receiver
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .map_err(|_| "X11 connection setup timed out")??)
    }

    fn connect(
        env: &DesktopEnvironment,
        deadline: Instant,
    ) -> Result<(Self, xproto::Setup, usize)> {
        remaining(deadline)?;
        let display = parse_display(Some(env.display.as_deref().ok_or("DISPLAY is not set")?))?;
        // x11rb's connection iterator adds 6000 to the display in u16.
        if display.display > u16::MAX - 6000 {
            return Err("X11 display number exceeds the TCP port range".into());
        }
        let screen = usize::from(display.screen);
        let mut last = io::Error::other("No X11 display address");
        for address in display.connect_instruction() {
            remaining(deadline)?;
            let stream = match &address {
                ConnectAddress::Hostname(host, port) => {
                    let mut connected = None;
                    let endpoints = if *host == "localhost" {
                        // A missing local Unix socket should not spend its
                        // scan budget (or a worker permit) inside the resolver.
                        vec![
                            SocketAddr::from((Ipv4Addr::LOCALHOST, *port)),
                            SocketAddr::from((Ipv6Addr::LOCALHOST, *port)),
                        ]
                    } else {
                        (*host, *port).to_socket_addrs()?.take(8).collect()
                    };
                    for endpoint in endpoints {
                        let timeout = remaining(deadline)?;
                        match TcpStream::connect_timeout(
                            &endpoint,
                            timeout.min(Duration::from_millis(700)),
                        ) {
                            Ok(socket) => {
                                let _ = socket.set_nodelay(true);
                                connected = Some(DefaultStream::from_tcp_stream(socket));
                                break;
                            }
                            Err(e) => last = e,
                        }
                    }
                    let Some(stream) = connected else { continue };
                    stream
                }
                ConnectAddress::Socket(path) => {
                    #[cfg(any(target_os = "linux", target_os = "android"))]
                    let socket = connect_unix(path, true, deadline)
                        .or_else(|_| connect_unix(path, false, deadline));
                    #[cfg(not(any(target_os = "linux", target_os = "android")))]
                    let socket = connect_unix(path, false, deadline);
                    socket.and_then(DefaultStream::from_unix_stream)
                }
                _ => Err(io::Error::other("Unsupported X11 connection address")),
            };
            let (stream, (family, host)) = match stream {
                Ok(stream) => stream,
                Err(e) => {
                    last = e;
                    continue;
                }
            };
            let (name, data) =
                authorization(env, family, &host, display.display).unwrap_or_default();
            let (mut handshake, request) = Connect::with_authorization(name, data);
            let mut socket = Self { stream, deadline };
            socket.write_all(&request)?;
            let mut initial = true;
            let mut success = false;
            loop {
                let buf = handshake.buffer();
                let len = buf.len();
                if len == 0 {
                    return Err("Empty X11 setup response".into());
                }
                socket.read_exact(buf)?;
                if initial {
                    success = buf[0] == 1;
                    if 8 + usize::from(u16::from_ne_bytes([buf[6], buf[7]])) * 4 > MAX_SETUP_BYTES {
                        return Err("X11 setup response exceeds 256 KiB".into());
                    }
                } else if success {
                    validate_setup(buf)?;
                }
                if handshake.advance(len) {
                    return Ok((socket, handshake.into_setup()?, screen));
                }
                initial = false;
            }
        }
        Err(last.into())
    }

    fn transfer(
        &self,
        events: i16,
        mut operation: impl FnMut() -> io::Result<usize>,
    ) -> io::Result<usize> {
        let mut fd = libc::pollfd {
            fd: self.stream.as_raw_fd(),
            events,
            revents: 0,
        };
        loop {
            let remaining = remaining(self.deadline)?;
            match operation() {
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                result => return result,
            }
            // The socket is nonblocking. All reads and writes for one frame
            // share a deadline even if the server delivers partial replies.
            if unsafe { libc::poll(&mut fd, 1, poll_timeout(remaining)) } < 0 {
                let e = io::Error::last_os_error();
                if e.kind() != io::ErrorKind::Interrupted {
                    return Err(e);
                }
            }
        }
    }
}

impl Read for Socket {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.transfer(libc::POLLIN, || self.stream.read(buf, &mut Vec::new()))
    }
}

impl Write for Socket {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.transfer(libc::POLLOUT, || self.stream.write(buf, &mut Vec::new()))
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

// Only one batch of requests is outstanding. X11 returns replies in order,
// but unsolicited events (e.g. MappingNotify during typing) can interleave.
fn header(reader: &mut impl Read) -> Result<[u8; 32]> {
    let mut buf = [0; 32];
    loop {
        reader.read_exact(&mut buf)?;
        match buf[0] {
            0 | 1 => return Ok(buf),
            kind if kind & 0x7f == xproto::GE_GENERIC_EVENT && length(&buf) != 0 => {
                return Err("Unexpected X11 variable-length event".into());
            }
            _ => {}
        }
    }
}

fn length(header: &[u8; 32]) -> u64 {
    // X11 encodes the number of four-byte units following the fixed header.
    u64::from(u32::from_ne_bytes(header[4..8].try_into().unwrap())) * 4
}

fn fixed_reply<T: TryParse>(reader: &mut impl Read) -> Result<Option<T>> {
    let buf = header(reader)?;
    if buf[0] == 0 {
        return Ok(None);
    }
    if length(&buf) != 0 {
        return Err("Invalid X11 reply size".into());
    }
    Ok(Some(T::try_parse(&buf)?.0))
}

fn screen_display(original: &str, parsed: &ParsedDisplay, screen: usize) -> String {
    // Do not reconstruct the host/protocol: IPv6, transport prefixes and host
    // names containing dots must retain the spelling supplied by the caller.
    let end = if parsed.host.starts_with('/') {
        original.len() - original.strip_prefix("unix:").unwrap_or(original).len()
            + parsed.host.len()
    } else {
        let start = original.rfind(':').map_or(0, |colon| colon + 1);
        original[start..]
            .find('.')
            .map_or(original.len(), |dot| start + dot)
    };
    format!("{}.{screen}", &original[..end])
}

fn probe_image(
    reader: &mut impl Read,
    format: &PixelFormat,
    visual: xproto::Visualid,
) -> Result<bool> {
    let reply = header(reader)?;
    if reply[0] == 0 {
        return Ok(false);
    }
    if reply[1] != format.depth
        || length(&reply) != (format.stride as u64).next_multiple_of(4)
        || u32::from_ne_bytes(reply[8..12].try_into().unwrap()) != visual
    {
        return Err("Unexpected X11 probe image format or length".into());
    }
    // The exact native capture pixel conversion must accept this root. A
    // single pixel needs at most four bytes, including scanline padding.
    format.read_row(reader, &mut [0; 4][..format.stride], &mut [0; 4])?;
    let padding = (length(&reply) - format.stride as u64) as usize;
    reader.read_exact(&mut [0; 3][..padding])?;
    Ok(true)
}

fn randr_monitors(reader: &mut impl Read) -> Result<Option<Vec<randr::MonitorInfo>>> {
    let reply = header(reader)?;
    if reply[0] == 0 {
        return Ok(None);
    }
    let bytes = usize::try_from(length(&reply))?;
    let count = u32::from_ne_bytes(reply[12..16].try_into().unwrap()) as usize;
    if bytes > MAX_MONITOR_REPLY_BYTES || count > bytes / 24 {
        return Err("X11 RANDR monitor reply exceeds the probe limit".into());
    }
    // Read records directly rather than letting server-supplied list counts
    // reserve memory before the reply has been validated.
    let mut unread = bytes;
    let mut monitors = Vec::with_capacity(count.min(MAX_MONITORS));
    for index in 0..count {
        if unread < 24 {
            return Err("Truncated X11 RANDR monitor record".into());
        }
        let mut info = [0; 24];
        reader.read_exact(&mut info)?;
        unread -= info.len();
        let outputs = usize::from(u16::from_ne_bytes([info[6], info[7]])) * 4;
        if outputs > unread {
            return Err("Truncated X11 RANDR monitor outputs".into());
        }
        let mut discard = [0; 1024];
        let mut left = outputs;
        while left != 0 {
            let take = left.min(discard.len());
            reader.read_exact(&mut discard[..take])?;
            left -= take;
        }
        unread -= outputs;
        if index < MAX_MONITORS {
            // Keep empty/off-root entries until the shared layout helper has
            // applied the same prefix limit as the native input worker.
            monitors.push(randr::MonitorInfo {
                x: i16::from_ne_bytes([info[8], info[9]]),
                y: i16::from_ne_bytes([info[10], info[11]]),
                width: u16::from_ne_bytes([info[12], info[13]]),
                height: u16::from_ne_bytes([info[14], info[15]]),
                ..Default::default()
            });
        }
    }
    if unread != 0 {
        return Err("Unexpected X11 RANDR monitor reply length".into());
    }
    Ok(Some(monitors))
}

fn probe_roots(
    socket: &mut Socket,
    setup: &xproto::Setup,
    original: &str,
    parsed: &ParsedDisplay,
) -> Result<Vec<(String, Vec<Monitor>)>> {
    let preferred = usize::from(parsed.screen);
    let screens = std::iter::once(preferred)
        .filter(|screen| *screen < setup.roots.len())
        .chain((0..setup.roots.len()).filter(|screen| *screen != preferred))
        .take(MAX_PROBE_SCREENS);
    let mut displays = Vec::new();
    let mut roots = Vec::new();
    let mut last_error = "No capturable X11 screens".to_owned();
    for index in screens {
        let screen = &setup.roots[index];
        let format = match PixelFormat::new(setup, screen, 1) {
            Ok(format) => format,
            Err(error) => {
                last_error = error.to_string();
                continue;
            }
        };
        let captured = (|| -> Result<Option<Monitor>> {
            socket.write_all(
                &Request::serialize(
                    xproto::GetGeometryRequest {
                        drawable: screen.root,
                    },
                    0,
                )
                .0,
            )?;
            socket.write_all(
                &Request::serialize(
                    xproto::GetImageRequest {
                        format: xproto::ImageFormat::Z_PIXMAP,
                        drawable: screen.root,
                        x: 0,
                        y: 0,
                        width: 1,
                        height: 1,
                        plane_mask: u32::MAX,
                    },
                    0,
                )
                .0,
            )?;
            let geometry = fixed_reply::<xproto::GetGeometryReply>(socket)?;
            let (width, height) = geometry
                .map(|geometry| (geometry.width, geometry.height))
                .unwrap_or((screen.width_in_pixels, screen.height_in_pixels));
            if !probe_image(socket, &format, screen.root_visual)? || width == 0 || height == 0 {
                return Ok(None);
            }
            Ok(Some(Monitor {
                left: 0,
                top: 0,
                width: u32::from(width),
                height: u32::from(height),
            }))
        })();
        match captured {
            Ok(Some(monitor)) => {
                roots.push(screen.root);
                displays.push((screen_display(original, parsed, index), vec![monitor]));
            }
            Ok(None) => {}
            Err(error) => {
                // Malformed or unfinished replies make this connection
                // unusable. Keep roots already validated within the budget.
                if displays.is_empty() {
                    return Err(error);
                }
                return Ok(displays);
            }
        }
    }
    if displays.is_empty() {
        return Err(last_error.into());
    }
    // Validate every root before optional metadata so a slow extension cannot
    // prevent an otherwise usable screen from appearing in the scan.
    let enrich = (|| -> Result<()> {
        socket.write_all(
            &Request::serialize(
                xproto::QueryExtensionRequest {
                    name: randr::X11_EXTENSION_NAME.as_bytes().into(),
                },
                0,
            )
            .0,
        )?;
        let Some(extension) = fixed_reply::<xproto::QueryExtensionReply>(socket)?
            .filter(|extension| extension.present)
        else {
            return Ok(());
        };
        socket.write_all(
            &Request::serialize(
                randr::QueryVersionRequest {
                    major_version: 1,
                    minor_version: 5,
                },
                extension.major_opcode,
            )
            .0,
        )?;
        if !fixed_reply::<randr::QueryVersionReply>(socket)?
            .is_some_and(|version| (version.major_version, version.minor_version) >= (1, 5))
        {
            return Ok(());
        }
        for (root, (_, monitors)) in roots.into_iter().zip(&mut displays) {
            socket.write_all(
                &Request::serialize(
                    randr::GetMonitorsRequest {
                        window: root,
                        get_active: true,
                    },
                    extension.major_opcode,
                )
                .0,
            )?;
            if let Some(active) = randr_monitors(socket)? {
                *monitors = monitor_layout(monitors[0], active);
            }
        }
        Ok(())
    })();
    // Capture is already proven. Missing/old RANDR and extension errors use
    // the live root geometry, just like the input worker's monitor fallback.
    let _ = enrich;
    Ok(displays)
}

/// Prove native capture on at most eight roots using one connection and one
/// absolute deadline. Scanning never initializes input/clipboard workers.
pub(super) fn probe_displays(
    env: &DesktopEnvironment,
    timeout: Duration,
) -> std::result::Result<Vec<(String, Vec<Monitor>)>, String> {
    let deadline = Instant::now()
        .checked_add(timeout)
        .ok_or("Invalid X11 probe timeout")?;
    let original = env.display.as_deref().ok_or("DISPLAY is not set")?;
    let parsed = parse_display(Some(original)).map_err(|error| error.to_string())?;
    let (mut socket, setup, _) =
        Socket::open_until(env, deadline).map_err(|error| error.to_string())?;
    probe_roots(&mut socket, &setup, original, &parsed).map_err(|error| error.to_string())
}

fn cursor_extension(socket: &mut Socket) -> Result<Option<u8>> {
    let query = xproto::QueryExtensionRequest {
        name: xfixes::X11_EXTENSION_NAME.as_bytes().into(),
    };
    socket.write_all(&Request::serialize(query, 0).0)?;
    let Some(extension) = fixed_reply::<xproto::QueryExtensionReply>(socket)?.filter(|e| e.present)
    else {
        return Ok(None);
    };
    let version = xfixes::QueryVersionRequest {
        client_major_version: 1,
        client_minor_version: 0,
    };
    socket.write_all(&Request::serialize(version, extension.major_opcode).0)?;
    Ok(fixed_reply::<xfixes::QueryVersionReply>(socket)?
        .filter(|v| v.major_version >= 1)
        .map(|_| extension.major_opcode))
}

struct PixelFormat {
    depth: u8,
    stride: usize,
    bytes: usize,
    little_endian: bool,
    masks: [u32; 3],
    bgrx: bool,
}

impl PixelFormat {
    fn new(setup: &xproto::Setup, screen: &xproto::Screen, width: u32) -> Result<Self> {
        let depth = screen.root_depth;
        let format = setup
            .pixmap_formats
            .iter()
            .find(|f| f.depth == depth)
            .ok_or("Missing X11 pixmap format")?;
        let visual = screen
            .allowed_depths
            .iter()
            .filter(|d| d.depth == depth)
            .flat_map(|d| &d.visuals)
            .find(|v| v.visual_id == screen.root_visual)
            .ok_or("Missing X11 root visual")?;
        let masks = [visual.blue_mask, visual.green_mask, visual.red_mask];
        if width == 0
            || depth == 0
            || depth > format.bits_per_pixel
            || !matches!(
                setup.image_byte_order,
                xproto::ImageOrder::LSB_FIRST | xproto::ImageOrder::MSB_FIRST
            )
            || visual.class != xproto::VisualClass::TRUE_COLOR
            || !matches!(format.bits_per_pixel, 16 | 24 | 32)
            || !matches!(format.scanline_pad, 8 | 16 | 32)
            || masks.contains(&0)
            || masks.iter().any(|mask| {
                let maximum = mask >> mask.trailing_zeros();
                maximum & maximum.wrapping_add(1) != 0
                    || (format.bits_per_pixel < 32 && mask >> format.bits_per_pixel != 0)
            })
            || masks[0] & masks[1] != 0
            || masks[1] & masks[2] != 0
            || masks[0] & masks[2] != 0
            || masks.iter().map(|mask| mask.count_ones()).sum::<u32>() > u32::from(depth)
        {
            return Err("Unsupported X11 root pixel format".into());
        }
        let bytes = usize::from(format.bits_per_pixel / 8);
        let pad = usize::from(format.scanline_pad / 8);
        let stride = (width as usize * bytes).next_multiple_of(pad);
        let little_endian = setup.image_byte_order == xproto::ImageOrder::LSB_FIRST;
        let bgrx = little_endian && bytes == 4 && masks == [0xff, 0xff00, 0xff0000];
        Ok(Self {
            depth,
            stride,
            bytes,
            little_endian,
            masks,
            bgrx,
        })
    }

    fn read_row(&self, reader: &mut impl Read, raw: &mut [u8], dst: &mut [u8]) -> io::Result<()> {
        if self.bgrx {
            return reader.read_exact(dst);
        }
        reader.read_exact(raw)?;
        for (src, dst) in raw.chunks_exact(self.bytes).zip(dst.as_chunks_mut::<4>().0) {
            let mut bytes = [0u8; 4];
            let pixel = if self.little_endian {
                bytes[..self.bytes].copy_from_slice(src);
                u32::from_le_bytes(bytes)
            } else {
                bytes[4 - self.bytes..].copy_from_slice(src);
                u32::from_be_bytes(bytes)
            };
            for (channel, mask) in dst.iter_mut().zip(self.masks) {
                let shift = mask.trailing_zeros();
                let max = u64::from(mask >> shift);
                *channel = ((u64::from((pixel & mask) >> shift) * 255 + max / 2) / max) as u8;
            }
            dst[3] = 255;
        }
        Ok(())
    }
}

// Fixed-point bilinear sampling at pixel centres. Destinations never upscale.
#[derive(Clone, Copy)]
struct Sample {
    first: usize,
    second: usize,
    fraction: u32,
}

impl Sample {
    fn new(index: u32, source: u32, destination: u32) -> Self {
        let pos =
            (u64::from(2 * index + 1) * u64::from(source) * 128 / u64::from(destination)) - 128;
        let first = (pos >> 8) as usize;
        Self {
            first,
            second: (first + 1).min(source as usize - 1),
            fraction: pos as u32 & 255,
        }
    }
}

fn scale_row(top: &[u8], bottom: &[u8], wy: u32, columns: &[Sample], output: &mut [u8]) {
    // Separate B, R and G into 16-bit lanes to blend all three channels
    // with a single multiply, without carrying over to an adjacent channel.
    fn unpack(bytes: [u8; 4]) -> u64 {
        let pixel = u64::from(u32::from_le_bytes(bytes));
        (pixel | (pixel << 24)) & 0xff_00ff_00ff
    }
    fn blend(left: u64, right: u64, weight: u32) -> u64 {
        ((left * u64::from(256 - weight) + right * u64::from(weight) + 0x80_0080_0080) >> 8)
            & 0xff_00ff_00ff
    }
    let top = top.as_chunks::<4>().0;
    let bottom = bottom.as_chunks::<4>().0;
    for (sample, pixel) in columns.iter().zip(output.as_chunks_mut::<4>().0) {
        let row = |line: &[[u8; 4]]| {
            blend(
                unpack(line[sample.first]),
                unpack(line[sample.second]),
                sample.fraction,
            )
        };
        let color = blend(row(top), row(bottom), wy);
        *pixel = ((color | (color >> 24)) as u32 | 0xff00_0000).to_le_bytes();
    }
}

struct Image {
    source: Monitor,
    width: u32,
    height: u32,
    format: PixelFormat,
    columns: Vec<Sample>,
    raw: Vec<u8>,
    previous: Vec<u8>,
    current: Vec<u8>,
}

impl Image {
    fn new(source: Monitor, width: u32, height: u32, format: PixelFormat) -> Result<Self> {
        if width == 0
            || height == 0
            || width > source.width
            || height > source.height
            || u64::from(width) * u64::from(height) * 4 > MAX_RAW_BYTES as u64
        {
            return Err("Invalid X11 capture size".into());
        }
        let scaled = (source.width, source.height) != (width, height);
        let columns = if scaled {
            (0..width)
                .map(|x| Sample::new(x, source.width, width))
                .collect()
        } else {
            Vec::new()
        };
        let row = if scaled { source.width as usize * 4 } else { 0 };
        let raw = if format.bgrx {
            Vec::new()
        } else {
            vec![0; format.stride]
        };
        Ok(Self {
            source,
            width,
            height,
            format,
            columns,
            raw,
            previous: vec![0; row],
            current: vec![0; row],
        })
    }

    fn read(&mut self, reader: &mut impl Read, pixels: &mut Vec<u8>) -> Result<()> {
        let reply = header(reader)?;
        let data_bytes = self.format.stride as u64 * u64::from(self.source.height);
        if reply[0] == 0 {
            return Err(format!("X11 GetImage failed (error {})", reply[1]).into());
        }
        if reply[1] != self.format.depth || length(&reply) != data_bytes.next_multiple_of(4) {
            return Err("Unexpected X11 image depth or length".into());
        }
        let stride = self.width as usize * 4;
        pixels.resize(stride * self.height as usize, 0);
        if self.columns.is_empty() {
            if self.format.bgrx {
                reader.read_exact(pixels)?;
                for pixel in pixels.as_chunks_mut::<4>().0 {
                    pixel[3] = 255;
                }
            } else {
                for row in pixels.chunks_exact_mut(stride) {
                    self.format.read_row(reader, &mut self.raw, row)?;
                }
            }
        } else {
            let mut next = 0;
            for (y, row) in pixels.chunks_exact_mut(stride).enumerate() {
                let sample = Sample::new(y as u32, self.source.height, self.height);
                while next <= sample.second {
                    std::mem::swap(&mut self.previous, &mut self.current);
                    self.format
                        .read_row(reader, &mut self.raw, &mut self.current)?;
                    next += 1;
                }
                let top = if sample.first == sample.second {
                    &self.current
                } else {
                    &self.previous
                };
                scale_row(top, &self.current, sample.fraction, &self.columns, row);
            }
            // At strong reductions, the last sample precedes the final row.
            // Consume those rows before the pipelined cursor reply.
            for _ in next..self.source.height as usize {
                self.format
                    .read_row(reader, &mut self.raw, &mut self.current)?;
            }
        }
        let padding = (length(&reply) - data_bytes) as usize;
        reader.read_exact(&mut [0; 3][..padding])?;
        Ok(())
    }

    fn overlay(&self, pixels: &mut [u8], cursor: &xfixes::GetCursorImageReply) {
        let left = i32::from(cursor.x) - i32::from(cursor.xhot) - self.source.left;
        let top = i32::from(cursor.y) - i32::from(cursor.yhot) - self.source.top;
        let bounds = |offset: i32, size: u16, source: u32, output: u32| {
            let project = |p: i32| p.clamp(0, source as i32) as u32 * output / source;
            project(offset)..project(offset + i32::from(size))
        };
        let columns = bounds(left, cursor.width, self.source.width, self.width);
        let rows = bounds(top, cursor.height, self.source.height, self.height);
        for y in rows {
            let cy = ((y + 1) * self.source.height - 1) / self.height;
            for x in columns.clone() {
                let cx = ((x + 1) * self.source.width - 1) / self.width;
                let src = (cy as i32 - top) as usize * usize::from(cursor.width)
                    + (cx as i32 - left) as usize;
                let color = cursor.cursor_image[src].to_le_bytes();
                let dst = (y * self.width + x) as usize * 4;
                // XFixes returns premultiplied ARGB.
                let inverse = 255 - u16::from(color[3]);
                for i in 0..3 {
                    let background = (u16::from(pixels[dst + i]) * inverse + 127) / 255;
                    pixels[dst + i] = color[i].saturating_add(background as u8);
                }
            }
        }
    }
}

pub(super) struct X11Capture {
    reader: BufReader<Socket>,
    request: Vec<u8>,
    image: Image,
    cursor: bool,
    multiple_screens: bool,
    cursor_buf: Vec<u8>,
}

impl X11Capture {
    pub(super) fn start(
        env: &DesktopEnvironment,
        source: Monitor,
        width: u32,
        height: u32,
    ) -> Result<Self> {
        let (mut socket, setup, screen) = Socket::open(env)?;
        let screen = setup.roots.get(screen).ok_or("X11 screen is unavailable")?;
        let get_image = xproto::GetImageRequest {
            format: xproto::ImageFormat::Z_PIXMAP,
            drawable: screen.root,
            x: source.left.try_into()?,
            y: source.top.try_into()?,
            width: source.width.try_into()?,
            height: source.height.try_into()?,
            plane_mask: u32::MAX,
        };
        let format = PixelFormat::new(&setup, screen, source.width)?;
        let image = Image::new(source, width, height, format)?;
        let mut request = Request::serialize(get_image, 0).0;
        let multiple_screens = setup.roots.len() > 1;
        let cursor = cursor_extension(&mut socket)?;
        if let Some(opcode) = cursor {
            // XFixes coordinates refer to the active screen. With multiple
            // roots, check whether that screen matches the chosen DISPLAY.
            if multiple_screens {
                let query = xproto::QueryPointerRequest {
                    window: screen.root,
                };
                request.extend(Request::serialize(query, 0).0);
            }
            request.extend(Request::serialize(xfixes::GetCursorImageRequest, opcode).0);
        }
        Ok(Self {
            reader: BufReader::with_capacity(256 * 1024, socket),
            request,
            image,
            cursor: cursor.is_some(),
            multiple_screens,
            cursor_buf: Vec::new(),
        })
    }

    pub(super) fn read_frame(&mut self, pixels: &mut Vec<u8>) -> Result<()> {
        let socket = self.reader.get_mut();
        socket.deadline = Instant::now() + TIMEOUT;
        socket.write_all(&self.request)?;
        self.image.read(&mut self.reader, pixels)?;
        if self.cursor {
            let visible = !self.multiple_screens
                || fixed_reply::<xproto::QueryPointerReply>(&mut self.reader)?
                    .is_some_and(|q| q.same_screen);
            let reply = header(&mut self.reader)?;
            if reply[0] == 0 {
                return Ok(());
            }
            let len = usize::try_from(length(&reply))?;
            // Validate both dimensions before x11rb allocates the pixel list.
            let width = usize::from(u16::from_ne_bytes([reply[12], reply[13]]));
            let height = usize::from(u16::from_ne_bytes([reply[14], reply[15]]));
            if width * height > MAX_CURSOR_PIXELS || len != width * height * 4 {
                return Err("Invalid X11 cursor size".into());
            }
            self.cursor_buf.resize(32 + len, 0);
            self.cursor_buf[..32].copy_from_slice(&reply);
            self.reader.read_exact(&mut self.cursor_buf[32..])?;
            if visible
                && let Ok((cursor, _)) = xfixes::GetCursorImageReply::try_parse(&self.cursor_buf)
            {
                self.image.overlay(pixels, &cursor);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use x11rb::x11_utils::Serialize;

    fn monitor(width: u32, height: u32) -> Monitor {
        Monitor {
            left: 256,
            top: 64,
            width,
            height,
        }
    }

    fn bgrx(width: u32) -> PixelFormat {
        PixelFormat {
            depth: 24,
            stride: width as usize * 4,
            bytes: 4,
            little_endian: true,
            masks: [0xff, 0xff00, 0xff0000],
            bgrx: true,
        }
    }

    fn frame(depth: u8, data: Vec<u8>) -> Vec<u8> {
        xproto::GetImageReply {
            depth,
            data,
            ..Default::default()
        }
        .serialize()
    }

    fn setup(screens: usize) -> xproto::Setup {
        xproto::Setup {
            status: 1,
            protocol_major_version: 11,
            image_byte_order: xproto::ImageOrder::LSB_FIRST,
            pixmap_formats: vec![xproto::Format {
                depth: 24,
                bits_per_pixel: 32,
                scanline_pad: 32,
            }],
            roots: (0..screens)
                .map(|screen| xproto::Screen {
                    root: 100 + screen as u32,
                    root_visual: 200 + screen as u32,
                    root_depth: 24,
                    width_in_pixels: 640,
                    height_in_pixels: 480,
                    allowed_depths: vec![xproto::Depth {
                        depth: 24,
                        visuals: vec![xproto::Visualtype {
                            visual_id: 200 + screen as u32,
                            class: xproto::VisualClass::TRUE_COLOR,
                            red_mask: 0xff0000,
                            green_mask: 0xff00,
                            blue_mask: 0xff,
                            ..Default::default()
                        }],
                    }],
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        }
    }

    fn probe_test_guard() -> std::sync::MutexGuard<'static, ()> {
        // Production permits must stay at four; serialize fake servers so the
        // test runner itself does not consume every connection setup permit.
        static PROBES: std::sync::Mutex<()> = std::sync::Mutex::new(());
        PROBES.lock().unwrap_or_else(|error| error.into_inner())
    }

    fn request(server: &mut TcpStream) -> Vec<u8> {
        let mut header = [0; 4];
        server.read_exact(&mut header).unwrap();
        let len = usize::from(u16::from_ne_bytes([header[2], header[3]])) * 4;
        assert!((4..=4096).contains(&len));
        let mut request = vec![0; len];
        request[..4].copy_from_slice(&header);
        server.read_exact(&mut request[4..]).unwrap();
        request
    }

    fn reply(server: &mut TcpStream, value: &impl Serialize) {
        let mut bytes = Vec::new();
        value.serialize_into(&mut bytes);
        // Some generated fixed-reply serializers omit trailing wire padding.
        bytes.resize(bytes.len().max(32), 0);
        server.write_all(&bytes).unwrap();
    }

    fn serve_probe(
        mut setup: xproto::Setup,
        preferred: usize,
        respond: impl FnOnce(&mut TcpStream) + Send + 'static,
    ) -> (DesktopEnvironment, thread::JoinHandle<()>) {
        let listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let environment = DesktopEnvironment {
            display: Some(format!("tcp/127.0.0.1:{}.{preferred}", port - 6000)),
            home: None,
            xauthority: None,
            ..Default::default()
        };
        let worker = thread::spawn(move || {
            let (mut server, _) = listener.accept().unwrap();
            server.set_nodelay(true).unwrap();
            server
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            server
                .set_write_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            let mut hello = [0; 12];
            server.read_exact(&mut hello).unwrap();
            let name = usize::from(u16::from_ne_bytes([hello[6], hello[7]]));
            let data = usize::from(u16::from_ne_bytes([hello[8], hello[9]]));
            server
                .read_exact(&mut vec![
                    0;
                    name.next_multiple_of(4) + data.next_multiple_of(4)
                ])
                .unwrap();
            setup.length = ((setup.serialize().len() - 8) / 4) as u16;
            server.write_all(&setup.serialize()).unwrap();
            respond(&mut server);
        });
        (environment, worker)
    }

    fn root_requests(server: &mut TcpStream, root: u32, capturable: bool) {
        let geometry = request(server);
        assert_eq!(geometry[0], xproto::GET_GEOMETRY_REQUEST);
        assert_eq!(u32::from_ne_bytes(geometry[4..8].try_into().unwrap()), root);
        let image = request(server);
        assert_eq!(image[0], xproto::GET_IMAGE_REQUEST);
        assert_eq!(image[1], u8::from(xproto::ImageFormat::Z_PIXMAP));
        assert_eq!(u32::from_ne_bytes(image[4..8].try_into().unwrap()), root);
        assert_eq!(u16::from_ne_bytes(image[12..14].try_into().unwrap()), 1);
        assert_eq!(u16::from_ne_bytes(image[14..16].try_into().unwrap()), 1);
        reply(
            server,
            &xproto::GetGeometryReply {
                depth: 24,
                root,
                width: 800 + (root - 100) as u16,
                height: 600,
                ..Default::default()
            },
        );
        if capturable {
            server
                .write_all(
                    &xproto::GetImageReply {
                        depth: 24,
                        visual: root + 100,
                        data: vec![1, 2, 3, 0],
                        ..Default::default()
                    }
                    .serialize(),
                )
                .unwrap();
        } else {
            let mut error = [0; 32];
            error[1] = 8; // BadMatch: a successful setup is not proof of capture.
            server.write_all(&error).unwrap();
        }
    }

    fn no_randr(server: &mut TcpStream) {
        let extension = request(server);
        assert_eq!(extension[0], xproto::QUERY_EXTENSION_REQUEST);
        assert_eq!(&extension[8..13], b"RANDR");
        reply(server, &xproto::QueryExtensionReply::default());
    }

    #[test]
    fn probe_requires_capture_and_prioritizes_the_requested_canonical_screen() {
        let _guard = probe_test_guard();
        let (environment, worker) = serve_probe(setup(3), 1, |server| {
            root_requests(server, 101, true);
            root_requests(server, 100, false);
            root_requests(server, 102, true);
            no_randr(server);
        });
        let displays = probe_displays(&environment, Duration::from_secs(1)).unwrap();
        worker.join().unwrap();
        assert_eq!(displays.len(), 2);
        assert_eq!(displays[0].0, *environment.display.as_ref().unwrap());
        assert!(displays[1].0.ends_with(".2"));
        assert_eq!(displays[0].1.len(), 1);
        assert_eq!(
            (displays[0].1[0].width, displays[0].1[0].height),
            (801, 600)
        );
        assert_eq!((displays[0].1[0].left, displays[0].1[0].top), (0, 0));
        assert!(environment.selected_backend.lock().unwrap().is_none());
    }

    #[test]
    fn probe_limits_roots_to_eight_including_a_requested_later_screen() {
        let _guard = probe_test_guard();
        let (environment, worker) = serve_probe(setup(10), 9, |server| {
            for root in std::iter::once(109).chain(100..107) {
                root_requests(server, root, true);
            }
            no_randr(server);
        });
        let displays = probe_displays(&environment, Duration::from_secs(1)).unwrap();
        worker.join().unwrap();
        assert_eq!(displays.len(), MAX_PROBE_SCREENS);
        assert!(displays[0].0.ends_with(".9"));
        assert!(displays[7].0.ends_with(".6"));
    }

    #[test]
    fn probe_uses_active_randr_monitor_coordinates_when_supported() {
        let _guard = probe_test_guard();
        let (environment, worker) = serve_probe(setup(1), 0, |server| {
            root_requests(server, 100, true);
            assert_eq!(request(server)[0], xproto::QUERY_EXTENSION_REQUEST);
            reply(
                server,
                &xproto::QueryExtensionReply {
                    present: true,
                    major_opcode: 128,
                    ..Default::default()
                },
            );
            assert_eq!(request(server)[..2], [128, randr::QUERY_VERSION_REQUEST]);
            server
                .write_all(
                    &randr::QueryVersionReply {
                        major_version: 1,
                        minor_version: 5,
                        ..Default::default()
                    }
                    .serialize(),
                )
                .unwrap();
            let monitors = request(server);
            assert_eq!(monitors[..2], [128, randr::GET_MONITORS_REQUEST]);
            assert_eq!(monitors[8], 1);
            let mut reply = randr::GetMonitorsReply {
                monitors: vec![
                    randr::MonitorInfo {
                        x: 300,
                        y: 50,
                        width: 300,
                        height: 200,
                        outputs: vec![17],
                        ..Default::default()
                    },
                    randr::MonitorInfo::default(),
                    randr::MonitorInfo {
                        x: -300,
                        width: 300,
                        height: 200,
                        ..Default::default()
                    },
                    randr::MonitorInfo {
                        x: 799,
                        width: 2,
                        height: 200,
                        ..Default::default()
                    },
                    randr::MonitorInfo {
                        x: 0,
                        width: 800,
                        height: 600,
                        ..Default::default()
                    },
                ],
                ..Default::default()
            };
            reply.length = ((reply.serialize().len() - 32) / 4) as u32;
            server.write_all(&reply.serialize()).unwrap();
        });
        let displays = probe_displays(&environment, Duration::from_secs(1)).unwrap();
        worker.join().unwrap();
        assert_eq!(displays[0].1.len(), 2);
        let first = displays[0].1[0];
        assert_eq!(
            (first.left, first.top, first.width, first.height),
            (300, 50, 300, 200)
        );
    }

    #[test]
    fn probe_rejects_setup_only_servers_and_invalid_root_formats() {
        let _guard = probe_test_guard();
        let (environment, worker) = serve_probe(setup(1), 0, |server| {
            root_requests(server, 100, false);
        });
        assert!(probe_displays(&environment, Duration::from_secs(1)).is_err());
        worker.join().unwrap();

        let mut invalid = setup(1);
        invalid.roots[0].allowed_depths[0].visuals[0].class = xproto::VisualClass::PSEUDO_COLOR;
        let (environment, worker) = serve_probe(invalid, 0, |_| {});
        assert!(probe_displays(&environment, Duration::from_secs(1)).is_err());
        worker.join().unwrap();
    }

    #[test]
    fn probe_validates_small_image_depth_length_and_visual_before_reading_pixels() {
        let setup = setup(1);
        let format = PixelFormat::new(&setup, &setup.roots[0], 1).unwrap();
        for reply in [
            xproto::GetImageReply {
                depth: 16,
                visual: 200,
                data: vec![0; 4],
                ..Default::default()
            },
            xproto::GetImageReply {
                depth: 24,
                visual: 200,
                data: vec![0; 8],
                ..Default::default()
            },
            xproto::GetImageReply {
                depth: 24,
                visual: 999,
                data: vec![0; 4],
                ..Default::default()
            },
        ] {
            let bytes = reply.serialize();
            let mut reader = bytes.as_slice();
            assert!(probe_image(&mut reader, &format, 200).is_err());
            assert_eq!(reader.len(), bytes.len() - 32);
        }
    }

    #[test]
    fn probe_rejects_invalid_native_channel_masks_and_byte_order() {
        for masks in [
            [0, 0xff00, 0xff0000],
            [0xff, 0xff, 0xff0000],
            [0x55, 0xff00, 0xff0000],
        ] {
            let mut setup = setup(1);
            let visual = &mut setup.roots[0].allowed_depths[0].visuals[0];
            visual.blue_mask = masks[0];
            visual.green_mask = masks[1];
            visual.red_mask = masks[2];
            assert!(PixelFormat::new(&setup, &setup.roots[0], 1).is_err());
        }
        let mut setup = setup(1);
        setup.image_byte_order = xproto::ImageOrder::from(2u8);
        assert!(PixelFormat::new(&setup, &setup.roots[0], 1).is_err());
    }

    #[test]
    fn randr_counts_and_reply_allocations_are_bounded() {
        for (units, count) in [(u32::MAX, 1), (6, u32::MAX), (0, 1)] {
            let mut bytes = [0; 32];
            bytes[0] = 1;
            bytes[4..8].copy_from_slice(&units.to_ne_bytes());
            bytes[12..16].copy_from_slice(&count.to_ne_bytes());
            assert!(randr_monitors(&mut bytes.as_slice()).is_err());
        }
    }

    #[test]
    fn discovery_and_native_worker_keep_indices_after_invalid_randr_entries() {
        let root = Monitor {
            left: 0,
            top: 0,
            width: 1024,
            height: 480,
        };
        let mut candidates = vec![
            randr::MonitorInfo {
                x: -1,
                width: 100,
                height: 100,
                ..Default::default()
            },
            randr::MonitorInfo::default(),
        ];
        candidates.extend((0..MAX_MONITORS).map(|index| randr::MonitorInfo {
            x: 100 + index as i16 * 2,
            width: 2,
            height: 480,
            ..Default::default()
        }));
        let mut reply = randr::GetMonitorsReply {
            monitors: candidates,
            ..Default::default()
        };
        reply.length = ((reply.serialize().len() - 32) / 4) as u32;
        let trailing = frame(24, vec![1, 2, 3, 0]);
        let bytes = [reply.serialize(), trailing.clone()].concat();
        let mut reader = bytes.as_slice();
        let discovered = monitor_layout(root, randr_monitors(&mut reader).unwrap().unwrap());
        // Desktop::monitors passes the native x11rb records through this same
        // helper; capture and pointer actions then select index - 1 from it.
        let native = monitor_layout(root, reply.monitors);
        let rectangles = |monitors: &[Monitor]| {
            monitors
                .iter()
                .map(|monitor| (monitor.left, monitor.top, monitor.width, monitor.height))
                .collect::<Vec<_>>()
        };
        assert_eq!(rectangles(&discovered), rectangles(&native));
        assert_eq!(discovered.len(), MAX_MONITORS - 2);
        assert_eq!(discovered[0].left, 100);
        assert_eq!(discovered[1].left, 102);
        assert_eq!(
            discovered.last().unwrap().left,
            100 + (MAX_MONITORS as i32 - 3) * 2
        );
        // Extra records beyond the shared prefix limit must still be consumed
        // so the next protocol reply remains aligned.
        assert_eq!(reader, trailing.as_slice());
    }

    #[test]
    fn setup_list_counts_are_validated_before_protocol_allocations() {
        let bytes = setup(2).serialize();
        assert!(validate_setup(&bytes[8..]).is_ok());
        assert!(validate_setup(&bytes[8..bytes.len() - 1]).is_err());
        let mut invalid = bytes.clone();
        // First root follows the setup header and single eight-byte format.
        invalid[48 + 39] = u8::MAX;
        assert!(validate_setup(&invalid[8..]).is_err());
        let mut invalid = bytes.clone();
        invalid[48 + 40 + 2..48 + 40 + 4].copy_from_slice(&u16::MAX.to_ne_bytes());
        assert!(validate_setup(&invalid[8..]).is_err());
        assert!(validate_setup(&setup(0).serialize()[8..]).is_err());
    }

    #[test]
    fn canonical_screen_names_preserve_hosts_transports_and_ipv6() {
        for (original, canonical) in [
            (":20", ":20.3"),
            (":20.5", ":20.3"),
            ("tcp/example.test:42.5", "tcp/example.test:42.3"),
            ("[2001:db8::1]:42.5", "[2001:db8::1]:42.3"),
            ("unix/host.name:7.1", "unix/host.name:7.3"),
        ] {
            let parsed = parse_display(Some(original)).unwrap();
            assert_eq!(screen_display(original, &parsed, 3), canonical);
        }
    }

    #[test]
    fn expired_probe_budget_returns_without_opening_a_connection() {
        let environment = DesktopEnvironment {
            display: Some("tcp/127.0.0.1:0".into()),
            ..Default::default()
        };
        let start = Instant::now();
        assert!(probe_displays(&environment, Duration::ZERO).is_err());
        assert!(start.elapsed() < Duration::from_millis(100));
    }

    #[test]
    fn probe_deadline_covers_all_roots_and_closes_a_stalled_read() {
        let _guard = probe_test_guard();
        let (first_done, first_received) = mpsc::channel();
        let (environment, worker) = serve_probe(setup(2), 0, move |server| {
            root_requests(server, 100, true);
            first_done.send(()).unwrap();
            assert_eq!(request(server)[0], xproto::GET_GEOMETRY_REQUEST);
            assert_eq!(request(server)[0], xproto::GET_IMAGE_REQUEST);
            // The capture connection must close when the shared deadline
            // expires; no worker may keep reading for the normal three seconds.
            assert_eq!(server.read(&mut [0; 1]).unwrap(), 0);
        });
        let start = Instant::now();
        let displays = probe_displays(&environment, Duration::from_millis(250)).unwrap();
        let elapsed = start.elapsed();
        worker.join().unwrap();
        first_received.try_recv().unwrap();
        assert_eq!(displays.len(), 1);
        assert!(elapsed >= Duration::from_millis(200), "{elapsed:?}");
        assert!(elapsed < Duration::from_secs(1), "{elapsed:?}");
    }

    #[test]
    fn probe_handshake_worker_exits_at_the_same_deadline() {
        let _guard = probe_test_guard();
        let listener = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let environment = DesktopEnvironment {
            display: Some(format!("tcp/127.0.0.1:{}", port - 6000)),
            home: None,
            xauthority: None,
            ..Default::default()
        };
        let worker = thread::spawn(move || {
            let (mut server, _) = listener.accept().unwrap();
            server
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            server.read_exact(&mut [0; 12]).unwrap();
            server.write_all(&[1, 0]).unwrap();
            assert_eq!(server.read(&mut [0; 1]).unwrap(), 0);
        });
        let start = Instant::now();
        assert!(probe_displays(&environment, Duration::from_millis(80)).is_err());
        worker.join().unwrap();
        assert!(start.elapsed() < Duration::from_secs(1));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn unix_socket_backlog_exhaustion_does_not_block_connect() {
        use std::os::linux::net::SocketAddrExt;
        use std::os::unix::net::{SocketAddr, UnixListener};

        let path = format!(
            "winmng-x11-probe-{}-{:?}",
            std::process::id(),
            thread::current().id()
        );
        let address = SocketAddr::from_abstract_name(path.as_bytes()).unwrap();
        let listener = UnixListener::bind_addr(&address).unwrap();
        assert_eq!(unsafe { libc::listen(listener.as_raw_fd(), 0) }, 0);
        let _queued = connect_unix(&path, true, Instant::now() + Duration::from_secs(1)).unwrap();
        let start = Instant::now();
        let error = connect_unix(&path, true, start + Duration::from_millis(50)).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
        assert!(start.elapsed() < Duration::from_millis(250));
    }

    #[test]
    fn first_frame_pins_the_provider_and_does_not_prefetch_during_ack_wait() {
        let environment = DesktopEnvironment {
            display: Some(":42".into()),
            ..Default::default()
        };
        let mut viewer =
            super::super::Capturer::new_backend_in(1, 1.0, "x11", &environment, None).unwrap();
        viewer.automatic = true;
        viewer.fallbacks.push_back("wayland".into());
        viewer.width = 1;
        viewer.height = 1;
        let (client, mut server) = std::os::unix::net::UnixStream::pair().unwrap();
        let (stream, _) = DefaultStream::from_unix_stream(client).unwrap();
        let request = Request::serialize(xproto::GetImageRequest::default(), 0).0;
        viewer.x11 = Some(X11Capture {
            reader: BufReader::new(Socket {
                stream,
                deadline: Instant::now(),
            }),
            request: request.clone(),
            image: Image::new(monitor(1, 1), 1, 1, bgrx(1)).unwrap(),
            cursor: false,
            multiple_screens: false,
            cursor_buf: Vec::new(),
        });
        server.write_all(&frame(24, vec![10, 20, 30, 0])).unwrap();
        assert_eq!(viewer.frame().unwrap(), (&[10, 20, 30, 255][..], 1, 1));
        assert!(viewer.fallbacks.is_empty());
        assert_eq!(
            environment.selected_backend.lock().unwrap().as_deref(),
            Some("x11")
        );
        server.set_nonblocking(true).unwrap();
        let mut sent = [0; 64];
        let count = server.read(&mut sent).unwrap();
        assert_eq!(&sent[..count], request);
    }

    #[test]
    fn downscaling_consumes_the_entire_reply_and_keeps_later_frames_aligned() {
        let mut image = Image::new(monitor(2, 6), 1, 1, bgrx(2)).unwrap();
        let mut data = vec![0; 48];
        data[16..32].copy_from_slice(&[
            0, 80, 220, 0, 40, 60, 200, 0, 80, 40, 180, 0, 120, 20, 160, 0,
        ]);
        let mut event = [0; 32];
        event[0] = xproto::MAPPING_NOTIFY_EVENT;
        let bytes = [frame(24, data), event.to_vec(), frame(24, vec![255; 48])].concat();
        let mut stream = bytes.as_slice();
        let mut pixels = Vec::new();
        image.read(&mut stream, &mut pixels).unwrap();
        assert_eq!(pixels, [60, 50, 190, 255]);
        image.read(&mut stream, &mut pixels).unwrap();
        assert_eq!(pixels, [255; 4]);
        assert!(stream.is_empty());
    }

    #[test]
    fn reads_padded_big_endian_rgb565_rows_as_opaque_bgra() {
        let format = PixelFormat {
            depth: 16,
            stride: 4,
            bytes: 2,
            little_endian: false,
            masks: [0x1f, 0x7e0, 0xf800],
            bgrx: false,
        };
        let mut image = Image::new(monitor(1, 2), 1, 2, format).unwrap();
        let bytes = frame(16, vec![0xf8, 0, 9, 9, 0x07, 0xff, 8, 8]);
        let mut pixels = Vec::new();
        image.read(&mut bytes.as_slice(), &mut pixels).unwrap();
        assert_eq!(pixels, [0, 0, 255, 255, 255, 255, 0, 255]);
    }

    #[test]
    fn image_length_depth_and_pixel_budget_are_enforced() {
        let source = monitor(7680, 4320);
        assert!(Image::new(source, 7680, 4320, bgrx(7680)).is_err());
        assert!(Image::new(source, 1280, 720, bgrx(7680)).is_ok());
        let mut image = Image::new(monitor(2, 1), 2, 1, bgrx(2)).unwrap();
        let mut pixels = Vec::new();
        for invalid in [
            frame(16, vec![0; 8]),
            frame(24, vec![0; 4]),
            frame(24, vec![0; 8])[..39].to_vec(),
        ] {
            assert!(image.read(&mut invalid.as_slice(), &mut pixels).is_err());
        }
        image
            .read(
                &mut frame(24, vec![1, 2, 3, 0, 4, 5, 6, 0]).as_slice(),
                &mut pixels,
            )
            .unwrap();
        assert_eq!(pixels, [1, 2, 3, 255, 4, 5, 6, 255]);
    }

    #[test]
    fn cursor_respects_monitor_offset_hotspot_clipping_and_premultiplied_alpha() {
        let image = Image::new(monitor(4, 2), 2, 1, bgrx(4)).unwrap();
        let mut pixels = [10, 20, 30, 255, 40, 50, 60, 255];
        let mut cursor = xfixes::GetCursorImageReply {
            x: 256,
            y: 64,
            xhot: 1,
            yhot: 0,
            width: 3,
            height: 2,
            cursor_image: vec![0, 0, 0, 0, 0, 0x80800000],
            ..Default::default()
        };
        image.overlay(&mut pixels, &cursor);
        assert_eq!(pixels, [5, 10, 143, 255, 40, 50, 60, 255]);
        cursor.x = 100;
        image.overlay(&mut pixels, &cursor);
        assert_eq!(pixels, [5, 10, 143, 255, 40, 50, 60, 255]);
    }

    #[test]
    fn stalled_partial_reply_expires() {
        let (client, mut server) = std::os::unix::net::UnixStream::pair().unwrap();
        let (stream, _) = DefaultStream::from_unix_stream(client).unwrap();
        server.write_all(&[1, 24]).unwrap();
        let mut socket = Socket {
            stream,
            deadline: Instant::now() + Duration::from_millis(30),
        };
        let error = socket.read_exact(&mut [0; 32]).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
    }
}
