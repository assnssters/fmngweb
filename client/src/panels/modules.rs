use super::*;
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

const MODULE_EDIT_LIMIT: usize = 8 * 1024 * 1024;
const LOG_LINES_LIMIT: usize = 200;

#[derive(Clone, Copy, PartialEq, Eq)]
enum View {
    Installed,
    Store,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DetailTab {
    Configuration,
    Files,
    Output,
    Update,
}

#[derive(Clone)]
enum Pending {
    Run,
    Stop,
    Restart,
    Delete,
    ConfigSave,
    Action,
    ShellExec,
    FileDelete,
    FileRename,
    FileMkdir,
    FileCopy,
    StoreInstall,
}

#[derive(Clone, Copy)]
enum UploadKind {
    Import,
    Update,
    ModuleFile,
}

pub(super) struct Modules {
    view: View,
    list: Slot,
    detail: Slot,
    operation: Slot,
    logs: Slot,
    catalog: Slot,
    files: Slot,
    file_read: Slot,
    file_save: Slot,
    upload: Slot,
    selected: Option<String>,
    tab: DetailTab,
    form: Option<ConfigForm>,
    pending: Option<Pending>,
    pending_upload: Option<UploadKind>,
    delete_confirm: Option<String>,
    update_path: String,
    import_path: String,
    update_message: Option<String>,
    logs_auto: bool,
    logs_at: Option<Instant>,
    shell_cmd: String,
    action_output: String,
    form_message: Option<String>,
    files_path: String,
    files_path_input: String,
    files_selected: HashSet<String>,
    file_editor: Option<ModuleEditor>,
    file_read_path: Option<String>,
    file_delete: Option<Vec<String>>,
    file_rename: Option<(String, String)>,
    file_new_name: String,
    file_upload_path: String,
    local_dir: String,
    store_url: String,
    store_filter: String,
    store_versions: HashMap<String, String>,
}

struct ConfigForm {
    module_id: String,
    base: Map<String, Value>,
    fields: Vec<FieldEdit>,
}

struct FieldEdit {
    key: String,
    label: String,
    description: String,
    kind: FieldKind,
    text: String,
    checked: bool,
}

enum FieldKind {
    Text,
    Password,
    Number,
    Bool,
}

struct ModuleEditor {
    module_id: String,
    path: String,
    text: EditText,
    message: Option<String>,
}

impl Default for Modules {
    fn default() -> Self {
        Self {
            view: View::Installed,
            list: Slot::default(),
            detail: Slot::default(),
            operation: Slot::default(),
            logs: Slot::default(),
            catalog: Slot::default(),
            files: Slot::default(),
            file_read: Slot::default(),
            file_save: Slot::default(),
            upload: Slot::default(),
            selected: None,
            tab: DetailTab::Configuration,
            form: None,
            pending: None,
            pending_upload: None,
            delete_confirm: None,
            update_path: String::new(),
            import_path: String::new(),
            update_message: None,
            logs_auto: true,
            logs_at: None,
            shell_cmd: String::new(),
            action_output: String::new(),
            form_message: None,
            files_path: String::new(),
            files_path_input: String::new(),
            files_selected: HashSet::new(),
            file_editor: None,
            file_read_path: None,
            file_delete: None,
            file_rename: None,
            file_new_name: String::new(),
            file_upload_path: String::new(),
            local_dir: std::env::current_dir()
                .map(|path| path.to_string_lossy().into_owned())
                .unwrap_or_else(|_| ".".into()),
            store_url: String::new(),
            store_filter: String::new(),
            store_versions: HashMap::new(),
        }
    }
}

impl Modules {
    pub(super) fn show(&mut self, ui: &mut egui::Ui, cache: &Cache, requests: &mut Requests) {
        self.finish_requests(cache, requests);
        ui.heading("App Modules");
        ui.horizontal_wrapped(|ui| {
            ui.selectable_value(&mut self.view, View::Installed, "Installed");
            ui.selectable_value(&mut self.view, View::Store, "Module Store");
            if self.view == View::Installed {
                if ui.button("Refresh").clicked() {
                    self.list.get(requests, "modules", "/api/modules/list");
                    if let Some(id) = self.selected.clone() {
                        self.request_detail(&id, requests);
                    }
                }
            } else if ui.button("Refresh repository").clicked() && !self.store_url.trim().is_empty()
            {
                self.fetch_catalog(requests);
            }
        });
        ui.separator();
        match self.view {
            View::Installed => self.installed_ui(ui, cache, requests),
            View::Store => self.store_ui(ui, cache, requests),
        }
        self.modals(ui.ctx(), cache, requests);
    }

