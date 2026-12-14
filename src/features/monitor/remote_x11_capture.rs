//! One independent, on-demand X11 stream per viewer. Use x11rb's protocol
//! types directly so GetImage can be read into the output buffer or two
//! scanlines without allocating and copying a full unscaled reply each frame.
use super::{DesktopEnvironment, MAX_RAW_BYTES, Monitor};
use std::{
    fs::OpenOptions,
    io::{self, BufReader, Read, Write},
    net::{TcpStream, ToSocketAddrs},
    os::{fd::AsRawFd, unix::fs::OpenOptionsExt},
    path::PathBuf,
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};
use x11rb::{
    protocol::{xfixes, xproto},
    reexports::x11rb_protocol::{
        connect::Connect,
        parse_display::{ConnectAddress, parse_display},
        xauth::Family,
    },
    rust_connection::{DefaultStream, Stream},
    x11_utils::{Request, TryParse},
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
const TIMEOUT: Duration = Duration::from_secs(3);
const MAX_CURSOR_PIXELS: usize = 512 * 512;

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
        // DNS resolution and Unix socket connect can block before the stream
        // becomes nonblocking. Bound both the wait and any outstanding opens.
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
                let result = Self::connect(&env).map_err(|e| e.to_string());
                drop(permit);
                let _ = sender.send(result);
            })?;
        Ok(receiver
            .recv_timeout(TIMEOUT)
            .map_err(|_| "X11 connection setup timed out")??)
    }

    fn connect(env: &DesktopEnvironment) -> Result<(Self, xproto::Setup, usize)> {
        let deadline = Instant::now() + TIMEOUT;
        let display = parse_display(Some(env.display.as_deref().ok_or("DISPLAY is not set")?))?;
        let screen = usize::from(display.screen);
        let mut last = io::Error::other("No X11 display address");
        for address in display.connect_instruction() {
            let stream = match &address {
                ConnectAddress::Hostname(host, port) => {
                    let mut connected = None;
                    for endpoint in (*host, *port).to_socket_addrs()?.take(8) {
                        let timeout = deadline.saturating_duration_since(Instant::now());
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
                _ => DefaultStream::connect(&address),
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
            loop {
                let buf = handshake.buffer();
                let len = buf.len();
                if len == 0 {
                    return Err("Empty X11 setup response".into());
                }
                socket.read_exact(buf)?;
                if handshake.advance(len) {
                    return Ok((socket, handshake.into_setup()?, screen));
                }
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
            let remaining = self.deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "X11 server timed out",
                ));
            }
            match operation() {
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                result => return result,
            }
            // The socket is nonblocking. All reads and writes for one frame
            // share a deadline even if the server delivers partial replies.
            if unsafe { libc::poll(&mut fd, 1, remaining.as_millis().max(1) as i32) } < 0 {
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
            .flat_map(|d| &d.visuals)
            .find(|v| v.visual_id == screen.root_visual)
            .ok_or("Missing X11 root visual")?;
        let masks = [visual.blue_mask, visual.green_mask, visual.red_mask];
        if visual.class != xproto::VisualClass::TRUE_COLOR
            || !matches!(format.bits_per_pixel, 16 | 24 | 32)
            || !matches!(format.scanline_pad, 8 | 16 | 32)
            || masks.contains(&0)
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
