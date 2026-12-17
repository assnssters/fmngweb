//! Native ANSI terminal rendering and input for egui. The owner feeds PTY output
//! into [`TerminalView::process`] and forwards actions from [`TerminalView::show`]
//! to its transport. There is no shell process, network runtime, or web content.

mod input;
mod paint;

use std::{num::NonZeroU16, time::Duration};

use egui::{Event, FontId, Id, Key, Modifiers, Rect, Response, Sense, Ui, UiBuilder};
use input::{Draft, FrameInput, HistoryMove, InputState};

pub const MAX_ROWS: u16 = 120;
pub const MAX_COLS: u16 = 300;
pub const SCROLLBACK_LINES: usize = 2000;
const MAX_REPLY_BYTES: usize = 4096;
const PADDING: f32 = 4.0;

/// Actions to forward to the terminal transport, in the returned order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TerminalAction {
    Input(Vec<u8>),
    Resize { rows: u16, cols: u16 },
}

/// A bounded terminal screen with desktop raw input and an optional native IME
/// draft editor. On Android/iOS, the draft editor is enabled automatically.
pub struct TerminalView {
    parser: vt100::Parser<Replies>,
    held: Option<vt100::Screen>,
    renderer: paint::Renderer,
    input: InputState,
    draft: Draft,
    line_input: bool,
    focus_draft: bool,
    first_show: bool,
    last_reported_size: Option<(u16, u16)>,
    repeat: Option<Repeat>,
    scroll_fraction: f32,
    input_limited: bool,
}

struct Repeat {
    key: Key,
    next: f64,
}

#[derive(Default)]
struct Replies {
    bytes: Vec<u8>,
}

impl Replies {
    fn push(&mut self, reply: &[u8]) {
        if self.bytes.len().saturating_add(reply.len()) <= MAX_REPLY_BYTES {
            self.bytes.extend_from_slice(reply);
        }
    }
}

impl vt100::Callbacks for Replies {
    fn unhandled_csi(
        &mut self,
        screen: &mut vt100::Screen,
        intermediate: Option<u8>,
        second: Option<u8>,
        params: &[&[u16]],
        command: char,
    ) {
        if second.is_some() {
            return;
        }
        let parameter = params
            .first()
            .and_then(|values| values.first())
            .copied()
            .unwrap_or(0);
        match (intermediate, command, parameter) {
            (None, 'n', 5) => self.push(b"\x1b[0n"),
            (None | Some(b'?'), 'n', 6) => {
                let (row, col) = screen.cursor_position();
                let prefix = if intermediate.is_some() { "?" } else { "" };
                self.push(format!("\x1b[{prefix}{};{}R", row + 1, col + 1).as_bytes());
            }
            (None, 'c', 0) => self.push(b"\x1b[?1;2c"),
            (Some(b'>'), 'c', 0) => self.push(b"\x1b[>0;1;0c"),
            (None, 't', 18) => {
                let (rows, cols) = screen.size();
                self.push(format!("\x1b[8;{rows};{cols}t").as_bytes());
            }
            _ => {}
        }
    }
}

fn dimensions(rows: u16, cols: u16) -> (NonZeroU16, NonZeroU16) {
    (
        NonZeroU16::new(rows.clamp(1, MAX_ROWS)).expect("clamped rows are nonzero"),
        NonZeroU16::new(cols.clamp(1, MAX_COLS)).expect("clamped columns are nonzero"),
    )
}

impl TerminalView {
    pub fn new(rows: u16, cols: u16) -> Self {
        let (rows, cols) = dimensions(rows, cols);
        Self {
            parser: vt100::Parser::new_with_callbacks(
                rows,
                cols,
                SCROLLBACK_LINES,
                Replies::default(),
            ),
            held: None,
            renderer: paint::Renderer::default(),
            input: InputState::default(),
            draft: Draft::default(),
            line_input: cfg!(any(target_os = "android", target_os = "ios")),
            focus_draft: false,
            first_show: true,
            last_reported_size: None,
            repeat: None,
            scroll_fraction: 0.0,
            input_limited: false,
        }
    }