    fn installed_ui(&mut self, ui: &mut egui::Ui, cache: &Cache, requests: &mut Requests) {
        if !self.list.initialized() {
            self.list.get(requests, "modules", "/api/modules/list");
        }
        ui.horizontal_wrapped(|ui| {
            ui.label("Import local ZIP / manifest");
            ui.add(
                egui::TextEdit::singleline(&mut self.import_path)
                    .hint_text("Local path to .zip or .json")
                    .desired_width(280.0)
                    .char_limit(4096),
            );
            if ui
                .add_enabled(
                    !self.import_path.trim().is_empty() && !self.upload.pending(cache),
                    egui::Button::new("Import"),
                )
                .clicked()
            {
                let local = self.import_path.trim().to_owned();
                self.pending_upload = Some(UploadKind::Import);
                self.upload.upload(
                    requests,
                    "module-upload",
                    "/api/modules/import",
                    Vec::new(),
                    "file",
                    local,
                );
                self.import_path.clear();
            }
        });
        loading(ui, self.list.pending(cache));
        error_label(ui, self.list.fresh(cache));
        error_label(ui, self.operation.fresh(cache));
        error_label(ui, self.upload.fresh(cache));
        if let Some(result) = self.upload.fresh(cache)
            && success(result)
            && let Some(message) = result["message"].as_str()
        {
            ui.weak(prefix(message, 512));
        }
        if let Some(message) = &self.update_message {
            ui.weak(message);
        }

        let modules = array(
            self.list.value(cache).filter(|value| success(value)),
            "modules",
        );
        let mut chosen = None;
        ui.horizontal_wrapped(|ui| {
            ui.label("Module");
            let selected_text = self
                .selected
                .as_deref()
                .and_then(|id| {
                    modules
                        .iter()
                        .find(|module| text(module, "id") == id)
                        .map(|module| {
                            format!("{} · {}", text(module, "name"), text(module, "version"))
                        })
                })
                .unwrap_or_else(|| {
                    if modules.is_empty() {
                        "No installed modules".into()
                    } else {
                        "Select a module".into()
                    }
                });
            egui::ComboBox::from_id_salt("module-select")
                .selected_text(selected_text)
                .width(320.0)
                .show_ui(ui, |ui| {
                    for module in modules.iter().take(64) {
                        let id = text(module, "id");
                        if id.is_empty() {
                            continue;
                        }
                        let name = text(module, "name");
                        let version = text(module, "version");
                        let running = module["running"].as_bool().unwrap_or(false);
                        let label = format!(
                            "{} · {} · {}",
                            if name.is_empty() { id } else { name },
                            version,
                            if running { "running" } else { "stopped" }
                        );
                        if ui
                            .selectable_label(self.selected.as_deref() == Some(id), label)
                            .clicked()
                        {
                            chosen = Some(id.to_owned());
                        }
                    }
                });
            ui.weak(format!("{} installed", modules.len()));
        });
        if chosen.is_none() && self.selected.is_none() && !modules.is_empty() {
            let id = text(&modules[0], "id");
            if !id.is_empty() {
                chosen = Some(id.to_owned());
            }
        }
        if let Some(id) = chosen {
            self.select_module(id, requests);
        }

        let Some(id) = self.selected.clone() else {
            ui.weak(if modules.is_empty() && !self.list.pending(cache) {
                "No modules are installed. Import a ZIP or fetch the Module Store."
            } else {
                "Select a module to configure or control it."
            });
            return;
        };
        if !self.detail.initialized() {
            self.request_detail(&id, requests);
        }
        loading(ui, self.detail.pending(cache));
        error_label(ui, self.detail.fresh(cache));
        let detail = self.detail.value(cache).filter(|value| success(value));
        let Some(detail) = detail.filter(|detail| text(detail, "id") == id) else {
            return;
        };
        let manifest = &detail["manifest"];
        let name = manifest["name"]
            .as_str()
            .filter(|value| !value.is_empty())
            .unwrap_or(&id);
        let version = manifest["version"].as_str().unwrap_or("0.0.0");
        let running = detail["running"].as_bool().unwrap_or(false);
        ui.separator();
        ui.horizontal_wrapped(|ui| {
            ui.heading(prefix(name, 512));
            ui.weak(format!(
                "v{} · {}",
                prefix(version, 64),
                if running { "Running" } else { "Stopped" }
            ));
            ui.weak(prefix(text(&detail["platform"], "label"), 256));
        });
        let busy = self.operation.pending(cache) || self.upload.pending(cache);
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(!running && !busy, egui::Button::new("Run"))
                .clicked()
            {
                self.pending = Some(Pending::Run);
                self.operation.post(
                    requests,
                    "module-operation",
                    "/api/modules/run",
                    json!({"id": id}),
                );
            }
            if ui
                .add_enabled(running && !busy, egui::Button::new("Stop"))
                .clicked()
            {
                self.pending = Some(Pending::Stop);
                self.operation.post(
                    requests,
                    "module-operation",
                    "/api/modules/stop",
                    json!({"id": id}),
                );
            }
            if ui
                .add_enabled(!busy, egui::Button::new("Restart"))
                .clicked()
            {
                self.pending = Some(Pending::Restart);
                self.operation.post(
                    requests,
                    "module-operation",
                    "/api/modules/restart",
                    json!({"id": id}),
                );
            }
            if ui
                .add_enabled(!busy, egui::Button::new("Delete…"))
                .clicked()
            {
                self.delete_confirm = Some(id.clone());
            }
        });
        ui.horizontal_wrapped(|ui| {
            ui.selectable_value(&mut self.tab, DetailTab::Configuration, "Configuration");
            ui.selectable_value(&mut self.tab, DetailTab::Files, "Files");
            ui.selectable_value(&mut self.tab, DetailTab::Output, "Output");
            ui.selectable_value(&mut self.tab, DetailTab::Update, "Update ZIP");
        });
        ui.separator();
        match self.tab {
            DetailTab::Configuration => {
                self.configuration_ui(ui, cache, &id, detail, requests, busy)
            }
            DetailTab::Files => self.files_ui(ui, cache, &id, requests),
            DetailTab::Output => self.output_ui(ui, cache, &id, running, requests, busy),
            DetailTab::Update => self.update_ui(ui, cache, &id, requests),
        }
    }

    fn configuration_ui(
        &mut self,
        ui: &mut egui::Ui,
        cache: &Cache,
        id: &str,
        detail: &Value,
        requests: &mut Requests,
        busy: bool,
    ) {
        let manifest = &detail["manifest"];
        let gui_declared = manifest["html"].is_string()
            || manifest["gui"]["html"].is_string()
            || manifest["gui"]["file"].is_string()
            || matches!(manifest["gui"]["kind"].as_str().or_else(|| manifest["gui"]["type"].as_str()), Some(kind) if kind.eq_ignore_ascii_case("html"));
        if gui_declared {
            if detail["gui_available"].as_bool() == Some(false)
                && let Some(error) = detail["gui_error"].as_str()
            {
                ui.colored_label(ui.visuals().error_fg_color, prefix(error, 1024));
            }
            ui.weak("This module's custom HTML interface is web-only. Configuration, files, actions and output remain available natively.");
        }
        if let Some(form) = &mut self.form
            && form.module_id == id
        {
            if form.fields.is_empty() {
                ui.weak("This module has no configurable fields.");
            }
            egui::ScrollArea::vertical()
                .id_salt("module-config-scroll")
                .show(ui, |ui| {
                    for field in &mut form.fields {
                        egui::Frame::group(ui.style()).show(ui, |ui| {
                            match field.kind {
                                FieldKind::Bool => {
                                    ui.checkbox(&mut field.checked, prefix(&field.label, 512));
                                }
                                _ => {
                                    ui.strong(prefix(&field.label, 512));
                                    let response = match field.kind {
                                        FieldKind::Password => ui.add(
                                            egui::TextEdit::singleline(&mut field.text)
                                                .password(true)
                                                .desired_width(f32::INFINITY)
                                                .char_limit(64 * 1024),
                                        ),
                                        FieldKind::Number => ui.add(
                                            egui::TextEdit::singleline(&mut field.text)
                                                .desired_width(220.0)
                                                .char_limit(128),
                                        ),
                                        _ => ui.add(
                                            egui::TextEdit::singleline(&mut field.text)
                                                .desired_width(f32::INFINITY)
                                                .char_limit(64 * 1024),
                                        ),
                                    };
                                    let _ = response;
                                }
                            }
                            if !field.description.is_empty() {
                                ui.small(prefix(&field.description, 1024));
                            }
                            ui.weak(prefix(&field.key, 256));
                        });
                    }
                });
        }
        if self.form.as_ref().is_some_and(|form| form.module_id == id) {
            ui.horizontal_wrapped(|ui| {
                if ui
                    .add_enabled(!busy, egui::Button::new("Save configuration"))
                    .clicked()
                {
                    match self.collect_values() {
                        Ok(values) => {
                            self.form_message = None;
                            self.pending = Some(Pending::ConfigSave);
                            self.operation.post(
                                requests,
                                "module-operation",
                                "/api/modules/config",
                                json!({"id": id, "values": values}),
                            );
                        }
                        Err(error) => self.form_message = Some(error),
                    }
                }
                if let Some(message) = &self.form_message {
                    ui.colored_label(ui.visuals().error_fg_color, prefix(message, 512));
                }
            });
        }
        let actions = manifest["ui"]["actions"]
            .as_array()
            .or_else(|| manifest["actions"].as_array())
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        if !actions.is_empty() {
            ui.separator();
            ui.strong("Module actions");
            ui.horizontal_wrapped(|ui| {
                for action in actions.iter().take(64) {
                    let action_id = text(action, "id");
                    if action_id.is_empty() {
                        continue;
                    }
                    let label = action["label"]
                        .as_str()
                        .filter(|label| !label.is_empty())
                        .unwrap_or(action_id);
                    if ui
                        .add_enabled(!busy, egui::Button::new(prefix(label, 512)))
                        .clicked()
                    {
                        match self.collect_values() {
                            Ok(values) => {
                                self.form_message = None;
                                self.pending = Some(Pending::Action);
                                self.operation.post(
                                    requests,
                                    "module-operation",
                                    "/api/modules/action",
                                    json!({"id": id, "action_id": action_id, "values": values}),
                                );
                            }
                            Err(error) => self.form_message = Some(error),
                        }
                    }
                }
            });
        }
        if !self.action_output.is_empty() {
            ui.separator();
            ui.strong("Last action output");
            egui::ScrollArea::vertical()
                .max_height(180.0)
                .id_salt("module-action-output")
                .show(ui, |ui| {
                    ui.monospace(tail(&self.action_output, 80000));
                });
        }
        let _ = cache;
    }

    fn update_ui(&mut self, ui: &mut egui::Ui, cache: &Cache, id: &str, requests: &mut Requests) {
        ui.label("Update this module from a ZIP package.");
        ui.weak("The ZIP must contain a manifest with the same module ID. Existing configuration and data/ are kept. Use the module's own action to stop it before updating.");
        ui.horizontal_wrapped(|ui| {
            ui.label("ZIP path on this device");
            ui.add(
                egui::TextEdit::singleline(&mut self.update_path)
                    .hint_text("Local path to .zip")
                    .desired_width(300.0)
                    .char_limit(4096),
            );
            if ui
                .add_enabled(
                    !self.update_path.trim().is_empty() && !self.upload.pending(cache),
                    egui::Button::new("Update ZIP"),
                )
                .clicked()
            {
                let local = self.update_path.trim().to_owned();
                self.pending_upload = Some(UploadKind::Update);
                self.upload.upload(
                    requests,
                    "module-upload",
                    "/api/modules/update",
                    vec![("id".into(), id.to_owned())],
                    "file",
                    local,
                );
                self.update_path.clear();
            }
        });
        loading(ui, self.upload.pending(cache));
        error_label(ui, self.upload.fresh(cache));
        if let Some(result) = self.upload.fresh(cache)
            && success(result)
            && self.pending_upload.is_none()
        {
            ui.label(if result["updated"].as_bool() == Some(true) {
                "Update complete"
            } else {
                "Module installed"
            });
        }
    }

    fn output_ui(
        &mut self,
        ui: &mut egui::Ui,
        cache: &Cache,
        id: &str,
        running: bool,
        requests: &mut Requests,
        busy: bool,
    ) {
        if !self.logs.initialized()
            || (self.logs_auto
                && self
                    .logs_at
                    .is_none_or(|at| at.elapsed() >= Duration::from_millis(2500))
                && !self.logs.pending(cache))
        {
            self.request_logs(id, requests);
        }
        if self.logs_auto {
            ui.ctx().request_repaint_after(Duration::from_millis(500));
        }
        ui.horizontal_wrapped(|ui| {
            ui.checkbox(&mut self.logs_auto, "Auto refresh");
            if ui.button("Refresh").clicked() {
                self.request_logs(id, requests);
            }
            ui.weak("Latest 200 output lines");
        });
        loading(ui, self.logs.pending(cache));
        error_label(ui, self.logs.fresh(cache));
        let lines = array(self.logs.value(cache), "lines");
        let text_value = if lines.is_empty() {
            "(empty)".to_owned()
        } else {
            lines
                .iter()
                .rev()
                .take(LOG_LINES_LIMIT)
                .rev()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join("\n")
        };
        egui::ScrollArea::vertical()
            .max_height(300.0)
            .id_salt("module-log-output")
            .show(ui, |ui| {
                ui.monospace(tail(&text_value, 80000));
            });
        if !self.action_output.is_empty() {
            ui.separator();
            ui.strong("Last action result");
            ui.monospace(tail(&self.action_output, 40000));
        }
        ui.separator();
        ui.label("Run a shell command in the module directory while it is running");
        ui.horizontal_wrapped(|ui| {
            let response = ui.add(
                egui::TextEdit::singleline(&mut self.shell_cmd)
                    .hint_text("Shell command…")
                    .desired_width(360.0)
                    .char_limit(32 * 1024),
            );
            let enter =
                response.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
            if (ui
                .add_enabled(
                    running && !busy && !self.shell_cmd.trim().is_empty(),
                    egui::Button::new("Run command"),
                )
                .clicked()
                || enter)
                && running
                && !busy
                && !self.shell_cmd.trim().is_empty()
            {
                self.pending = Some(Pending::ShellExec);
                self.operation.post(
                    requests,
                    "module-operation",
                    "/api/modules/shell_exec",
                    json!({"id": id, "cmd": self.shell_cmd.trim()}),
                );
                self.shell_cmd.clear();
            }
        });
    }

    fn files_ui(&mut self, ui: &mut egui::Ui, cache: &Cache, id: &str, requests: &mut Requests) {
        if !self.files.initialized() {
            self.request_files(id, requests);
        }
        let loaded_path = self
            .files
            .value(cache)
            .filter(|value| success(value))
            .map(|value| text(value, "path").to_owned());
        if let Some(path) = loaded_path
            && path != self.files_path
            && !self.files.pending(cache)
        {
            // Module paths are always relative and use '/'.
            if self.files_path_input.is_empty() || self.files_path_input == self.files_path {
                self.files_path_input = path.clone();
            }
            self.files_path = path;
        }
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(!self.files_path.is_empty(), egui::Button::new("Up"))
                .clicked()
            {
                let parent = self
                    .files_path
                    .rsplit_once('/')
                    .map(|(parent, _)| parent.to_owned())
                    .unwrap_or_default();
                self.files_path = parent;
                self.files_path_input = self.files_path.clone();
                self.files_selected.clear();
                self.files = Slot::default();
                self.request_files(id, requests);
            }
            if ui.button("Refresh").clicked() {
                self.request_files(id, requests);
            }
            ui.label("Folder");
            ui.add(
                egui::TextEdit::singleline(&mut self.files_path_input)
                    .desired_width(220.0)
                    .char_limit(4096),
            );
            if ui.button("Go").clicked() {
                self.files_path = clean_relative(&self.files_path_input);
                self.files_path_input = self.files_path.clone();
                self.files_selected.clear();
                self.files = Slot::default();
                self.request_files(id, requests);
            }
            ui.weak(format!("/{}", prefix(&self.files_path, 300)));
        });
        ui.horizontal_wrapped(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.file_new_name)
                    .hint_text("New folder")
                    .desired_width(180.0)
                    .char_limit(512),
            );
            if ui
                .add_enabled(
                    !self.file_new_name.trim().is_empty(),
                    egui::Button::new("New folder"),
                )
                .clicked()
            {
                self.pending = Some(Pending::FileMkdir);
                self.operation.post(
                    requests,
                    "module-operation",
                    "/api/modules/files/mkdir",
                    json!({"id": id, "path": self.files_path, "name": self.file_new_name.trim()}),
                );
                self.file_new_name.clear();
            }
            ui.label("Upload");
            ui.add(
                egui::TextEdit::singleline(&mut self.file_upload_path)
                    .hint_text("Local file path")
                    .desired_width(240.0)
                    .char_limit(4096),
            );
            if ui
                .add_enabled(
                    !self.file_upload_path.trim().is_empty() && !self.upload.pending(cache),
                    egui::Button::new("Upload"),
                )
                .clicked()
            {
                let local = self.file_upload_path.trim().to_owned();
                self.pending_upload = Some(UploadKind::ModuleFile);
                self.upload.upload(
                    requests,
                    "module-upload",
                    "/api/modules/files/upload",
                    vec![
                        ("id".into(), id.to_owned()),
                        ("path".into(), self.files_path.clone()),
                    ],
                    "file",
                    local,
                );
                self.file_upload_path.clear();
            }
            ui.label("Download folder");
            ui.add(
                egui::TextEdit::singleline(&mut self.local_dir)
                    .desired_width(200.0)
                    .char_limit(4096),
            );
        });
        loading(ui, self.files.pending(cache));
        error_label(ui, self.files.fresh(cache));
        error_label(ui, self.operation.fresh(cache));
        error_label(ui, self.upload.fresh(cache));
        let value = self.files.value(cache).filter(|value| success(value));
        let items = array(value, "items");
        let mut selection = self.files_selected.clone();
        let mut open = None;
        let mut download = None;
        let mut rename = None;
        let mut delete = None;
        egui::ScrollArea::vertical()
            .id_salt("module-files-scroll")
            .max_height(320.0)
            .show(ui, |ui| {
                for item in items.iter().take(2000) {
                    let name = prefix(text(item, "name"), 512);
                    let is_dir = item["is_dir"].as_bool().unwrap_or(false);
                    let full = if self.files_path.is_empty() {
                        name.to_owned()
                    } else {
                        format!("{}/{}", self.files_path.trim_end_matches('/'), name)
                    };
                    ui.push_id(name, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            let mut checked = selection.contains(&full);
                            if ui.checkbox(&mut checked, "").changed() {
                                if checked {
                                    selection.insert(full.clone());
                                } else {
                                    selection.remove(&full);
                                }
                            }
                            let label = if is_dir {
                                format!("[dir] {name}")
                            } else {
                                name.to_owned()
                            };
                            if ui.add(egui::Button::new(label).frame(false)).clicked() {
                                open = Some((full.clone(), is_dir));
                            }
                            if !is_dir {
                                ui.weak(bytes(number(item, "size").unwrap_or(0.0)));
                                if ui.small_button("Download").clicked() {
                                    download = Some((full.clone(), name.to_owned()));
                                }
                            }
                            if !self.files_path.is_empty() {
                                if ui.small_button("Rename").clicked() {
                                    rename = Some((full.clone(), name.to_owned()));
                                }
                                if ui.small_button("Delete").clicked() {
                                    delete = Some(vec![full.clone()]);
                                }
                            }
                        });
                    });
                }
                if items.is_empty() && !self.files.pending(cache) {
                    ui.weak("(empty)");
                }
            });
        self.files_selected = selection;
        if let Some((full, is_dir)) = open {
            if is_dir {
                self.files_path = full;
                self.files_path_input = self.files_path.clone();
                self.files_selected.clear();
                self.files = Slot::default();
                self.request_files(id, requests);
            } else {
                self.file_read_path = Some(full.clone());
                self.file_read.post(
                    requests,
                    "module-file-read",
                    "/api/modules/files/read",
                    json!({"id": id, "path": full}),
                );
            }
        }
        if let Some((full, name)) = download {
            let local = join_local(&self.local_dir, &name);
            requests.actions.push(Action::Download {
                remote: format!(
                    "/api/modules/files/download?id={}&path={}",
                    encode(id),
                    encode(&full)
                ),
                local,
            });
        }
        if let Some((full, name)) = rename {
            self.file_rename = Some((full, name));
        }
        if let Some(paths) = delete {
            self.file_delete = Some(paths);
        }
        let mut selected_paths: Vec<String> = self.files_selected.iter().cloned().collect();
        selected_paths.sort();
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(
                    !selected_paths.is_empty(),
                    egui::Button::new("Delete selected"),
                )
                .clicked()
            {
                self.file_delete = Some(selected_paths.clone());
            }
            if ui
                .add_enabled(
                    !selected_paths.is_empty(),
                    egui::Button::new("Copy to this folder"),
                )
                .clicked()
            {
                self.pending = Some(Pending::FileCopy);
                self.operation.post(
                    requests,
                    "module-operation",
                    "/api/modules/files/copy",
                    json!({"id": id, "sources": selected_paths, "dest": self.files_path}),
                );
            }
        });
    }

    fn store_ui(&mut self, ui: &mut egui::Ui, cache: &Cache, requests: &mut Requests) {
        ui.horizontal_wrapped(|ui| {
            ui.label("Repository URL");
            let response = ui.add(
                egui::TextEdit::singleline(&mut self.store_url)
                    .hint_text("https://…/catalog.json")
                    .desired_width(360.0)
                    .char_limit(2048),
            );
            let enter =
                response.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
            if (ui
                .add_enabled(
                    !self.store_url.trim().is_empty() && !self.catalog.pending(cache),
                    egui::Button::new("Fetch repository"),
                )
                .clicked()
                || enter)
                && !self.store_url.trim().is_empty()
                && !self.catalog.pending(cache)
            {
                self.fetch_catalog(requests);
            }
        });
        ui.weak("Only HTTP/HTTPS repository URLs without embedded credentials are supported.");
        loading(ui, self.catalog.pending(cache));
        error_label(ui, self.catalog.fresh(cache));
        error_label(ui, self.operation.fresh(cache));
        let Some(catalog) = self.catalog.value(cache).filter(|value| success(value)) else {
            ui.weak("Enter a repository URL and fetch its module catalog.");
            return;
        };
        let source = text(catalog, "source");
        ui.separator();
        ui.horizontal_wrapped(|ui| {
            ui.strong(prefix(text(catalog, "name"), 512));
            ui.weak(prefix(source, 1024));
        });
        ui.add(
            egui::TextEdit::singleline(&mut self.store_filter)
                .hint_text("Filter modules")
                .desired_width(260.0)
                .char_limit(256),
        );
        let filter = self.store_filter.trim().to_lowercase();
        let modules = array(Some(catalog), "modules");
        let mut install = None;
        egui::ScrollArea::vertical()
            .id_salt("module-store-scroll")
            .show(ui, |ui| {
                for module in modules.iter().take(128) {
                    let id = text(module, "id");
                    let name = text(module, "name");
                    let description = text(module, "description");
                    if !filter.is_empty()
                        && !name.to_lowercase().contains(&filter)
                        && !id.to_lowercase().contains(&filter)
                    {
                        continue;
                    }
                    egui::Frame::group(ui.style()).show(ui, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            ui.strong(prefix(if name.is_empty() { id } else { name }, 512));
                            ui.weak(prefix(id, 256));
                            let installed = module["installed_version"].as_str();
                            if let Some(version) = installed {
                                ui.weak(format!("installed v{}", prefix(version, 64)));
                            }
                        });
                        if !description.is_empty() {
                            ui.label(prefix(description, 2048));
                        }
                        let versions = array(Some(module), "versions");
                        let versions: Vec<String> = versions
                            .iter()
                            .take(128)
                            .filter_map(|version| version["version"].as_str().map(str::to_owned))
                            .collect();
                        if versions.is_empty() {
                            ui.weak("No downloadable versions.");
                            return;
                        }
                        let selected = self
                            .store_versions
                            .get(id)
                            .filter(|value| versions.contains(value))
                            .cloned()
                            .unwrap_or_else(|| versions[versions.len() - 1].clone());
                        egui::ComboBox::from_id_salt(("module-store-version", id))
                            .selected_text(selected.as_str())
                            .width(150.0)
                            .show_ui(ui, |ui| {
                                for version in &versions {
                                    if ui
                                        .selectable_label(selected == *version, version.as_str())
                                        .clicked()
                                    {
                                        self.store_versions.insert(id.to_owned(), version.clone());
                                    }
                                }
                            });
                        let installed = module["installed_version"].as_str();
                        let label = if installed == Some(selected.as_str()) {
                            "Reinstall"
                        } else if installed.is_some() {
                            "Install / update"
                        } else {
                            "Install"
                        };
                        if ui
                            .add_enabled(!self.operation.pending(cache), egui::Button::new(label))
                            .clicked()
                        {
                            install = Some((id.to_owned(), selected, installed.map(str::to_owned)));
                        }
                    });
                }
            });
        if let Some((id, version, installed)) = install {
            self.pending = Some(Pending::StoreInstall);
            self.operation.post(
                requests,
                "module-operation",
                "/api/modules/store/install",
                json!({
                    "url": source,
                    "id": id,
                    "version": version,
                    "expected_version": installed,
                    "allow_downgrade": false,
                }),
            );
        }
    }

    fn fetch_catalog(&mut self, requests: &mut Requests) {
        let url = self.store_url.trim().to_owned();
        if url.is_empty() {
            return;
        }
        self.catalog.post(
            requests,
            "module-catalog",
            "/api/modules/store/catalog",
            json!({"url": url}),
        );
    }

    fn select_module(&mut self, id: String, requests: &mut Requests) {
        if self.selected.as_deref() == Some(id.as_str()) && self.detail.initialized() {
            return;
        }
        self.selected = Some(id.clone());
        self.detail = Slot::default();
        self.form = None;
        self.form_message = None;
        self.action_output.clear();
        self.logs = Slot::default();
        self.logs_at = None;
        self.tab = DetailTab::Configuration;
        self.files_path.clear();
        self.files_path_input.clear();
        self.files_selected.clear();
        self.files = Slot::default();
        self.file_read_path = None;
        self.file_editor = None;
        self.file_delete = None;
        self.file_rename = None;
        self.update_message = None;
        self.pending = None;
        self.request_detail(&id, requests);
    }

    fn request_detail(&mut self, id: &str, requests: &mut Requests) {
        self.detail.get(
            requests,
            "module-detail",
            format!("/api/modules/detail?id={}", encode(id)),
        );
        self.logs = Slot::default();
        self.logs_at = None;
    }

    fn request_logs(&mut self, id: &str, requests: &mut Requests) {
        self.logs.get(
            requests,
            "module-logs",
            format!("/api/modules/logs?id={}", encode(id)),
        );
        self.logs_at = Some(Instant::now());
    }

    fn request_files(&mut self, id: &str, requests: &mut Requests) {
        self.files.post(
            requests,
            "module-files",
            "/api/modules/files/list",
            json!({"id": id, "path": self.files_path}),
        );
    }

    fn collect_values(&self) -> Result<Value, String> {
        let Some(form) = &self.form else {
            return Err("Module configuration is not loaded".into());
        };
        let mut map = form.base.clone();
        for field in &form.fields {
            let value = match field.kind {
                FieldKind::Bool => json!(field.checked),
                FieldKind::Number => {
                    let trimmed = field.text.trim();
                    if trimmed.is_empty() {
                        Value::Null
                    } else {
                        match trimmed.parse::<f64>() {
                            Ok(number) if number.is_finite() => json!(number),
                            _ => Value::Null,
                        }
                    }
                }
                FieldKind::Text | FieldKind::Password => json!(field.text),
            };
            map.insert(field.key.clone(), value);
        }
        Ok(Value::Object(map))
    }

    fn configuration_from_detail(detail: &Value) -> Option<ConfigForm> {
        let id = text(detail, "id").to_owned();
        let manifest = &detail["manifest"];
        let config = detail["config"].as_object().cloned().unwrap_or_default();
        let mut fields = Vec::new();
        let schema = manifest["ui"]["fields"]
            .as_array()
            .or_else(|| manifest["fields"].as_array())
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        if !schema.is_empty() {
            for field in schema.iter().take(256) {
                let key = field["key"]
                    .as_str()
                    .or_else(|| field["name"].as_str())
                    .or_else(|| field["id"].as_str())
                    .unwrap_or("");
                if key.is_empty() {
                    continue;
                }
                let value = config
                    .get(key)
                    .or_else(|| field.get("default"))
                    .cloned()
                    .unwrap_or(Value::Null);
                fields.push(field_edit(field, key, &value));
            }
        } else if detail["gui_available"].as_bool() == Some(false)
            && detail["gui_error"].is_string()
        {
            for (key, value) in config.iter().take(256) {
                if !matches!(value, Value::String(_) | Value::Number(_) | Value::Bool(_)) {
                    continue;
                }
                let kind = match value {
                    Value::Bool(_) => "toggle",
                    Value::Number(_) => "number",
                    _ => "text",
                };
                let field = json!({"key": key, "label": key, "type": kind});
                fields.push(field_edit(&field, key, value));
            }
        }
        Some(ConfigForm {
            module_id: id,
            base: config,
            fields,
        })
    }

    fn finish_requests(&mut self, cache: &Cache, requests: &mut Requests) {
        let _ = cache;
        if let Some(id) = self.selected.clone()
            && !self.detail.initialized()
        {
            self.request_detail(&id, requests);
        }
        if let Some(result) = self.detail.completed(cache)
            && success(result)
        {
            let id = text(result, "id").to_owned();
            if self.selected.as_deref() == Some(id.as_str()) {
                self.form = Self::configuration_from_detail(result);
            }
        }
        if let Some(result) = self.file_read.completed(cache) {
            if success(result) {
                let content = text(result, "content");
                if content.len() <= MODULE_EDIT_LIMIT {
                    let path = self.file_read_path.take().unwrap_or_default();
                    self.file_editor = Some(ModuleEditor {
                        module_id: self.selected.clone().unwrap_or_default(),
                        path,
                        text: EditText::new(content.to_owned(), MODULE_EDIT_LIMIT),
                        message: None,
                    });
                }
            } else {
                self.file_read_path = None;
            }
        }
        if let Some(result) = self.file_save.completed(cache)
            && success(result)
            && let Some(editor) = &mut self.file_editor
        {
            editor.message = Some("File saved".into());
        }
        if let Some(result) = self.upload.completed(cache) {
            let kind = self.pending_upload.take();
            if success(result) {
                match kind {
                    Some(UploadKind::Import) => {
                        self.update_message = Some("Module imported".into());
                        self.list.get(requests, "modules", "/api/modules/list");
                    }
                    Some(UploadKind::Update) => {
                        self.update_message = Some("Module updated".into());
                        self.list.get(requests, "modules", "/api/modules/list");
                        if let Some(id) = self.selected.clone() {
                            self.request_detail(&id, requests);
                        }
                    }
                    Some(UploadKind::ModuleFile) => {
                        if let Some(id) = self.selected.clone() {
                            self.files = Slot::default();
                            self.request_files(&id, requests);
                        }
                    }
                    None => {}
                }
            }
        }
        if let Some(result) = self.operation.completed(cache) {
            let pending = self.pending.take();
            if !success(result) {
                return;
            }
            match pending {
                Some(Pending::Run | Pending::Stop | Pending::Restart) => {
                    if let Some(id) = self.selected.clone() {
                        self.request_detail(&id, requests);
                    }
                    self.list.get(requests, "modules", "/api/modules/list");
                }
                Some(Pending::Delete) => {
                    self.selected = None;
                    self.detail = Slot::default();
                    self.form = None;
                    self.list.get(requests, "modules", "/api/modules/list");
                }
                Some(Pending::ConfigSave) => {
                    if let Some(config) = result["config"].as_object()
                        && let Some(form) = &mut self.form
                    {
                        form.base = config.clone();
                    }
                    self.form_message = Some("Configuration saved".into());
                }
                Some(Pending::Action | Pending::ShellExec) => {
                    let mut lines = Vec::new();
                    for key in ["stdout", "stderr", "error", "message"] {
                        if let Some(text_value) =
                            result[key].as_str().filter(|value| !value.is_empty())
                        {
                            lines.push(text_value.to_owned());
                        }
                    }
                    if lines.is_empty()
                        && let Some(status) = result["status"].as_str()
                    {
                        lines.push(format!("status: {status}"));
                    }
                    self.action_output = tail(&lines.join("\n"), 80000).to_owned();
                    self.tab = DetailTab::Output;
                    if let Some(id) = self.selected.clone() {
                        self.request_detail(&id, requests);
                        self.request_logs(&id, requests);
                    }
                    self.list.get(requests, "modules", "/api/modules/list");
                }
                Some(
                    Pending::FileDelete
                    | Pending::FileRename
                    | Pending::FileMkdir
                    | Pending::FileCopy,
                ) => {
                    if let Some(id) = self.selected.clone() {
                        self.files = Slot::default();
                        self.files_selected.clear();
                        self.request_files(&id, requests);
                    }
                }
                Some(Pending::StoreInstall) => {
                    self.update_message = Some("Module store operation complete".into());
                    self.list.get(requests, "modules", "/api/modules/list");
                    if !self.store_url.trim().is_empty() {
                        self.fetch_catalog(requests);
                    }
                }
                None => {}
            }
        }
    }

    fn modals(&mut self, ctx: &egui::Context, cache: &Cache, requests: &mut Requests) {
        self.delete_ui(ctx, requests);
        self.editor_ui(ctx, cache, requests);
        self.file_delete_ui(ctx, requests);
        self.file_rename_ui(ctx, requests);
    }

    fn delete_ui(&mut self, ctx: &egui::Context, requests: &mut Requests) {
        let Some(id) = self.delete_confirm.clone() else {
            return;
        };
        let mut close = false;
        let mut submit = false;
        let response = egui::Modal::new(egui::Id::new("module-delete-modal")).show(ctx, |ui| {
            ui.set_width(420.0);
            ui.heading("Delete module?");
            ui.label(format!(
                "Module '{id}' and its files will be permanently deleted."
            ));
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
            self.pending = Some(Pending::Delete);
            self.operation.post(
                requests,
                "module-operation",
                "/api/modules/delete",
                json!({"id": id}),
            );
            self.delete_confirm = None;
        }
        if close || response.should_close() {
            self.delete_confirm = None;
        }
    }

    fn editor_ui(&mut self, ctx: &egui::Context, cache: &Cache, requests: &mut Requests) {
        let Some(editor) = self.file_editor.as_mut() else {
            return;
        };
        let mut close = false;
        let mut save = false;
        let response =
            egui::Modal::new(egui::Id::new("module-file-editor-modal")).show(ctx, |ui| {
                ui.set_width((ui.ctx().available_rect().width().min(900.0) - 40.0).max(280.0));
                ui.set_max_height(
                    (ui.ctx().available_rect().height().min(720.0) - 40.0).max(240.0),
                );
                ui.horizontal_wrapped(|ui| {
                    ui.heading(prefix(&editor.path, 1024));
                    if let Some(message) = &editor.message {
                        ui.weak(message);
                    }
                });
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(
                            !self.file_save.pending(cache),
                            egui::Button::new("Save file"),
                        )
                        .clicked()
                    {
                        save = true;
                    }
                    if ui.button("Close").clicked() {
                        close = true;
                    }
                });
                loading(ui, self.file_save.pending(cache));
                error_label(ui, self.file_save.fresh(cache));
                egui::ScrollArea::vertical()
                    .id_salt("module-editor-scroll")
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
                                "Content exceeds the 8 MiB editor limit.",
                            );
                        }
                    });
            });
        if save {
            let (module_id, path, content) = self
                .file_editor
                .as_ref()
                .map(|editor| {
                    (
                        editor.module_id.clone(),
                        editor.path.clone(),
                        editor.text.text.clone(),
                    )
                })
                .unwrap_or_default();
            self.file_save.post(
                requests,
                "module-file-save",
                "/api/modules/files/write",
                json!({"id": module_id, "path": path, "content": content}),
            );
        }
        if close || response.should_close() {
            self.file_editor = None;
        }
    }

    fn file_delete_ui(&mut self, ctx: &egui::Context, requests: &mut Requests) {
        let Some(paths) = self.file_delete.clone() else {
            return;
        };
        let Some(id) = self.selected.clone() else {
            self.file_delete = None;
            return;
        };
        let mut close = false;
        let mut submit = false;
        let response =
            egui::Modal::new(egui::Id::new("module-file-delete-modal")).show(ctx, |ui| {
                ui.set_width(440.0);
                ui.heading("Delete module files?");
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
            self.pending = Some(Pending::FileDelete);
            self.operation.post(
                requests,
                "module-operation",
                "/api/modules/files/delete",
                json!({"id": id, "paths": paths}),
            );
            self.file_delete = None;
        }
        if close || response.should_close() {
            self.file_delete = None;
        }
    }

    fn file_rename_ui(&mut self, ctx: &egui::Context, requests: &mut Requests) {
        let Some((path, name)) = &mut self.file_rename else {
            return;
        };
        let Some(id) = self.selected.clone() else {
            self.file_rename = None;
            return;
        };
        let mut close = false;
        let mut submit = None;
        let response =
            egui::Modal::new(egui::Id::new("module-file-rename-modal")).show(ctx, |ui| {
                ui.set_width(420.0);
                ui.heading("Rename module file");
                ui.label(prefix(path, 1024));
                let response = ui.add(
                    egui::TextEdit::singleline(name)
                        .desired_width(f32::INFINITY)
                        .char_limit(512),
                );
                let enter =
                    response.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
                ui.horizontal(|ui| {
                    if ui.button("Cancel").clicked() {
                        close = true;
                    }
                    if (ui.button("Rename").clicked() || enter) && !name.trim().is_empty() {
                        submit = Some((path.clone(), name.trim().to_owned()));
                    }
                });
            });
        if let Some((path, name)) = submit {
            self.pending = Some(Pending::FileRename);
            self.operation.post(
                requests,
                "module-operation",
                "/api/modules/files/rename",
                json!({"id": id, "path": path, "new_name": name}),
            );
            self.file_rename = None;
        }
        if close || response.should_close() {
            self.file_rename = None;
        }
    }
}

