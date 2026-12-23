//! Optional QEMU manifest adapter. Packages remain external to the binary.
use super::*;
use axum::extract::{
    WebSocketUpgrade,
    ws::{Message, WebSocket},
};
use futures_util::{SinkExt, StreamExt};
use tokio::net::{TcpListener, TcpStream};

static DETECT_SLOTS: Semaphore = Semaphore::const_new(2);
const TARGETS: &[(&str, &str)] = &[
    ("x86_64", "qemu-system-x86_64"),
    ("aarch64", "qemu-system-aarch64"),
    ("ppc", "qemu-system-ppc"),
    ("ppc64", "qemu-system-ppc64"),
];
pub(super) struct Session {
    port: u16,
    viewers: Arc<Semaphore>,
    generation: String,
    details: Value,
}
pub(super) fn router() -> Router<AppState> {
    Router::new()
        .route("/api/modules/qemu/detect", get(detect))
        .route("/api/modules/qemu/status", get(status))
        .route("/api/modules/qemu/ws", get(view))
        .route("/ws/modules/qemu", get(view))
}
async fn require_qemu(state: &ModulesState, id: &str) -> Result<()> {
    if state.manifest(id).await?["runtime"].as_str() != Some("builtin:qemu") {
        return Err(bad("This module does not use the QEMU adapter"));
    }
    Ok(())
}
fn binary(arch: &str) -> Result<&'static str> {
    TARGETS
        .iter()
        .find(|(id, _)| *id == arch)
        .map(|(_, name)| *name)
        .ok_or_else(|| bad("Unsupported QEMU architecture"))
}
fn token(value: &str, field: &str) -> Result<String> {
    if value.is_empty()
        || value.len() > 256
        || !value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_-.+,=/".contains(&c))
    {
        return Err(bad(format!("Invalid QEMU {field}")));
    }
    Ok(value.to_owned())
}
fn setting<'a>(config: &'a Value, key: &str, fallback: &'a str) -> &'a str {
    config[key]
        .as_str()
        .filter(|v| !v.is_empty())
        .unwrap_or(fallback)
}
fn integer(config: &Value, key: &str, default: u64, min: u64, max: u64) -> Result<u64> {
    let n = config[key].as_u64().unwrap_or(default);
    if !(min..=max).contains(&n) {
        return Err(bad(format!("QEMU {key} must be {min}–{max}")));
    }
    Ok(n)
}
fn enabled(config: &Value, key: &str, fallback: bool) -> bool {
    config[key].as_bool().unwrap_or(fallback)
}
async fn query(program: &str, option: &str, dir: &FsPath) -> Result<String> {
    let mut command = Command::new(program);
    command.args([option, "help"]);
    let output = run_foreground(
        command,
        dir.to_owned(),
        Arc::new(RwLock::new(LogBuffer::default())),
        5,
    )
    .await?;
    let text = format!(
        "{}{}",
        output["stdout"].as_str().unwrap_or(""),
        output["stderr"].as_str().unwrap_or("")
    );
    if output["code"].as_i64().unwrap_or(-1) != 0 {
        return Err(bad(text));
    }
    Ok(text)
}
fn choices(text: &str, host_first: bool) -> Vec<String> {
    let mut items = Vec::new();
    if host_first {
        items.push("host".into());
    }
    for line in text.lines() {
        // x86 help appends CPUID feature names after the CPU model table.
        // Those flags are valid only in cpu_features, not as CPU choices.
        if host_first && line.trim() == "Recognized CPUID flags:" {
            break;
        }
        if line.is_empty()
            || line.ends_with(':')
            || line.starts_with("Available ")
            || line.starts_with("Supported ")
            || line.starts_with("Accelerators ")
        {
            continue;
        }
        let mut words = line.split_whitespace();
        let Some(mut first) = words.next() else {
            continue;
        };
        if first == "x86" {
            first = words.next().unwrap_or(first);
        }
        if token(first, "choice").is_ok() && !items.iter().any(|x| x == first) {
            items.push(first.to_owned());
        }
        if items.len() >= 2048 {
            break;
        }
    }
    items
}
async fn capabilities(dir: &FsPath, selected: Option<&str>) -> Value {
    let mut targets = Vec::new();
    for (arch, program) in TARGETS {
        if selected.is_some_and(|selected| selected != *arch) {
            continue;
        }
        let mut command = Command::new(program);
        command.arg("--version");
        let Ok(version) = run_foreground(
            command,
            dir.to_owned(),
            Arc::new(RwLock::new(LogBuffer::default())),
            3,
        )
        .await
        else {
            continue;
        };
        if version["code"].as_i64() != Some(0) {
            continue;
        }
        let cpu = query(program, "-cpu", dir).await.unwrap_or_default();
        let machine = query(program, "-machine", dir).await.unwrap_or_default();
        let accel = query(program, "-accel", dir).await.unwrap_or_default();
        targets.push(json!({"id":arch,"program":program,"version":version["stdout"].as_str().unwrap_or("").lines().next().unwrap_or(""),"cpus":choices(&cpu,true),"machines":choices(&machine,false),"accelerators":choices(&accel,false)}));
    }
    json!({"targets":targets,"host_arch":std::env::consts::ARCH,"host_cpu_default":"host","message":"Host CPU uses native acceleration; software emulation uses max when host is unavailable. Audio is played on the server. VNC has no guest audio."})
}
async fn detect(
    State(s): State<AppState>,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Json<Value>> {
    let id = query_id(&q)?;
    require_qemu(&s.modules, id).await?;
    let _slot = DETECT_SLOTS
        .try_acquire()
        .map_err(|_| conflict("QEMU discovery is busy"))?;
    if let Some(arch) = q.get("arch") {
        binary(arch)?;
    }
    Ok(Json(
        capabilities(&s.modules.dir(id)?, q.get("arch").map(String::as_str)).await,
    ))
}
async fn status_value(state: &ModulesState, id: &str) -> Value {
    let running = state.is_running(id).await;
    let mut sessions = state.qemu_sessions.lock().await;
    if !running {
        sessions.remove(&module_key(id, cfg!(windows)));
    }
    let details = sessions
        .get(&module_key(id, cfg!(windows)))
        .map(|x| x.details.clone())
        .unwrap_or(Value::Null);
    json!({"running":running,"details":details,"websocket":format!("/ws/modules/qemu?id={id}")})
}
async fn status(
    State(s): State<AppState>,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Json<Value>> {
    let id = query_id(&q)?;
    require_qemu(&s.modules, id).await?;
    Ok(Json(status_value(&s.modules, id).await))
}
fn native_acceleration() -> &'static str {
    #[cfg(target_os = "linux")]
    if std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/kvm")
        .is_ok()
    {
        return "kvm";
    }
    #[cfg(target_os = "macos")]
    {
        return "hvf";
    }
    #[cfg(windows)]
    {
        return "whpx";
    }
    #[allow(unreachable_code)]
    "tcg"
}
fn file_path(config: &Value, key: &str, dir: &FsPath) -> Result<Option<PathBuf>> {
    let Some(value) = config[key].as_str().filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    if value.len() > 4096 || value.contains(['\0', '\n', '\r']) {
        return Err(bad(format!("Invalid QEMU {key} path")));
    }
    let path = FsPath::new(value);
    let path = if path.is_absolute() {
        path.to_owned()
    } else {
        dir.join(path)
    };
    if !path.is_file() {
        return Err(notfound(format!("QEMU {key} file does not exist")));
    }
    Ok(Some(path))
}
fn qemu_command(config: &Value, dir: &FsPath, port: u16) -> Result<(Command, Value)> {
    let arch = setting(config, "arch", "x86_64");
    let program = binary(arch)?;
    let native = matches!(
        (arch, std::env::consts::ARCH),
        ("x86_64", "x86_64") | ("aarch64", "aarch64") | ("ppc64", "powerpc64")
    );
    let accel = match setting(config, "accel", "auto") {
        "auto" if native => native_acceleration(),
        "auto" => "tcg",
        v => v,
    };
    if !["tcg", "kvm", "hvf", "whpx", "hax", "mshv"].contains(&accel) {
        return Err(bad("Unsupported QEMU accelerator"));
    }
    let requested = token(setting(config, "cpu", "host"), "CPU")?;
    let cpu = if requested == "host" && accel == "tcg" {
        "max".to_owned()
    } else {
        requested.clone()
    };
    let mut cpu = if arch.starts_with("ppc") && cpu == "max" {
        if arch == "ppc" { "G4" } else { "power8" }.to_owned()
    } else {
        cpu
    };
    if let Some(features) = config["cpu_features"]
        .as_str()
        .filter(|value| !value.is_empty())
    {
        cpu.push(',');
        cpu.push_str(&token(features, "CPU features")?);
    }
    let machine = token(
        setting(
            config,
            "machine",
            match arch {
                "aarch64" => "virt",
                "ppc" => "mac99",
                "ppc64" => "pseries",
                _ => "q35",
            },
        ),
        "machine",
    )?;
    if machine.contains([',', '=']) {
        return Err(bad("QEMU machine must be a plain machine name"));
    }
    let mut command = Command::new(program);
    command.args([
        "-name",
        "WinMNG QEMU",
        "-display",
        "none",
        "-monitor",
        "none",
        "-serial",
        "none",
        "-no-reboot",
        "-machine",
        &machine,
        "-accel",
        accel,
        "-cpu",
        &cpu,
        "-m",
        &integer(config, "ram", 512, 64, 1_048_576)?.to_string(),
        "-smp",
        &integer(config, "cores", 2, 1, 256)?.to_string(),
        "-vnc",
        &format!("127.0.0.1:{}", port - 5900),
    ]);
    let vga = token(
        setting(
            config,
            "vga",
            if arch == "aarch64" {
                "virtio-gpu-pci"
            } else {
                "std"
            },
        ),
        "VGA",
    )?;
    if vga.contains([',', '=']) {
        return Err(bad("QEMU VGA must be a plain device name"));
    }
    if vga == "virgl" || vga == "virtio-vga-gl" {
        command.args([
            "-display",
            "egl-headless",
            "-device",
            if arch == "aarch64" {
                "virtio-gpu-gl-pci"
            } else {
                "virtio-vga-gl"
            },
        ]);
    } else if vga.contains('-') {
        command.args(["-device", &vga]);
    } else {
        command.args(["-vga", &vga]);
    }
    if enabled(config, "network", true) {
        command.args([
            "-nic",
            if enabled(config, "virtio", true) {
                "user,model=virtio-net-pci"
            } else {
                "user,model=e1000"
            },
        ]);
    } else {
        command.args(["-nic", "none"]);
    }
    if enabled(config, "audio", false) {
        command.args(["-audio", "model=hda"]);
    } else {
        command.args(["-audiodev", "none,id=audio0"]);
    }
    if enabled(config, "usb", false) {
        command.args(["-device", "qemu-xhci", "-device", "usb-tablet"]);
    }
    if let Some(disk) = file_path(config, "disk", dir)? {
        let cache = token(setting(config, "cache", "writeback"), "cache")?;
        if !["none", "writeback", "writethrough", "directsync", "unsafe"].contains(&cache.as_str())
        {
            return Err(bad("Unsupported QEMU disk cache"));
        }
        let format = setting(config, "disk_format", "qcow2");
        if !["raw", "qcow2"].contains(&format) {
            return Err(bad("Unsupported QEMU disk format"));
        }
        let path = disk.to_string_lossy().replace(',', ",,");
        command.args([
            "-drive",
            &format!(
                "file={path},if={},format={format},cache={cache}",
                if enabled(config, "virtio", true) {
                    "virtio"
                } else {
                    "ide"
                }
            ),
        ]);
    }
    if let Some(cdrom) = file_path(config, "cdrom", dir)? {
        command.arg("-cdrom").arg(cdrom);
    }
    if let Some(kernel) = file_path(config, "kernel", dir)? {
        command.arg("-kernel").arg(kernel);
        if let Some(initrd) = file_path(config, "initrd", dir)? {
            command.arg("-initrd").arg(initrd);
        }
        let append = config["append"].as_str().unwrap_or("");
        if append.len() > 8192 || append.contains('\0') {
            return Err(bad("QEMU kernel command line too large"));
        }
        if !append.is_empty() {
            command.arg("-append").arg(append);
        }
    }
    Ok((
        command,
        json!({"arch":arch,"machine":machine,"cpu":cpu,"requested_cpu":requested,"accel":accel,"port":port,"transport":"VNC / authenticated WebSocket"}),
    ))
}
pub(super) async fn action(
    state: &Arc<ModulesState>,
    id: &str,
    action: &Value,
    config: &Value,
) -> Result<Value> {
    match action["operation"].as_str().unwrap_or("") {
        "detect" => {
            let _slot = DETECT_SLOTS
                .try_acquire()
                .map_err(|_| conflict("QEMU discovery is busy"))?;
            Ok(capabilities(&state.dir(id)?, None).await)
        }
        "stop" => {
            state.stop(id).await?;
            Ok(json!({"status":"stopped"}))
        }
        "start" => {
            if state.is_running(id).await {
                return Err(conflict(
                    "Stop the running VM before changing its configuration",
                ));
            }
            let dir = state.dir(id)?;
            for attempt in 0..3 {
                let reservation = TcpListener::bind("127.0.0.1:0").await?;
                let port = reservation.local_addr()?.port();
                if port < 5900 {
                    continue;
                }
                let (command, details) = qemu_command(config, &dir, port)?;
                drop(reservation);
                state.spawn_background(id, command, dir.clone()).await?;
                let mut ready = false;
                for _ in 0..40 {
                    if !state.is_running(id).await {
                        break;
                    }
                    if let Ok(mut stream) =
                        TcpStream::connect((std::net::Ipv4Addr::LOCALHOST, port)).await
                    {
                        let mut hello = [0; 12];
                        if tokio::time::timeout(
                            Duration::from_millis(300),
                            stream.read_exact(&mut hello),
                        )
                        .await
                        .is_ok_and(|r| r.is_ok())
                            && &hello[..4] == b"RFB "
                        {
                            ready = true;
                            break;
                        }
                    }
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
                if ready {
                    state.qemu_sessions.lock().await.insert(
                        module_key(id, cfg!(windows)),
                        Session {
                            port,
                            viewers: Arc::new(Semaphore::new(2)),
                            generation: crate::random_id(),
                            details: details.clone(),
                        },
                    );
                    return Ok(json!({"status":"started","details":details}));
                }
                state.stop(id).await?;
                if attempt == 2 {
                    return Err(bad(
                        "QEMU did not open its VNC display; inspect module Output for machine, accelerator or device errors",
                    ));
                }
            }
            Err(bad("No available loopback VNC port"))
        }
        _ => Err(bad("Unknown QEMU module action")),
    }
}
async fn view(
    State(s): State<AppState>,
    axum::Extension(lease): axum::Extension<crate::auth::SessionLease>,
    Query(q): Query<HashMap<String, String>>,
    ws: WebSocketUpgrade,
) -> Result<axum::response::Response> {
    let id = query_id(&q)?.to_owned();
    require_qemu(&s.modules, &id).await?;
    if !s.modules.is_running(&id).await {
        return Err(conflict("QEMU is stopped"));
    }
    let (port, generation, permit) = {
        let sessions = s.modules.qemu_sessions.lock().await;
        let session = sessions
            .get(&module_key(&id, cfg!(windows)))
            .ok_or_else(|| conflict("QEMU display is unavailable"))?;
        (
            session.port,
            session.generation.clone(),
            session
                .viewers
                .clone()
                .try_acquire_owned()
                .map_err(|_| conflict("At most two QEMU viewers are allowed"))?,
        )
    };
    let stream = tokio::time::timeout(
        Duration::from_secs(2),
        TcpStream::connect((std::net::Ipv4Addr::LOCALHOST, port)),
    )
    .await
    .map_err(|_| bad("QEMU display connection timed out"))??;
    Ok(ws
        .max_message_size(64 * 1024)
        .max_frame_size(64 * 1024)
        .on_upgrade(move |socket| {
            lease.run_until_revoked(bridge(socket, stream, s.modules, id, generation, permit))
        }))
}
async fn bridge(
    socket: WebSocket,
    stream: TcpStream,
    state: Arc<ModulesState>,
    id: String,
    generation: String,
    _permit: OwnedSemaphorePermit,
) {
    let (mut send, mut receive) = socket.split();
    let (mut reader, mut writer) = stream.into_split();
    let mut chunk = [0u8; 32 * 1024];
    let mut check = tokio::time::interval(Duration::from_secs(1));
    loop {
        tokio::select! {
            read=reader.read(&mut chunk)=>match read{Ok(0)|Err(_)=>break,Ok(n)=>{if !matches!(tokio::time::timeout(Duration::from_secs(5),send.send(Message::Binary(chunk[..n].to_vec().into()))).await,Ok(Ok(()))){break;}}},
            message=receive.next()=>match message{Some(Ok(Message::Binary(bytes)))=>{if !matches!(tokio::time::timeout(Duration::from_secs(2),writer.write_all(&bytes)).await,Ok(Ok(()))){break;}},Some(Ok(Message::Ping(bytes)))=>{if !matches!(tokio::time::timeout(Duration::from_secs(2),send.send(Message::Pong(bytes))).await,Ok(Ok(()))){break;}},Some(Ok(Message::Pong(_)))=>{},_=>break},
            _=check.tick()=>{if !state.is_running(&id).await{break;}let sessions=state.qemu_sessions.lock().await;if !sessions.get(&module_key(&id,cfg!(windows))).is_some_and(|session|session.generation==generation){break;}}
        }
    }
    let _ = tokio::time::timeout(Duration::from_secs(2), send.close()).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manager_qemu_upgrade_requires_a_revocable_session() {
        let source = include_str!("qemu.rs");
        let handler = source
            .split_once("async fn view(")
            .unwrap()
            .1
            .split_once("async fn bridge(")
            .unwrap()
            .0
            .split_whitespace()
            .collect::<String>();
        assert!(
            handler.contains("axum::Extension(lease):axum::Extension<crate::auth::SessionLease>")
        );
        assert!(handler.contains(
            "lease.run_until_revoked(bridge(socket,stream,s.modules,id,generation,permit))"
        ));
    }

    #[test]
    fn qemu_args_preserve_paths_and_reject_injected_tokens() {
        let dir = std::env::temp_dir().join(format!("winmng-qemu-{}", crate::random_id()));
        std::fs::create_dir_all(&dir).unwrap();
        let disk = dir.join("ổ đĩa,' quote.qcow2");
        std::fs::write(&disk, []).unwrap();
        let (config, details) = qemu_command(
            &json!({"disk":disk,"cpu":"host","accel":"tcg","audio":false}),
            &dir,
            6000,
        )
        .unwrap();
        let args = config
            .as_std()
            .get_args()
            .map(|x| x.to_string_lossy().into_owned())
            .collect::<Vec<_>>();
        assert_eq!(details["cpu"], "max");
        assert!(args.iter().any(|a| a.contains("ổ đĩa,,' quote.qcow2")));
        assert!(args.windows(2).any(|w| w == ["-vnc", "127.0.0.1:100"]));
        assert!(qemu_command(&json!({"cpu":"host;touch bad"}), &dir, 6000).is_err());
        assert!(qemu_command(&json!({"ram":1}), &dir, 6000).is_err());
        assert!(qemu_command(&json!({"machine":"q35,accel=kvm"}), &dir, 6000).is_err());
        assert!(qemu_command(&json!({"vga":"virgl"}), &dir, 6000).is_ok());
        assert!(qemu_command(&json!({"arch":"ppc","cpu":"conan/doyle"}), &dir, 6000).is_ok());
        std::fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn qemu_discovery_keeps_host_first_and_all_cpu_choices() {
        let cpus = choices(
            "Available CPUs:\n  486 x86\n  host host cpu\n  max maximum\n",
            true,
        );
        assert_eq!(cpus, vec!["host", "486", "max"]);
        assert_eq!(
            choices(
                "Available CPUs:\nx86 486 description\nx86 Broadwell description\nx86 host host\n",
                true
            ),
            vec!["host", "486", "Broadwell"]
        );
        assert_eq!(
            choices(
                "Available CPUs:\nx86 max maximum\n\nRecognized CPUID flags:\n  sse sse2 avx\n  mmx aes\n",
                true
            ),
            vec!["host", "max"]
        );
        assert_eq!(
            choices(
                "Available CPUs:\n  750p PVR 10080000\n  conan/doyle (alias for 750p)\n",
                true
            ),
            vec!["host", "750p", "conan/doyle"]
        );
    }
}
