//! Shared, on-demand system sampling. All expensive native probes run on blocking workers.
use crate::{ApiError, AppState};
use axum::{
    Json, Router,
    extract::{
        Query, State, WebSocketUpgrade,
        ws::{Message, WebSocket},
    },
    http::StatusCode,
    response::Response,
    routing::{get, post},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    fs,
    io::Read,
    net::IpAddr,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use sysinfo::{Disks, Networks, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

const METRICS_TTL: Duration = Duration::from_millis(800);
const PROCESS_TTL: Duration = Duration::from_secs(2);
const GPU_MISSING_TTL: Duration = Duration::from_secs(30);
const GIB: f64 = 1_073_741_824.0;
const PROCESS_WINDOW_LIMIT: u64 = 128;
const PROCESS_SEARCH_LIMIT: usize = 256;

pub struct SystemState {
    root: PathBuf,
    probe: Mutex<Probe>,
    sampler: Arc<tokio::sync::Mutex<()>>,
    process_probe: Mutex<ProcessProbe>,
    process_sampler: Arc<tokio::sync::Mutex<()>>,
}

struct Probe {
    metrics_system: System,
    disks: Disks,
    networks: Networks,
    metrics_cache: Option<(Instant, Value)>,
    last_disk: Option<(Instant, DiskCounters)>,
    last_network: Option<Instant>,
    last_disk_refresh: Option<Instant>,
    gpu_cache: Option<(Instant, Vec<Value>)>,
    physical_cores: Option<usize>,
}

struct ProcessProbe {
    process_system: System,
    process_cache: Option<(Instant, Arc<ProcessSnapshot>)>,
    owners: HashMap<(u32, u64), String>,
}

#[derive(Clone, Serialize)]
struct ProcessRow {
    pid: u32,
    name: String,
    user: String,
    cpu: f64,
    mem: f64,
    status: String,
    exe: String,
    #[serde(skip)]
    name_lower: String,
    #[serde(skip)]
    user_lower: String,
    #[serde(skip)]
    status_lower: String,
}

struct ProcessSnapshot {
    rows: Vec<ProcessRow>,
    restricted: bool,
    sampled_at: f64,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "lowercase")]
enum ProcessFilter {
    #[default]
    All,
    System,
    User,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "lowercase")]
enum ProcessSort {
    #[default]
    Cpu,
    Mem,
    Pid,
    Name,
    User,
    Status,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "lowercase")]
enum ProcessOrder {
    Asc,
    #[default]
    Desc,
}

#[derive(Deserialize)]
#[serde(default, deny_unknown_fields)]
struct ProcessQuery {
    offset: u64,
    limit: u64,
    q: String,
    filter: ProcessFilter,
    sort: ProcessSort,
    order: ProcessOrder,
}

impl Default for ProcessQuery {
    fn default() -> Self {
        Self {
            offset: 0,
            limit: 20,
            q: String::new(),
            filter: ProcessFilter::default(),
            sort: ProcessSort::default(),
            order: ProcessOrder::default(),
        }
    }
}

impl ProcessQuery {
    fn validate(mut self) -> Result<Self, ApiError> {
        if self.q.len() > PROCESS_SEARCH_LIMIT {
            return Err(ApiError(
                StatusCode::BAD_REQUEST,
                "Process search must not exceed 256 UTF-8 bytes".into(),
            ));
        }
        self.limit = self.limit.clamp(1, PROCESS_WINDOW_LIMIT);
        self.q = self.q.to_lowercase();
        Ok(self)
    }
}

impl ProcessSnapshot {
    fn window(&self, query: &ProcessQuery) -> Value {
        // Sort references into the shared snapshot. Process strings and rows
        // outside the requested three regions never enter the response.
        let mut rows: Vec<&ProcessRow> = self
            .rows
            .iter()
            .filter(|row| {
                let system = matches!(
                    row.user_lower.as_str(),
                    "system" | "network service" | "local service"
                );
                let filter_matches = match query.filter {
                    ProcessFilter::All => true,
                    ProcessFilter::System => system,
                    ProcessFilter::User => !system,
                };
                filter_matches
                    && (query.q.is_empty()
                        || row.name_lower.contains(&query.q)
                        || row.user_lower.contains(&query.q)
                        || row.pid.to_string() == query.q)
            })
            .collect();
        rows.sort_unstable_by(|a, b| {
            let ordering = match query.sort {
                ProcessSort::Cpu => a.cpu.total_cmp(&b.cpu),
                ProcessSort::Mem => a.mem.total_cmp(&b.mem),
                ProcessSort::Pid => a.pid.cmp(&b.pid),
                ProcessSort::Name => a.name_lower.cmp(&b.name_lower),
                ProcessSort::User => a.user_lower.cmp(&b.user_lower),
                ProcessSort::Status => a.status_lower.cmp(&b.status_lower),
            };
            let ordering = match query.order {
                ProcessOrder::Asc => ordering,
                ProcessOrder::Desc => ordering.reverse(),
            };
            ordering.then_with(|| a.pid.cmp(&b.pid))
        });
        let total = rows.len();
        let limit = query.limit as usize;
        let offset = usize::try_from(query.offset)
            .unwrap_or(usize::MAX)
            .min(total.saturating_sub(limit));
        let window_start = offset.saturating_sub(limit);
        let window_end = total.min(offset.saturating_add(limit * 2));
        json!({
            "status": "ok",
            "processes": &rows[window_start..window_end],
            "total": total,
            "total_all": self.rows.len(),
            "offset": offset,
            "limit": limit,
            "window_start": window_start,
            "restricted": self.restricted,
            "sampled_at": self.sampled_at,
        })
    }
}