fn field_edit(field: &Value, key: &str, value: &Value) -> FieldEdit {
    let kind_name = field["type"].as_str().unwrap_or("text").to_lowercase();
    let kind = match kind_name.as_str() {
        "toggle" | "checkbox" | "boolean" => FieldKind::Bool,
        "number" => FieldKind::Number,
        "password" => FieldKind::Password,
        _ => FieldKind::Text,
    };
    let checked = match value {
        Value::Bool(value) => *value,
        Value::Number(value) => value.as_f64().unwrap_or(0.0) != 0.0,
        Value::String(value) => !value.is_empty() && value != "false" && value != "0",
        _ => false,
    };
    let text = match value {
        Value::String(value) => value.clone(),
        Value::Number(value) => value.to_string(),
        Value::Bool(value) => value.to_string(),
        _ => String::new(),
    };
    let is_bool = matches!(kind, FieldKind::Bool);
    FieldEdit {
        key: key.to_owned(),
        label: field["label"]
            .as_str()
            .filter(|label| !label.is_empty())
            .unwrap_or(key)
            .to_owned(),
        description: field["description"].as_str().unwrap_or("").to_owned(),
        kind,
        text: if is_bool { String::new() } else { text },
        checked,
    }
}

fn clean_relative(path: &str) -> String {
    let trimmed = path.trim().trim_matches('/');
    if trimmed.len() > 4096 || trimmed.contains('\0') {
        return String::new();
    }
    trimmed.to_owned()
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relative_module_paths_stay_relative_and_bounded() {
        assert_eq!(clean_relative("/data//"), "data");
        assert_eq!(clean_relative("  "), "");
        assert_eq!(clean_relative(&"a".repeat(4097)), "");
        assert_eq!(join_local("/tmp", "a.txt"), "/tmp/a.txt");
    }

    #[test]
    fn config_form_converts_types_and_keeps_unknown_values() {
        let detail = json!({
            "id": "demo",
            "manifest": {"ui": {"fields": [
                {"key":"enabled","type":"toggle","label":"Enabled"},
                {"key":"port","type":"number","default":8080},
                {"key":"token","type":"password","default":""}
            ]}},
            "config": {"enabled":true,"port":9000,"token":"secret","extra":7},
            "gui_available": false,
            "gui_error": null
        });
        let form = Modules::configuration_from_detail(&detail).unwrap();
        assert_eq!(form.fields.len(), 3);
        let mut modules = Modules {
            form: Some(form),
            ..Default::default()
        };
        modules.form.as_mut().unwrap().fields[0].checked = false;
        modules.form.as_mut().unwrap().fields[1].text = "1234".into();
        let values = modules.collect_values().unwrap();
        assert_eq!(values["enabled"], false);
        assert_eq!(values["port"], 1234.0);
        assert_eq!(values["token"], "secret");
        assert_eq!(values["extra"], 7);
    }
}
