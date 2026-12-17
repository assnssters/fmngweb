use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::Arc,
    time::{Duration, Instant},
};

use eframe::egui::{self, Color32, RichText, TextureHandle};
use serde_json::{Value, json};
use tokio::{runtime::Runtime, sync::mpsc, task::JoinHandle};
use winmng_client_terminal::TerminalView;

use crate::{
    network::Client,
    options::Options,
    panels::{Action, Panels},
    remote_ui::{RemoteAction, RemoteUi},
    streams::{AndroidVm, RemoteStream, TerminalEvent, TerminalStream},
};

enum Event {
    Connected(Result<Client, String>),
    Response {
        key: String,
        result: Result<Value, String>,
    },
}

pub struct WinMngApp {
    options: Options,
    runtime: Option<Runtime>,
    client: Option<Arc<Client>>,
    tx: mpsc::Sender<(u64, Event)>,
    rx: mpsc::Receiver<(u64, Event)>,
    generation: u64,
    tasks: Vec<JoinHandle<()>>,
    pending: HashSet<String>,
    cache: HashMap<String, Value>,
    cache_order: VecDeque<String>,
    panels: Panels,
    endpoint: String,
    password: String,
    confirm: String,
    first_setup: bool,
    connecting: bool,
    status: String,
    status_error: bool,
    tab: String,
    dark: bool,
    vietnamese: bool,
    adapter: Value,
    terminal: TerminalView,
    terminal_stream: Option<TerminalStream>,
    terminal_id: String,
    terminal_control: Value,
    terminal_admin: bool,
    terminal_exec: bool,
    shell_command: String,
    shell_cwd: String,
    remote_ui: RemoteUi,
    remote: Option<RemoteStream>,
    remote_texture: Option<TextureHandle>,
    decoder_vm: AndroidVm,
    remote_status: String,
    remote_frames: u64,
    started: Instant,
    frame_count: u64,
    smoke_requested: bool,
    smoke_done: bool,
}

impl WinMngApp {
    pub fn new(cc: &eframe::CreationContext<'_>, options: Options) -> Self {
        Self::with_decoder_vm(cc, options, AndroidVm::none())
    }

    #[cfg(target_os = "android")]
    pub fn new_with_android_vm(
        cc: &eframe::CreationContext<'_>,
        options: Options,
        java_vm: Option<Arc<jni::JavaVM>>,
    ) -> Self {
        Self::with_decoder_vm(cc, options, AndroidVm::new(java_vm))
    }

    fn with_decoder_vm(
        cc: &eframe::CreationContext<'_>,
        options: Options,
        decoder_vm: AndroidVm,
    ) -> Self {
        let (tx, rx) = mpsc::channel(64);
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .max_blocking_threads(8)
            .enable_all()
            .build()
            .expect("native networking runtime");
        let adapter = cc.wgpu_render_state.as_ref().map(|state| {
            let info = state.adapter.get_info();
            json!({"name":info.name,"backend":format!("{:?}",info.backend),"device_type":format!("{:?}",info.device_type),"driver":info.driver,"driver_info":info.driver_info})
        }).unwrap_or(Value::Null);
        let password = options.password().unwrap_or_default();
        let autoconnect = !options.endpoint.is_empty() && options.password_file.is_some();
        let mut remote_ui = RemoteUi::default();
        remote_ui.decoder.clone_from(&options.decoder);
        let mut app = Self {
            endpoint: options.endpoint.clone(),
            tab: options.initial_tab.clone(),
            options,
            runtime: Some(runtime),
            client: None,
            tx,
            rx,
            generation: 0,
            tasks: Vec::new(),
            pending: HashSet::new(),
            cache: HashMap::new(),
            cache_order: VecDeque::new(),
            panels: Panels::default(),
            password,
            confirm: String::new(),
            first_setup: false,
            connecting: false,
            status: "Enter a manager address to connect".into(),
            status_error: false,
            dark: false,
            vietnamese: false,
            adapter,
            terminal: TerminalView::new(24, 80),
            terminal_stream: None,
            terminal_id: String::new(),
            terminal_control: Value::Null,
            terminal_admin: false,
            terminal_exec: false,
            shell_command: String::new(),
            shell_cwd: String::new(),
            remote_ui,
            remote: None,
            remote_texture: None,
            decoder_vm,
            remote_status: "Disconnected".into(),
            remote_frames: 0,
            started: Instant::now(),
            frame_count: 0,
            smoke_requested: false,
            smoke_done: false,
        };
        app.apply_style(&cc.egui_ctx);
        if autoconnect {
            app.connect(&cc.egui_ctx);
        }
        app
    }

