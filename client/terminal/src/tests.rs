use super::input::*;
use super::*;
use egui::ImeEvent;

fn key_event(key: Key, modifiers: Modifiers, pressed: bool) -> Event {
    Event::Key {
        key,
        physical_key: None,
        pressed,
        repeat: false,
        modifiers,
    }
}

#[test]
fn cursor_and_editing_keys_follow_terminal_sequences() {
    assert_eq!(
        input::key_bytes(Key::ArrowUp, Modifiers::NONE, false, false).unwrap(),
        b"\x1b[A"
    );
    assert_eq!(
        input::key_bytes(Key::ArrowUp, Modifiers::NONE, true, false).unwrap(),
        b"\x1bOA"
    );
    assert_eq!(
        input::key_bytes(
            Key::ArrowLeft,
            Modifiers {
                ctrl: true,
                ..Modifiers::NONE
            },
            false,
            false
        )
        .unwrap(),
        b"\x1b[1;5D"
    );
    assert_eq!(
        input::key_bytes(Key::Delete, Modifiers::NONE, false, false).unwrap(),
        b"\x1b[3~"
    );
    assert_eq!(
        input::key_bytes(Key::F5, Modifiers::NONE, false, false).unwrap(),
        b"\x1b[15~"
    );
    assert_eq!(
        input::key_bytes(Key::F1, Modifiers::NONE, false, false).unwrap(),
        b"\x1bOP"
    );
    assert_eq!(
        input::key_bytes(
            Key::Tab,
            Modifiers {
                shift: true,
                ..Modifiers::NONE
            },
            false,
            false
        )
        .unwrap(),
        b"\x1b[Z"
    );
    assert_eq!(
        input::key_bytes(
            Key::Backspace,
            Modifiers {
                ctrl: true,
                ..Modifiers::NONE
            },
            false,
            false
        )
        .unwrap(),
        vec![8]
    );
    assert_eq!(
        input::key_bytes(
            Key::Escape,
            Modifiers {
                alt: true,
                ..Modifiers::NONE
            },
            false,
            false
        )
        .unwrap(),
        vec![0x1b, 0x1b]
    );
    assert_eq!(
        input::key_bytes(
            Key::A,
            Modifiers {
                ctrl: true,
                ..Modifiers::NONE
            },
            false,
            true
        )
        .unwrap(),
        vec![1]
    );
    assert!(input::key_bytes(Key::A, Modifiers::NONE, false, false).is_none());
}

#[test]
fn composition_commit_is_sent_once_and_enter_is_not_duplicated() {
    let mut state = InputState::default();
    let preedit = vec![
        Event::Ime(ImeEvent::Preedit("vie".into())),
        key_event(Key::Enter, Modifiers::NONE, true),
    ];
    let output = state.capture(&preedit, Modifiers::NONE, false, false, 24);
    assert!(output.bytes.is_empty());
    assert!(state.composing);

    let commit = vec![
        Event::Ime(ImeEvent::Commit("việt".into())),
        Event::Text("việt".into()),
        key_event(Key::Enter, Modifiers::NONE, true),
    ];
    let output = state.capture(&commit, Modifiers::NONE, false, false, 24);
    assert_eq!(output.bytes, "việt".as_bytes());
    assert!(!state.composing);
}

#[test]
fn paste_preserves_unicode_and_sanitizes_newlines() {
    let mut state = InputState::default();
    let events = vec![Event::Paste("một\nhai\r\nba\t🙂\x1b".into())];
    let output = state.capture(&events, Modifiers::NONE, false, true, 24);
    assert_eq!(
        output.bytes,
        b"\x1b[200~m\xe1\xbb\x99t\rhai\rba\t\xf0\x9f\x99\x82\x1b[201~"
    );
}

#[test]
fn sticky_ctrl_and_history_shortcuts_are_encoded() {
    let mut state = InputState {
        ctrl: true,
        ..Default::default()
    };
    let output = state.capture(
        &[Event::Text("c".into())],
        Modifiers::NONE,
        false,
        false,
        24,
    );
    assert_eq!(output.bytes, vec![3]);

    let history = state.capture(
        &[key_event(
            Key::PageUp,
            Modifiers {
                shift: true,
                ..Modifiers::NONE
            },
            true,
        )],
        Modifiers::NONE,
        false,
        false,
        24,
    );
    assert_eq!(history.history, Some(HistoryMove::Relative(24)));
    assert!(history.bytes.is_empty());

    let copy = state.capture(
        &[Event::Copy],
        Modifiers {
            ctrl: true,
            shift: true,
            ..Modifiers::NONE
        },
        false,
        false,
        24,
    );
    assert!(copy.copy);
    assert!(copy.bytes.is_empty());
}

#[test]
fn draft_keeps_previous_text_when_composition_is_cancelled() {
    let mut draft = Draft::default();
    draft.text = "echo ok".into();
    let frame = draft.observe(&[]);
    assert!(!draft.finish_frame(&frame, true));
    let frame = draft.observe(&[Event::Ime(ImeEvent::Preedit("vi".into()))]);
    draft.text.push_str("vi");
    assert!(frame.block_enter);
    let frame = draft.observe(&[Event::Ime(ImeEvent::Disabled)]);
    assert!(draft.finish_frame(&frame, true));
    assert_eq!(draft.text, "echo ok");
    assert!(!draft.composing);
}

#[test]
fn terminal_processes_partial_utf8_and_emits_replies_and_resize() {
    let mut view = TerminalView::new(24, 80);
    let text = "Xin chào 🙂";
    let bytes = text.as_bytes();
    for byte in &bytes[..7] {
        view.process(&[*byte]);
    }
    assert_eq!(view.visible_text().trim(), "Xin ch");
    view.process(&bytes[7..]);
    assert!(view.visible_text().contains(text));
    view.process(b"\x1b[6n");

    let ctx = egui::Context::default();
    let mut actions = Vec::new();
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::pos2(0.0, 0.0),
            egui::vec2(900.0, 600.0),
        )),
        ..Default::default()
    };
    let _ = ctx.run(input, |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            actions = view.show(ui);
        });
    });
    assert!(actions.iter().any(
        |action| matches!(action, TerminalAction::Resize { rows, cols } if *rows > 1 && *cols > 1)
    ));
    assert!(actions.iter().any(
        |action| matches!(action, TerminalAction::Input(bytes) if bytes.starts_with(b"\x1b["))
    ));
}

#[test]
fn terminal_clamps_resize_and_keeps_scrollback_bounded() {
    let mut view = TerminalView::new(0, 0);
    assert_eq!(view.parser.screen().size().0.get(), 1);
    assert_eq!(view.parser.screen().size().1.get(), 1);
    for line in 0..(SCROLLBACK_LINES + 100) {
        view.process(format!("line {line}\r\n").as_bytes());
    }
    assert!(view.parser.screen().scrollback() == 0);
    view.process(b"\x1b[5n");
    let mut actions = Vec::new();
    view.flush_replies(&mut actions);
    assert_eq!(actions, vec![TerminalAction::Input(b"\x1b[0n".to_vec())]);
}