/// Thông tin hệ thống cơ bản (ít đổi): OS, version, virtualization, IP, hostname.
/// Đọc trực tiếp từ file hệ thống (Linux) để không phụ thuộc API sysinfo thay đổi liên tục.
fn system_info(_root: &Path) -> Value {
    let build_version = env!("CARGO_PKG_VERSION");

    // OS name/version từ /etc/os-release.
    let (os_name, os_version) = read_os_release();

    // Kernel version từ /proc/sys/kernel/osrelease.
    let kernel_version = fs::read_to_string("/proc/sys/kernel/osrelease")
        .ok()
        .map(|s| s.trim().to_owned())
        .unwrap_or_default();

    // Hostname từ /etc/hostname.
    let hostname = fs::read_to_string("/etc/hostname")
        .ok()
        .map(|s| s.trim().to_owned())
        .unwrap_or_default();

    // Phát hiện ảo hóa (Linux): DMI + hypervisor vendor ID trong /proc/cpuinfo.
    let mut virtualization = Vec::new();
    if let Ok(content) = fs::read_to_string("/sys/class/dmi/id/sys_vendor") {
        let v = content.trim();
        if !v.is_empty() && v != "To Be Filled By O.E.M." {
            virtualization.push(format!("vendor:{v}"));
        }
    }
    if let Ok(content) = fs::read_to_string("/sys/class/dmi/id/product_name") {
        let v = content.trim();
        if !v.is_empty() && v != "To Be Filled By O.E.M." {
            virtualization.push(format!("product:{v}"));
        }
    }
    if let Ok(content) = fs::read_to_string("/proc/cpuinfo") {
        for line in content.lines() {
            if line.starts_with("hypervisor vendor id")
                && let Some(val) = line.split_once(':')
                && !val.1.trim().is_empty()
            {
                virtualization.push(format!("hypervisor:{}", val.1.trim()));
            }
        }
    }
    let virtualization = if virtualization.is_empty() {
        json!(null)
    } else {
        json!(virtualization)
    };

    // Danh sách IP qua sysinfo Networks (đã import, ổn định).
    let mut all_ips = Vec::new();
    let mut private_ips = Vec::new();
    let networks = sysinfo::Networks::new();
    for net in networks.list() {
        for addr in net.1.ip_networks() {
            let ip = addr.addr;
            match ip {
                IpAddr::V4(v4) => {
                    if v4.is_loopback() || v4.is_link_local() || v4.is_unspecified() {
                        continue;
                    }
                    let s = v4.to_string();
                    all_ips.push(s.clone());
                    if v4.is_private() {
                        private_ips.push(s);
                    }
                }
                IpAddr::V6(v6) => {
                    let segs = v6.segments();
                    if segs[0] & 0xffc0 == 0xfe80
                        || segs == [0, 0, 0, 0, 0, 0, 0, 1]
                        || segs == [0, 0, 0, 0, 0, 0, 0, 0]
                    {
                        continue;
                    }
                    let s = v6.to_string();
                    all_ips.push(s.clone());
                    if segs[0] & 0xfd00 == 0xfd00 {
                        private_ips.push(s);
                    }
                }
            }
        }
    }
    all_ips.dedup();
    private_ips.dedup();

    json!({
        "os": os_name,
        "os_version": os_version,
        "kernel_version": kernel_version,
        "hostname": hostname,
        "build_version": build_version,
        "virtualization": virtualization,
        "ips": all_ips,
        "private_ips": private_ips,
    })
}

/// Đọc /etc/os-release, trả về (NAME, VERSION).
fn read_os_release() -> (String, String) {
    let content = match fs::read_to_string("/etc/os-release") {
        Ok(c) => c,
        Err(_) => return (String::new(), String::new()),
    };
    let mut name = String::new();
    let mut version = String::new();
    for line in content.lines() {
        if let Some((k, v)) = line.split_once('=') {
            let v = v.trim_matches('"').trim();
            match k {
                "NAME" => name = v.to_owned(),
                "VERSION" => version = v.to_owned(),
                _ => {}
            }
        }
    }
    (name, version)
}

impl SystemState {
    pub fn new(root: &Path) -> Self {
        let mut metrics_system = System::new();
        metrics_system.refresh_cpu_all();
        Self {
            root: std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf()),
            sampler: Arc::new(tokio::sync::Mutex::new(())),
            process_sampler: Arc::new(tokio::sync::Mutex::new(())),
            process_probe: Mutex::new(ProcessProbe {
                process_system: System::new(),
                process_cache: None,
                owners: HashMap::new(),
            }),
            probe: Mutex::new(Probe {
                metrics_system,
                disks: Disks::new(),
                networks: Networks::new(),
                metrics_cache: None,
                last_disk: None,
                last_network: None,
                last_disk_refresh: None,
                gpu_cache: None,
                physical_cores: System::physical_core_count(),
            }),
        }
    }

    pub async fn snapshot(self: &Arc<Self>) -> Result<Value, ApiError> {
        let guard = self.sampler.clone().lock_owned().await;
        {
            let probe = self.probe.lock().unwrap_or_else(|e| e.into_inner());
            if let Some((at, value)) = &probe.metrics_cache
                && at.elapsed() < METRICS_TTL
            {
                return Ok(value.clone());
            }
        }
        let state = self.clone();
        let root = self.root.clone();
        tokio::task::spawn_blocking(move || {
            // Retain the permit even if the requesting client disconnects. A native
            // probe cannot be cancelled, so a cancelled request must not queue more.
            let _guard = guard;
            let mut probe = state.probe.lock().unwrap_or_else(|e| e.into_inner());
            let mut value = probe.sample_metrics(&state.root);
            if let Some(obj) = value.as_object_mut() {
                obj.insert("system".to_owned(), system_info(&root));
            }
            probe.metrics_cache = Some((Instant::now(), value.clone()));
            value
        })
        .await
        .map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
    }

    async fn processes(self: &Arc<Self>, query: ProcessQuery) -> Result<Value, ApiError> {
        let query = query.validate()?;
        // Process enumeration and account lookup can be slow on busy hosts.
        // Give them their own single-flight lane so CPU samples keep updating.
        let guard = self.process_sampler.clone().lock_owned().await;
        let state = self.clone();
        tokio::task::spawn_blocking(move || {
            let _guard = guard;
            let snapshot = {
                let mut probe = state
                    .process_probe
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                if let Some((at, snapshot)) = &probe.process_cache
                    && at.elapsed() < PROCESS_TTL
                {
                    snapshot.clone()
                } else {
                    let snapshot = Arc::new(probe.sample_processes());
                    probe.process_cache = Some((Instant::now(), snapshot.clone()));
                    snapshot
                }
            };
            snapshot.window(&query)
        })
        .await
        .map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
    }

    async fn invalidate_processes(&self) {
        let _guard = self.process_sampler.lock().await;
        self.process_probe
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .process_cache = None;
    }
}