    fn apply_style(&self, ctx: &egui::Context) {
        let mut visuals = if self.dark {
            egui::Visuals::dark()
        } else {
            egui::Visuals::light()
        };
        visuals.panel_fill = if self.dark {
            Color32::from_rgb(16, 23, 32)
        } else {
            Color32::from_rgb(244, 246, 249)
        };
        visuals.window_fill = if self.dark {
            Color32::from_rgb(24, 34, 47)
        } else {
            Color32::WHITE
        };
        visuals.selection.bg_fill = Color32::from_rgb(0, 103, 184);
        visuals.selection.stroke.color = Color32::WHITE;
        ctx.set_visuals(visuals);
        ctx.style_mut(|style| {
            style.spacing.item_spacing = egui::vec2(9.0, 9.0);
            style.spacing.button_padding = egui::vec2(12.0, 8.0);
            style.spacing.interact_size.y = 34.0;
            style
                .text_styles
                .insert(egui::TextStyle::Body, egui::FontId::proportional(15.0));
            style
                .text_styles
                .insert(egui::TextStyle::Button, egui::FontId::proportional(14.0));
        });
    }

    fn connect(&mut self, ctx: &egui::Context) {
        if self.connecting {
            return;
        }
        self.connecting = true;
        self.status_error = false;
        self.status = "Detecting HTTPS / HTTP…".into();
        let endpoint = self.endpoint.clone();
        let verify_cert = self.options.verify_cert;
        let password = self.password.clone();
        let confirm = self.first_setup.then(|| self.confirm.clone());
        let tx = self.tx.clone();
        let generation = self.generation;
        let ctx = ctx.clone();
        self.tasks
            .push(self.runtime.as_ref().unwrap().spawn(async move {
                let result =
                    Client::connect(&endpoint, verify_cert, &password, confirm.as_deref()).await;
                let _ = tx.send((generation, Event::Connected(result))).await;
                ctx.request_repaint();
            }));
    }

    fn disconnect(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.remote = None;
        self.remote_texture = None;
        self.terminal_stream = None;
        self.terminal_id.clear();
        for task in self.tasks.drain(..) {
            task.abort();
        }
        self.client = None;
        self.pending.clear();
        self.cache.clear();
        self.cache_order.clear();
        self.panels = Panels::default();
        self.connecting = false;
        self.password.clear();
        self.confirm.clear();
        self.status = "Disconnected".into();
        self.status_error = false;
    }

    fn request(
        &mut self,
        key: String,
        method: &'static str,
        path: String,
        body: Option<Value>,
        ctx: &egui::Context,
    ) {
        let Some(client) = self.client.clone() else {
            return;
        };
        if self.pending.len() >= 16 || !self.pending.insert(key.clone()) {
            return;
        }
        let tx = self.tx.clone();
        let generation = self.generation;
        let ctx = ctx.clone();
        self.tasks
            .push(self.runtime.as_ref().unwrap().spawn(async move {
                let result = client.request(method, &path, body).await;
                let _ = tx.send((generation, Event::Response { key, result })).await;
                ctx.request_repaint();
            }));
    }