    /// Feed bytes exactly as received, including partial UTF-8/ANSI sequences.
    /// No output queue is retained. The caller requests an egui repaint after
    /// receiving data and should bound how much it drains in one UI frame.
    pub fn process(&mut self, bytes: &[u8]) {
        self.parser.process(bytes);
    }

    /// Plain text from the currently displayed viewport, including history if
    /// scrolled or held. The Copy view button uses the native clipboard.
    pub fn visible_text(&self) -> String {
        self.screen().contents()
    }

    /// Enables the native draft editor, also useful with desktop input methods.
    /// The draft is sent only by Send or a non-composing Enter press.
    pub fn set_line_input(&mut self, enabled: bool) {
        if self.line_input != enabled {
            self.draft.cancel();
            self.input.reset_composition();
            self.line_input = enabled;
        }
    }

    fn screen(&self) -> &vt100::Screen {
        self.held.as_ref().unwrap_or_else(|| self.parser.screen())
    }

    fn screen_mut(&mut self) -> &mut vt100::Screen {
        match self.held.as_mut() {
            Some(screen) => screen,
            None => self.parser.screen_mut(),
        }
    }

    fn resize(&mut self, rows: u16, cols: u16, actions: &mut Vec<TerminalAction>) {
        let (rows, cols) = dimensions(rows, cols);
        if self.parser.screen().size() != (rows, cols) {
            self.parser.set_size(rows, cols);
            if let Some(screen) = self.held.as_mut() {
                screen.set_size(rows, cols);
            }
        }
        let size = (rows.get(), cols.get());
        if self.last_reported_size != Some(size) {
            actions.push(TerminalAction::Resize {
                rows: size.0,
                cols: size.1,
            });
            self.last_reported_size = Some(size);
        }
    }

    fn history(&mut self, movement: HistoryMove) {
        let screen = self.screen_mut();
        let offset = match movement {
            HistoryMove::Relative(rows) if rows >= 0 => {
                screen.scrollback().saturating_add(rows as usize)
            }
            HistoryMove::Relative(rows) => screen
                .scrollback()
                .saturating_sub(rows.unsigned_abs() as usize),
            HistoryMove::Oldest => SCROLLBACK_LINES,
            HistoryMove::Live => 0,
        };
        screen.set_scrollback(offset);
    }

    fn extra_key(&self, key: Key, output: &mut FrameInput) {
        if let Some(bytes) = input::key_bytes(
            key,
            self.input.modifiers(Modifiers::NONE),
            self.parser.screen().application_cursor(),
            false,
        ) {
            output.append(&bytes);
        }
    }