fn round1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}
fn percentage(used: u64, total: u64) -> Option<f64> {
    (total > 0).then(|| round1((used as f64 / total as f64 * 100.0).clamp(0.0, 100.0)))
}
fn delta_rate(current: u64, previous: u64, seconds: f64, divisor: f64) -> f64 {
    if seconds <= 0.0 {
        0.0
    } else {
        current.saturating_sub(previous) as f64 / seconds / divisor
    }
}

impl Probe {
    fn sample_metrics(&mut self, root: &Path) -> Value {
        let at = Instant::now();
        self.metrics_system.refresh_cpu_usage();
        self.metrics_system.refresh_memory();
        // CPU frequency changes far less often than utilization.
        let heavy_refresh = self
            .last_disk_refresh
            .is_none_or(|t| t.elapsed() >= Duration::from_secs(2));
        if heavy_refresh {
            self.metrics_system.refresh_cpu_frequency();
            self.disks.refresh(true);
            self.last_disk_refresh = Some(at);
        } else {
            // Keep disk I/O deltas aligned with the shared metrics interval.
            self.disks
                .refresh_specifics(false, sysinfo::DiskRefreshKind::nothing().with_io_usage());
        }
        let mut total_mem = self.metrics_system.total_memory();
        let mut used_mem = self.metrics_system.used_memory();
        if total_mem == 0
            && let Some((total, used)) = fallback_memory()
        {
            total_mem = total;
            used_mem = used;
        }
        let cpus = self.metrics_system.cpus();
        let cpu_available = !cpus.is_empty() && cpu_probe_available();
        let logical = if cpu_available {
            cpus.len()
        } else {
            std::thread::available_parallelism()
                .map(usize::from)
                .unwrap_or(1)
        };
        let per_core: Vec<f64> = if cpu_available {
            cpus.iter().map(|c| round1(c.cpu_usage() as f64)).collect()
        } else {
            Vec::new()
        };
        let frequency = (!cpus.is_empty())
            .then(|| cpus.iter().map(|c| c.frequency() as f64).sum::<f64>() / cpus.len() as f64)
            .filter(|value| *value > 0.0);
        let mut disk_items: Vec<Value> = Vec::new();
        for disk in self.disks.list() {
            let total = disk.total_space();
            if total == 0 {
                continue;
            }
            let used = total.saturating_sub(disk.available_space());
            disk_items.push(json!({
                "mount": disk.mount_point().to_string_lossy(),
                "device": disk.name().to_string_lossy(),
                "fstype": disk.file_system().to_string_lossy(),
                "percent": percentage(used, total),
                "used_gb": round1(used as f64 / GIB),
                "total_gb": round1(total as f64 / GIB),
            }));
        }
        if disk_items.is_empty()
            && let Some((total, used)) = fallback_disk(root)
        {
            disk_items.push(json!({"mount":root.to_string_lossy(),"device":"","fstype":"", "percent":percentage(used,total),"used_gb":round1(used as f64 / GIB),"total_gb":round1(total as f64 / GIB)}));
        }
        let default_disk = disk_items
            .iter()
            .filter(|d| root.starts_with(d["mount"].as_str().unwrap_or("")))
            .max_by_key(|d| d["mount"].as_str().map(str::len).unwrap_or(0))
            .or_else(|| disk_items.first());
        let mut disk = default_disk
            .cloned()
            .unwrap_or_else(|| json!({"percent":null,"used_gb":null,"total_gb":null}));
        let counters = disk_counters(root, &self.disks);
        let io_available = counters.is_some();
        let (read_rate, write_rate, active) = match (counters, self.last_disk) {
            (Some(current), Some((previous_at, previous))) => {
                let dt = at.duration_since(previous_at).as_secs_f64();
                let active = match (current.busy_ms, previous.busy_ms) {
                    (Some(current), Some(previous)) => {
                        Some((delta_rate(current, previous, dt, 10.0)).clamp(0.0, 100.0))
                    }
                    _ => None,
                };
                (
                    delta_rate(current.read, previous.read, dt, 1024.0),
                    delta_rate(current.written, previous.written, dt, 1024.0),
                    active,
                )
            }
            _ => (0.0, 0.0, None),
        };
        // Numeric zero is the legacy client's unavailable-rate sentinel; availability.disk_io
        // distinguishes it from a measured idle disk without changing the preserved HTML.
        disk["read_kbps"] = json!(round1(read_rate));
        disk["write_kbps"] = json!(round1(write_rate));
        disk["active_percent"] = json!(active.map(round1));
        self.last_disk = counters.map(|value| (at, value));
        let disk_available = default_disk.is_some();
        self.networks.refresh(true);
        let network_dt = self
            .last_network
            .map(|t| at.duration_since(t).as_secs_f64());
        let mut network_items = serde_json::Map::new();
        let (mut recv_total, mut sent_total) = (0.0, 0.0);
        for (name, data) in self.networks.list() {
            let recv = network_dt
                .map(|dt| data.received() as f64 / dt.max(0.001) / 125.0)
                .unwrap_or(0.0);
            let sent = network_dt
                .map(|dt| data.transmitted() as f64 / dt.max(0.001) / 125.0)
                .unwrap_or(0.0);
            recv_total += recv;
            sent_total += sent;
            network_items.insert(
                name.clone(),
                json!({"recv_kbps":round1(recv),"sent_kbps":round1(sent)}),
            );
        }
        self.last_network = Some(at);
        if self.gpu_cache.as_ref().is_none_or(|(t, values)| {
            t.elapsed()
                >= if values.is_empty() {
                    GPU_MISSING_TTL
                } else {
                    Duration::from_secs(2)
                }
        }) {
            self.gpu_cache = Some((Instant::now(), probe_gpus()));
        }
        let gpus = self
            .gpu_cache
            .as_ref()
            .map(|(_, g)| g.clone())
            .unwrap_or_default();
        json!({
            "cpu": {"percent":if cpu_available { Some(round1(self.metrics_system.global_cpu_usage() as f64)) } else { None }, "per_core":per_core,"freq_current":frequency,"cores_physical":self.physical_cores,"cores_logical":logical,"uptime_seconds":System::uptime()},
            "ram":{"percent":percentage(used_mem,total_mem),"used_gb":(total_mem>0).then(||round1(used_mem as f64/GIB)),"total_gb":(total_mem>0).then(||round1(total_mem as f64/GIB))},
            "disk":disk,"disks":disk_items,
            "networks":{"total_recv":round1(recv_total),"total_sent":round1(sent_total),"items":network_items},
            "gpu":gpus.first(),"gpus":gpus,
            "availability":{"cpu":cpu_available,"memory":total_mem>0,"disk":disk_available,"disk_io":io_available,"network":!self.networks.list().is_empty()},
            "sampled_at":crate::now(),
        })
    }
}