    fn execute(&mut self, action: Action, ctx: &egui::Context) {
        match action {
            Action::Get { key, path } => self.request(key, "GET", path, None, ctx),
            Action::Post { key, path, body } => self.request(key, "POST", path, Some(body), ctx),
            Action::Put { key, path, body } => self.request(key, "PUT", path, Some(body), ctx),
            Action::Download { remote, local } => self.transfer(false, remote, local, ctx),
            Action::Upload { local, remote_dir } => self.transfer(true, remote_dir, local, ctx),
            Action::UploadTo {
                key,
                endpoint,
                fields,
                file_field,
                local,
            } => self.upload_to(key, endpoint, fields, file_field, local, ctx),
        }
    }

    fn upload_to(
        &mut self,
        key: String,
        endpoint: String,
        fields: Vec<(String, String)>,
        file_field: String,
        local: String,
        ctx: &egui::Context,
    ) {
        let Some(client) = self.client.clone() else {
            return;
        };
        if self.pending.len() >= 16 || !self.pending.insert(key.clone()) {
            return;
        }
        self.status = "Uploading file…".into();
        let tx = self.tx.clone();
        let generation = self.generation;
        let ctx = ctx.clone();
        self.tasks
            .push(self.runtime.as_ref().unwrap().spawn(async move {
                let result = client
                    .upload_to(&endpoint, &fields, &file_field, &local)
                    .await;
                let _ = tx.send((generation, Event::Response { key, result })).await;
                ctx.request_repaint();
            }));
    }

    fn transfer(&mut self, upload: bool, remote: String, local: String, ctx: &egui::Context) {
        let Some(client) = self.client.clone() else {
            return;
        };
        let key = "file-transfer".to_owned();
        if !self.pending.insert(key.clone()) {
            self.status = "A file transfer is already running".into();
            return;
        }
        self.status = "Transferring file…".into();
        let tx = self.tx.clone();
        let generation = self.generation;
        let ctx = ctx.clone();
        self.tasks
            .push(self.runtime.as_ref().unwrap().spawn(async move {
                let result = if upload {
                    client.upload(&local, &remote).await
                } else {
                    client.download(&remote, &local).await
                };
                let result =
                    result.map(|()| json!({"status":"ok","message":"File transfer complete"}));
                let _ = tx.send((generation, Event::Response { key, result })).await;
                ctx.request_repaint();
            }));
    }

    fn store_cache(&mut self, key: String, value: Value) {
        if let Some(slot) = self.cache.get_mut(&key) {
            *slot = value;
            return;
        }
        while self.cache.len() >= 128 {
            let Some(oldest) = self.cache_order.pop_front() else {
                break;
            };
            self.cache.remove(&oldest);
        }
        self.cache_order.push_back(key.clone());
        self.cache.insert(key, value);
    }

