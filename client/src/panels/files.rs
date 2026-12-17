use super::*;
use serde_json::json;
use std::collections::HashSet;
use std::time::{Duration, Instant};

const EDIT_LIMIT: usize = 16 * 1024 * 1024;
const PAGE_SIZE: usize = 100;

pub(super) struct Files {
    drives: Slot,
    directory: Slot,
    operation: Slot,
    properties: Slot,
    read: Slot,
    save: Slot,
    archive_caps: Slot,
    transfers: Slot,
    path: String,
    path_input: String,
    search: String,
    applied_search: String,
    selected: HashSet<String>,
    local_dir: String,
    upload_path: String,
    wget_url: String,
    new_name: String,
    rename: Option<(String, String)>,
    delete: Option<Vec<String>>,
    props: Option<String>,
    editor: Option<Editor>,
    read_path: Option<String>,
    archive: Option<ArchiveDialog>,
    page: usize,
    clipboard: Vec<String>,
    clipboard_action: String,
    poll_at: Option<Instant>,
}

struct Editor {
    path: String,
    name: String,
    text: EditText,
    saved: String,
    message: Option<String>,
}

struct ArchiveDialog {
    mode: &'static str,
    format: String,
    name: String,
    level: String,
    overwrite: bool,
    force: bool,
}

impl Default for Files {
    fn default() -> Self {
        Self {
            drives: Slot::default(),
            directory: Slot::default(),
            operation: Slot::default(),
            properties: Slot::default(),
            read: Slot::default(),
            save: Slot::default(),
            archive_caps: Slot::default(),
            transfers: Slot::default(),
            path: String::new(),
            path_input: String::new(),
            search: String::new(),
            applied_search: String::new(),
            selected: HashSet::new(),
            local_dir: std::env::current_dir()
                .map(|path| path.to_string_lossy().into_owned())
                .unwrap_or_else(|_| ".".into()),
            upload_path: String::new(),
            wget_url: String::new(),
            new_name: String::new(),
            rename: None,
            delete: None,
            props: None,
            editor: None,
            read_path: None,
            archive: None,
            page: 0,
            clipboard: Vec::new(),
            clipboard_action: "copy".into(),
            poll_at: None,
        }
    }
}

