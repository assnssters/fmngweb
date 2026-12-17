//! Native, network-independent panels for the manager API.
//!
//! The application calls `show`, executes its returned actions, and stores each
//! JSON reply under the action's **exact** key. Store failures as
//! `{"error":"message"}` too, so pending controls can become usable again.
//! Keys have the form `panels.<resource>.<sequence>`. Resources are:
//! `metrics`, `processes`, `process-operation`, `drives`, `directory`,
//! `file-operation`, `file-properties`, `file-read`, `file-save`, `archive-caps`,
//! `transfers`, `modules`, `module-detail`, `module-operation`, `module-logs`,
//! `module-catalog`, `server-settings`, and `server-save`.
//! A new sequence for each request prevents late replies from changing a newer
//! selection. Keeping the latest 128 panel replies is sufficient; clear the
//! cache together with `Panels::default()` when reconnecting to another server.
//! Initial reads happen once per panel/selection. Refresh buttons explicitly
//! retry failed reads. Live metric sampling is an opt-in user control.
//!
//! `Download.remote` is a complete relative API URL, including the encoded
//! query. `Upload.remote_dir` is a native *server* directory: send multipart
//! fields `path=remote_dir` and `files=<local file>` to `/api/files/upload`.
//! Local paths always belong to the machine running this application.

use eframe::egui;
use serde_json::Value;
use std::collections::HashMap;

mod dashboard;
mod files;
mod modules;
mod settings;

#[derive(Debug, Clone)]
pub enum Action {
    Get {
        key: String,
        path: String,
    },
    Post {
        key: String,
        path: String,
        body: Value,
    },
    Put {
        key: String,
        path: String,
        body: Value,
    },
    Download {
        remote: String,
        local: String,
    },
    Upload {
        local: String,
        remote_dir: String,
    },
    UploadTo {
        key: String,
        endpoint: String,
        fields: Vec<(String, String)>,
        file_field: String,
        local: String,
    },
}

#[derive(Default)]
pub struct Panels {
    requests: Requests,
    dashboard: dashboard::Dashboard,
    files: files::Files,
    modules: modules::Modules,
    settings: settings::Settings,
}

impl Panels {
    pub fn show(
        &mut self,
        tab: &str,
        ui: &mut egui::Ui,
        cache: &HashMap<String, Value>,
    ) -> Vec<Action> {
        match tab {
            "dashboard" => self.dashboard.show(ui, cache, &mut self.requests),
            "files" => self.files.show(ui, cache, &mut self.requests),
            "modules" => self.modules.show(ui, cache, &mut self.requests),
            "settings" => self.settings.show(ui, cache, &mut self.requests),
            _ => {
                ui.label("Choose a panel from the navigation.");
            }
        }
        std::mem::take(&mut self.requests.actions)
    }
}

type Cache = HashMap<String, Value>;

#[derive(Default)]
struct Requests {
    serial: u64,
    actions: Vec<Action>,
}

impl Requests {
    fn key(&mut self, resource: &str) -> String {
        self.serial = self.serial.wrapping_add(1);
        format!("panels.{resource}.{}", self.serial)
    }
}

/// A request slot retains at most two cache references, never response bodies.
#[derive(Default)]
struct Slot {
    key: Option<String>,
    previous: Option<String>,
    observed: Option<String>,
}

impl Slot {
    fn begin(&mut self, requests: &mut Requests, resource: &str) -> String {
        let key = requests.key(resource);
        self.previous = self.key.replace(key.clone());
        key
    }

    fn get(&mut self, requests: &mut Requests, resource: &str, path: impl Into<String>) {
        let key = self.begin(requests, resource);
        requests.actions.push(Action::Get {
            key,
            path: path.into(),
        });
    }

    fn post(&mut self, requests: &mut Requests, resource: &str, path: &str, body: Value) {
        let key = self.begin(requests, resource);
        requests.actions.push(Action::Post {
            key,
            path: path.into(),
            body,
        });
    }

    fn put(&mut self, requests: &mut Requests, resource: &str, path: &str, body: Value) {
        let key = self.begin(requests, resource);
        requests.actions.push(Action::Put {
            key,
            path: path.into(),
            body,
        });
    }

    fn upload(
        &mut self,
        requests: &mut Requests,
        resource: &str,
        endpoint: &str,
        fields: Vec<(String, String)>,
        file_field: &str,
        local: String,
    ) {
        let key = self.begin(requests, resource);
        requests.actions.push(Action::UploadTo {
            key,
            endpoint: endpoint.into(),
            fields,
            file_field: file_field.into(),
            local,
        });
    }

    fn fresh<'a>(&self, cache: &'a Cache) -> Option<&'a Value> {
        self.key.as_ref().and_then(|key| cache.get(key))
    }

    fn value<'a>(&self, cache: &'a Cache) -> Option<&'a Value> {
        self.fresh(cache)
            .or_else(|| self.previous.as_ref().and_then(|key| cache.get(key)))
    }

    fn pending(&self, cache: &Cache) -> bool {
        self.key.is_some() && self.fresh(cache).is_none()
    }

    fn completed<'a>(&mut self, cache: &'a Cache) -> Option<&'a Value> {
        let key = self.key.as_ref()?;
        if self.observed.as_ref() == Some(key) {
            return None;
        }
        let value = cache.get(key)?;
        self.observed = Some(key.clone());
        Some(value)
    }

    fn initialized(&self) -> bool {
        self.key.is_some()
    }
}

