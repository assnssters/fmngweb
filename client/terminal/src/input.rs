use egui::{Event, ImeEvent, Key, Modifiers};

pub(crate) const MAX_INPUT_BYTES: usize = 64 * 1024;
pub(crate) const MAX_DRAFT_CHARS: usize = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum HistoryMove {
    Relative(i32),
    Oldest,
    Live,
}

#[derive(Default)]
pub(crate) struct FrameInput {
    pub bytes: Vec<u8>,
    pub copy: bool,
    pub history: Option<HistoryMove>,
    pub limited: bool,
}

impl FrameInput {
    pub fn append(&mut self, bytes: &[u8]) {
        if self.bytes.len().saturating_add(bytes.len()) <= MAX_INPUT_BYTES {
            self.bytes.extend_from_slice(bytes);
        } else {
            self.limited = true;
        }
    }

    pub fn paste(&mut self, text: &str, bracketed: bool) {
        // Reject a whole oversized paste; never split a UTF-8 character or a
        // bracketed-paste envelope, and never silently execute its prefix.
        let envelope = if bracketed { 12 } else { 0 };
        if self
            .bytes
            .len()
            .saturating_add(text.len())
            .saturating_add(envelope)
            > MAX_INPUT_BYTES
        {
            self.limited = true;
            return;
        }
        if bracketed {
            self.bytes.extend_from_slice(b"\x1b[200~");
        }
        let mut previous_cr = false;
        for ch in text.chars() {
            match ch {
                '\r' => self.bytes.push(b'\r'),
                '\n' if !previous_cr => self.bytes.push(b'\r'),
                '\n' => {}
                '\t' => self.bytes.push(b'\t'),
                // An embedded ESC must not terminate bracketed paste.
                ch if ch.is_control() => {}
                ch => {
                    let mut encoded = [0; 4];
                    self.bytes
                        .extend_from_slice(ch.encode_utf8(&mut encoded).as_bytes());
                }
            }
            previous_cr = ch == '\r';
        }
        if bracketed {
            self.bytes.extend_from_slice(b"\x1b[201~");
        }
    }
}

#[derive(Default)]
pub(crate) struct InputState {
    pub ctrl: bool,
    pub alt: bool,
    pub composing: bool,
}

impl InputState {
    pub fn reset_composition(&mut self) {
        self.composing = false;
    }

    pub fn modifiers(&self, mut modifiers: Modifiers) -> Modifiers {
        modifiers.ctrl |= self.ctrl;
        modifiers.alt |= self.alt;
        modifiers
    }

    pub fn text(&self, text: &str, physical: Modifiers, output: &mut FrameInput) {
        // Native committed text is authoritative, including AltGr and non-Latin
        // layouts. A physical Ctrl shortcut is encoded from its Key event.
        if physical.ctrl && !physical.alt {
            return;
        }
        let modifiers = self.modifiers(physical);
        let mut bytes = Vec::with_capacity(text.len().min(MAX_INPUT_BYTES));
        for ch in text.chars() {
            if ch.is_control() {
                continue; // Enter/Backspace/Tab belong exclusively to Key events.
            }
            if bytes.len().saturating_add(5) > MAX_INPUT_BYTES {
                output.limited = true;
                return;
            }
            if modifiers.alt && !(physical.ctrl && physical.alt) {
                bytes.push(0x1b);
            }
            if self.ctrl
                && let Some(control) = control_character(ch)
            {
                bytes.push(control);
            } else {
                let mut encoded = [0; 4];
                bytes.extend_from_slice(ch.encode_utf8(&mut encoded).as_bytes());
            }
        }
        output.append(&bytes);
    }