    fn poll(&mut self, ctx: &egui::Context) {
        self.tasks.retain(|task| !task.is_finished());
        for _ in 0..64 {
            let Ok((generation, event)) = self.rx.try_recv() else {
                break;
            };
            if generation != self.generation {
                continue;
            }
            match event {
                Event::Connected(result) => {
                    self.connecting = false;
                    match result {
                        Ok(client) => {
                            self.status = format!("Connected to {}", client.endpoint());
                            self.status_error = false;
                            self.password.clear();
                            self.confirm.clear();
                            self.first_setup = false;
                            self.client = Some(Arc::new(client));
                            if self.tab == "remote" {
                                self.request(
                                    "monitors".into(),
                                    "GET",
                                    "/api/monitor/list".into(),
                                    None,
                                    ctx,
                                );
                            }
                        }
                        Err(error) => {
                            self.first_setup |=
                                error.contains("confirm") || error.contains("setup");
                            self.status_error = true;
                            self.status = error;
                        }
                    }
                }
                Event::Response { key, result } => {
                    self.pending.remove(&key);
                    match result {
                        Ok(value) => {
                            if key == "terminal-new" {
                                if let Some(id) = value["id"].as_str() {
                                    self.attach_terminal(id.to_owned(), ctx);
                                }
                                self.cache.remove("sessions");
                            }
                            if key == "terminal-end" {
                                self.terminal_stream = None;
                                self.terminal_id.clear();
                                self.cache.remove("sessions");
                            }
                            if key == "clipboard"
                                && let Some(text) = value["text"].as_str()
                            {
                                ctx.copy_text(text.to_owned());
                            }
                            if let Some(message) = value["message"].as_str() {
                                self.status = message.to_owned();
                                self.status_error = false;
                            }
                            self.store_cache(key, value);
                        }
                        Err(error) => {
                            self.status = error.clone();
                            self.status_error = true;
                            self.store_cache(key, json!({"error":error}));
                        }
                    }
                }
            }
        }
        if let Some(terminal) = &mut self.terminal_stream {
            for _ in 0..64 {
                match terminal.events.try_recv() {
                    Ok(TerminalEvent::Output(bytes)) => self.terminal.process(&bytes),
                    Ok(TerminalEvent::Control(value)) => self.terminal_control = value,
                    Ok(TerminalEvent::Status(text)) => self.status = text,
                    Err(_) => break,
                }
            }
        }
        if let Some(remote) = &mut self.remote {
            if let Some(frame) = remote.take_frame() {
                let image = egui::ColorImage::from_rgba_unmultiplied(
                    [frame.width as usize, frame.height as usize],
                    &frame.rgba,
                );
                if let Some(texture) = &mut self.remote_texture {
                    texture.set(image, egui::TextureOptions::LINEAR);
                } else {
                    self.remote_texture = Some(ctx.load_texture(
                        "remote-desktop",
                        image,
                        egui::TextureOptions::LINEAR,
                    ));
                }
                self.remote_frames += 1;
            }
            while let Ok(status) = remote.status.try_recv() {
                self.remote_status = status;
            }
        }
    }