    /// Occupies the available viewport. Keep this outside an enclosing vertical
    /// ScrollArea so Android keyboard insets resize this native viewport rather
    /// than scrolling the terminal out of view. The two key rows always remain
    /// inside its bottom edge and recalculate their width every frame.
    pub fn show(&mut self, ui: &mut Ui) -> Vec<TerminalAction> {
        let mut actions = Vec::with_capacity(3);
        let available = ui.available_size_before_wrap();
        if !available.x.is_finite()
            || !available.y.is_finite()
            || available.x <= 0.0
            || available.y <= 0.0
        {
            self.flush_replies(&mut actions);
            return actions;
        }
        let (rect, _) = ui.allocate_exact_size(available, Sense::hover());
        let base_id = ui.make_persistent_id("winmng-native-terminal");
        let terminal_id = base_id.with("screen");
        let draft_id = base_id.with("draft");
        let native_mobile = matches!(
            ui.ctx().os(),
            egui::os::OperatingSystem::Android | egui::os::OperatingSystem::IOS
        );
        if native_mobile {
            self.line_input = true;
        }
        let line_input = self.line_input;
        let key_height = (rect.height() / 6.0).clamp(18.0, 34.0);
        let header_height = 25.0_f32.min(rect.height() / 5.0);
        let draft_height = if line_input {
            52.0_f32.min(rect.height() / 4.0)
        } else {
            0.0
        };
        let keys_height = key_height * 2.0 + PADDING;
        let keys_rect = Rect::from_min_max(
            egui::pos2(rect.left(), (rect.bottom() - keys_height).max(rect.top())),
            rect.max,
        );
        let header_rect = Rect::from_min_size(rect.min, egui::vec2(rect.width(), header_height));
        let draft_rect = Rect::from_min_max(
            egui::pos2(
                rect.left(),
                (keys_rect.top() - PADDING - draft_height).max(header_rect.bottom()),
            ),
            egui::pos2(
                rect.right(),
                (keys_rect.top() - PADDING).max(header_rect.bottom()),
            ),
        );
        let terminal_rect = Rect::from_min_max(
            egui::pos2(rect.left(), header_rect.bottom() + PADDING),
            egui::pos2(
                rect.right(),
                (if line_input {
                    draft_rect.top()
                } else {
                    keys_rect.top()
                } - PADDING)
                    .max(header_rect.bottom() + PADDING + 1.0),
            ),
        );
        let font = FontId::monospace(14.0);
        let cell = paint::Renderer::cell_size(ui, &font);
        let content_rect = terminal_rect.shrink(PADDING);
        let rows = (content_rect.height().max(1.0) / cell.y)
            .floor()
            .clamp(1.0, f32::from(MAX_ROWS)) as u16;
        let cols = (content_rect.width().max(1.0) / cell.x)
            .floor()
            .clamp(1.0, f32::from(MAX_COLS)) as u16;
        self.resize(rows, cols, &mut actions);
        self.flush_replies(&mut actions);

        let old_focus = ui.memory(|memory| memory.focused());
        let pointer_in_controls =
            ui.input(|input| input.pointer.interact_pos())
                .is_some_and(|pos| {
                    keys_rect.contains(pos)
                        || header_rect.contains(pos)
                        || (line_input
                            && draft_rect.contains(pos)
                            && pos.x > draft_rect.right() - 64.0)
                });
        // egui normally surrenders TextEdit focus on clicks outside its rect.
        // For our own non-focusable keys, preserve it through the whole pass so
        // eframe never emits an IME-disabled frame and hides Android's keyboard.
        let preserve_focus =
            pointer_in_controls && (old_focus == Some(terminal_id) || old_focus == Some(draft_id));
        let previous_policy = ui.memory(|memory| memory.options.input_options.surrender_focus_on);
        if preserve_focus {
            ui.memory_mut(|memory| {
                memory.options.input_options.surrender_focus_on = egui::SurrenderFocusOn::Never
            });
        }
        let mut child = ui.new_child(UiBuilder::new().id_salt(base_id).max_rect(rect));
        child.set_clip_rect(ui.clip_rect().intersect(rect));
        let response = child.interact(terminal_rect, terminal_id, Sense::click_and_drag());
        if response.clicked() {
            if line_input {
                self.focus_draft = true;
            } else {
                response.request_focus();
            }
        }
        if self.first_show {
            self.first_show = false;
            if old_focus.is_none() && !line_input {
                response.request_focus();
            }
        }

        let mut output = FrameInput::default();
        self.header(
            &mut child,
            header_rect,
            terminal_id,
            native_mobile,
            &mut output,
        );
        self.keys(&mut child, keys_rect, key_height, &mut output);
        if line_input {
            self.composer(&mut child, draft_rect, draft_id, &mut output);
        }
        let raw_focus = !line_input
            && child.memory(|memory| memory.has_focus(terminal_id))
            && child.input(|input| input.focused);
        if raw_focus {
            child.memory_mut(|memory| {
                memory.set_focus_lock_filter(
                    terminal_id,
                    egui::EventFilter {
                        tab: true,
                        horizontal_arrows: true,
                        vertical_arrows: true,
                        escape: true,
                    },
                )
            });
            let input = child.input_mut(|state| {
                let result = self.input.capture(
                    &state.events,
                    state.modifiers,
                    self.parser.screen().application_cursor(),
                    self.parser.screen().bracketed_paste(),
                    rows,
                );
                state
                    .events
                    .retain(|event| !input::is_keyboard_event(event));
                result
            });
            output.append(&input.bytes);
            output.copy |= input.copy;
            output.history = input.history.or(output.history);
            output.limited |= input.limited;
            // Native IME activation/candidate position, equivalent to TextEdit's
            // output. Preedit is never sent; capture handles Commit exactly once.
            let (row, col) = self.parser.screen().cursor_position();
            let cursor = Rect::from_min_size(
                content_rect.min + egui::vec2(f32::from(col) * cell.x, f32::from(row) * cell.y),
                cell,
            )
            .intersect(terminal_rect);
            let transform = child
                .ctx()
                .layer_transform_to_global(child.layer_id())
                .unwrap_or_default();
            child.output_mut(|output| {
                output.ime = Some(egui::output::IMEOutput {
                    rect: transform * terminal_rect,
                    cursor_rect: transform * cursor,
                })
            });
        } else {
            self.input.reset_composition();
        }

        if response.hovered()
            && !child.input(|input| input.modifiers.ctrl || input.modifiers.command)
        {
            let delta = child.input_mut(|input| {
                let y = input.smooth_scroll_delta.y;
                input.smooth_scroll_delta.y = 0.0;
                y
            });
            self.scroll_fraction += delta / cell.y;
        }
        if response.dragged() {
            self.scroll_fraction += response.drag_delta().y / cell.y;
        }
        let scroll_rows = self.scroll_fraction.trunc().clamp(-120.0, 120.0) as i32;
        if scroll_rows != 0 {
            self.scroll_fraction = (self.scroll_fraction - scroll_rows as f32).clamp(-120.0, 120.0);
            self.history(HistoryMove::Relative(scroll_rows));
        }
        if let Some(movement) = output.history {
            self.history(movement);
        }
        if output.copy {
            child.ctx().copy_text(self.visible_text());
        }
        if !output.bytes.is_empty() {
            if self.held.is_none() {
                self.parser.screen_mut().set_scrollback(0);
            }
            actions.push(TerminalAction::Input(output.bytes));
        }
        self.input_limited = output.limited;

        let focused = child.input(|input| input.focused)
            && child.memory(|memory| memory.has_focus(terminal_id) || memory.has_focus(draft_id));
        child
            .painter_at(terminal_rect)
            .rect_filled(terminal_rect, 0.0, paint::BACKGROUND);
        let screen = self.held.as_ref().unwrap_or_else(|| self.parser.screen());
        self.renderer.show(
            &child,
            content_rect,
            screen,
            &font,
            cell,
            focused && self.held.is_none(),
        );
        if preserve_focus {
            child.memory_mut(|memory| {
                memory.options.input_options.surrender_focus_on = previous_policy
            });
        }
        actions
    }