impl ProcessProbe {
    fn sample_processes(&mut self) -> ProcessSnapshot {
        self.process_system.refresh_memory();
        self.process_system.refresh_processes_specifics(
            ProcessesToUpdate::All,
            true,
            ProcessRefreshKind::nothing()
                .with_cpu()
                .with_memory()
                .with_user(UpdateKind::OnlyIfNotSet)
                .without_tasks(),
        );
        let mut total_mem = self.process_system.total_memory();
        if total_mem == 0 {
            total_mem = fallback_memory().map(|(t, _)| t).unwrap_or(0);
        }
        let mut alive = HashSet::new();
        let mut rows = Vec::with_capacity(self.process_system.processes().len());
        for (pid, process) in self.process_system.processes() {
            let key = (pid.as_u32(), process.start_time());
            alive.insert(key);
            let owner = self
                .owners
                .entry(key)
                .or_insert_with(|| process_owner(pid.as_u32(), process))
                .clone();
            let name = process.name().to_string_lossy().into_owned();
            let status = process.status().to_string();
            rows.push(ProcessRow {
                pid: pid.as_u32(),
                name_lower: name.to_lowercase(),
                user_lower: owner.to_lowercase(),
                status_lower: status.to_lowercase(),
                name,
                user: owner,
                cpu: round1(process.cpu_usage() as f64),
                mem: percentage(process.memory(), total_mem).unwrap_or(0.0),
                status,
                exe: String::new(),
            });
        }
        self.owners.retain(|key, _| alive.contains(key));
        ProcessSnapshot {
            rows,
            restricted: cfg!(target_os = "android"),
            sampled_at: crate::now(),
        }
    }
}

fn probe_gpus() -> Vec<Value> {
    let mut command = Command::new("nvidia-smi");
    command
        .args([
            "--query-gpu=name,utilization.gpu,memory.used,memory.total",
            "--format=csv,noheader,nounits",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }
    let Ok(mut child) = command.spawn() else {
        return Vec::new();
    };
    let deadline = Instant::now() + Duration::from_secs(1);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                if !status.success() {
                    return Vec::new();
                }
                let mut output = String::new();
                if let Some(stdout) = child.stdout.take() {
                    let _ = stdout.take(64 * 1024).read_to_string(&mut output);
                }
                return parse_gpus(&output);
            }
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(10)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return Vec::new();
            }
        }
    }
}
fn parse_gpus(output: &str) -> Vec<Value> {
    output
        .lines()
        .filter_map(|line| {
            let mut values = line.split(',').map(str::trim);
            let name = values.next()?;
            let util = values.next()?.parse::<f64>().ok()?;
            let used = values.next()?.parse::<f64>().ok()?;
            let total = values.next()?.parse::<f64>().ok()?;
            if values.next().is_some()
                || !util.is_finite()
                || !(0.0..=100.0).contains(&util)
                || !used.is_finite()
                || !total.is_finite()
                || total <= 0.0
                || !(0.0..=total).contains(&used)
            {
                return None;
            }
            Some(json!({"name":name,"util":util,"mem_used":used,"mem_total":total}))
        })
        .collect()
}

#[cfg(any(target_os = "linux", target_os = "android"))]
fn fallback_memory() -> Option<(u64, u64)> {
    let text = std::fs::read_to_string("/proc/meminfo").ok()?;
    let read = |key: &str| {
        text.lines()
            .find_map(|line| {
                line.strip_prefix(key)
                    .and_then(|v| v.split_whitespace().next()?.parse::<u64>().ok())
            })
            .map(|kb| kb * 1024)
    };
    let total = read("MemTotal:")?;
    let available = read("MemAvailable:").or_else(|| read("MemFree:"))?;
    Some((total, total.saturating_sub(available)))
}
#[cfg(not(any(target_os = "linux", target_os = "android")))]
fn fallback_memory() -> Option<(u64, u64)> {
    None
}