    fn login(&mut self, ctx: &egui::Context) {
        egui::CentralPanel::default().show(ctx, |ui| {
            let top = ((ui.available_height() - 510.0) / 2.0).max(10.0);
            ui.add_space(top);
            ui.horizontal(|ui| {
                ui.add_space(((ui.available_width() - 390.0) / 2.0).max(0.0));
                egui::Frame::group(ui.style())
                    .inner_margin(24.0)
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width().min(350.0));
                        ui.heading(
                            RichText::new("WinMNG")
                                .size(30.0)
                                .color(Color32::from_rgb(0, 103, 184)),
                        );
                        ui.label(if self.vietnamese {
                            "Quản lý máy tính"
                        } else {
                            "Server Manager"
                        });
                        ui.add_space(10.0);
                        ui.label(if self.vietnamese {
                            "Địa chỉ IP hoặc URL"
                        } else {
                            "IP address or URL"
                        });
                        ui.add(
                            egui::TextEdit::singleline(&mut self.endpoint)
                                .hint_text("192.168.1.20:8765")
                                .desired_width(f32::INFINITY)
                                .char_limit(2048),
                        );
                        ui.small("HTTPS → HTTP · default port 8765");
                        ui.label(if self.vietnamese {
                            "Mật khẩu"
                        } else {
                            "Password"
                        });
                        let password = ui.add(
                            egui::TextEdit::singleline(&mut self.password)
                                .password(true)
                                .char_limit(1024)
                                .desired_width(f32::INFINITY),
                        );
                        ui.checkbox(
                            &mut self.first_setup,
                            if self.vietnamese {
                                "Thiết lập máy chủ lần đầu"
                            } else {
                                "First-time server setup"
                            },
                        );
                        if self.first_setup {
                            ui.label("Confirm password");
                            ui.add(
                                egui::TextEdit::singleline(&mut self.confirm)
                                    .password(true)
                                    .char_limit(1024)
                                    .desired_width(f32::INFINITY),
                            );
                        }
                        ui.checkbox(
                            &mut self.options.verify_cert,
                            if self.vietnamese {
                                "Xác thực chứng chỉ TLS"
                            } else {
                                "Verify TLS certificate"
                            },
                        );
                        let enter =
                            password.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                        if ui
                            .add_enabled(
                                !self.connecting && !self.endpoint.trim().is_empty(),
                                egui::Button::new(if self.vietnamese {
                                    "Kết nối"
                                } else {
                                    "Connect"
                                })
                                .fill(Color32::from_rgb(0, 103, 184)),
                            )
                            .clicked()
                            || (enter && !self.connecting)
                        {
                            self.connect(ctx);
                        }
                        if self.connecting {
                            ui.spinner();
                        }
                        ui.colored_label(
                            if self.status_error {
                                Color32::from_rgb(205, 60, 60)
                            } else {
                                ui.visuals().text_color()
                            },
                            &self.status,
                        );
                        ui.horizontal(|ui| {
                            if ui.checkbox(&mut self.dark, "Dark").changed() {
                                self.apply_style(ctx);
                            }
                            ui.checkbox(&mut self.vietnamese, "Tiếng Việt");
                        });
                    });
            });
        });
    }

    fn navigation(&mut self, ctx: &egui::Context) {
        egui::TopBottomPanel::top("navigation").show(ctx, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new("WinMNG")
                        .strong()
                        .size(23.0)
                        .color(Color32::from_rgb(0, 103, 184)),
                );
                ui.separator();
                for (id, label, vi) in [
                    ("terminal", "Console", "Bảng lệnh"),
                    ("dashboard", "Task Manager", "Tác vụ"),
                    ("files", "Files", "Tệp"),
                    ("remote", "Remote Desktop", "Điều khiển"),
                    ("modules", "App Modules", "Module"),
                    ("settings", "Settings", "Cài đặt"),
                ] {
                    if ui
                        .selectable_label(self.tab == id, if self.vietnamese { vi } else { label })
                        .clicked()
                    {
                        self.tab = id.into();
                    }
                }
            });
        });
        egui::TopBottomPanel::bottom("status").show(ctx, |ui| {
            ui.horizontal_wrapped(|ui| {
                if self.status_error {
                    ui.colored_label(Color32::from_rgb(205, 60, 60), &self.status);
                } else {
                    ui.small(&self.status);
                }
                if !self.pending.is_empty() {
                    ui.spinner();
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.small_button("Disconnect").clicked() {
                        self.disconnect();
                    }
                    if ui
                        .small_button(if self.dark { "Light" } else { "Dark" })
                        .clicked()
                    {
                        self.dark = !self.dark;
                        self.apply_style(ctx);
                    }
                });
            });
        });
    }

    fn attach_terminal(&mut self, id: String, ctx: &egui::Context) {
        let Some(client) = self.client.clone() else {
            return;
        };
        self.terminal_stream = Some(TerminalStream::connect(
            self.runtime.as_ref().unwrap(),
            client,
            id.clone(),
            ctx.clone(),
        ));
        self.terminal = TerminalView::new(24, 80);
        self.terminal_id = id;
        self.terminal_control = Value::Null;
    }

    fn terminal_ui(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        ui.horizontal_wrapped(|ui| {
            ui.heading("Console");
            ui.selectable_value(&mut self.terminal_exec, false, "Terminal");
            ui.selectable_value(&mut self.terminal_exec, true, "Shell command");
        });
        if self.terminal_exec {
            ui.label("Working directory (empty = server default)");
            ui.add(
                egui::TextEdit::singleline(&mut self.shell_cwd)
                    .desired_width(f32::INFINITY)
                    .char_limit(4096),
            );
            ui.add(
                egui::TextEdit::multiline(&mut self.shell_command)
                    .font(egui::TextStyle::Monospace)
                    .desired_rows(4)
                    .desired_width(f32::INFINITY)
                    .char_limit(65536),
            );
            if ui
                .add_enabled(
                    !self.pending.contains("shell-exec"),
                    egui::Button::new("Execute"),
                )
                .clicked()
            {
                self.request(
                    "shell-exec".into(),
                    "POST",
                    "/api/shell/exec".into(),
                    Some(json!({"cmd":self.shell_command,"cwd":self.shell_cwd})),
                    ctx,
                );
            }
            if let Some(value) = self.cache.get("shell-exec") {
                let output = value["output"]
                    .as_str()
                    .or_else(|| value["error"].as_str())
                    .unwrap_or("");
                egui::ScrollArea::both().show(ui, |ui| {
                    ui.monospace(output);
                });
            }
            return;
        }
        if !self.cache.contains_key("sessions") && !self.pending.contains("sessions") {
            self.request(
                "sessions".into(),
                "GET",
                "/api/shell/sessions".into(),
                None,
                ctx,
            );
        }
        let sessions = self
            .cache
            .get("sessions")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        ui.horizontal_wrapped(|ui| {
            let mut chosen = None;
            egui::ComboBox::from_id_salt("terminal-sessions")
                .selected_text(if self.terminal_id.is_empty() {
                    "Select session"
                } else {
                    &self.terminal_id
                })
                .show_ui(ui, |ui| {
                    for session in sessions.iter().take(32) {
                        if let Some(id) = session["id"].as_str()
                            && ui
                                .selectable_label(
                                    self.terminal_id == id,
                                    format!(
                                        "{} · {}",
                                        session["name"].as_str().unwrap_or("Terminal"),
                                        id
                                    ),
                                )
                                .clicked()
                        {
                            chosen = Some(id.to_owned());
                        }
                    }
                });
            if let Some(id) = chosen {
                self.attach_terminal(id, ctx);
            }
            ui.checkbox(&mut self.terminal_admin, "Admin");
            if ui
                .add_enabled(
                    !self.pending.contains("terminal-new"),
                    egui::Button::new("New terminal"),
                )
                .clicked()
            {
                self.request(
                    "terminal-new".into(),
                    "POST",
                    "/api/shell/sessions".into(),
                    Some(json!({"type":if self.terminal_admin {"admin"} else {"user"}})),
                    ctx,
                );
            }
            if ui.button("Refresh").clicked() {
                self.cache.remove("sessions");
            }
            if let Some(stream) = &self.terminal_stream {
                if ui.button("Take control").clicked() {
                    stream.control(true);
                }
                ui.small(
                    if self.terminal_control["controlled"]
                        .as_bool()
                        .unwrap_or(false)
                    {
                        "Controlling"
                    } else {
                        "Shared input"
                    },
                );
                if ui.button("Detach").clicked() {
                    self.terminal_stream = None;
                    self.terminal_id.clear();
                }
            }
        });
        if self.terminal_stream.is_some() {
            ui.separator();
            let actions = self.terminal.show(ui);
            if let Some(stream) = &self.terminal_stream {
                for action in actions {
                    if let Err(error) = stream.send(action) {
                        self.status = error;
                        self.status_error = true;
                    }
                }
            }
        } else {
            ui.centered_and_justified(|ui| {
                ui.label("Create a terminal or attach to a server session");
            });
        }
    }

    fn remote_panel(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        if !self.cache.contains_key("monitors") && !self.pending.contains("monitors") {
            self.request(
                "monitors".into(),
                "GET",
                "/api/monitor/list".into(),
                None,
                ctx,
            );
        }
        let actions = self.remote_ui.show(
            ui,
            self.cache.get("monitors"),
            self.remote_texture.as_ref(),
            self.remote.is_some(),
            &self.remote_status,
        );
        for action in actions {
            match action {
                RemoteAction::Refresh => self.request(
                    "monitors".into(),
                    "GET",
                    "/api/monitor/list?refresh=1".into(),
                    None,
                    ctx,
                ),
                RemoteAction::Stop => {
                    self.remote = None;
                    self.remote_texture = None;
                    self.remote_status = "Disconnected".into();
                }
                RemoteAction::Start(config) => {
                    if let Some(client) = &self.client {
                        self.remote_texture = None;
                        self.remote_frames = 0;
                        self.remote_status = "Connecting…".into();
                        self.remote = Some(RemoteStream::connect(
                            self.runtime.as_ref().unwrap(),
                            client.clone(),
                            config,
                            &self.remote_ui.decoder,
                            self.decoder_vm.clone(),
                            ctx.clone(),
                        ));
                    }
                }
                RemoteAction::Input(value) => {
                    if let Some(remote) = &self.remote
                        && let Err(error) = remote.input(value)
                    {
                        self.remote_status = error;
                    }
                }
            }
        }
    }

    fn app_settings(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        ui.heading("Client");
        ui.horizontal_wrapped(|ui| {
            if ui.checkbox(&mut self.dark, "Dark theme").changed() {
                self.apply_style(ctx);
            }
            ui.checkbox(&mut self.vietnamese, "Tiếng Việt");
            let mut zoom = ctx.zoom_factor();
            if ui
                .add(egui::Slider::new(&mut zoom, 0.8..=1.8).text("UI size"))
                .changed()
            {
                ctx.set_zoom_factor(zoom);
            }
        });
        ui.label(format!(
            "wgpu · {} · {}",
            self.adapter["name"].as_str().unwrap_or("unknown"),
            self.adapter["device_type"].as_str().unwrap_or("unknown")
        ));
        ui.small("Select CPU / GPU when launching: --render cpu or --render gpu. Video decoding is selected in Remote Desktop.");
        ui.separator();
    }

    fn smoke(&mut self, ctx: &egui::Context) {
        let Some(path) = self.options.smoke_ui.clone() else {
            return;
        };
        if self.smoke_done {
            return;
        }
        self.frame_count += 1;
        let ready = self.options.endpoint.is_empty()
            || (self.client.is_some() && self.pending.is_empty() && self.frame_count > 20);
        if !self.smoke_requested
            && self.started.elapsed() > Duration::from_millis(800)
            && (ready || self.started.elapsed() > Duration::from_secs(25))
        {
            self.smoke_requested = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(egui::UserData::default()));
        }
        let screenshot = ctx.input(|i| {
            i.events.iter().find_map(|event| {
                if let egui::Event::Screenshot { image, .. } = event {
                    Some(image.clone())
                } else {
                    None
                }
            })
        });
        if let Some(image) = screenshot {
            let png = path.with_extension("png");
            let rgba = image
                .pixels
                .iter()
                .flat_map(|color| color.to_array())
                .collect::<Vec<_>>();
            let result = image::save_buffer(
                &png,
                &rgba,
                image.size[0] as u32,
                image.size[1] as u32,
                image::ColorType::Rgba8,
            );
            let report = json!({"renderer":"wgpu","adapter":self.adapter,"tab":self.tab,"frames":self.frame_count,"authenticated":self.client.is_some(),"cache_keys":self.cache.keys().collect::<Vec<_>>(),"status":self.status,"status_error":self.status_error,"remote_frames":self.remote_frames,"screenshot":png,"width":image.size[0],"height":image.size[1],"screenshot_error":result.err().map(|e|e.to_string())});
            if let Some(parent) = path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            if let Err(error) = std::fs::write(
                &path,
                serde_json::to_vec_pretty(&report).unwrap_or_default(),
            ) {
                eprintln!("Could not write UI smoke report: {error}");
            }
            println!("{}", report);
            self.smoke_done = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        ctx.request_repaint_after(Duration::from_millis(50));
    }
}

impl eframe::App for WinMngApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll(ctx);
        if self.client.is_none() {
            self.login(ctx);
        } else {
            self.navigation(ctx);
            if self.client.is_some() {
                egui::CentralPanel::default().show(ctx, |ui| {
                    if self.tab == "terminal" {
                        self.terminal_ui(ui, ctx);
                    } else if self.tab == "remote" {
                        self.remote_panel(ui, ctx);
                    } else {
                        if self.tab == "settings" {
                            self.app_settings(ui, ctx);
                        }
                        let actions = self.panels.show(&self.tab, ui, &self.cache);
                        for action in actions {
                            self.execute(action, ctx);
                        }
                    }
                });
            }
        }
        self.smoke(ctx);
        if self.client.is_some() || self.connecting {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
    }
}

impl Drop for WinMngApp {
    fn drop(&mut self) {
        self.remote = None;
        self.terminal_stream = None;
        for task in self.tasks.drain(..) {
            task.abort();
        }
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_background();
        }
    }
}
