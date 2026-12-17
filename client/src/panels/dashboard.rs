use super::*;
use serde_json::json;
use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

const PROCESS_LIMIT: usize = 64;
const PROCESS_DISPLAY_LIMIT: usize = 100_000;
const HISTORY_LIMIT: usize = 90;

pub(super) struct Dashboard {
    performance: bool,
    metrics: Slot,
    processes: Slot,
    operation: Slot,
    live: bool,
    last_request: Option<Instant>,
    last_sample: Option<f64>,
    cpu: History,
    ram: History,
    disk_read: History,
    disk_write: History,
    net_receive: History,
    net_send: History,
    search: String,
    applied_search: String,
    filter: String,
    sort: String,
    ascending: bool,
    total: usize,
    total_all: usize,
    offset: usize,
    kill: Option<(u64, String)>,
}

impl Default for Dashboard {
    fn default() -> Self {
        Self {
            performance: true,
            metrics: Slot::default(),
            processes: Slot::default(),
            operation: Slot::default(),
            live: false,
            last_request: None,
            last_sample: None,
            cpu: History::default(),
            ram: History::default(),
            disk_read: History::default(),
            disk_write: History::default(),
            net_receive: History::default(),
            net_send: History::default(),
            search: String::new(),
            applied_search: String::new(),
            filter: "all".into(),
            sort: "cpu".into(),
            ascending: false,
            total: 0,
            total_all: 0,
            offset: 0,
            kill: None,
        }
    }
}

impl Dashboard {
    pub(super) fn show(&mut self, ui: &mut egui::Ui, cache: &Cache, requests: &mut Requests) {
        ui.heading("Dashboard");
        ui.horizontal(|ui| {
            ui.selectable_value(&mut self.performance, true, "Performance");
            ui.selectable_value(&mut self.performance, false, "Processes");
        });
        ui.separator();
        if let Some(result) = self.operation.completed(cache)
            && success(result)
        {
            self.request_processes(requests, self.offset, false);
        }
        if self.performance {
            self.performance(ui, cache, requests);
        } else {
            self.process_table(ui, cache, requests);
        }
        self.confirm_kill(ui.ctx(), requests);
    }

    fn request_metrics(&mut self, requests: &mut Requests) {
        self.metrics
            .get(requests, "metrics", "/api/resource_manager");
        self.last_request = Some(Instant::now());
    }

