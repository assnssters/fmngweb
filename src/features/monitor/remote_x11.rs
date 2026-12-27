//! Bounded native X11 connection and selection owner. No external input or
//! clipboard processes, and no process-wide DISPLAY/XAUTHORITY mutation.
use super::{DesktopEnvironment, Monitor};
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet},
    fs::File,
    io::{self, IoSlice, Read},
    net::{TcpStream, ToSocketAddrs},
    os::fd::AsRawFd,
    path::PathBuf,
    sync::{Arc, Mutex, OnceLock, mpsc},
    thread,
    time::{Duration, Instant},
};
use x11rb::{
    COPY_DEPTH_FROM_PARENT, CURRENT_TIME, NONE,
    connection::{Connection, RequestConnection},
    protocol::{Event, randr, xproto::*, xtest},
    reexports::x11rb_protocol::{
        parse_display::{ConnectAddress, parse_display},
        xauth::Family,
    },
    rust_connection::{DefaultStream, PollMode, RustConnection, Stream},
    utils::RawFdContainer,
    wrapper::ConnectionExt as _,
};

const CLIPBOARD_LIMIT: usize = 4 * 1024 * 1024;
const MAX_WORKERS: usize = 8;
const IO_TIMEOUT: Duration = Duration::from_millis(700);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(3);
const SELECTION_TIMEOUT: Duration = Duration::from_millis(900);
const CHUNK: usize = 64 * 1024;
pub(super) const MAX_MONITORS: usize = 256;
pub(super) const MAX_MONITOR_REPLY_BYTES: usize = 64 * 1024;
type XResult<T> = Result<T, String>;
type Reply<T> = mpsc::SyncSender<XResult<T>>;

/// Discovery, capture and input must assign the same indices to RANDR's
/// ordered records, including when an invalid record precedes a valid one.
pub(super) fn monitor_layout(
    root: Monitor,
    candidates: impl IntoIterator<Item = randr::MonitorInfo>,
) -> Vec<Monitor> {
    let mut monitors: Vec<_> = candidates
        .into_iter()
        .take(MAX_MONITORS)
        .filter(|monitor| {
            monitor.width != 0
                && monitor.height != 0
                && monitor.x >= 0
                && monitor.y >= 0
                && u32::from(monitor.x as u16) + u32::from(monitor.width) <= root.width
                && u32::from(monitor.y as u16) + u32::from(monitor.height) <= root.height
        })
        .map(|monitor| Monitor {
            left: i32::from(monitor.x),
            top: i32::from(monitor.y),
            width: u32::from(monitor.width),
            height: u32::from(monitor.height),
        })
        .collect();
    if monitors.is_empty() && root.width != 0 && root.height != 0 {
        monitors.push(root);
    }
    monitors
}

/// x11rb's normal stream waits indefinitely. Keep every X server round trip
/// bounded, including connection setup and a stalled selection owner.
struct BoundedStream(DefaultStream);
impl Stream for BoundedStream {
    fn poll(&self, mode: PollMode) -> io::Result<()> {
        let started = Instant::now();
        loop {
            let mut fd = libc::pollfd {
                fd: self.0.as_raw_fd(),
                events: (if mode.readable() { libc::POLLIN } else { 0 })
                    | (if mode.writable() { libc::POLLOUT } else { 0 }),
                revents: 0,
            };
            let remaining = IO_TIMEOUT.saturating_sub(started.elapsed());
            if remaining.is_zero() {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "X11 server timed out",
                ));
            }
            let status = unsafe { libc::poll(&mut fd, 1, remaining.as_millis().max(1) as i32) };
            if status > 0 {
                return Ok(());
            }
            if status == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "X11 server timed out",
                ));
            }
            let error = io::Error::last_os_error();
            if error.kind() != io::ErrorKind::Interrupted {
                return Err(error);
            }
        }
    }
    fn read(&self, buf: &mut [u8], fds: &mut Vec<RawFdContainer>) -> io::Result<usize> {
        self.0.read(buf, fds)
    }
    fn write(&self, buf: &[u8], fds: &mut Vec<RawFdContainer>) -> io::Result<usize> {
        self.0.write(buf, fds)
    }
    fn write_vectored(
        &self,
        bufs: &[IoSlice<'_>],
        fds: &mut Vec<RawFdContainer>,
    ) -> io::Result<usize> {
        self.0.write_vectored(bufs, fds)
    }
}
type Conn = RustConnection<BoundedStream>;