    fn flush_replies(&mut self, actions: &mut Vec<TerminalAction>) {
        let replies = &mut self.parser.callbacks_mut().bytes;
        if !replies.is_empty() {
            actions.push(TerminalAction::Input(std::mem::take(replies)));
        }
    }

    fn header(
        &mut self,
        ui: &mut Ui,
        rect: Rect,
        terminal_id: Id,
        native_mobile: bool,
        output: &mut FrameInput,
    ) {
        let mut x = rect.left();
        for (label, width) in [("Copy view", 76.0), ("Live", 42.0)] {
            let button_rect =
                Rect::from_min_size(egui::pos2(x, rect.top()), egui::vec2(width, rect.height()));
            if native_button(ui, button_rect, label, false).clicked() {
                match label {
                    "Copy view" => output.copy = true,
                    _ => {
                        self.held = None;
                        self.history(HistoryMove::Live);
                    }
                }
            }
            x += width + PADDING;
        }
        if self.line_input && !native_mobile {
            let direct_rect =
                Rect::from_min_size(egui::pos2(x, rect.top()), egui::vec2(48.0, rect.height()));
            if native_button(ui, direct_rect, "Direct", false).clicked() {
                self.set_line_input(false);
                ui.memory_mut(|memory| memory.request_focus(terminal_id));
                ui.ctx().request_repaint();
            }
            x += 48.0 + PADDING;
        }
        let (rows, cols) = self.parser.screen().size();
        let status = if self.input_limited {
            "Input exceeds 64 KiB".to_owned()
        } else if self.held.is_some() {
            "Held".to_owned()
        } else if self.screen().scrollback() > 0 {
            format!("{} lines back", self.screen().scrollback())
        } else {
            format!("{cols} × {rows}")
        };
        if x < rect.right() {
            ui.painter_at(rect).text(
                egui::pos2(x, rect.center().y),
                egui::Align2::LEFT_CENTER,
                status,
                FontId::proportional(11.0),
                ui.visuals().weak_text_color(),
            );
        }
    }