    pub fn capture(
        &mut self,
        events: &[Event],
        modifiers: Modifiers,
        application_cursor: bool,
        bracketed_paste: bool,
        page_rows: u16,
    ) -> FrameInput {
        let mut output = FrameInput::default();
        let mut physical = modifiers;
        // Some platforms deliver the key that accepts a candidate before the
        // Commit event in the same frame. Suppress raw keys throughout that
        // frame, so accepting text cannot also execute Enter or Backspace.
        let ime_frame = self.composing
            || events.iter().any(|event| {
                matches!(
                    event,
                    Event::Ime(ImeEvent::Preedit(_) | ImeEvent::Commit(_))
                )
            });
        let has_text = events.iter().any(|event| matches!(event, Event::Text(_)));
        for event in events {
            match event {
                Event::Ime(ImeEvent::Enabled) => {}
                Event::Ime(ImeEvent::Preedit(_)) => self.composing = true,
                Event::Ime(ImeEvent::Disabled) => self.composing = false,
                Event::Ime(ImeEvent::Commit(text)) => {
                    self.composing = false;
                    // A commit is text, even if a keyboard modifier is still
                    // reported by the platform while the candidate is accepted.
                    self.text(text, Modifiers::NONE, &mut output);
                }
                Event::Text(text) if !ime_frame => self.text(text, physical, &mut output),
                Event::Paste(text) => output.paste(text, bracketed_paste),
                Event::Copy if !ime_frame => {
                    if physical.ctrl && !physical.shift && !physical.mac_cmd {
                        output.append(b"\x03");
                    } else {
                        output.copy = true;
                    }
                }
                Event::Cut if !ime_frame => {
                    if physical.ctrl && !physical.mac_cmd {
                        output.append(b"\x18");
                    }
                }
                Event::Key {
                    key,
                    pressed: true,
                    modifiers,
                    ..
                } if !ime_frame => {
                    physical = *modifiers;
                    if modifiers.shift && !modifiers.ctrl && !modifiers.alt {
                        output.history = match key {
                            Key::PageUp => Some(HistoryMove::Relative(i32::from(page_rows))),
                            Key::PageDown => Some(HistoryMove::Relative(-i32::from(page_rows))),
                            Key::Home => Some(HistoryMove::Oldest),
                            Key::End => Some(HistoryMove::Live),
                            _ => output.history,
                        };
                        if matches!(key, Key::PageUp | Key::PageDown | Key::Home | Key::End) {
                            continue;
                        }
                    }
                    if *key == Key::C && modifiers.shift && (modifiers.ctrl || modifiers.mac_cmd) {
                        output.copy = true;
                        continue;
                    }
                    // Plain characters arrive as Text. Sticky Ctrl also uses
                    // Text, avoiding duplicate Key+Text input on mobile.
                    let printable = modifiers.ctrl || (modifiers.alt && !has_text);
                    if let Some(bytes) = key_bytes(
                        *key,
                        self.modifiers(*modifiers),
                        application_cursor,
                        printable,
                    ) {
                        output.append(&bytes);
                    }
                }
                Event::WindowFocused(false) => {
                    self.composing = false;
                    self.ctrl = false;
                    self.alt = false;
                }
                _ => {}
            }
        }
        output
    }
}

pub(crate) fn is_keyboard_event(event: &Event) -> bool {
    matches!(
        event,
        Event::Key { .. }
            | Event::Text(_)
            | Event::Paste(_)
            | Event::Copy
            | Event::Cut
            | Event::Ime(_)
    )
}

pub(crate) fn control_character(ch: char) -> Option<u8> {
    match ch {
        'a'..='z' => Some(ch as u8 - b'a' + 1),
        '@'..='_' => Some(ch as u8 - b'@'),
        ' ' | '2' | '`' => Some(0),
        '3' | '{' => Some(0x1b),
        '4' | '|' => Some(0x1c),
        '5' | '}' => Some(0x1d),
        '6' | '~' => Some(0x1e),
        '7' | '/' => Some(0x1f),
        '8' | '?' => Some(0x7f),
        _ => None,
    }
}

fn ascii_key(key: Key, shift: bool) -> Option<char> {
    let ch = match key {
        Key::Space => ' ',
        Key::OpenBracket => {
            if shift {
                '{'
            } else {
                '['
            }
        }
        Key::CloseBracket => {
            if shift {
                '}'
            } else {
                ']'
            }
        }
        Key::Backslash => {
            if shift {
                '|'
            } else {
                '\\'
            }
        }
        Key::Slash => {
            if shift {
                '?'
            } else {
                '/'
            }
        }
        Key::Minus => {
            if shift {
                '_'
            } else {
                '-'
            }
        }
        Key::Backtick => {
            if shift {
                '~'
            } else {
                '`'
            }
        }
        Key::Equals => {
            if shift {
                '+'
            } else {
                '='
            }
        }
        Key::Semicolon => {
            if shift {
                ':'
            } else {
                ';'
            }
        }
        Key::Quote => {
            if shift {
                '"'
            } else {
                '\''
            }
        }
        Key::Comma => {
            if shift {
                '<'
            } else {
                ','
            }
        }
        Key::Period => {
            if shift {
                '>'
            } else {
                '.'
            }
        }
        Key::Pipe => '|',
        Key::Questionmark => '?',
        Key::OpenCurlyBracket => '{',
        Key::CloseCurlyBracket => '}',
        _ => {
            let name = key.name().as_bytes();
            if name.len() != 1 {
                return None;
            }
            let ascii = name[0];
            if shift {
                ascii as char
            } else {
                ascii.to_ascii_lowercase() as char
            }
        }
    };
    Some(ch)
}