#[derive(Clone, Hash, PartialEq, Eq)]
struct Key {
    display: String,
    auth: Option<String>,
    home: Option<String>,
}
struct Worker {
    sender: mpsc::SyncSender<(Instant, Command)>,
    alive: Arc<std::sync::atomic::AtomicBool>,
}
static WORKERS: OnceLock<Mutex<HashMap<Key, Worker>>> = OnceLock::new();
enum Command {
    Action(Value, Reply<()>),
    Get(Reply<String>),
    Set(String, Reply<()>),
    Monitors(Reply<Vec<Monitor>>),
    Probe(Reply<bool>),
}
fn request<T>(env: &DesktopEnvironment, make: impl FnOnce(Reply<T>) -> Command) -> XResult<T> {
    let key = Key {
        display: env
            .display
            .clone()
            .filter(|d| !d.is_empty())
            .ok_or("DISPLAY is not set; X11 is unavailable")?,
        auth: env.xauthority.clone(),
        home: env.home.clone(),
    };
    let mut workers = WORKERS
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    workers.retain(|_, worker| worker.alive.load(std::sync::atomic::Ordering::Acquire));
    if !workers.contains_key(&key) {
        if workers.len() >= MAX_WORKERS {
            return Err("Too many active X11 displays".into());
        }
        let (sender, receiver) = mpsc::sync_channel(32);
        let alive = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let live = alive.clone();
        let env = env.clone();
        thread::Builder::new()
            .name("winmng-x11".into())
            .spawn(move || {
                struct Finish(Arc<std::sync::atomic::AtomicBool>);
                impl Drop for Finish {
                    fn drop(&mut self) {
                        self.0.store(false, std::sync::atomic::Ordering::Release);
                    }
                }
                let _finish = Finish(live);
                match Desktop::connect(&env) {
                    Ok(mut desktop) => desktop.run(receiver),
                    Err(error) => {
                        if let Ok((_, command)) = receiver.recv_timeout(REQUEST_TIMEOUT) {
                            command.fail(error);
                        }
                    }
                }
            })
            .map_err(|e| format!("Start X11 worker: {e}"))?;
        workers.insert(key.clone(), Worker { sender, alive });
    }
    let sender = workers.get(&key).unwrap().sender.clone();
    drop(workers);
    let (reply, result) = mpsc::sync_channel(1);
    sender
        .try_send((Instant::now() + REQUEST_TIMEOUT, make(reply)))
        .map_err(|e| match e {
            mpsc::TrySendError::Full(_) => "X11 input queue is busy".to_string(),
            mpsc::TrySendError::Disconnected(_) => {
                "X11 display disconnected; retry the request".to_string()
            }
        })?;
    result
        .recv_timeout(REQUEST_TIMEOUT)
        .map_err(|_| "X11 request timed out or display disconnected".to_string())?
}
impl Command {
    fn fail(self, error: String) {
        match self {
            Self::Action(_, tx) | Self::Set(_, tx) => {
                let _ = tx.send(Err(error));
            }
            Self::Get(tx) => {
                let _ = tx.send(Err(error));
            }
            Self::Monitors(tx) => {
                let _ = tx.send(Err(error));
            }
            Self::Probe(tx) => {
                let _ = tx.send(Err(error));
            }
        }
    }
}
pub fn action(value: &Value, env: &DesktopEnvironment) -> XResult<()> {
    request(env, |tx| Command::Action(value.clone(), tx))
}
pub fn clipboard_get(env: &DesktopEnvironment) -> XResult<String> {
    request(env, Command::Get)
}
pub fn clipboard_set(text: &str, env: &DesktopEnvironment) -> XResult<()> {
    if text.len() > CLIPBOARD_LIMIT {
        return Err("Clipboard exceeds 4 MiB".into());
    }
    request(env, |tx| Command::Set(text.to_string(), tx))
}
pub fn monitors(env: &DesktopEnvironment) -> XResult<Vec<Monitor>> {
    request(env, Command::Monitors)
}
pub fn probe(env: &DesktopEnvironment) -> XResult<bool> {
    request(env, Command::Probe)
}