#[cfg(unix)]
#[allow(clippy::unnecessary_cast)] // libc statvfs integer widths vary across Unix targets.
fn fallback_disk(root: &Path) -> Option<(u64, u64)> {
    use std::os::unix::ffi::OsStrExt;
    let path = std::ffi::CString::new(root.as_os_str().as_bytes()).ok()?;
    let mut stat = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY: path is NUL-terminated and stat points to writable statvfs storage.
    if unsafe { libc::statvfs(path.as_ptr(), stat.as_mut_ptr()) } != 0 {
        return None;
    }
    let stat = unsafe { stat.assume_init() };
    let block_size = stat.f_frsize as u64;
    let total = (stat.f_blocks as u64).saturating_mul(block_size);
    let used = total.saturating_sub((stat.f_bavail as u64).saturating_mul(block_size));
    Some((total, used))
}
#[cfg(not(unix))]
fn fallback_disk(_root: &Path) -> Option<(u64, u64)> {
    None
}
#[derive(Clone, Copy)]
struct DiskCounters {
    read: u64,
    written: u64,
    busy_ms: Option<u64>,
}

#[cfg(any(target_os = "linux", target_os = "android"))]
fn cpu_probe_available() -> bool {
    std::fs::File::open("/proc/stat").is_ok()
}
#[cfg(not(any(target_os = "linux", target_os = "android")))]
fn cpu_probe_available() -> bool {
    sysinfo::IS_SUPPORTED_SYSTEM
}

#[cfg(any(target_os = "linux", target_os = "android"))]
fn disk_counters(root: &Path, disks: &Disks) -> Option<DiskCounters> {
    // The displayed usage is for the filesystem containing the project. Summing
    // every device incorrectly attributes unrelated drives (and parent devices)
    // to that filesystem and can double-count partition I/O.
    let disk = disks
        .list()
        .iter()
        .filter(|disk| root.starts_with(disk.mount_point()))
        .max_by_key(|disk| disk.mount_point().as_os_str().len())?;
    let device = std::fs::canonicalize(disk.name()).unwrap_or_else(|_| PathBuf::from(disk.name()));
    let name = device.file_name()?.to_str()?;
    let text = std::fs::read_to_string("/proc/diskstats").ok()?;
    parse_disk_counters(&text, name)
}

#[cfg(any(target_os = "linux", target_os = "android"))]
fn parse_disk_counters(text: &str, device: &str) -> Option<DiskCounters> {
    for line in text.lines() {
        let mut fields = line.split_whitespace();
        if fields.nth(2) != Some(device) {
            continue;
        }
        let read = fields.nth(2)?.parse::<u64>().ok()?.saturating_mul(512);
        let written = fields.nth(3)?.parse::<u64>().ok()?.saturating_mul(512);
        let busy_ms = fields.nth(2)?.parse::<u64>().ok()?;
        return Some(DiskCounters {
            read,
            written,
            busy_ms: Some(busy_ms),
        });
    }
    None
}
#[cfg(windows)]
fn disk_counters(root: &Path, _disks: &Disks) -> Option<DiskCounters> {
    windows_native::disk_counters(root)
}
#[cfg(not(any(target_os = "linux", target_os = "android", windows)))]
fn disk_counters(_root: &Path, disks: &Disks) -> Option<DiskCounters> {
    let mut result = DiskCounters {
        read: 0,
        written: 0,
        busy_ms: None,
    };
    for disk in disks.list() {
        let io = disk.usage();
        result.read = result.read.saturating_add(io.total_read_bytes);
        result.written = result.written.saturating_add(io.total_written_bytes);
    }
    (!disks.list().is_empty()).then_some(result)
}

#[cfg(unix)]
fn process_owner(_pid: u32, process: &sysinfo::Process) -> String {
    use std::ffi::CStr;
    let Some(uid) = process.user_id() else {
        return "Unknown".into();
    };
    let uid = **uid;
    let mut buffer = vec![0u8; 16 * 1024];
    let mut passwd = std::mem::MaybeUninit::<libc::passwd>::uninit();
    let mut out = std::ptr::null_mut();
    // SAFETY: all output pointers reference valid writable buffers, and passwd is used only on success.
    let result = unsafe {
        libc::getpwuid_r(
            uid,
            passwd.as_mut_ptr(),
            buffer.as_mut_ptr().cast(),
            buffer.len(),
            &mut out,
        )
    };
    if result == 0 && !out.is_null() {
        let passwd = unsafe { passwd.assume_init() };
        if !passwd.pw_name.is_null() {
            return unsafe { CStr::from_ptr(passwd.pw_name) }
                .to_string_lossy()
                .into_owned();
        }
    }
    format!("uid:{uid}")
}
#[cfg(windows)]
fn process_owner(pid: u32, _process: &sysinfo::Process) -> String {
    windows_native::owner(pid).unwrap_or_else(|| "Unknown".into())
}
#[cfg(not(any(unix, windows)))]
fn process_owner(_pid: u32, _process: &sysinfo::Process) -> String {
    "Unknown".into()
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/resource_manager", get(metrics))
        .route("/api/processes", get(processes))
        .route("/api/processes/kill", post(kill_process))
        .route("/api/processes/priority", post(priority))
        .route("/ws/metrics", get(metrics_upgrade))
}
async fn metrics(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    Ok(Json(state.system.snapshot().await?))
}
async fn processes(
    State(state): State<AppState>,
    Query(query): Query<ProcessQuery>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(state.system.processes(query).await?))
}
async fn metrics_upgrade(
    State(state): State<AppState>,
    axum::Extension(lease): axum::Extension<crate::auth::SessionLease>,
    ws: WebSocketUpgrade,
) -> Response {
    ws.max_message_size(64 * 1024)
        .max_frame_size(64 * 1024)
        .on_upgrade(move |socket| lease.run_until_revoked(metrics_socket(socket, state.system)))
}
async fn metrics_socket(mut socket: WebSocket, state: Arc<SystemState>) {
    let mut timer = tokio::time::interval(METRICS_TTL);
    timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            _=timer.tick()=> {
                let Ok(value)=state.snapshot().await else {break;};
                if !matches!(tokio::time::timeout(Duration::from_secs(5),socket.send(Message::Text(value.to_string().into()))).await,Ok(Ok(()))) {break;}
            }
            incoming=socket.recv()=>match incoming {
                Some(Ok(Message::Close(_)))|None|Some(Err(_))=>break,
                Some(Ok(Message::Ping(data)))=>{if socket.send(Message::Pong(data)).await.is_err(){break;}},
                _=>{}
            }
        }
    }
}

