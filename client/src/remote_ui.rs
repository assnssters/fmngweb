use eframe::egui::{self, Color32, Sense, TextureHandle, Vec2};
use serde_json::{Value, json};

pub enum RemoteAction {
    Start(Value),
    Stop,
    Refresh,
    Input(Value),
}

pub struct RemoteUi {
    selected: usize,
    codec: String,
    encoder: String,
    pub decoder: String,
    fps: u32,
    quality: u32,
    scale: f64,
    control: bool,
    composing: bool,
    typed: String,
    keyboard: bool,
    pointer_held: Option<&'static str>,
    last_move: std::time::Instant,
}

impl Default for RemoteUi {
    fn default() -> Self {
        Self {
            selected: 0,
            codec: "h264".into(),
            encoder: "auto".into(),
            decoder: "auto".into(),
            fps: 30,
            quality: 75,
            scale: 1.0,
            control: false,
            composing: false,
            typed: String::new(),
            keyboard: false,
            pointer_held: None,
            last_move: std::time::Instant::now(),
        }
    }
}

impl RemoteUi {
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        monitors: Option<&Value>,
        texture: Option<&TextureHandle>,
        running: bool,
        status: &str,
    ) -> Vec<RemoteAction> {
        let mut actions = Vec::new();
        ui.heading("Remote Desktop");
        let items = monitors
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        self.selected = self.selected.min(items.len().saturating_sub(1));
        ui.horizontal_wrapped(|ui| {
            egui::ComboBox::from_id_salt("remote-source")
                .selected_text(
                    items
                        .get(self.selected)
                        .and_then(|v| v["label"].as_str())
                        .unwrap_or("Select desktop"),
                )
                .width(260.0)
                .show_ui(ui, |ui| {
                    for (index, monitor) in items.iter().enumerate() {
                        ui.selectable_value(
                            &mut self.selected,
                            index,
                            monitor["label"].as_str().unwrap_or("Desktop"),
                        );
                    }
                });
            if ui.button("Refresh").clicked() {
                actions.push(RemoteAction::Refresh);
            }
            if !running
                && ui
                    .add_enabled(!items.is_empty(), egui::Button::new("Connect"))
                    .clicked()
            {
                let mut config = items[self.selected].clone();
                config["codec"] = json!(self.codec);
                config["encoder"] = json!(self.encoder);
                config["fps"] = json!(self.fps);
                config["quality"] = json!(self.quality);
                config["scale"] = json!(self.scale);
                config["frame_ack"] = json!(true);
                config["frame_window"] = json!(2);
                config["video_protocol"] = json!(1);
                actions.push(RemoteAction::Start(config));
            }
            if running && ui.button("Disconnect").clicked() {
                actions.push(RemoteAction::Stop);
            }
            ui.checkbox(&mut self.control, "Control");
            ui.checkbox(&mut self.keyboard, "Keyboard");
        });
        egui::CollapsingHeader::new("Stream settings").show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                choice(
                    ui,
                    "Codec",
                    "remote-codec",
                    &mut self.codec,
                    &["h264", "jpeg"],
                );
                choice(
                    ui,
                    "Server encoder",
                    "remote-encoder",
                    &mut self.encoder,
                    &["auto", "cpu", "gpu"],
                );
                choice(
                    ui,
                    "Client decoder",
                    "remote-decoder",
                    &mut self.decoder,
                    &["auto", "cpu", "gpu"],
                );
                ui.add(egui::Slider::new(&mut self.fps, 1..=60).text("FPS"));
                ui.add(egui::Slider::new(&mut self.quality, 10..=100).text("Quality"));
                ui.add(egui::Slider::new(&mut self.scale, 0.1..=1.0).text("Scale"));
            });
            ui.small(
                "Reconnect to apply stream settings. The active encoder and decoder appear below.",
            );
        });
        ui.small(status);
        if self.keyboard && self.control {
            ui.horizontal(|ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut self.typed)
                        .hint_text("Text / Vietnamese / emoji")
                        .char_limit(4096),
                );
                if ui.button("Send text").clicked() && !self.typed.is_empty() && !self.composing {
                    for text in text_chunks(&self.typed, 4000) {
                        actions.push(RemoteAction::Input(json!({"action":"text","text":text})));
                    }
                    self.typed.clear();
                }
                if ui.button("Enter").clicked() {
                    actions.push(RemoteAction::Input(json!({"action":"key","key":"Enter"})));
                }
            });
        }
        ui.separator();
        let Some(texture) = texture else {
            ui.centered_and_justified(|ui| {
                ui.label(if running {
                    "Waiting for desktop frame…"
                } else {
                    "Select a desktop and connect"
                });
            });
            return actions;
        };
        let available = ui.available_size().max(Vec2::splat(1.0));
        let native = texture.size_vec2();
        let ratio = (available.x / native.x)
            .min(available.y / native.y)
            .max(0.001);
        let image = ui.add(
            egui::Image::new(texture)
                .fit_to_exact_size(native * ratio)
                .sense(Sense::click_and_drag()),
        );
        if image.clicked() {
            image.request_focus();
        }
        if !self.control {
            return actions;
        }
        if !ui.input(|i| i.focused) {
            if let Some(button) = self.pointer_held.take() {
                actions.push(RemoteAction::Input(
                    json!({"action":"mouseup","button":button}),
                ));
            }
            self.composing = false;
            return actions;
        }
        let events = ui.input(|i| i.events.clone());
        let hovered = image.hovered() || self.pointer_held.is_some();
        for event in events {
            match event {
                egui::Event::PointerMoved(position)
                    if hovered && self.last_move.elapsed().as_millis() >= 16 =>
                {
                    actions.push(RemoteAction::Input(pointer(
                        "mousemove",
                        position,
                        image.rect,
                        "left",
                    )));
                    self.last_move = std::time::Instant::now();
                }
                egui::Event::PointerButton {
                    pos,
                    button,
                    pressed,
                    ..
                } if image.rect.contains(pos) || self.pointer_held.is_some() => {
                    let button = match button {
                        egui::PointerButton::Primary => "left",
                        egui::PointerButton::Secondary => "right",
                        egui::PointerButton::Middle => "middle",
                        _ => continue,
                    };
                    self.pointer_held = if pressed { Some(button) } else { None };
                    actions.push(RemoteAction::Input(pointer(
                        if pressed { "mousedown" } else { "mouseup" },
                        pos,
                        image.rect,
                        button,
                    )));
                }
                egui::Event::MouseWheel { delta, .. } if image.hovered() && delta.y.abs() > 0.0 => {
                    actions.push(RemoteAction::Input(
                        json!({"action":"scroll","delta":delta.y.signum()*120.0}),
                    ));
                }
                egui::Event::Ime(egui::ImeEvent::Preedit(_)) if image.has_focus() => {
                    self.composing = true
                }
                egui::Event::Ime(egui::ImeEvent::Commit(text)) if image.has_focus() => {
                    self.composing = false;
                    for text in text_chunks(&text, 4000) {
                        actions.push(RemoteAction::Input(json!({"action":"text","text":text})));
                    }
                }
                egui::Event::Ime(egui::ImeEvent::Disabled) => self.composing = false,
                egui::Event::Text(text) | egui::Event::Paste(text)
                    if image.has_focus() && !self.composing =>
                {
                    for text in text_chunks(&text, 4000) {
                        actions.push(RemoteAction::Input(json!({"action":"text","text":text})));
                    }
                }
                egui::Event::Key {
                    key,
                    pressed: true,
                    modifiers,
                    ..
                } if image.has_focus() && !self.composing => {
                    if let Some(key) = remote_key(key, modifiers) {
                        actions.push(RemoteAction::Input(json!({"action":"key","key":key,"ctrlKey":modifiers.ctrl,"altKey":modifiers.alt,"shiftKey":modifiers.shift,"metaKey":modifiers.mac_cmd})));
                    }
                }
                _ => {}
            }
        }
        if image.has_focus() {
            ui.painter().rect_stroke(
                image.rect,
                0.0,
                egui::Stroke::new(1.0_f32, Color32::from_rgb(0, 103, 184)),
                egui::StrokeKind::Inside,
            );
        }
        actions
    }
}

