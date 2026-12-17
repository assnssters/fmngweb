use super::*;
use serde_json::json;

pub(super) struct Settings {
    settings: Slot,
    save: Slot,
    protocol: String,
    cert_path: String,
    key_path: String,
    initialized: bool,
    message: Option<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            settings: Slot::default(),
            save: Slot::default(),
            protocol: "http".into(),
            cert_path: String::new(),
            key_path: String::new(),
            initialized: false,
            message: None,
        }
    }
}

impl Settings {
    pub(super) fn show(&mut self, ui: &mut egui::Ui, cache: &Cache, requests: &mut Requests) {
        if let Some(result) = self.settings.completed(cache)
            && success(result)
            && let Some(http) = result.get("http")
        {
            self.protocol = http["protocol"].as_str().unwrap_or("http").to_owned();
            self.cert_path = http["cert_path"].as_str().unwrap_or("").to_owned();
            self.key_path = http["key_path"].as_str().unwrap_or("").to_owned();
            self.initialized = true;
        }
        if let Some(result) = self.save.completed(cache) {
            if success(result) {
                self.message = Some(
                    "Server settings saved. Restart the server to apply network changes.".into(),
                );
                if let Some(http) = result.get("http") {
                    self.protocol = http["protocol"]
                        .as_str()
                        .unwrap_or(&self.protocol)
                        .to_owned();
                    self.cert_path = http["cert_path"].as_str().unwrap_or("").to_owned();
                    self.key_path = http["key_path"].as_str().unwrap_or("").to_owned();
                }
            } else {
                self.message = None;
            }
        }
        if !self.settings.initialized() {
            self.settings
                .get(requests, "server-settings", "/api/server/settings");
        }

        ui.heading("Server settings");
        ui.weak("Network protocol and TLS files used by the WinMNG server process.");
        loading(ui, self.settings.pending(cache));
        error_label(ui, self.settings.fresh(cache));
        ui.horizontal_wrapped(|ui| {
            if ui.button("Refresh").clicked() {
                self.message = None;
                self.settings
                    .get(requests, "server-settings", "/api/server/settings");
            }
        });
        ui.separator();
        if !self.initialized && self.settings.pending(cache) {
            return;
        }
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.set_max_width(680.0);
            ui.strong("HTTPS / HTTP");
            ui.horizontal(|ui| {
                ui.label("Protocol");
                egui::ComboBox::from_id_salt("server-protocol")
                    .selected_text(self.protocol.as_str())
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut self.protocol, "http".into(), "http");
                        ui.selectable_value(&mut self.protocol, "https".into(), "https");
                    });
            });
            ui.label("Certificate path on server (PEM)");
            ui.add(
                egui::TextEdit::singleline(&mut self.cert_path)
                    .hint_text("/path/to/cert.pem")
                    .desired_width(f32::INFINITY)
                    .char_limit(4096),
            );
            ui.label("Private key path on server (PEM)");
            ui.add(
                egui::TextEdit::singleline(&mut self.key_path)
                    .hint_text("/path/to/key.pem")
                    .desired_width(f32::INFINITY)
                    .char_limit(4096),
            );
            ui.small("HTTPS requires both paths. Certificate/key contents are never returned by the server.");
            let busy = self.save.pending(cache);
            if ui
                .add_enabled(!busy, egui::Button::new("Save server settings"))
                .clicked()
            {
                let optional = |value: &str| {
                    let trimmed = value.trim();
                    if trimmed.is_empty() {
                        Value::Null
                    } else {
                        json!(trimmed)
                    }
                };
                let body = json!({
                    "http": {
                        "protocol": self.protocol,
                        "cert_path": optional(&self.cert_path),
                        "key_path": optional(&self.key_path),
                    }
                });
                self.message = None;
                self.save.put(requests, "server-save", "/api/server/settings", body);
            }
            loading(ui, self.save.pending(cache));
            error_label(ui, self.save.fresh(cache));
            if let Some(message) = &self.message {
                ui.label(prefix(message, 512));
            }
            if let Some(result) = self.settings.value(cache).filter(|value| success(value))
                && result["restart_required"].as_bool() == Some(true)
            {
                ui.weak("A server restart is required after changing protocol or TLS paths.");
            }
        });
    }
}