    fn keys(&mut self, ui: &mut Ui, rect: Rect, height: f32, output: &mut FrameInput) {
        let labels = [
            ["Esc", "Key", "Hold", "Home", "Up", "End", "PgUp"],
            ["Tab", "Ctrl", "Alt", "Left", "Down", "Right", "PgDn"],
        ];
        let keys = [
            [
                Some(Key::Escape),
                None,
                None,
                Some(Key::Home),
                Some(Key::ArrowUp),
                Some(Key::End),
                Some(Key::PageUp),
            ],
            [
                Some(Key::Tab),
                None,
                None,
                Some(Key::ArrowLeft),
                Some(Key::ArrowDown),
                Some(Key::ArrowRight),
                Some(Key::PageDown),
            ],
        ];
        let width = ((rect.width() - PADDING * 6.0) / 7.0).max(1.0);
        let now = ui.input(|input| input.time);
        let mut repeating = false;
        for row in 0..2 {
            for col in 0..7 {
                let label = labels[row][col];
                let selected = match label {
                    "Ctrl" => self.input.ctrl,
                    "Alt" => self.input.alt,
                    "Hold" => self.held.is_some(),
                    "Key" => self.line_input,
                    _ => false,
                };
                let button_rect = Rect::from_min_size(
                    rect.min
                        + egui::vec2(
                            col as f32 * (width + PADDING),
                            row as f32 * (height + PADDING),
                        ),
                    egui::vec2(width, height),
                );
                let response = native_button(ui, button_rect, label, selected);
                let key = keys[row][col];
                let navigation = matches!(
                    key,
                    Some(
                        Key::Home
                            | Key::End
                            | Key::ArrowUp
                            | Key::ArrowDown
                            | Key::ArrowLeft
                            | Key::ArrowRight
                            | Key::PageUp
                            | Key::PageDown
                    )
                );
                if navigation && response.is_pointer_button_down_on() && response.contains_pointer()
                {
                    let key = key.expect("navigation has a key");
                    repeating = true;
                    match self.repeat.as_mut() {
                        Some(repeat) if repeat.key == key => {
                            if now >= repeat.next {
                                repeat.next = now + 0.065;
                                self.extra_key(key, output);
                            }
                        }
                        _ => {
                            self.repeat = Some(Repeat {
                                key,
                                next: now + 0.38,
                            });
                            self.extra_key(key, output);
                        }
                    }
                    if let Some(repeat) = self.repeat.as_ref() {
                        ui.ctx().request_repaint_after(Duration::from_secs_f64(
                            (repeat.next - now).clamp(0.001, 0.38),
                        ));
                    }
                } else if response.clicked() {
                    if let Some(key) = key {
                        if !navigation
                            || !self.repeat.as_ref().is_some_and(|repeat| repeat.key == key)
                        {
                            self.extra_key(key, output);
                        }
                    } else {
                        match label {
                            "Key" => {
                                self.line_input = true;
                                self.focus_draft = true;
                                ui.ctx().request_repaint();
                            }
                            "Ctrl" => self.input.ctrl = !self.input.ctrl,
                            "Alt" => self.input.alt = !self.input.alt,
                            "Hold" => {
                                self.held = if self.held.is_some() {
                                    None
                                } else {
                                    Some(self.parser.screen().clone())
                                };
                            }
                            _ => {}
                        }
                    }
                }
            }
        }
        if !repeating {
            self.repeat = None;
        }
    }