fn choice(ui: &mut egui::Ui, label: &str, id: &str, value: &mut String, values: &[&str]) {
    ui.label(label);
    egui::ComboBox::from_id_salt(id)
        .selected_text(value.as_str())
        .show_ui(ui, |ui| {
            for item in values {
                ui.selectable_value(value, (*item).into(), *item);
            }
        });
}

fn pointer(action: &str, pos: egui::Pos2, rect: egui::Rect, button: &str) -> Value {
    json!({"action":action,"button":button,"x_percent":((pos.x-rect.min.x)/rect.width().max(1.0)).clamp(0.0,1.0),"y_percent":((pos.y-rect.min.y)/rect.height().max(1.0)).clamp(0.0,1.0)})
}

fn remote_key(key: egui::Key, modifiers: egui::Modifiers) -> Option<String> {
    use egui::Key;
    Some(
        match key {
            Key::Enter => "Enter",
            Key::Tab => "Tab",
            Key::Escape => "Escape",
            Key::Backspace => "Backspace",
            Key::Delete => "Delete",
            Key::Insert => "Insert",
            Key::ArrowUp => "ArrowUp",
            Key::ArrowDown => "ArrowDown",
            Key::ArrowLeft => "ArrowLeft",
            Key::ArrowRight => "ArrowRight",
            Key::Home => "Home",
            Key::End => "End",
            Key::PageUp => "PageUp",
            Key::PageDown => "PageDown",
            Key::F1 => "F1",
            Key::F2 => "F2",
            Key::F3 => "F3",
            Key::F4 => "F4",
            Key::F5 => "F5",
            Key::F6 => "F6",
            Key::F7 => "F7",
            Key::F8 => "F8",
            Key::F9 => "F9",
            Key::F10 => "F10",
            Key::F11 => "F11",
            Key::F12 => "F12",
            _ if modifiers.ctrl || modifiers.alt || modifiers.mac_cmd => {
                return Some(key.name().to_lowercase());
            }
            _ => return None,
        }
        .into(),
    )
}

fn text_chunks(text: &str, max_bytes: usize) -> Vec<&str> {
    let text = if text.len() > 65536 {
        &text[..text.floor_char_boundary(65536)]
    } else {
        text
    };
    let mut chunks = Vec::new();
    let mut start = 0;
    while start < text.len() {
        let end = text.floor_char_boundary((start + max_bytes).min(text.len()));
        if end <= start {
            break;
        }
        chunks.push(&text[start..end]);
        start = end;
    }
    chunks
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn multibyte_remote_text_stays_valid_and_bounded() {
        let text = "Tiếng Việt 👨‍👩‍👧‍👦 ".repeat(500);
        let chunks = text_chunks(&text, 4000);
        assert!(chunks.iter().all(|c| c.len() <= 4000));
        assert_eq!(chunks.concat(), text);
    }
    #[test]
    fn pointer_coordinates_follow_letterboxed_image() {
        let rect = egui::Rect::from_min_max(egui::pos2(100.0, 200.0), egui::pos2(500.0, 400.0));
        let value = pointer("click", egui::pos2(300.0, 300.0), rect, "left");
        assert_eq!(value["x_percent"], 0.5);
        assert_eq!(value["y_percent"], 0.5);
    }
}