    fn performance(&mut self, ui: &mut egui::Ui, cache: &Cache, requests: &mut Requests) {
        if !self.metrics.initialized() {
            self.request_metrics(requests);
        }
        ui.horizontal_wrapped(|ui| {
            if ui.button("Refresh").clicked() {
                self.request_metrics(requests);
            }
            if ui
                .checkbox(&mut self.live, "Live · every 2 seconds")
                .changed()
                && self.live
            {
                self.request_metrics(requests);
            }
            ui.weak("Last 90 samples · disk KiB/s · network kbit/s");
        });
        if self.live {
            if self
                .last_request
                .is_none_or(|at| at.elapsed() >= Duration::from_secs(2))
                && !self.metrics.pending(cache)
            {
                self.request_metrics(requests);
            }
            ui.ctx().request_repaint_after(Duration::from_millis(250));
        }
        loading(ui, self.metrics.pending(cache));
        error_label(ui, self.metrics.fresh(cache));
        let Some(metrics) = self.metrics.value(cache).filter(|value| success(value)) else {
            ui.weak("Refresh to request a system sample.");
            return;
        };
        let sampled_at = number(metrics, "sampled_at");
        if sampled_at.is_some() && sampled_at != self.last_sample {
            self.last_sample = sampled_at;
            self.cpu.push(number(&metrics["cpu"], "percent"));
            self.ram.push(number(&metrics["ram"], "percent"));
            let disk_available = metrics["availability"]["disk_io"].as_bool() == Some(true);
            let network_available = metrics["availability"]["network"].as_bool() == Some(true);
            self.disk_read.push(
                disk_available
                    .then(|| number(&metrics["disk"], "read_kbps"))
                    .flatten(),
            );
            self.disk_write.push(
                disk_available
                    .then(|| number(&metrics["disk"], "write_kbps"))
                    .flatten(),
            );
            self.net_receive.push(
                network_available
                    .then(|| number(&metrics["networks"], "total_recv"))
                    .flatten(),
            );
            self.net_send.push(
                network_available
                    .then(|| number(&metrics["networks"], "total_sent"))
                    .flatten(),
            );
        }
        egui::ScrollArea::vertical()
            .id_salt("performance-scroll")
            .show(ui, |ui| {
                let columns = if ui.available_width() >= 680.0 { 2 } else { 1 };
                for row in 0..(4 / columns) {
                    ui.columns(columns, |uis| {
                        for (column, ui) in uis.iter_mut().enumerate() {
                            let index = row * columns + column;
                            egui::Frame::group(ui.style()).show(ui, |ui| {
                                ui.set_min_width((ui.available_width() - 2.0).max(0.0));
                                match index {
                                    0 => {
                                        ui.strong("CPU");
                                        ui.heading(percent(number(&metrics["cpu"], "percent")));
                                        graph(
                                            ui,
                                            &[(&self.cpu, egui::Color32::from_rgb(65, 165, 245))],
                                            Some(100.0),
                                        );
                                        ui.weak(format!(
                                            "{} physical · {} logical cores",
                                            metrics["cpu"]["cores_physical"]
                                                .as_u64()
                                                .map_or("?".into(), |v| v.to_string()),
                                            metrics["cpu"]["cores_logical"]
                                                .as_u64()
                                                .map_or("?".into(), |v| v.to_string())
                                        ));
                                        if let Some(frequency) =
                                            number(&metrics["cpu"], "freq_current")
                                        {
                                            ui.label(format!("{:.2} GHz", frequency / 1000.0));
                                        }
                                    }
                                    1 => {
                                        ui.strong("Memory");
                                        ui.heading(percent(number(&metrics["ram"], "percent")));
                                        graph(
                                            ui,
                                            &[(&self.ram, egui::Color32::from_rgb(172, 126, 240))],
                                            Some(100.0),
                                        );
                                        ui.weak(gib_usage(&metrics["ram"]));
                                    }
                                    2 => {
                                        ui.strong("Disk I/O");
                                        let available = metrics["availability"]["disk_io"]
                                            .as_bool()
                                            == Some(true);
                                        ui.heading(if available {
                                            format!(
                                                "{} / {} KiB/s",
                                                rate(number(&metrics["disk"], "read_kbps")),
                                                rate(number(&metrics["disk"], "write_kbps"))
                                            )
                                        } else {
                                            "Unavailable".into()
                                        });
                                        graph(
                                            ui,
                                            &[
                                                (
                                                    &self.disk_read,
                                                    egui::Color32::from_rgb(55, 185, 135),
                                                ),
                                                (
                                                    &self.disk_write,
                                                    egui::Color32::from_rgb(235, 170, 65),
                                                ),
                                            ],
                                            None,
                                        );
                                        ui.weak("Green: read · amber: write");
                                        if let Some(active) =
                                            number(&metrics["disk"], "active_percent")
                                        {
                                            ui.label(format!("Active time: {active:.1}%"));
                                        }
                                    }
                                    _ => {
                                        ui.strong("Network");
                                        let available = metrics["availability"]["network"]
                                            .as_bool()
                                            == Some(true);
                                        ui.heading(if available {
                                            format!(
                                                "{} / {} kbit/s",
                                                rate(number(&metrics["networks"], "total_recv")),
                                                rate(number(&metrics["networks"], "total_sent"))
                                            )
                                        } else {
                                            "Unavailable".into()
                                        });
                                        graph(
                                            ui,
                                            &[
                                                (
                                                    &self.net_receive,
                                                    egui::Color32::from_rgb(65, 165, 245),
                                                ),
                                                (
                                                    &self.net_send,
                                                    egui::Color32::from_rgb(235, 120, 150),
                                                ),
                                            ],
                                            None,
                                        );
                                        ui.weak("Blue: receive · pink: send");
                                    }
                                }
                            });
                        }
                    });
                    ui.add_space(8.0);
                }
                if let Some(uptime) = number(&metrics["cpu"], "uptime_seconds") {
                    let seconds = uptime.max(0.0) as u64;
                    ui.weak(format!(
                        "Uptime: {}d {:02}h {:02}m",
                        seconds / 86400,
                        seconds / 3600 % 24,
                        seconds / 60 % 60
                    ));
                }
                egui::CollapsingHeader::new("Disks")
                    .default_open(true)
                    .show(ui, |ui| {
                        for disk in array(Some(metrics), "disks").iter().take(32) {
                            ui.horizontal_wrapped(|ui| {
                                ui.strong(prefix(text(disk, "mount"), 1024));
                                ui.weak(prefix(text(disk, "fstype"), 128));
                                ui.label(gib_usage(disk));
                            });
                            if let Some(value) = number(disk, "percent") {
                                ui.add(
                                    egui::ProgressBar::new((value / 100.0).clamp(0.0, 1.0) as f32)
                                        .show_percentage(),
                                );
                            }
                        }
                    });
                egui::CollapsingHeader::new("CPU cores").show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        for (index, value) in array(Some(&metrics["cpu"]), "per_core")
                            .iter()
                            .take(256)
                            .enumerate()
                        {
                            if let Some(value) = value.as_f64().filter(|value| value.is_finite()) {
                                ui.label(format!("#{index}: {value:.0}%"));
                            }
                        }
                    });
                });
                egui::CollapsingHeader::new("Network interfaces").show(ui, |ui| {
                    if let Some(items) = metrics["networks"]["items"].as_object() {
                        for (name, item) in items.iter().take(64) {
                            ui.label(format!(
                                "{}  ↓ {}  ↑ {} kbit/s",
                                prefix(name, 512),
                                rate(number(item, "recv_kbps")),
                                rate(number(item, "sent_kbps"))
                            ));
                        }
                    }
                });
                for gpu in array(Some(metrics), "gpus").iter().take(16) {
                    ui.separator();
                    ui.strong(prefix(text(gpu, "name"), 512));
                    ui.label(format!(
                        "GPU: {} · {} / {} MiB",
                        percent(number(gpu, "util")),
                        rate(number(gpu, "mem_used")),
                        rate(number(gpu, "mem_total"))
                    ));
                }
            });
    }

    fn request_processes(&mut self, requests: &mut Requests, offset: usize, reset: bool) {
        if reset {
            self.processes = Slot::default();
            self.total = 0;
        }
        self.offset = offset;
        self.processes.get(requests, "processes", format!(
            "/api/processes?offset={offset}&limit={PROCESS_LIMIT}&q={}&filter={}&sort={}&order={}",
            encode(&self.applied_search), self.filter, self.sort, if self.ascending { "asc" } else { "desc" },
        ));
    }

    fn process_table(&mut self, ui: &mut egui::Ui, cache: &Cache, requests: &mut Requests) {
        if !self.processes.initialized() {
            self.request_processes(requests, 0, false);
        }
        if let Some(result) = self.processes.completed(cache)
            && success(result)
        {
            self.total = result["total"].as_u64().unwrap_or(0).min(usize::MAX as u64) as usize;
            self.total_all = result["total_all"]
                .as_u64()
                .unwrap_or(0)
                .min(usize::MAX as u64) as usize;
        }
        let old_filter = self.filter.clone();
        let old_sort = (self.sort.clone(), self.ascending);
        let mut apply = false;
        ui.horizontal_wrapped(|ui| {
            let search = ui.add(
                egui::TextEdit::singleline(&mut self.search)
                    .hint_text("Search name, user or PID")
                    .desired_width(230.0)
                    .char_limit(256),
            );
            apply |= search.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
            apply |= ui
                .add_enabled(self.search.len() <= 256, egui::Button::new("Search"))
                .clicked();
            egui::ComboBox::from_id_salt("process-filter")
                .selected_text(match self.filter.as_str() {
                    "system" => "System",
                    "user" => "User",
                    _ => "All processes",
                })
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.filter, "all".into(), "All processes");
                    ui.selectable_value(&mut self.filter, "system".into(), "System");
                    ui.selectable_value(&mut self.filter, "user".into(), "User");
                });
            if ui.button("Refresh").clicked() {
                self.request_processes(requests, self.offset, false);
            }
            ui.weak(format!("{} / {} processes", self.total, self.total_all));
        });
        if self.search.len() > 256 {
            ui.colored_label(
                ui.visuals().error_fg_color,
                "Search must fit in 256 UTF-8 bytes.",
            );
        }
        loading(ui, self.processes.pending(cache));
        error_label(ui, self.processes.fresh(cache));
        error_label(ui, self.operation.fresh(cache));
        let value = self.processes.value(cache).filter(|value| success(value));
        if value.is_some_and(|value| value["restricted"].as_bool() == Some(true)) {
            ui.weak("This server can only inspect the processes its operating system exposes.");
        }
        let rows = array(value, "processes");
        let start = value
            .and_then(|value| value["window_start"].as_u64())
            .unwrap_or(0) as usize;
        let name_width = (ui.available_width() - 420.0).max(140.0);
        let mut new_sort = None;
        ui.horizontal(|ui| {
            for (key, label, width) in [
                ("pid", "PID", 65.0),
                ("name", "Name", name_width),
                ("user", "User", 110.0),
                ("cpu", "CPU %", 65.0),
                ("mem", "RAM %", 65.0),
                ("status", "Status", 90.0),
            ] {
                let label = if self.sort == key {
                    format!("{label} {}", if self.ascending { "↑" } else { "↓" })
                } else {
                    label.into()
                };
                if ui
                    .add_sized([width, 24.0], egui::Button::new(label).frame(false))
                    .clicked()
                {
                    new_sort = Some(key);
                }
            }
        });
        if let Some(key) = new_sort {
            if self.sort == key {
                self.ascending = !self.ascending;
            } else {
                self.sort = key.into();
                self.ascending = !matches!(key, "cpu" | "mem");
            }
        }
        ui.separator();
        let mut visible = 0..0;
        egui::ScrollArea::both()
            .id_salt((
                "process-table",
                &self.applied_search,
                &self.filter,
                &self.sort,
                self.ascending,
            ))
            .auto_shrink([false, false])
            .show_rows(
                ui,
                28.0,
                self.total.min(PROCESS_DISPLAY_LIMIT),
                |ui, range| {
                    visible = range.clone();
                    ui.set_min_width(name_width + 440.0);
                    for index in range {
                        ui.push_id(index, |ui| {
                            ui.horizontal(|ui| {
                                let Some(row) =
                                    index.checked_sub(start).and_then(|index| rows.get(index))
                                else {
                                    ui.add_sized(
                                        [name_width + 420.0, 28.0],
                                        egui::Label::new("Loading process window…"),
                                    );
                                    return;
                                };
                                let pid = row["pid"].as_u64().unwrap_or(0);
                                let name = prefix(text(row, "name"), 512);
                                ui.add_sized([65.0, 28.0], egui::Label::new(pid.to_string()));
                                let response = ui.add_sized(
                                    [name_width, 28.0],
                                    egui::Label::new(name)
                                        .truncate()
                                        .sense(egui::Sense::click()),
                                );
                                response.clone().on_hover_text(name);
                                response.context_menu(|ui| {
                                    if ui
                                        .add_enabled(
                                            pid > 0
                                                && pid <= i32::MAX as u64
                                                && !self.operation.pending(cache),
                                            egui::Button::new("Terminate…"),
                                        )
                                        .clicked()
                                    {
                                        self.kill = Some((pid, name.into()));
                                        ui.close();
                                    }
                                });
                                ui.add_sized(
                                    [110.0, 28.0],
                                    egui::Label::new(prefix(text(row, "user"), 256)).truncate(),
                                );
                                ui.add_sized(
                                    [65.0, 28.0],
                                    egui::Label::new(rate(number(row, "cpu"))),
                                );
                                ui.add_sized(
                                    [65.0, 28.0],
                                    egui::Label::new(rate(number(row, "mem"))),
                                );
                                ui.add_sized(
                                    [90.0, 28.0],
                                    egui::Label::new(prefix(text(row, "status"), 128)).truncate(),
                                );
                                if ui
                                    .add_enabled(
                                        pid > 0
                                            && pid <= i32::MAX as u64
                                            && !self.operation.pending(cache),
                                        egui::Button::new("Terminate…"),
                                    )
                                    .clicked()
                                {
                                    self.kill = Some((pid, name.into()));
                                }
                            });
                        });
                    }
                },
            );
        if self.total == 0 && !self.processes.pending(cache) {
            ui.weak("No matching processes.");
        }
        if self.total > PROCESS_DISPLAY_LIMIT {
            ui.weak(
                "Showing the first 100,000 matches. Narrow the search to find other processes.",
            );
        }
        let changed = (apply && self.search.len() <= 256)
            || old_filter != self.filter
            || old_sort != (self.sort.clone(), self.ascending);
        if changed {
            if apply && self.search.len() <= 256 {
                self.applied_search = self.search.clone();
            }
            self.request_processes(requests, 0, true);
        } else if !visible.is_empty()
            && (visible.start < start || visible.end > start + rows.len())
            && !self.processes.pending(cache)
        {
            self.request_processes(requests, visible.start, false);
        }
    }

    fn confirm_kill(&mut self, ctx: &egui::Context, requests: &mut Requests) {
        let Some((pid, name)) = self.kill.take() else {
            return;
        };
        let mut keep = true;
        let response = egui::Modal::new(egui::Id::new("terminate-process")).show(ctx, |ui| {
            ui.set_max_width(420.0);
            ui.heading("Terminate process?");
            ui.label(format!("{name} · PID {pid}"));
            ui.label("The process will be forcibly terminated. Unsaved work may be lost.");
            ui.horizontal(|ui| {
                if ui.button("Cancel").clicked() {
                    keep = false;
                }
                if ui.button("Terminate").clicked() {
                    self.operation.post(
                        requests,
                        "process-operation",
                        "/api/processes/kill",
                        json!({"pid":pid}),
                    );
                    keep = false;
                }
            });
        });
        if keep && !response.should_close() {
            self.kill = Some((pid, name));
        }
    }
}