impl Files {
    pub(super) fn show(&mut self, ui: &mut egui::Ui, cache: &Cache, requests: &mut Requests) {
        ui.heading("Files");
        if !self.drives.initialized() {
            self.drives.get(requests, "drives", "/api/files/drives");
        }
        if self.path.is_empty()
            && let Some(value) = self.drives.value(cache).filter(|value| success(value))
        {
            let path = text(value, "default_path");
            self.path = if path.is_empty() {
                "/".into()
            } else {
                path.into()
            };
            self.path_input.clone_from(&self.path);
        }
        if !self.path.is_empty() && !self.directory.initialized() {
            self.request_directory(requests);
        }
        self.finish_requests(ui, cache, requests);
        let drives = self.drives.value(cache);
        let separator = drives
            .map(|value| text(value, "path_separator"))
            .filter(|value| !value.is_empty())
            .unwrap_or("/")
            .to_owned();
        self.toolbar(ui, drives, &separator, requests);
        loading(ui, self.directory.pending(cache));
        error_label(ui, self.directory.fresh(cache));
        error_label(ui, self.operation.fresh(cache));
        error_label(ui, self.properties.fresh(cache));
        error_label(ui, self.read.fresh(cache));
        error_label(ui, self.save.fresh(cache));
        error_label(ui, self.archive_caps.fresh(cache));
        error_label(ui, self.transfers.fresh(cache));

        let mut open = None;
        let mut download = None;
        let mut properties = None;
        let mut rename = None;
        let mut delete = None;
        let value = self.directory.value(cache).filter(|value| success(value));
        let items = array(value, "items");
        let path_now = value
            .map(|value| text(value, "path"))
            .filter(|path| !path.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| self.path.clone());
        let total_pages = items.len().div_ceil(PAGE_SIZE).max(1);
        if self.page >= total_pages {
            self.page = total_pages - 1;
        }
        let start = self.page.saturating_mul(PAGE_SIZE);
        let page_items = items
            .get(start..(start + PAGE_SIZE).min(items.len()))
            .unwrap_or(&[]);
        let all_selected = !page_items.is_empty()
            && page_items
                .iter()
                .filter_map(|item| item["name"].as_str())
                .all(|name| self.selected.contains(name));
        let mut select_page = all_selected;
        ui.horizontal_wrapped(|ui| {
            if ui.checkbox(&mut select_page, "Select page").changed() {
                for item in page_items {
                    if let Some(name) = item["name"].as_str() {
                        if select_page {
                            self.selected.insert(name.to_owned());
                        } else {
                            self.selected.remove(name);
                        }
                    }
                }
            }
            ui.weak(format!("{} items", items.len()));
            if items.len() > PAGE_SIZE {
                if ui
                    .add_enabled(self.page > 0, egui::Button::new("Previous"))
                    .clicked()
                {
                    self.page -= 1;
                }
                ui.label(format!("Page {} / {}", self.page + 1, total_pages));
                if ui
                    .add_enabled(self.page + 1 < total_pages, egui::Button::new("Next"))
                    .clicked()
                {
                    self.page += 1;
                }
            }
        });
        if ui
            .ctx()
            .input(|i| i.modifiers.command && i.key_pressed(egui::Key::A))
            && !items.is_empty()
        {
            for item in page_items {
                if let Some(name) = item["name"].as_str() {
                    self.selected.insert(name.to_owned());
                }
            }
        }
        if path_now.is_empty() && !self.directory.pending(cache) {
            ui.weak("Choose a drive or enter a server path.");
        }
        let mut selection = self.selected.clone();
        egui::ScrollArea::both()
            .id_salt("files-table-scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.set_min_width(760.0);
                ui.horizontal(|ui| {
                    ui.add_sized(
                        [260.0, 22.0],
                        egui::Label::new(egui::RichText::new("Name").strong()),
                    );
                    ui.add_sized(
                        [100.0, 22.0],
                        egui::Label::new(egui::RichText::new("Size").strong()),
                    );
                    ui.add_sized(
                        [170.0, 22.0],
                        egui::Label::new(egui::RichText::new("Modified").strong()),
                    );
                    ui.strong("Actions");
                });
                ui.separator();
                for item in page_items {
                    let name = prefix(text(item, "name"), 512);
                    let is_dir = item["is_dir"].as_bool().unwrap_or(false);
                    let is_file = item["is_file"].as_bool().unwrap_or(!is_dir);
                    let full = join_path(&path_now, name, &separator);
                    ui.push_id(name, |ui| {
                        ui.horizontal(|ui| {
                            let mut checked = selection.contains(name);
                            if ui.checkbox(&mut checked, "").changed() {
                                if checked {
                                    selection.insert(name.to_owned());
                                } else {
                                    selection.remove(name);
                                }
                            }
                            let label = if is_dir {
                                format!("[dir] {name}")
                            } else {
                                name.to_owned()
                            };
                            if ui
                                .add_sized([220.0, 24.0], egui::Button::new(label).frame(false))
                                .clicked()
                            {
                                open = Some((full.clone(), is_dir));
                            }
                            let size = if is_dir {
                                "—".to_owned()
                            } else {
                                bytes(number(item, "size").unwrap_or(0.0))
                            };
                            ui.add_sized([100.0, 22.0], egui::Label::new(size));
                            let modified = number(item, "modified")
                                .or_else(|| number(item, "mtime"))
                                .map(format_time)
                                .unwrap_or_else(|| "—".into());
                            ui.add_sized([170.0, 22.0], egui::Label::new(modified));
                            if is_file && ui.small_button("Download").clicked() {
                                download = Some((full.clone(), name.to_owned()));
                            }
                            if ui.small_button("Properties").clicked() {
                                properties = Some(full.clone());
                            }
                            if ui.small_button("Rename").clicked() {
                                rename = Some((full.clone(), name.to_owned()));
                            }
                            if ui.small_button("Delete").clicked() {
                                delete = Some(vec![full.clone()]);
                            }
                        });
                    });
                }
                if page_items.is_empty() && !self.directory.pending(cache) && !path_now.is_empty() {
                    ui.weak(if self.applied_search.is_empty() {
                        "This folder is empty."
                    } else {
                        "No matching files."
                    });
                }
            });
        self.selected = selection;
        let mut selected_paths: Vec<String> = self
            .selected
            .iter()
            .map(|name| join_path(&path_now, name, &separator))
            .collect();
        selected_paths.sort();