    fn composer(&mut self, ui: &mut Ui, rect: Rect, id: Id, output: &mut FrameInput) {
        if self.focus_draft {
            ui.memory_mut(|memory| memory.request_focus(id));
            self.focus_draft = false;
        }
        let had_focus = ui.memory(|memory| memory.has_focus(id));
        let frame = if had_focus {
            ui.input(|input| self.draft.observe(&input.events))
        } else {
            input::DraftFrame::default()
        };
        let submit_enter = had_focus
            && !frame.block_enter
            && ui.input(|input| {
                input.events.iter().any(|event| matches!(event,
                Event::Key { key: Key::Enter, pressed: true, repeat: false, modifiers, .. }
                if !modifiers.shift && !modifiers.ctrl && !modifiers.alt && !modifiers.mac_cmd
            ))
            });
        // TextEdit is the sole owner of this input stream. Raw capture never
        // runs in line mode; Enter is used for submission only, with no newline
        // inserted by TextEdit and no repeated synthetic mobile key events.
        let editor_rect = Rect::from_min_max(
            rect.min,
            egui::pos2((rect.right() - 62.0).max(rect.left() + 1.0), rect.bottom()),
        );
        let mut editor_ui = ui.new_child(UiBuilder::new().id_salt(id).max_rect(editor_rect));
        editor_ui.set_clip_rect(ui.clip_rect().intersect(editor_rect));
        let editor = egui::ScrollArea::vertical()
            .id_salt(id.with("scroll"))
            .max_height(editor_rect.height().max(1.0))
            .min_scrolled_height(editor_rect.height().max(1.0))
            .auto_shrink([false, false])
            .show(&mut editor_ui, |ui| {
                egui::TextEdit::multiline(&mut self.draft.text)
                    .id(id)
                    .font(FontId::monospace(14.0))
                    .desired_width(f32::INFINITY)
                    .desired_rows(1)
                    .char_limit(input::MAX_DRAFT_CHARS)
                    .hint_text("Type a command…")
                    .return_key(None)
                    .show(ui)
            })
            .inner;
        let focused = editor.response.has_focus();
        if self.draft.finish_frame(&frame, focused) {
            reset_editor(ui, id, self.draft.text.chars().count());
        }
        let send_rect = Rect::from_min_max(egui::pos2(rect.right() - 58.0, rect.top()), rect.max);
        let send = ui.place(
            send_rect,
            egui::Button::new("Send").sense(Sense::click() - Sense::focusable_noninteractive()),
        );
        let submit =
            !self.draft.composing && ((send.clicked() && focused) || (submit_enter && focused));
        if submit {
            // This is a line submission, not typing/paste. Apply the explicit
            // sticky Ctrl/Alt keys to committed characters, then one Enter.
            self.input.text(&self.draft.text, Modifiers::NONE, output);
            // Preserve line breaks in a multiline clipboard draft.
            if !self.input.ctrl && !self.input.alt && self.draft.text.contains(['\r', '\n']) {
                // Undo the filtered text appended above before encoding the
                // whole draft as a single bracketed paste.
                let filtered_len = self
                    .draft
                    .text
                    .chars()
                    .filter(|ch| !ch.is_control())
                    .map(char::len_utf8)
                    .sum::<usize>();
                output
                    .bytes
                    .truncate(output.bytes.len().saturating_sub(filtered_len));
                output.paste(&self.draft.text, self.parser.screen().bracketed_paste());
            }
            output.append(b"\r");
            self.draft.clear();
            reset_editor(ui, id, 0);
            ui.memory_mut(|memory| memory.request_focus(id));
        }
        if had_focus || focused {
            ui.input_mut(|input| {
                input
                    .events
                    .retain(|event| !input::is_keyboard_event(event))
            });
        }
    }
}

fn native_button(ui: &mut Ui, rect: Rect, label: &str, selected: bool) -> Response {
    ui.place(
        rect,
        egui::Button::new(egui::RichText::new(label).size(12.0))
            .selected(selected)
            .sense(Sense::click() - Sense::focusable_noninteractive()),
    )
}

fn reset_editor(ui: &Ui, id: Id, characters: usize) {
    let mut state = egui::text_edit::TextEditState::default();
    state
        .cursor
        .set_char_range(Some(egui::text::CCursorRange::one(
            egui::text::CCursor::new(characters),
        )));
    state.store(ui.ctx(), id);
}

#[cfg(test)]
mod tests;