#[derive(Deserialize)]
struct ProcessRequest {
    pid: u32,
    priority: Option<i32>,
}
fn validate_pid(pid: u32) -> Result<(), ApiError> {
    if pid == 0 || pid > i32::MAX as u32 {
        Err(ApiError(StatusCode::BAD_REQUEST, "Invalid PID".into()))
    } else {
        Ok(())
    }
}
async fn kill_process(
    State(state): State<AppState>,
    Json(data): Json<ProcessRequest>,
) -> Result<Json<Value>, ApiError> {
    validate_pid(data.pid)?;
    tokio::task::spawn_blocking(move || kill_native(data.pid))
        .await
        .map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))??;
    state.system.invalidate_processes().await;
    Ok(Json(json!({"status":"ok"})))
}
async fn priority(
    State(state): State<AppState>,
    Json(data): Json<ProcessRequest>,
) -> Result<Json<Value>, ApiError> {
    validate_pid(data.pid)?;
    let value = data
        .priority
        .ok_or_else(|| ApiError(StatusCode::BAD_REQUEST, "Missing priority".into()))?;
    tokio::task::spawn_blocking(move || priority_native(data.pid, value))
        .await
        .map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))??;
    state.system.invalidate_processes().await;
    Ok(Json(json!({"status":"ok"})))
}
#[cfg(unix)]
fn kill_native(pid: u32) -> Result<(), ApiError> {
    // SAFETY: positive PID checked before invocation; SIGKILL is a valid signal.
    if unsafe { libc::kill(pid as i32, libc::SIGKILL) } == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error().into())
    }
}
#[cfg(unix)]
fn priority_native(pid: u32, value: i32) -> Result<(), ApiError> {
    // Preserve the existing Windows-oriented UI while accepting native nice values.
    let nice = match value {
        64 => 19,
        16384 => 10,
        32 => 0,
        32768 => -5,
        128 => -10,
        256 => -20,
        v if (-20..=19).contains(&v) => v,
        _ => return Err(ApiError(StatusCode::BAD_REQUEST, "Invalid priority".into())),
    };
    // SAFETY: valid positive process ID and nice range checked above.
    if unsafe { libc::setpriority(libc::PRIO_PROCESS, pid, nice) } == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error().into())
    }
}
#[cfg(windows)]
fn kill_native(pid: u32) -> Result<(), ApiError> {
    windows_native::kill(pid).map_err(Into::into)
}
#[cfg(windows)]
fn priority_native(pid: u32, value: i32) -> Result<(), ApiError> {
    if ![64, 16384, 32, 32768, 128, 256].contains(&value) {
        return Err(ApiError(StatusCode::BAD_REQUEST, "Invalid priority".into()));
    }
    windows_native::priority(pid, value as u32).map_err(Into::into)
}
#[cfg(not(any(unix, windows)))]
fn kill_native(_pid: u32) -> Result<(), ApiError> {
    Err(ApiError(
        StatusCode::NOT_IMPLEMENTED,
        "Process control is unavailable on this OS".into(),
    ))
}
#[cfg(not(any(unix, windows)))]
fn priority_native(_pid: u32, _value: i32) -> Result<(), ApiError> {
    Err(ApiError(
        StatusCode::NOT_IMPLEMENTED,
        "Process priority is unavailable on this OS".into(),
    ))
}