fn error(e: impl std::fmt::Display) -> String {
    format!("X11: {e}")
}
fn read_field<'a>(bytes: &mut &'a [u8]) -> Option<&'a [u8]> {
    let (length, rest) = bytes.split_at_checked(2)?;
    let length = u16::from_be_bytes([length[0], length[1]]) as usize;
    let (value, rest) = rest.split_at_checked(length)?;
    *bytes = rest;
    Some(value)
}
fn auth_from_bytes(
    bytes: &[u8],
    family: Family,
    address: &[u8],
    display: u16,
) -> Option<(Vec<u8>, Vec<u8>)> {
    let mut bytes = bytes;
    let number = display.to_string();
    while !bytes.is_empty() {
        let (kind, rest) = bytes.split_at_checked(2)?;
        bytes = rest;
        let kind = Family::from(u16::from_be_bytes([kind[0], kind[1]]));
        let host = read_field(&mut bytes)?;
        let n = read_field(&mut bytes)?;
        let name = read_field(&mut bytes)?;
        let data = read_field(&mut bytes)?;
        if (kind == Family::WILD || (kind == family && host == address))
            && (n.is_empty() || n == number.as_bytes())
            && name == b"MIT-MAGIC-COOKIE-1"
        {
            return Some((name.to_vec(), data.to_vec()));
        }
    }
    None
}
fn connect(env: &DesktopEnvironment) -> XResult<(Conn, usize)> {
    let parsed = parse_display(env.display.as_deref()).map_err(error)?;
    let screen = parsed.screen as usize;
    let mut last = "X11 display has no usable address".to_string();
    for address in parsed.connect_instruction() {
        let stream = match &address {
            ConnectAddress::Hostname(host, port) => {
                let endpoints = (*host, *port).to_socket_addrs().map_err(error)?;
                let mut stream = None;
                for endpoint in endpoints.take(8) {
                    match TcpStream::connect_timeout(&endpoint, IO_TIMEOUT) {
                        Ok(socket) => {
                            let _ = socket.set_nodelay(true);
                            stream = Some(DefaultStream::from_tcp_stream(socket));
                            break;
                        }
                        Err(e) => last = error(e),
                    }
                }
                match stream {
                    Some(result) => result,
                    None => continue,
                }
            }
            _ => DefaultStream::connect(&address),
        };
        let (stream, (family, host)) = match stream {
            Ok(stream) => stream,
            Err(e) => {
                last = error(e);
                continue;
            }
        };
        let path = env.xauthority.as_ref().map(PathBuf::from).or_else(|| {
            env.home
                .as_ref()
                .map(|h| PathBuf::from(h).join(".Xauthority"))
        });
        let auth = path
            .and_then(|path| {
                let mut data = Vec::new();
                File::open(path)
                    .ok()?
                    .take(1024 * 1024 + 1)
                    .read_to_end(&mut data)
                    .ok()?;
                if data.len() > 1024 * 1024 {
                    return None;
                }
                auth_from_bytes(&data, family, &host, parsed.display)
            })
            .unwrap_or_default();
        return RustConnection::connect_to_stream_with_auth_info(
            BoundedStream(stream),
            screen,
            auth.0,
            auth.1,
        )
        .map(|connection| (connection, screen))
        .map_err(error);
    }
    Err(last)
}
#[derive(Clone, Copy)]
struct Atoms {
    clipboard: Atom,
    utf8: Atom,
    targets: Atom,
    text: Atom,
    mime: Atom,
    incr: Atom,
    property: Atom,
}
impl Atoms {
    fn new(conn: &Conn) -> XResult<Self> {
        let atom = |name: &[u8]| {
            conn.intern_atom(false, name)
                .map_err(error)?
                .reply()
                .map(|r| r.atom)
                .map_err(error)
        };
        Ok(Self {
            clipboard: atom(b"CLIPBOARD")?,
            utf8: atom(b"UTF8_STRING")?,
            targets: atom(b"TARGETS")?,
            text: atom(b"TEXT")?,
            mime: atom(b"text/plain;charset=utf-8")?,
            incr: atom(b"INCR")?,
            property: atom(b"_WINMNG_SELECTION")?,
        })
    }
}
struct ReadSelection {
    reply: Reply<String>,
    deadline: Instant,
    bytes: Vec<u8>,
    incremental: bool,
    latin1: bool,
}
struct WriteSelection {
    window: Window,
    property: Atom,
    target: Atom,
    bytes: Arc<Vec<u8>>,
    offset: usize,
    deadline: Instant,
}
struct Desktop {
    conn: Conn,
    root: Window,
    window: Window,
    atoms: Atoms,
    xtest: bool,
    clipboard: Option<Arc<Vec<u8>>>,
    read: Option<ReadSelection>,
    writes: Vec<WriteSelection>,
    keys: Vec<Keysym>,
    per_key: usize,
    min_key: u8,
    spare: Vec<u8>,
    remapped: HashMap<u8, (Keysym, Instant)>,
    pressed: HashSet<u8>,
    monitor_cache: Option<(Vec<Monitor>, Instant)>,
}
impl Desktop {
    fn connect(env: &DesktopEnvironment) -> XResult<Self> {
        let (conn, screen) = connect(env)?;
        let root = conn.setup().roots[screen].root;
        let window = conn.generate_id().map_err(error)?;
        conn.create_window(
            COPY_DEPTH_FROM_PARENT,
            window,
            root,
            0,
            0,
            1,
            1,
            0,
            WindowClass::INPUT_OUTPUT,
            0,
            &CreateWindowAux::new().event_mask(EventMask::PROPERTY_CHANGE),
        )
        .map_err(error)?
        .check()
        .map_err(error)?;
        let atoms = Atoms::new(&conn)?;
        let xtest = conn
            .extension_information(xtest::X11_EXTENSION_NAME)
            .map_err(error)?
            .is_some();
        if xtest {
            xtest::get_version(&conn, 2, 2)
                .map_err(error)?
                .reply()
                .map_err(error)?;
        }
        let min_key = conn.setup().min_keycode;
        let count = conn.setup().max_keycode - min_key + 1;
        let mapping = conn
            .get_keyboard_mapping(min_key, count)
            .map_err(error)?
            .reply()
            .map_err(error)?;
        let per_key = mapping.keysyms_per_keycode as usize;
        let spare = mapping
            .keysyms
            .chunks(per_key.max(1))
            .enumerate()
            .filter(|(_, keys)| keys.iter().all(|key| *key == 0))
            .map(|(index, _)| min_key + index as u8)
            .collect();
        Ok(Self {
            conn,
            root,
            window,
            atoms,
            xtest,
            clipboard: None,
            read: None,
            writes: Vec::new(),
            keys: mapping.keysyms,
            per_key,
            min_key,
            spare,
            remapped: HashMap::new(),
            pressed: HashSet::new(),
            monitor_cache: None,
        })
    }
    fn run(&mut self, receiver: mpsc::Receiver<(Instant, Command)>) {
        let mut last_command = Instant::now();
        loop {
            match receiver.recv_timeout(Duration::from_millis(4)) {
                Ok((deadline, command)) => {
                    last_command = Instant::now();
                    if Instant::now() >= deadline {
                        command.fail("X11 request expired before execution".into());
                    } else {
                        self.command(command, deadline);
                    }
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
                Err(mpsc::RecvTimeoutError::Timeout) => {}
            }
            for _ in 0..128 {
                match self.conn.poll_for_event() {
                    Ok(Some(event)) => self.event(event),
                    Ok(None) => break,
                    Err(_) => return,
                }
            }
            if self
                .read
                .as_ref()
                .is_some_and(|read| Instant::now() >= read.deadline)
            {
                self.finish_read(Err("X11 clipboard owner did not respond".into()));
            }
            self.writes.retain(|write| Instant::now() < write.deadline);
            if self.clipboard.is_none() && last_command.elapsed() > Duration::from_secs(120) {
                break;
            }
        }
    }
    fn command(&mut self, command: Command, deadline: Instant) {
        match command {
            Command::Action(value, reply) => {
                let result = self.action(&value, deadline);
                let _ = reply.send(result);
            }
            Command::Set(text, reply) => {
                let result = self.set_clipboard(text);
                let _ = reply.send(result);
            }
            Command::Get(reply) => {
                if self.read.is_some() {
                    let _ = reply.send(Err("X11 clipboard read already in progress".into()));
                    return;
                }
                let result = (|| {
                    let owner = self
                        .conn
                        .get_selection_owner(self.atoms.clipboard)
                        .map_err(error)?
                        .reply()
                        .map_err(error)?
                        .owner;
                    if owner == self.window {
                        return Ok(Some(
                            String::from_utf8_lossy(
                                self.clipboard
                                    .as_deref()
                                    .map(Vec::as_slice)
                                    .unwrap_or_default(),
                            )
                            .into_owned(),
                        ));
                    }
                    if owner == NONE {
                        return Ok(Some(String::new()));
                    }
                    self.conn
                        .delete_property(self.window, self.atoms.property)
                        .map_err(error)?;
                    self.conn
                        .convert_selection(
                            self.window,
                            self.atoms.clipboard,
                            self.atoms.utf8,
                            self.atoms.property,
                            CURRENT_TIME,
                        )
                        .map_err(error)?;
                    self.conn.flush().map_err(error)?;
                    Ok(None)
                })();
                match result {
                    Ok(None) => {
                        self.read = Some(ReadSelection {
                            reply,
                            deadline: Instant::now() + SELECTION_TIMEOUT,
                            bytes: Vec::new(),
                            incremental: false,
                            latin1: false,
                        })
                    }
                    Ok(Some(text)) => {
                        let _ = reply.send(Ok(text));
                    }
                    Err(e) => {
                        let _ = reply.send(Err(e));
                    }
                }
            }
            Command::Monitors(reply) => {
                let result = self.monitors();
                let _ = reply.send(result);
            }
            Command::Probe(reply) => {
                let _ = reply.send(Ok(self.xtest));
            }
        }
    }
    fn set_clipboard(&mut self, text: String) -> XResult<()> {
        self.conn
            .set_selection_owner(self.window, self.atoms.clipboard, CURRENT_TIME)
            .map_err(error)?;
        let owner = self
            .conn
            .get_selection_owner(self.atoms.clipboard)
            .map_err(error)?
            .reply()
            .map_err(error)?
            .owner;
        if owner != self.window {
            return Err("X11 refused clipboard ownership".into());
        }
        self.clipboard = Some(Arc::new(text.into_bytes()));
        Ok(())
    }
    fn finish_read(&mut self, result: XResult<String>) {
        if let Some(read) = self.read.take() {
            let _ = read.reply.send(result);
        }
    }
    fn read_property(&mut self, incremental: bool) -> XResult<Option<String>> {
        let property = self
            .conn
            .get_property(
                true,
                self.window,
                self.atoms.property,
                AtomEnum::ANY,
                0,
                (CLIPBOARD_LIMIT / 4 + 1) as u32,
            )
            .map_err(error)?
            .reply()
            .map_err(error)?;
        if property.bytes_after != 0 || property.value.len() > CLIPBOARD_LIMIT {
            return Err("Clipboard exceeds 4 MiB".into());
        }
        let Some(read) = self.read.as_mut() else {
            return Ok(None);
        };
        if !incremental && property.type_ == self.atoms.incr {
            if property
                .value32()
                .and_then(|mut values| values.next())
                .is_some_and(|size| size as usize > CLIPBOARD_LIMIT)
            {
                return Err("Clipboard exceeds 4 MiB".into());
            }
            read.incremental = true;
            self.conn.flush().map_err(error)?;
            return Ok(None);
        }
        if property.format != 8 || property.type_ == NONE {
            return Err("X11 clipboard is not text".into());
        }
        if read.bytes.len().saturating_add(property.value.len()) > CLIPBOARD_LIMIT {
            return Err("Clipboard exceeds 4 MiB".into());
        }
        let finished = !incremental || property.value.is_empty();
        read.bytes.extend_from_slice(&property.value);
        self.conn.flush().map_err(error)?;
        if !finished {
            return Ok(None);
        }
        if read.latin1 || property.type_ == u32::from(AtomEnum::STRING) {
            Ok(Some(
                read.bytes.iter().map(|byte| char::from(*byte)).collect(),
            ))
        } else {
            String::from_utf8(read.bytes.clone())
                .map(Some)
                .map_err(|_| "Clipboard is not valid UTF-8".into())
        }
    }
    fn event(&mut self, event: Event) {
        match event {
            Event::SelectionClear(event) if event.selection == self.atoms.clipboard => {
                self.clipboard = None;
            }
            Event::SelectionRequest(event) if event.selection == self.atoms.clipboard => {
                let _ = self.selection_request(event);
            }
            Event::SelectionNotify(event)
                if event.requestor == self.window && self.read.is_some() =>
            {
                if event.property == NONE {
                    if !self.read.as_ref().unwrap().latin1 {
                        self.read.as_mut().unwrap().latin1 = true;
                        let result = self
                            .conn
                            .convert_selection(
                                self.window,
                                self.atoms.clipboard,
                                AtomEnum::STRING.into(),
                                self.atoms.property,
                                CURRENT_TIME,
                            )
                            .and_then(|_| self.conn.flush());
                        if let Err(e) = result {
                            self.finish_read(Err(error(e)));
                        }
                    } else {
                        self.finish_read(Err("Clipboard owner offers no text".into()));
                    }
                } else {
                    match self.read_property(false) {
                        Ok(Some(text)) => self.finish_read(Ok(text)),
                        Ok(None) => {}
                        Err(e) => self.finish_read(Err(e)),
                    }
                }
            }
            Event::PropertyNotify(event) => {
                if event.window == self.window
                    && event.atom == self.atoms.property
                    && event.state == Property::NEW_VALUE
                    && self.read.as_ref().is_some_and(|read| read.incremental)
                {
                    match self.read_property(true) {
                        Ok(Some(text)) => self.finish_read(Ok(text)),
                        Ok(None) => {}
                        Err(e) => self.finish_read(Err(e)),
                    }
                }
                if event.state == Property::DELETE {
                    let _ = self.write_chunk(event.window, event.atom);
                }
            }
            _ => {}
        }
    }
    fn selection_request(&mut self, request: SelectionRequestEvent) -> XResult<()> {
        let property = if request.property == NONE {
            request.target
        } else {
            request.property
        };
        let mut accepted = false;
        if let Some(bytes) = self.clipboard.clone() {
            if request.target == self.atoms.targets {
                self.conn
                    .change_property32(
                        PropMode::REPLACE,
                        request.requestor,
                        property,
                        AtomEnum::ATOM,
                        &[
                            self.atoms.targets,
                            self.atoms.utf8,
                            self.atoms.mime,
                            self.atoms.text,
                            AtomEnum::STRING.into(),
                        ],
                    )
                    .map_err(error)?;
                accepted = true;
            } else if [
                self.atoms.utf8,
                self.atoms.mime,
                self.atoms.text,
                AtomEnum::STRING.into(),
            ]
            .contains(&request.target)
            {
                let bytes = if request.target == u32::from(AtomEnum::STRING) {
                    Arc::new(
                        String::from_utf8_lossy(&bytes)
                            .chars()
                            .map(|ch| if u32::from(ch) < 256 { ch as u8 } else { b'?' })
                            .collect(),
                    )
                } else {
                    bytes
                };
                if bytes.len() <= CHUNK {
                    self.conn
                        .change_property8(
                            PropMode::REPLACE,
                            request.requestor,
                            property,
                            request.target,
                            &bytes,
                        )
                        .map_err(error)?;
                    accepted = true;
                } else if self.writes.len() < 8 {
                    self.conn
                        .change_window_attributes(
                            request.requestor,
                            &ChangeWindowAttributesAux::new()
                                .event_mask(EventMask::PROPERTY_CHANGE),
                        )
                        .map_err(error)?;
                    self.conn
                        .change_property32(
                            PropMode::REPLACE,
                            request.requestor,
                            property,
                            self.atoms.incr,
                            &[bytes.len() as u32],
                        )
                        .map_err(error)?;
                    self.writes.push(WriteSelection {
                        window: request.requestor,
                        property,
                        target: request.target,
                        bytes,
                        offset: 0,
                        deadline: Instant::now() + Duration::from_secs(3),
                    });
                    accepted = true;
                }
            }
        }
        self.conn
            .send_event(
                false,
                request.requestor,
                EventMask::NO_EVENT,
                SelectionNotifyEvent {
                    response_type: SELECTION_NOTIFY_EVENT,
                    sequence: 0,
                    time: request.time,
                    requestor: request.requestor,
                    selection: request.selection,
                    target: request.target,
                    property: if accepted { property } else { NONE },
                },
            )
            .map_err(error)?;
        self.conn.flush().map_err(error)
    }
    fn write_chunk(&mut self, window: Window, property: Atom) -> XResult<()> {
        let Some(index) = self
            .writes
            .iter()
            .position(|write| write.window == window && write.property == property)
        else {
            return Ok(());
        };
        let write = &mut self.writes[index];
        let end = (write.offset + CHUNK).min(write.bytes.len());
        self.conn
            .change_property8(
                PropMode::REPLACE,
                window,
                property,
                write.target,
                &write.bytes[write.offset..end],
            )
            .map_err(error)?;
        let finished = write.offset == end;
        write.offset = end;
        if finished {
            self.writes.swap_remove(index);
        }
        self.conn.flush().map_err(error)
    }
    fn monitors(&mut self) -> XResult<Vec<Monitor>> {
        if let Some((cached, at)) = &self.monitor_cache
            && at.elapsed() < Duration::from_secs(2)
        {
            return Ok(cached.clone());
        }
        // Use one live geometry reply for both bounds validation and fallback.
        let geometry = self
            .conn
            .get_geometry(self.root)
            .map_err(error)?
            .reply()
            .map_err(error)?;
        let root = Monitor {
            left: 0,
            top: 0,
            width: u32::from(geometry.width),
            height: u32::from(geometry.height),
        };
        let mut candidates = Vec::new();
        if self
            .conn
            .extension_information(randr::X11_EXTENSION_NAME)
            .map_err(error)?
            .is_some()
            && let Ok(reply) = randr::get_monitors(&self.conn, self.root, true)
                .map_err(error)?
                .reply()
            && u64::from(reply.length) * 4 <= MAX_MONITOR_REPLY_BYTES as u64
        {
            candidates = reply.monitors;
        }
        let monitors = monitor_layout(root, candidates);
        self.monitor_cache = Some((monitors.clone(), Instant::now()));
        Ok(monitors)
    }
    fn fake(&self, kind: u8, detail: u8, x: i16, y: i16) -> XResult<()> {
        xtest::fake_input(&self.conn, kind, detail, CURRENT_TIME, self.root, x, y, 0)
            .map_err(error)?;
        Ok(())
    }
    fn keycode(&mut self, keysym: Keysym) -> XResult<(u8, bool)> {
        if let Some((&code, _)) = self
            .remapped
            .iter()
            .find(|(_, (symbol, _))| *symbol == keysym)
        {
            self.remapped.get_mut(&code).unwrap().1 = Instant::now();
            return Ok((code, false));
        }
        for (index, keys) in self.keys.chunks(self.per_key.max(1)).enumerate() {
            if keys.first() == Some(&keysym) {
                return Ok((self.min_key + index as u8, false));
            }
            if keys.get(1) == Some(&keysym) {
                return Ok((self.min_key + index as u8, true));
            }
        }
        let code = if let Some(code) = self.spare.pop() {
            code
        } else {
            // Reuse only our originally unused keycodes. A server round trip
            // drains queued input before a short grace period lets X clients
            // consume the old mapping; ordinary pointer/ASCII input has none
            // of this cost, and Unicode typing never exhausts keycode slots.
            let (&code, &(_, used)) = self
                .remapped
                .iter()
                .min_by_key(|(_, (_, used))| *used)
                .ok_or("X11 keyboard has no spare keycode for Unicode input")?;
            self.conn
                .get_input_focus()
                .map_err(error)?
                .reply()
                .map_err(error)?;
            let grace = Duration::from_millis(12).saturating_sub(used.elapsed());
            if !grace.is_zero() {
                thread::sleep(grace);
            }
            code
        };
        let mut mapping = vec![0; self.per_key];
        mapping[0] = keysym;
        self.conn
            .change_keyboard_mapping(1, code, self.per_key as u8, &mapping)
            .map_err(error)?
            .check()
            .map_err(error)?;
        self.remapped.insert(code, (keysym, Instant::now()));
        Ok((code, false))
    }
    fn press_key(&mut self, symbol: Keysym, modifiers: &[Keysym]) -> XResult<()> {
        let (code, shifted) = self.keycode(symbol)?;
        let mut held = Vec::new();
        let result = (|| {
            for symbol in modifiers.iter().copied().chain(shifted.then_some(0xffe1)) {
                let (modifier, _) = self.keycode(symbol)?;
                if modifier != code && !held.contains(&modifier) {
                    self.fake(KEY_PRESS_EVENT, modifier, 0, 0)?;
                    held.push(modifier);
                }
            }
            self.fake(KEY_PRESS_EVENT, code, 0, 0)?;
            held.push(code);
            Ok(())
        })();
        // Release every transition already accepted even when a later
        // modifier/mapping request fails; never leave a partial shortcut held.
        let mut cleanup = Ok(());
        for modifier in held.into_iter().rev() {
            if let Err(e) = self.fake(KEY_RELEASE_EVENT, modifier, 0, 0) {
                cleanup = Err(e);
            }
        }
        result.and(cleanup)
    }
    fn action(&mut self, value: &Value, deadline: Instant) -> XResult<()> {
        if !self.xtest {
            return Err("X11 server does not support the XTEST input extension".into());
        }
        match value["action"].as_str().unwrap_or_default() {
            "text" => {
                let text = value["text"].as_str().ok_or("text must be a string")?;
                if text.len() > 4096 {
                    return Err("Input text exceeds 4096 bytes".into());
                }
                for ch in text.chars() {
                    if Instant::now() >= deadline {
                        self.conn.flush().map_err(error)?;
                        return Err("X11 text input deadline exceeded".into());
                    }
                    self.press_key(character_keysym(ch), &[])?;
                }
            }
            "key" => {
                let name = value["key"].as_str().ok_or("key must be a string")?;
                let symbol = named_keysym(name).ok_or("Unsupported X11 key name")?;
                let modifiers = [
                    ("ctrlKey", "ctrl", 0xffe3),
                    ("altKey", "alt", 0xffe9),
                    ("shiftKey", "shift", 0xffe1),
                    ("metaKey", "meta", 0xffeb),
                ]
                .into_iter()
                .filter(|(name, alias, _)| {
                    value[*name].as_bool().unwrap_or(false)
                        || value[*alias].as_bool().unwrap_or(false)
                })
                .map(|(_, _, symbol)| symbol)
                .collect::<Vec<_>>();
                self.press_key(symbol, &modifiers)?;
            }
            "scroll" => {
                let delta = value["delta"]
                    .as_f64()
                    .unwrap_or(0.0)
                    .clamp(-12000., 12000.);
                if delta != 0.0 {
                    for _ in 0..(delta.abs() / 120.).ceil().clamp(1., 100.) as usize {
                        if Instant::now() >= deadline {
                            self.conn.flush().map_err(error)?;
                            return Err("X11 scrolling deadline exceeded".into());
                        }
                        self.fake(BUTTON_PRESS_EVENT, if delta < 0. { 5 } else { 4 }, 0, 0)?;
                        self.fake(BUTTON_RELEASE_EVENT, if delta < 0. { 5 } else { 4 }, 0, 0)?;
                    }
                }
            }
            action @ ("mousemove" | "mousedown" | "mouseup" | "click") => {
                // A disconnect or revocation releases in place, even if the
                // original monitor disappeared while the button was held.
                if action != "mouseup"
                    || value.get("x_percent").is_some()
                    || value.get("y_percent").is_some()
                {
                    let monitors = self.monitors()?;
                    let monitor = value["monitor"]
                        .as_u64()
                        .unwrap_or(1)
                        .clamp(1, MAX_MONITORS as u64) as usize;
                    let monitor = monitors
                        .get(monitor - 1)
                        .ok_or("Display index is unavailable")?;
                    let x = monitor.left
                        + (super::coordinate(value, "x_percent")
                            * monitor.width.saturating_sub(1) as f64)
                            .round() as i32;
                    let y = monitor.top
                        + (super::coordinate(value, "y_percent")
                            * monitor.height.saturating_sub(1) as f64)
                            .round() as i32;
                    self.fake(
                        MOTION_NOTIFY_EVENT,
                        0,
                        x.clamp(i16::MIN as i32, i16::MAX as i32) as i16,
                        y.clamp(i16::MIN as i32, i16::MAX as i32) as i16,
                    )?;
                }
                let button = match value["button"].as_str().unwrap_or("left") {
                    "right" => 3,
                    "middle" => 2,
                    _ => 1,
                };
                if action == "mousedown" || action == "click" {
                    self.fake(BUTTON_PRESS_EVENT, button, 0, 0)?;
                    if action == "mousedown" {
                        self.pressed.insert(button);
                    }
                }
                if action == "mouseup" || action == "click" {
                    self.fake(BUTTON_RELEASE_EVENT, button, 0, 0)?;
                    self.pressed.remove(&button);
                }
            }
            _ => return Err("Unsupported input action".into()),
        }
        self.conn.flush().map_err(error)
    }
}
impl Drop for Desktop {
    fn drop(&mut self) {
        for &button in &self.pressed {
            let _ = self.fake(BUTTON_RELEASE_EVENT, button, 0, 0);
        }
        for &code in self.remapped.keys() {
            let _ = self.conn.change_keyboard_mapping(
                1,
                code,
                self.per_key as u8,
                &vec![0; self.per_key],
            );
        }
        let _ = self.conn.destroy_window(self.window);
        let _ = self.conn.flush();
    }
}
fn character_keysym(ch: char) -> Keysym {
    match ch {
        '\n' | '\r' => 0xff0d,
        '\t' => 0xff09,
        ch if u32::from(ch) <= 255 => u32::from(ch),
        ch => 0x01000000 | u32::from(ch),
    }
}
fn named_keysym(name: &str) -> Option<Keysym> {
    Some(match name {
        "Enter" | "Return" => 0xff0d,
        "Backspace" | "BackSpace" => 0xff08,
        "Tab" => 0xff09,
        "Escape" | "Esc" => 0xff1b,
        "Delete" | "Del" => 0xffff,
        "Insert" => 0xff63,
        "Home" => 0xff50,
        "End" => 0xff57,
        "ArrowLeft" | "Left" => 0xff51,
        "ArrowUp" | "Up" => 0xff52,
        "ArrowRight" | "Right" => 0xff53,
        "ArrowDown" | "Down" => 0xff54,
        "PageUp" | "Prior" => 0xff55,
        "PageDown" | "Next" => 0xff56,
        "Control" | "Control_L" | "Ctrl" => 0xffe3,
        "Alt" | "Alt_L" => 0xffe9,
        "Shift" | "Shift_L" => 0xffe1,
        "Meta" | "Super" | "Super_L" => 0xffeb,
        "CapsLock" => 0xffe5,
        "NumLock" => 0xff7f,
        "ScrollLock" => 0xff14,
        "PrintScreen" | "Print" => 0xff61,
        "Pause" => 0xff13,
        "ContextMenu" | "Menu" => 0xff67,
        "space" | "Space" | "Spacebar" => 0x20,
        name if name.starts_with('F') => {
            let number = name[1..].parse::<u32>().ok()?;
            if !(1..=24).contains(&number) {
                return None;
            }
            0xffbd + number
        }
        name => {
            let mut chars = name.chars();
            let ch = chars.next()?;
            if chars.next().is_some() {
                return None;
            }
            character_keysym(ch)
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn monitor_layout_preserves_randr_order_and_uses_live_root_fallback() {
        let root = Monitor {
            left: 0,
            top: 0,
            width: 1234,
            height: 777,
        };
        let valid = |x| randr::MonitorInfo {
            x,
            width: 300,
            height: 700,
            ..Default::default()
        };
        let monitors = monitor_layout(root, [valid(600), valid(0)]);
        assert_eq!(monitors.len(), 2);
        assert_eq!((monitors[0].left, monitors[1].left), (600, 0));

        let monitors = monitor_layout(
            root,
            [
                valid(-1),
                valid(1000),
                randr::MonitorInfo { y: 78, ..valid(0) },
                randr::MonitorInfo::default(),
            ],
        );
        assert_eq!(monitors.len(), 1);
        let monitor = monitors[0];
        assert_eq!(
            (monitor.left, monitor.top, monitor.width, monitor.height),
            (0, 0, 1234, 777)
        );
    }

    #[test]
    fn keys_preserve_unicode_and_browser_names() {
        assert_eq!(named_keysym("ArrowLeft"), Some(0xff51));
        assert_eq!(named_keysym("Enter"), Some(0xff0d));
        assert_eq!(named_keysym("F24"), Some(0xffd5));
        assert_eq!(named_keysym("F25"), None);
        assert_eq!(character_keysym('ế'), 0x01001ebf);
        assert_eq!(character_keysym('😀'), 0x0101f600);
        assert_eq!(named_keysym("$(touch bad)"), None);
    }
    #[test]
    fn authority_parser_matches_display_and_rejects_truncation() {
        let mut bytes = vec![0xff, 0xff];
        for field in [
            b"".as_slice(),
            b"84",
            b"MIT-MAGIC-COOKIE-1",
            b"private-cookie",
        ] {
            bytes.extend_from_slice(&(field.len() as u16).to_be_bytes());
            bytes.extend_from_slice(field);
        }
        let result = auth_from_bytes(&bytes, Family::LOCAL, b"host", 84).unwrap();
        assert_eq!(result.1, b"private-cookie");
        assert!(auth_from_bytes(&bytes, Family::LOCAL, b"host", 85).is_none());
        assert!(auth_from_bytes(&bytes[..bytes.len() - 1], Family::LOCAL, b"host", 84).is_none());
    }
}