#[derive(Default)]
struct History(VecDeque<Option<f64>>);

impl History {
    fn push(&mut self, value: Option<f64>) {
        if self.0.len() >= HISTORY_LIMIT {
            self.0.pop_front();
        }
        self.0.push_back(
            value
                .filter(|value| value.is_finite())
                .map(|value| value.max(0.0)),
        );
    }
}

fn graph(ui: &mut egui::Ui, series: &[(&History, egui::Color32)], ceiling: Option<f64>) {
    let (rect, _) = ui.allocate_exact_size(
        egui::vec2(ui.available_width().max(40.0), 90.0),
        egui::Sense::hover(),
    );
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 4.0, ui.visuals().extreme_bg_color);
    let rect = rect.shrink(4.0);
    for part in 1..4 {
        let y = rect.top() + rect.height() * part as f32 / 4.0;
        painter.line_segment(
            [egui::pos2(rect.left(), y), egui::pos2(rect.right(), y)],
            egui::Stroke::new(0.5_f32, ui.visuals().widgets.noninteractive.bg_stroke.color),
        );
    }
    let scale = ceiling
        .unwrap_or_else(|| {
            series
                .iter()
                .flat_map(|(history, _)| history.0.iter().flatten())
                .copied()
                .fold(1.0, f64::max)
                * 1.1
        })
        .max(1.0);
    for (history, color) in series {
        let mut previous = None;
        for (index, value) in history.0.iter().enumerate() {
            if let Some(value) = value {
                let x = rect.right()
                    - (history.0.len() - 1 - index) as f32 / (HISTORY_LIMIT - 1) as f32
                        * rect.width();
                let y = rect.bottom() - (*value / scale).clamp(0.0, 1.0) as f32 * rect.height();
                let position = egui::pos2(x, y);
                if let Some(previous) = previous {
                    painter.line_segment([previous, position], egui::Stroke::new(1.7_f32, *color));
                } else {
                    painter.circle_filled(position, 1.8, *color);
                }
                previous = Some(position);
            } else {
                previous = None;
            }
        }
    }
}

fn percent(value: Option<f64>) -> String {
    value.map_or("Unavailable".into(), |value| format!("{value:.1}%"))
}
fn rate(value: Option<f64>) -> String {
    value.map_or("—".into(), |value| format!("{value:.1}"))
}
fn gib_usage(value: &Value) -> String {
    match (number(value, "used_gb"), number(value, "total_gb")) {
        (Some(used), Some(total)) => format!("{used:.1} / {total:.1} GiB used"),
        _ => "Capacity unavailable".into(),
    }
}