fn success(value: &Value) -> bool {
    value
        .get("error")
        .is_none_or(|error| error.is_null() || error.as_str() == Some(""))
        && value["status"].as_str() != Some("error")
}

fn error_label(ui: &mut egui::Ui, value: Option<&Value>) {
    if let Some(error) = value
        .and_then(|value| value.get("error"))
        .filter(|v| !v.is_null())
    {
        let message = error
            .as_str()
            .unwrap_or("The server rejected this request.");
        ui.colored_label(ui.visuals().error_fg_color, prefix(message, 4096));
    }
}

fn loading(ui: &mut egui::Ui, pending: bool) {
    if pending {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.weak("Loading…");
        });
    }
}

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or("")
}

fn number(value: &Value, key: &str) -> Option<f64> {
    value
        .get(key)
        .and_then(Value::as_f64)
        .filter(|value| value.is_finite())
}

fn array<'a>(value: Option<&'a Value>, key: &str) -> &'a [Value] {
    value
        .and_then(|value| value.get(key))
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

fn prefix(value: &str, bytes: usize) -> &str {
    let mut end = value.len().min(bytes);
    while !value.is_char_boundary(end) {
        end -= 1;
    }
    &value[..end]
}

fn tail(value: &str, bytes: usize) -> &str {
    let mut start = value.len().saturating_sub(bytes);
    while !value.is_char_boundary(start) {
        start += 1;
    }
    &value[start..]
}

fn bytes(value: f64) -> String {
    let value = if value.is_finite() {
        value.max(0.0)
    } else {
        0.0
    };
    for (size, suffix) in [
        (1_099_511_627_776.0, "TiB"),
        (1_073_741_824.0, "GiB"),
        (1_048_576.0, "MiB"),
        (1024.0, "KiB"),
    ] {
        if value >= size {
            return format!("{:.1} {suffix}", value / size);
        }
    }
    format!("{value:.0} B")
}

/// Encode a UTF-8 query value without interpreting quotes or path separators.
fn encode(value: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut encoded = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            encoded.push(char::from(byte));
        } else {
            encoded.push('%');
            encoded.push(char::from(HEX[(byte >> 4) as usize]));
            encoded.push(char::from(HEX[(byte & 15) as usize]));
        }
    }
    encoded
}

/// A byte-bounded buffer: rejected input never truncates existing text.
struct EditText {
    text: String,
    limit: usize,
    rejected: bool,
}

impl EditText {
    fn new(text: String, limit: usize) -> Self {
        Self {
            text,
            limit,
            rejected: false,
        }
    }
}

impl egui::TextBuffer for EditText {
    fn is_mutable(&self) -> bool {
        true
    }
    fn as_str(&self) -> &str {
        &self.text
    }
    fn insert_text(&mut self, input: &str, char_index: usize) -> usize {
        let remaining = self.limit.saturating_sub(self.text.len());
        let accepted = prefix(input, remaining);
        self.rejected |= accepted.len() != input.len();
        let index = self
            .text
            .char_indices()
            .nth(char_index)
            .map_or(self.text.len(), |(index, _)| index);
        self.text.insert_str(index, accepted);
        accepted.chars().count()
    }
    fn delete_char_range(&mut self, range: std::ops::Range<usize>) {
        let start = self
            .text
            .char_indices()
            .nth(range.start)
            .map_or(self.text.len(), |(index, _)| index);
        let end = self
            .text
            .char_indices()
            .nth(range.end)
            .map_or(self.text.len(), |(index, _)| index);
        if start <= end {
            self.text.drain(start..end);
        }
    }
    fn type_id(&self) -> std::any::TypeId {
        std::any::TypeId::of::<Self>()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::TextBuffer;

    #[test]
    fn query_encoding_keeps_utf8_quotes_and_separators_as_data() {
        assert_eq!(encode("/a 'b'&x=1"), "%2Fa%20%27b%27%26x%3D1");
        assert_eq!(encode("Việt"), "Vi%E1%BB%87t");
        assert_eq!(encode("C:\\a"), "C%3A%5Ca");
    }

    #[test]
    fn editor_rejects_overflow_at_a_utf8_boundary_without_losing_existing_text() {
        let mut buffer = EditText::new("ab".into(), 7);
        assert_eq!(buffer.insert_text("ệ🙂", 1), 1);
        assert_eq!(buffer.text, "aệb");
        assert!(buffer.rejected);
        buffer.delete_char_range(1..2);
        assert_eq!(buffer.text, "ab");
    }

    #[test]
    fn slots_ignore_late_responses_and_only_complete_once() {
        let mut slot = Slot::default();
        let mut requests = Requests::default();
        slot.get(&mut requests, "test", "/first");
        let first = slot.key.clone().unwrap();
        slot.get(&mut requests, "test", "/second");
        let second = slot.key.clone().unwrap();
        let mut cache = Cache::new();
        cache.insert(first, serde_json::json!({"path":"/first"}));
        assert!(slot.completed(&cache).is_none());
        cache.insert(second, serde_json::json!({"path":"/second"}));
        assert_eq!(slot.completed(&cache).unwrap()["path"], "/second");
        assert!(slot.completed(&cache).is_none());
    }
}