        if let Some((full, name)) = open {
            if name {
                self.navigate(&full, requests);
            } else {
                self.read_path = Some(full.clone());
                self.read.post(
                    requests,
                    "file-read",
                    "/api/files/read",
                    json!({"path": full, "max_bytes": 4 * 1024 * 1024}),
                );
                self.props = None;
            }
        }
        if let Some(path) = properties {
            self.props = Some(path.clone());
            self.properties.post(
                requests,
                "file-properties",
                "/api/files/properties",
                json!({"path": path}),
            );
        }
        if let Some((path, name)) = rename {
            self.rename = Some((path, name));
        }
        if let Some(paths) = delete {
            self.delete = Some(paths);
        }
        if let Some((path, name)) = download {
            let local = join_local(&self.local_dir, &name);
            requests.actions.push(Action::Download {
                remote: format!("/api/files/download?path={}", encode(&path)),
                local,
            });
        }
        self.action_row(ui, cache, &selected_paths, requests);
        self.transfers_ui(ui, cache, requests);
        self.properties_ui(ui.ctx(), cache);
        self.editor_ui(ui.ctx(), cache, requests);
        self.archive_ui(ui.ctx(), cache, &selected_paths, requests);
        self.rename_ui(ui.ctx(), requests);
        self.delete_ui(ui.ctx(), requests);
    }

    fn request_directory(&mut self, requests: &mut Requests) {
        if self.path.is_empty() {
            return;
        }
        self.page = 0;
        if self.applied_search.is_empty() {
            self.directory.post(
                requests,
                "directory",
                "/api/files/list",
                json!({"path": self.path}),
            );
        } else {
            self.directory.post(
                requests,
                "directory",
                "/api/files/search",
                json!({"path": self.path, "keyword": self.applied_search}),
            );
        }
    }

    fn navigate(&mut self, path: &str, requests: &mut Requests) {
        self.path = path.to_owned();
        self.path_input = path.to_owned();
        self.search.clear();
        self.applied_search.clear();
        self.page = 0;
        self.selected.clear();
        self.directory = Slot::default();
        self.request_directory(requests);
    }

    fn parent_path(&self, separator: &str) -> Option<String> {
        if self.path.is_empty() || self.path == "/" {
            return None;
        }
        if separator == "\\" && self.path.len() <= 3 && self.path.ends_with(":\\") {
            return None;
        }
        let trimmed = self.path.trim_end_matches(['/', '\\']);
        if trimmed.is_empty() {
            return None;
        }
        match trimmed.rfind(['/', '\\']) {
            Some(0) => Some(trimmed[..1].to_owned()),
            Some(index) => Some(trimmed[..index].to_owned()),
            None => None,
        }
    }

    fn finish_requests(&mut self, ui: &mut egui::Ui, cache: &Cache, requests: &mut Requests) {
        if let Some(result) = self.drives.completed(cache)
            && !success(result)
        {
            ui.colored_label(ui.visuals().error_fg_color, "Could not load drives.");
        }
        if let Some(result) = self.directory.completed(cache)
            && success(result)
            && let Some(path) = result["path"].as_str()
            && !path.is_empty()
            && path != self.path
        {
            self.path = path.to_owned();
            self.path_input = path.to_owned();
        }
        let mut operation_done = false;
        if let Some(result) = self.operation.completed(cache)
            && success(result)
        {
            operation_done = true;
        }
        if let Some(result) = self.save.completed(cache)
            && success(result)
            && let Some(editor) = &mut self.editor
        {
            if let Some(path) = result["path"].as_str() {
                editor.path = path.to_owned();
                if let Some(name) = path.rsplit(['/', '\\']).next() {
                    editor.name = name.to_owned();
                }
            }
            editor.saved.clone_from(&editor.text.text);
            editor.message = Some("File saved".into());
        }
        if let Some(result) = self.read.completed(cache) {
            if success(result) {
                let content = text(result, "content");
                if content.len() <= EDIT_LIMIT {
                    let path = self.read_path.take().unwrap_or_default();
                    let name = path.rsplit(['/', '\\']).next().unwrap_or("file").to_owned();
                    let saved = content.to_owned();
                    self.editor = Some(Editor {
                        path,
                        name,
                        text: EditText::new(saved.clone(), EDIT_LIMIT),
                        saved,
                        message: None,
                    });
                }
            } else {
                self.read_path = None;
            }
        }
        if operation_done {
            self.request_directory(requests);
            self.transfers
                .get(requests, "transfers", "/api/files/transfers");
            self.poll_at = Some(Instant::now());
        }
        if let Some(result) = self.transfers.completed(cache)
            && success(result)
        {
            let active = result.as_object().is_some_and(|tasks| {
                tasks
                    .values()
                    .any(|task| !task["done"].as_bool().unwrap_or(false))
            });
            if active {
                self.poll_at = Some(Instant::now());
            }
        }
    }

    fn toolbar(
        &mut self,
        ui: &mut egui::Ui,
        drives: Option<&Value>,
        separator: &str,
        requests: &mut Requests,
    ) {
        let mut navigate = None;
        ui.horizontal_wrapped(|ui| {
            let drive_items = array(drives, "drives");
            egui::ComboBox::from_id_salt("file-drives")
                .selected_text(self.path.as_str())
                .width(180.0)
                .show_ui(ui, |ui| {
                    if drive_items.is_empty() {
                        ui.weak("No drives found");
                    }
                    for drive in drive_items.iter().take(64) {
                        let path = text(drive, "path");
                        let name = text(drive, "name");
                        let total = number(drive, "total").unwrap_or(0.0);
                        let free = number(drive, "free").unwrap_or(0.0);
                        let label = format!(
                            "{} · {} free / {}",
                            if name.is_empty() { path } else { name },
                            bytes(free),
                            bytes(total)
                        );
                        if ui.selectable_label(self.path == path, label).clicked() {
                            navigate = Some(path.to_owned());
                        }
                    }
                });
            if ui.button("Refresh").clicked() {
                self.directory = Slot::default();
                self.request_directory(requests);
            }
            if let Some(parent) = self.parent_path(separator)
                && ui.button("Up").clicked()
            {
                navigate = Some(parent);
            }
        });
        ui.horizontal_wrapped(|ui| {
            ui.label("Server path");
            let response = ui.add(
                egui::TextEdit::singleline(&mut self.path_input)
                    .desired_width(ui.available_width().clamp(160.0, 420.0))
                    .char_limit(32 * 1024),
            );
            let enter =
                response.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
            if (ui.button("Go").clicked() || enter) && !self.path_input.trim().is_empty() {
                navigate = Some(self.path_input.trim().to_owned());
            }
            ui.label("Search");
            let search_response = ui.add(
                egui::TextEdit::singleline(&mut self.search)
                    .hint_text("Search this folder…")
                    .desired_width(220.0)
                    .char_limit(1024),
            );
            let search_enter = search_response.lost_focus()
                && ui.input(|input| input.key_pressed(egui::Key::Enter));
            if (ui.button("Search").clicked() || search_enter)
                && self.search != self.applied_search
                && self.search.len() <= 1024
            {
                self.applied_search.clone_from(&self.search);
                self.directory = Slot::default();
                self.request_directory(requests);
            }
            if ui.button("Clear").clicked() && !self.applied_search.is_empty() {
                self.search.clear();
                self.applied_search.clear();
                self.directory = Slot::default();
                self.request_directory(requests);
            }
        });
        if let Some(path) = navigate {
            self.navigate(&path, requests);
        }
    }

    fn action_row(
        &mut self,
        ui: &mut egui::Ui,
        cache: &Cache,
        selected_paths: &[String],
        requests: &mut Requests,
    ) {
        ui.separator();
        ui.horizontal_wrapped(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.new_name)
                    .hint_text("New file / folder name")
                    .desired_width(210.0)
                    .char_limit(1024),
            );
            if ui
                .add_enabled(
                    !self.new_name.trim().is_empty() && !self.operation.pending(cache),
                    egui::Button::new("New file"),
                )
                .clicked()
            {
                let name = self.new_name.trim().to_owned();
                self.operation.post(
                    requests,
                    "file-operation",
                    "/api/files/create",
                    json!({"path": self.path, "name": name, "kind": "file"}),
                );
                self.new_name.clear();
            }
            if ui
                .add_enabled(
                    !self.new_name.trim().is_empty() && !self.operation.pending(cache),
                    egui::Button::new("New folder"),
                )
                .clicked()
            {
                let name = self.new_name.trim().to_owned();
                self.operation.post(
                    requests,
                    "file-operation",
                    "/api/files/create",
                    json!({"path": self.path, "name": name, "kind": "directory"}),
                );
                self.new_name.clear();
            }
        });
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(!selected_paths.is_empty(), egui::Button::new("Copy selected"))
                .clicked()
            {
                self.clipboard = selected_paths.to_vec();
                self.clipboard_action = "copy".into();
            }
            if ui
                .add_enabled(!selected_paths.is_empty(), egui::Button::new("Cut selected"))
                .clicked()
            {
                self.clipboard = selected_paths.to_vec();
                self.clipboard_action = "cut".into();
            }
            if ui
                .add_enabled(!self.clipboard.is_empty(), egui::Button::new(format!("Paste ({})", self.clipboard.len())))
                .clicked()
            {
                self.operation.post(
                    requests,
                    "file-paste",
                    "/api/files/paste",
                    json!({"sources": self.clipboard, "dest": self.path, "action": self.clipboard_action}),
                );
            }
            if ui
                .add_enabled(!selected_paths.is_empty(), egui::Button::new("Delete selected"))
                .clicked()
            {
                self.delete = Some(selected_paths.to_vec());
            }
            if ui
                .add_enabled(!selected_paths.is_empty(), egui::Button::new("Compress…"))
                .clicked()
            {
                if !self.archive_caps.initialized() {
                    self.archive_caps.get(requests, "archive-caps", "/api/files/archive/capabilities");
                }
                self.archive = Some(ArchiveDialog {
                    mode: "compress",
                    format: "zip".into(),
                    name: "archive.zip".into(),
                    level: "normal".into(),
                    overwrite: false,
                    force: false,
                });
            }
            if ui
                .add_enabled(!selected_paths.is_empty(), egui::Button::new("Extract…"))
                .clicked()
            {
                if !self.archive_caps.initialized() {
                    self.archive_caps.get(requests, "archive-caps", "/api/files/archive/capabilities");
                }
                self.archive = Some(ArchiveDialog {
                    mode: "extract",
                    format: "zip".into(),
                    name: String::new(),
                    level: "normal".into(),
                    overwrite: true,
                    force: false,
                });
            }
        });
        ui.horizontal_wrapped(|ui| {
            ui.label("Local file upload");
            ui.add(
                egui::TextEdit::singleline(&mut self.upload_path)
                    .hint_text("Path on this device")
                    .desired_width(240.0)
                    .char_limit(4096),
            );
            if ui
                .add_enabled(
                    !self.upload_path.trim().is_empty(),
                    egui::Button::new("Upload"),
                )
                .clicked()
            {
                requests.actions.push(Action::Upload {
                    local: self.upload_path.trim().to_owned(),
                    remote_dir: self.path.clone(),
                });
            }
            ui.label("Local download folder");
            ui.add(
                egui::TextEdit::singleline(&mut self.local_dir)
                    .desired_width(220.0)
                    .char_limit(4096),
            );
        });
        ui.horizontal_wrapped(|ui| {
            ui.label("Download URL");
            ui.add(
                egui::TextEdit::singleline(&mut self.wget_url)
                    .hint_text("https://example.com/file.zip")
                    .desired_width(320.0)
                    .char_limit(4096),
            );
            if ui
                .add_enabled(
                    !self.wget_url.trim().is_empty(),
                    egui::Button::new("Download to server"),
                )
                .clicked()
            {
                let url = self.wget_url.trim().to_owned();
                self.operation.post(
                    requests,
                    "file-operation",
                    "/api/files/wget",
                    json!({"url": url, "path": self.path}),
                );
                self.wget_url.clear();
            }
        });
    }

    fn transfers_ui(&mut self, ui: &mut egui::Ui, cache: &Cache, requests: &mut Requests) {
        if let Some(at) = self.poll_at
            && at.elapsed() >= Duration::from_secs(2)
            && !self.transfers.pending(cache)
        {
            self.transfers
                .get(requests, "transfers", "/api/files/transfers");
            self.poll_at = Some(Instant::now());
        }
        let tasks = self.transfers.value(cache).filter(|value| success(value));
        let active = tasks.is_some_and(|value| {
            value.as_object().is_some_and(|tasks| {
                tasks
                    .values()
                    .any(|task| !task["done"].as_bool().unwrap_or(false))
            })
        });
        if active {
            ui.ctx().request_repaint_after(Duration::from_millis(500));
        }
        egui::CollapsingHeader::new("Transfers")
            .default_open(active)
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    if ui.button("Refresh").clicked() {
                        self.transfers
                            .get(requests, "transfers", "/api/files/transfers");
                    }
                    if ui.button("Clear completed").clicked() {
                        self.transfers.post(
                            requests,
                            "transfers",
                            "/api/files/transfers/clear",
                            json!({}),
                        );
                    }
                });
                loading(ui, self.transfers.pending(cache));
                error_label(ui, self.transfers.fresh(cache));
                let Some(tasks) = tasks else {
                    ui.weak("No transfers loaded.");
                    return;
                };
                let mut empty = true;
                if let Some(map) = tasks.as_object() {
                    for (id, task) in map.iter().take(64) {
                        empty = false;
                        let name = prefix(text(task, "name"), 256);
                        let kind = text(task, "type");
                        let pct = task["pct"].as_i64().unwrap_or(-1);
                        let done = task["done"].as_bool().unwrap_or(false);
                        ui.horizontal_wrapped(|ui| {
                            ui.label(format!("{name} · {kind}"));
                            if done {
                                if task["error"].as_str().is_some() {
                                    ui.colored_label(ui.visuals().error_fg_color, "failed");
                                } else {
                                    ui.weak("done");
                                }
                            } else if pct >= 0 {
                                ui.add(
                                    egui::ProgressBar::new((pct as f32 / 100.0).clamp(0.0, 1.0))
                                        .desired_width(160.0)
                                        .show_percentage(),
                                );
                            } else {
                                ui.weak("working…");
                            }
                            ui.weak(prefix(id, 12));
                        });
                        if let Some(error) = task["error"].as_str() {
                            ui.colored_label(ui.visuals().error_fg_color, prefix(error, 1024));
                        }
                    }
                }
                if empty {
                    ui.weak("No transfers.");
                }
            });
    }

    fn properties_ui(&mut self, ctx: &egui::Context, cache: &Cache) {
        let Some(path) = self.props.clone() else {
            return;
        };
        let mut close = false;
        let response = egui::Modal::new(egui::Id::new("file-properties-modal")).show(ctx, |ui| {
            ui.set_max_width(520.0);
            ui.heading("Properties");
            ui.label(prefix(&path, 1024));
            loading(ui, self.properties.pending(cache));
            let value = self.properties.value(cache);
            error_label(ui, self.properties.fresh(cache));
            if let Some(props) = value
                .filter(|value| success(value))
                .and_then(|value| value.get("properties"))
            {
                for (label, key) in [
                    ("Name", "name"),
                    ("Type", "is_dir"),
                    ("Size", "size"),
                    ("Modified", "modified"),
                    ("Created", "created"),
                    ("Read only", "readonly"),
                ] {
                    if let Some(field) = props.get(key) {
                        ui.horizontal(|ui| {
                            ui.strong(label);
                            let text_value = match key {
                                "is_dir" => if props["is_dir"].as_bool().unwrap_or(false) {
                                    "Folder"
                                } else {
                                    "File"
                                }
                                .into(),
                                "size" => bytes(props["size"].as_f64().unwrap_or(0.0)),
                                "modified" | "created" => {
                                    format_time(field.as_f64().unwrap_or(0.0))
                                }
                                "readonly" => field.as_bool().unwrap_or(false).to_string(),
                                _ => field.as_str().unwrap_or("").to_owned(),
                            };
                            ui.label(prefix(&text_value, 512));
                        });
                    }
                }
                if let Some(mode) = props["permissions"]["mode"].as_str() {
                    ui.label(format!("Permissions: {}", prefix(mode, 64)));
                }
                if let Some(total) = number(&props["disk"], "total") {
                    ui.label(format!(
                        "Disk: {} free / {} total",
                        bytes(number(&props["disk"], "free").unwrap_or(0.0)),
                        bytes(total)
                    ));
                }
            }
            if ui.button("Close").clicked() {
                close = true;
            }
        });
        if close || response.should_close() {
            self.props = None;
        }
    }

    fn editor_ui(&mut self, ctx: &egui::Context, cache: &Cache, requests: &mut Requests) {
        let Some(editor) = &mut self.editor else {
            return;
        };
        let mut close = false;
        let mut save = None;
        let response = egui::Modal::new(egui::Id::new("file-editor-modal")).show(ctx, |ui| {
            ui.set_width(ui.ctx().available_rect().width().min(900.0) - 40.0);
            ui.set_max_height(ui.ctx().available_rect().height().min(720.0) - 40.0);
            ui.horizontal_wrapped(|ui| {
                ui.heading(prefix(&editor.path, 1024));
                if let Some(message) = &editor.message {
                    ui.weak(message);
                }
            });
            ui.horizontal_wrapped(|ui| {
                ui.label("Name");
                ui.add(
                    egui::TextEdit::singleline(&mut editor.name)
                        .desired_width(260.0)
                        .char_limit(1024),
                );
                if ui
                    .add_enabled(!self.save.pending(cache), egui::Button::new("Save"))
                    .clicked()
                {
                    save = Some((
                        editor.path.clone(),
                        editor.name.clone(),
                        editor.text.text.len(),
                    ));
                }
                if ui.button("Close").clicked() {
                    close = true;
                }
            });
            loading(ui, self.save.pending(cache));
            error_label(ui, self.save.fresh(cache));
            egui::ScrollArea::vertical()
                .id_salt("file-editor-scroll")
                .show(ui, |ui| {
                    ui.add(
                        egui::TextEdit::multiline(&mut editor.text)
                            .font(egui::TextStyle::Monospace)
                            .code_editor()
                            .desired_rows(20)
                            .desired_width(f32::INFINITY),
                    );
                    if editor.text.rejected {
                        ui.colored_label(
                            ui.visuals().error_fg_color,
                            "Content exceeds the 16 MiB editor limit.",
                        );
                    }
                });
        });
        if let Some((path, name, _len)) = save {
            let content = self
                .editor
                .as_ref()
                .map(|editor| editor.text.text.clone())
                .unwrap_or_default();
            let mut body = json!({"path": path, "content": content});
            let name = name.trim();
            if !name.is_empty() && name != path.rsplit(['/', '\\']).next().unwrap_or("") {
                body["new_name"] = json!(name);
            }
            self.save
                .post(requests, "file-save", "/api/files/write", body);
        }
        if close || response.should_close() {
            self.editor = None;
        }
    }

    fn archive_ui(
        &mut self,
        ctx: &egui::Context,
        cache: &Cache,
        selected_paths: &[String],
        requests: &mut Requests,
    ) {
        let Some(dialog) = &mut self.archive else {
            return;
        };
        let mut close = false;
        let mut submit = false;
        let caps = self.archive_caps.value(cache);
        let response = egui::Modal::new(egui::Id::new("file-archive-modal")).show(ctx, |ui| {
            ui.set_width(420.0);
            ui.heading(if dialog.mode == "compress" { "Compress selected" } else { "Extract selected" });
            if dialog.mode == "compress" {
                let allowed: Vec<&str> = array(caps, "compress_formats")
                    .iter()
                    .filter_map(Value::as_str)
                    .collect();
                let fallback = ["zip", "tar", "gztar"];
                let choices: Vec<&str> = if allowed.is_empty() { fallback.to_vec() } else { allowed };
                egui::ComboBox::from_id_salt("archive-format")
                    .selected_text(dialog.format.as_str())
                    .show_ui(ui, |ui| {
                        for choice in choices {
                            ui.selectable_value(&mut dialog.format, choice.into(), choice);
                        }
                    });
                ui.label("Archive name");
                ui.add(egui::TextEdit::singleline(&mut dialog.name).char_limit(1024).desired_width(f32::INFINITY));
                egui::ComboBox::from_id_salt("archive-level")
                    .selected_text(dialog.level.as_str())
                    .show_ui(ui, |ui| {
                        for level in ["fast", "normal", "max"] {
                            ui.selectable_value(&mut dialog.level, level.into(), level);
                        }
                    });
            }
            ui.checkbox(&mut dialog.overwrite, "Overwrite existing files");
            ui.checkbox(&mut dialog.force, "Continue even if free space may be low");
            ui.weak(format!("{} item(s) selected · destination {}", selected_paths.len(), prefix(&self.path, 300)));
            loading(ui, self.operation.pending(cache));
            error_label(ui, self.operation.fresh(cache));
            if let Some(result) = self.operation.fresh(cache)
                && result["status"].as_str() == Some("need_confirm")
            {
                ui.colored_label(
                    ui.visuals().error_fg_color,
                    format!(
                        "Not enough free space: need {}, free {}. Enable the low-space option and retry.",
                        bytes(result["needed_bytes"].as_f64().unwrap_or(0.0)),
                        bytes(result["free_bytes"].as_f64().unwrap_or(0.0)),
                    ),
                );
            }
            ui.horizontal(|ui| {
                if ui.button("Cancel").clicked() {
                    close = true;
                }
                if ui.add_enabled(!selected_paths.is_empty(), egui::Button::new(if dialog.mode == "compress" { "Compress" } else { "Extract" })).clicked() {
                    submit = true;
                }
            });
        });
        let mode = dialog.mode;
        let format = dialog.format.clone();
        let name = dialog.name.clone();
        let level = dialog.level.clone();
        let overwrite = dialog.overwrite;
        let force = dialog.force;
        if submit {
            let body = if mode == "compress" {
                json!({
                    "mode": "compress",
                    "sources": selected_paths,
                    "dest_dir": self.path,
                    "format": format,
                    "archive_name": name,
                    "overwrite": if overwrite { "all" } else { "skip" },
                    "level": level,
                    "force": force,
                })
            } else {
                json!({
                    "mode": "extract",
                    "sources": selected_paths,
                    "dest_dir": self.path,
                    "format": format,
                    "overwrite": if overwrite { "all" } else { "skip" },
                    "level": level,
                    "force": force,
                })
            };
            self.operation
                .post(requests, "file-operation", "/api/files/archive/start", body);
            if let Some(dialog) = &mut self.archive {
                dialog.overwrite = overwrite;
                dialog.force = force;
            }
            self.transfers
                .get(requests, "transfers", "/api/files/transfers");
            self.poll_at = Some(Instant::now());
        }
        if close || response.should_close() {
            self.archive = None;
        }
    }

    fn rename_ui(&mut self, ctx: &egui::Context, requests: &mut Requests) {
        let Some((old_path, old_name)) = &mut self.rename else {
            return;
        };
        let mut close = false;
        let mut submit = None;
        let response = egui::Modal::new(egui::Id::new("file-rename-modal")).show(ctx, |ui| {
            ui.set_width(420.0);
            ui.heading("Rename");
            ui.label(prefix(old_path, 1024));
            let response = ui.add(
                egui::TextEdit::singleline(old_name)
                    .desired_width(f32::INFINITY)
                    .char_limit(1024),
            );
            let enter =
                response.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
            ui.horizontal(|ui| {
                if ui.button("Cancel").clicked() {
                    close = true;
                }
                if (ui.button("Rename").clicked() || enter) && !old_name.trim().is_empty() {
                    submit = Some((old_path.clone(), old_name.trim().to_owned()));
                }
            });
        });
        if let Some((path, name)) = submit {
            self.operation.post(
                requests,
                "file-operation",
                "/api/files/rename",
                json!({"old_path": path, "new_name": name}),
            );
            self.rename = None;
        }
        if close || response.should_close() {
            self.rename = None;
        }
    }

    fn delete_ui(&mut self, ctx: &egui::Context, requests: &mut Requests) {
        let Some(paths) = &self.delete else {
            return;
        };
        let mut close = false;
        let mut submit = false;
        let response = egui::Modal::new(egui::Id::new("file-delete-modal")).show(ctx, |ui| {
            ui.set_width(460.0);
            ui.heading("Delete permanently?");
            ui.label(format!(
                "{} item(s) will be deleted. This cannot be undone.",
                paths.len()
            ));
            for path in paths.iter().take(20) {
                ui.monospace(prefix(path, 512));
            }
            if paths.len() > 20 {
                ui.weak(format!("… and {} more", paths.len() - 20));
            }
            ui.horizontal(|ui| {
                if ui.button("Cancel").clicked() {
                    close = true;
                }
                if ui.button("Delete").clicked() {
                    submit = true;
                }
            });
        });
        if submit {
            let paths = paths.clone();
            self.operation.post(
                requests,
                "file-operation",
                "/api/files/delete",
                json!({"paths": paths}),
            );
            self.delete = None;
            self.selected.clear();
        }
        if close || response.should_close() {
            self.delete = None;
        }
    }
}