pub(crate) fn key_bytes(
    key: Key,
    modifiers: Modifiers,
    application_cursor: bool,
    encode_printable: bool,
) -> Option<Vec<u8>> {
    let parameter =
        1 + u8::from(modifiers.shift) + 2 * u8::from(modifiers.alt) + 4 * u8::from(modifiers.ctrl);
    let cursor = match key {
        Key::ArrowUp => Some('A'),
        Key::ArrowDown => Some('B'),
        Key::ArrowRight => Some('C'),
        Key::ArrowLeft => Some('D'),
        Key::Home => Some('H'),
        Key::End => Some('F'),
        _ => None,
    };
    if let Some(code) = cursor {
        return Some(if parameter > 1 {
            format!("\x1b[1;{parameter}{code}").into_bytes()
        } else if application_cursor {
            format!("\x1bO{code}").into_bytes()
        } else {
            format!("\x1b[{code}").into_bytes()
        });
    }
    let tilde = match key {
        Key::Insert => Some(2),
        Key::Delete => Some(3),
        Key::PageUp => Some(5),
        Key::PageDown => Some(6),
        Key::F5 => Some(15),
        Key::F6 => Some(17),
        Key::F7 => Some(18),
        Key::F8 => Some(19),
        Key::F9 => Some(20),
        Key::F10 => Some(21),
        Key::F11 => Some(23),
        Key::F12 => Some(24),
        _ => None,
    };
    if let Some(code) = tilde {
        return Some(if parameter > 1 {
            format!("\x1b[{code};{parameter}~").into_bytes()
        } else {
            format!("\x1b[{code}~").into_bytes()
        });
    }
    let function = match key {
        Key::F1 => Some('P'),
        Key::F2 => Some('Q'),
        Key::F3 => Some('R'),
        Key::F4 => Some('S'),
        _ => None,
    };
    if let Some(code) = function {
        return Some(if parameter > 1 {
            format!("\x1b[1;{parameter}{code}").into_bytes()
        } else {
            format!("\x1bO{code}").into_bytes()
        });
    }
    let mut bytes = match key {
        Key::Escape => vec![0x1b],
        Key::Enter => vec![b'\r'],
        Key::Backspace => vec![if modifiers.ctrl { 8 } else { 0x7f }],
        Key::Tab if modifiers.shift => b"\x1b[Z".to_vec(),
        Key::Tab => vec![b'\t'],
        _ if encode_printable && !modifiers.mac_cmd => {
            let ch = ascii_key(key, modifiers.shift)?;
            vec![if modifiers.ctrl {
                control_character(ch)?
            } else {
                ch as u8
            }]
        }
        _ => return None,
    };
    if modifiers.alt {
        bytes.insert(0, 0x1b);
    }
    Some(bytes)
}

#[derive(Default)]
pub(crate) struct Draft {
    pub text: String,
    committed: String,
    pub composing: bool,
}

#[derive(Default)]
pub(crate) struct DraftFrame {
    pub block_enter: bool,
    cancelled: bool,
}

impl Draft {
    pub fn observe(&mut self, events: &[Event]) -> DraftFrame {
        let mut frame = DraftFrame {
            block_enter: self.composing,
            cancelled: false,
        };
        for event in events {
            match event {
                Event::Ime(ImeEvent::Preedit(_)) => {
                    self.composing = true;
                    frame.block_enter = true;
                }
                Event::Ime(ImeEvent::Commit(_)) => {
                    self.composing = false;
                    frame.block_enter = true;
                    frame.cancelled = false;
                }
                Event::Ime(ImeEvent::Disabled) => {
                    frame.cancelled |= self.composing;
                    self.composing = false;
                }
                _ => {}
            }
        }
        frame
    }

    /// Returns true when the native editor's cursor/undo state must be reset.
    pub fn finish_frame(&mut self, frame: &DraftFrame, focused: bool) -> bool {
        if frame.cancelled || (!focused && self.composing) {
            self.cancel();
            return true;
        }
        if !self.composing {
            self.committed.clone_from(&self.text);
        }
        false
    }

    pub fn cancel(&mut self) {
        self.text.clone_from(&self.committed);
        self.composing = false;
    }

    pub fn clear(&mut self) {
        self.text.clear();
        self.committed.clear();
        self.composing = false;
    }
}