#[cfg(windows)]
mod windows_native {
    use std::{ffi::c_void, io, ptr};
    type Handle = *mut c_void;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> Handle;
        fn CloseHandle(handle: Handle) -> i32;
        fn TerminateProcess(handle: Handle, exit: u32) -> i32;
        fn SetPriorityClass(handle: Handle, class: u32) -> i32;
    }
    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn OpenProcessToken(process: Handle, access: u32, token: *mut Handle) -> i32;
        fn GetTokenInformation(
            token: Handle,
            class: u32,
            data: *mut c_void,
            length: u32,
            required: *mut u32,
        ) -> i32;
        fn LookupAccountSidW(
            system: *const u16,
            sid: *mut c_void,
            name: *mut u16,
            name_len: *mut u32,
            domain: *mut u16,
            domain_len: *mut u32,
            use_type: *mut u32,
        ) -> i32;
    }
    struct Owned(Handle);
    impl Drop for Owned {
        fn drop(&mut self) {
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
    fn open(pid: u32, access: u32) -> io::Result<Owned> {
        let handle = unsafe { OpenProcess(access, 0, pid) };
        if handle.is_null() {
            Err(io::Error::last_os_error())
        } else {
            Ok(Owned(handle))
        }
    }
    pub fn kill(pid: u32) -> io::Result<()> {
        let handle = open(pid, 1)?;
        if unsafe { TerminateProcess(handle.0, 1) } == 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    }
    pub fn priority(pid: u32, class: u32) -> io::Result<()> {
        let handle = open(pid, 0x0200)?;
        if unsafe { SetPriorityClass(handle.0, class) } == 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    }
    #[repr(C)]
    struct Performance {
        read: i64,
        written: i64,
        read_time: i64,
        write_time: i64,
        idle_time: i64,
        read_count: u32,
        write_count: u32,
        queue_depth: u32,
        split_count: u32,
        query_time: i64,
        storage_device_number: u32,
        storage_manager_name: [u16; 8],
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateFileW(
            name: *const u16,
            access: u32,
            share: u32,
            security: *mut c_void,
            disposition: u32,
            flags: u32,
            template: Handle,
        ) -> Handle;
        fn DeviceIoControl(
            device: Handle,
            code: u32,
            input: *mut c_void,
            input_len: u32,
            output: *mut c_void,
            output_len: u32,
            returned: *mut u32,
            overlapped: *mut c_void,
        ) -> i32;
    }
    pub fn disk_counters(root: &std::path::Path) -> Option<super::DiskCounters> {
        use std::os::windows::ffi::OsStrExt;
        use std::path::{Component, Prefix};
        let Component::Prefix(prefix) = root.components().next()? else {
            return None;
        };
        let drive = match prefix.kind() {
            Prefix::Disk(drive) | Prefix::VerbatimDisk(drive) => drive,
            _ => return None,
        };
        let volume = format!("\\\\.\\{}:", char::from(drive));
        let name: Vec<u16> = std::ffi::OsStr::new(&volume)
            .encode_wide()
            .chain(Some(0))
            .collect();
        let raw =
            unsafe { CreateFileW(name.as_ptr(), 0, 3, ptr::null_mut(), 3, 0, ptr::null_mut()) };
        if raw.is_null() || raw as isize == -1 {
            return None;
        }
        let handle = Owned(raw);
        let mut data = std::mem::MaybeUninit::<Performance>::uninit();
        let mut returned = 0;
        if unsafe {
            DeviceIoControl(
                handle.0,
                0x00070020,
                ptr::null_mut(),
                0,
                data.as_mut_ptr().cast(),
                size_of::<Performance>() as u32,
                &mut returned,
                ptr::null_mut(),
            )
        } == 0
        {
            return None;
        }
        let data = unsafe { data.assume_init() };
        Some(super::DiskCounters {
            read: data.read.max(0) as u64,
            written: data.written.max(0) as u64,
            busy_ms: Some(data.query_time.saturating_sub(data.idle_time).max(0) as u64 / 10_000),
        })
    }
    pub fn owner(pid: u32) -> Option<String> {
        let process = open(pid, 0x1000).ok()?;
        let mut token = ptr::null_mut();
        if unsafe { OpenProcessToken(process.0, 8, &mut token) } == 0 {
            return None;
        }
        let token = Owned(token);
        let mut size = 0;
        unsafe {
            GetTokenInformation(token.0, 1, ptr::null_mut(), 0, &mut size);
        }
        if size == 0 || size > 64 * 1024 {
            return None;
        }
        // usize storage keeps TOKEN_USER suitably aligned for its pointer field.
        let mut data = vec![0usize; (size as usize + size_of::<usize>() - 1) / size_of::<usize>()];
        if unsafe { GetTokenInformation(token.0, 1, data.as_mut_ptr().cast(), size, &mut size) }
            == 0
        {
            return None;
        }
        let sid = unsafe { *(data.as_ptr() as *const *mut c_void) };
        let (mut name_len, mut domain_len, mut use_type) = (0, 0, 0);
        unsafe {
            LookupAccountSidW(
                ptr::null(),
                sid,
                ptr::null_mut(),
                &mut name_len,
                ptr::null_mut(),
                &mut domain_len,
                &mut use_type,
            );
        }
        if name_len == 0 || name_len > 32768 || domain_len > 32768 {
            return None;
        }
        let mut name = vec![0u16; name_len as usize];
        let mut domain = vec![0u16; domain_len as usize];
        if unsafe {
            LookupAccountSidW(
                ptr::null(),
                sid,
                name.as_mut_ptr(),
                &mut name_len,
                domain.as_mut_ptr(),
                &mut domain_len,
                &mut use_type,
            )
        } == 0
        {
            return None;
        }
        let name = String::from_utf16_lossy(&name[..name_len as usize]);
        let domain = String::from_utf16_lossy(&domain[..domain_len as usize]);
        Some(if domain.is_empty() {
            name
        } else {
            format!("{domain}\\{name}")
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manager_metrics_upgrade_requires_a_revocable_session() {
        let source = include_str!("backend.rs");
        let handler = source
            .split_once("async fn metrics_upgrade(")
            .unwrap()
            .1
            .split_once("async fn metrics_socket(")
            .unwrap()
            .0
            .split_whitespace()
            .collect::<String>();
        assert!(
            handler.contains("axum::Extension(lease):axum::Extension<crate::auth::SessionLease>")
        );
        assert!(handler.contains("lease.run_until_revoked(metrics_socket(socket,state.system))"));
    }

    #[test]
    fn rates_handle_counter_reset_and_zero_time() {
        assert_eq!(delta_rate(2048, 1024, 2.0, 1024.0), 0.5);
        assert_eq!(delta_rate(0, 1024, 2.0, 1024.0), 0.0);
        assert_eq!(delta_rate(2048, 1024, 0.0, 1024.0), 0.0);
        assert_eq!(percentage(2, 0), None);
    }
    fn process_snapshot(count: u32) -> ProcessSnapshot {
        ProcessSnapshot {
            rows: (1..=count)
                .map(|pid| ProcessRow {
                    pid,
                    name: format!("Ứng dụng {pid}"),
                    name_lower: format!("ứng dụng {pid}"),
                    user: if pid % 2 == 0 { "SYSTEM" } else { "tester" }.into(),
                    user_lower: if pid % 2 == 0 { "system" } else { "tester" }.into(),
                    cpu: f64::from(pid),
                    mem: 0.0,
                    status: "Running".into(),
                    status_lower: "running".into(),
                    exe: String::new(),
                })
                .collect(),
            restricted: false,
            sampled_at: 123.0,
        }
    }
    #[test]
    fn process_windows_are_bounded_and_keep_full_filtered_totals() {
        let snapshot = process_snapshot(20_000);
        let query = ProcessQuery {
            offset: 1_000,
            limit: u64::MAX,
            sort: ProcessSort::Pid,
            order: ProcessOrder::Asc,
            ..ProcessQuery::default()
        }
        .validate()
        .unwrap();
        let result = snapshot.window(&query);
        let rows = result["processes"].as_array().unwrap();
        assert_eq!(result["total"], 20_000);
        assert_eq!(result["limit"], PROCESS_WINDOW_LIMIT);
        assert_eq!(result["window_start"], 872);
        assert_eq!(rows.len(), 384);
        assert_eq!(rows[0]["pid"], 873);
        assert_eq!(rows[383]["pid"], 1_256);
        assert!(rows[0].get("name_lower").is_none());
    }
    #[test]
    fn process_search_filter_sort_and_offsets_apply_to_whole_snapshot() {
        let snapshot = process_snapshot(1_000);
        let query = ProcessQuery {
            q: "ỨNG DỤNG 9".into(),
            filter: ProcessFilter::User,
            limit: 3,
            ..ProcessQuery::default()
        }
        .validate()
        .unwrap();
        let result = snapshot.window(&query);
        assert_eq!(result["total"], 56);
        assert_eq!(result["total_all"], 1_000);
        assert_eq!(result["processes"][0]["pid"], 999);
        let result = snapshot.window(
            &ProcessQuery {
                q: "1".into(),
                offset: u64::MAX,
                limit: 0,
                ..ProcessQuery::default()
            }
            .validate()
            .unwrap(),
        );
        assert_eq!(result["limit"], 1);
        assert_eq!(result["offset"], result["total"].as_u64().unwrap() - 1);
        assert!(result["processes"].as_array().unwrap().len() <= 3);
        assert!(
            ProcessQuery {
                q: "a".repeat(257),
                ..ProcessQuery::default()
            }
            .validate()
            .is_err()
        );
        assert!(serde_json::from_value::<ProcessQuery>(json!({"sort":"invalid"})).is_err());
        assert!(serde_json::from_value::<ProcessQuery>(json!({"filter":"invalid"})).is_err());
        assert!(serde_json::from_value::<ProcessQuery>(json!({"order":"invalid"})).is_err());
    }
    #[test]
    fn gpu_parser_ignores_unavailable_measurements() {
        let gpus = parse_gpus(
            "RTX 4090, 12, 1024, 24576\nUnknown, N/A, N/A, N/A\nBroken, NaN, 1, 2\nBroken, 50, inf, inf\nBroken, 101, 1, 2\nBroken, 50, 3, 2\n",
        );
        assert_eq!(gpus.len(), 1);
        assert_eq!(gpus[0]["util"], 12.0);
    }
    #[cfg(any(target_os = "linux", target_os = "android"))]
    #[test]
    fn disk_io_uses_exact_selected_device_and_kernel_sector_units() {
        let text = "8 0 sda 1 0 800 0 1 0 900 0 0 100 0\n8 1 sda1 1 0 10 0 1 0 20 0 0 30 0\n8 2 sda2 1 0 300 0 1 0 400 0 0 500 0\n";
        let counters = parse_disk_counters(text, "sda1").unwrap();
        assert_eq!(counters.read, 10 * 512);
        assert_eq!(counters.written, 20 * 512);
        assert_eq!(counters.busy_ms, Some(30));
        assert!(parse_disk_counters(text, "sdb").is_none());
        assert!(parse_disk_counters("8 1 sda1 1", "sda1").is_none());
    }
    #[test]
    fn cached_metrics_do_not_queue_a_blocking_worker() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .max_blocking_threads(1)
            .build()
            .unwrap();
        let state = Arc::new(SystemState::new(Path::new(".")));
        state.probe.lock().unwrap().metrics_cache =
            Some((Instant::now(), json!({"sampled_at":123})));
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let blocker = runtime.spawn_blocking(move || {
            started_tx.send(()).unwrap();
            release_rx.recv().unwrap();
        });
        started_rx.recv().unwrap();
        let result = runtime.block_on(async {
            tokio::time::timeout(Duration::from_millis(200), state.snapshot()).await
        });
        // Release before assertions so an intentional regression cannot prevent
        // runtime shutdown while its sole blocking worker is occupied.
        release_tx.send(()).unwrap();
        runtime.block_on(blocker).unwrap();
        assert_eq!(result.unwrap().unwrap()["sampled_at"], 123);
    }
    #[tokio::test]
    async fn process_scan_does_not_block_cpu_snapshots() {
        let state = Arc::new(SystemState::new(Path::new(".")));
        state.probe.lock().unwrap().metrics_cache =
            Some((Instant::now(), json!({"sampled_at":456})));
        // Simulate a long native process scan retaining its lane. Metrics must
        // still serve the shared CPU snapshot without waiting for that scan.
        let process_guard = state.process_sampler.lock().await;
        let result = tokio::time::timeout(Duration::from_millis(200), state.snapshot()).await;
        drop(process_guard);
        assert_eq!(result.unwrap().unwrap()["sampled_at"], 456);
    }
    #[tokio::test]
    async fn snapshots_are_shared_for_all_consumers() {
        let state = Arc::new(SystemState::new(Path::new(".")));
        let uptime_before = System::uptime();
        let first = state.snapshot().await.unwrap();
        let second = state.snapshot().await.unwrap();
        assert_eq!(first["sampled_at"], second["sampled_at"]);
        assert!(first["cpu"]["cores_logical"].as_u64().unwrap() > 0);
        let uptime = first["cpu"]["uptime_seconds"].as_u64().unwrap();
        assert!((uptime_before..=System::uptime()).contains(&uptime));
        assert_eq!(
            first["cpu"]["uptime_seconds"],
            second["cpu"]["uptime_seconds"]
        );
        assert!(
            first["ram"]["percent"].is_null()
                || first["ram"]["percent"].as_f64().unwrap().is_finite()
        );
    }
    #[cfg(unix)]
    #[test]
    fn kills_only_requested_child() {
        let mut child = Command::new("sh")
            .args(["-c", "exec sleep 60"])
            .spawn()
            .unwrap();
        kill_native(child.id()).unwrap();
        let result = child.wait().unwrap();
        assert!(!result.success());
        assert!(validate_pid(0).is_err());
    }
}