fn join_path(base: &str, name: &str, separator: &str) -> String {
    if base.is_empty() {
        return name.to_owned();
    }
    let separator = if separator == "\\" { "\\" } else { "/" };
    if base.ends_with(['/', '\\']) {
        format!("{base}{name}")
    } else {
        format!("{base}{separator}{name}")
    }
}

fn join_local(directory: &str, name: &str) -> String {
    if directory.is_empty() {
        return name.to_owned();
    }
    let trimmed = directory.trim_end_matches(['/', '\\']);
    let separator = if trimmed.contains('\\') && !trimmed.contains('/') {
        '\\'
    } else {
        '/'
    };
    if trimmed.is_empty() {
        format!("{separator}{name}")
    } else {
        format!("{trimmed}{separator}{name}")
    }
}

fn format_time(seconds: f64) -> String {
    if !seconds.is_finite() || seconds <= 0.0 {
        return "—".into();
    }
    let total = seconds.floor() as i64;
    let days = total.div_euclid(86_400);
    let seconds_of_day = total.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02} UTC",
        seconds_of_day / 3600,
        seconds_of_day % 3600 / 60
    )
}

fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let day_of_era = z - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_prime = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_prime + 2) / 5 + 1;
    let month = month_prime + if month_prime < 10 { 3 } else { -9 };
    let year = year + i64::from(month <= 2);
    (year, month as u32, day as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_paths_and_local_paths_keep_utf8_names() {
        assert_eq!(
            join_path("/tmp", "tiếng Việt.txt", "/"),
            "/tmp/tiếng Việt.txt"
        );
        assert_eq!(join_path("/", "a", "/"), "/a");
        assert_eq!(join_path("C:\\Users", "a.txt", "\\"), "C:\\Users\\a.txt");
        assert_eq!(join_local("/tmp/out", "a.txt"), "/tmp/out/a.txt");
        assert_eq!(join_local("", "a.txt"), "a.txt");
    }

    #[test]
    fn formats_epoch_seconds_as_utc_date() {
        assert_eq!(format_time(0.0), "—");
        assert_eq!(format_time(1_700_000_000.0), "2023-11-14 22:13 UTC");
    }
}
