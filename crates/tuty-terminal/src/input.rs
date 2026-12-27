//! Translate client input using the modes negotiated by the server's emulator.
use alacritty_terminal::term::TermMode;
use terminput::{
    Encoding, Event, KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
    ScrollDirection,
};
use tuty_protocol::{Input, Key, Size};

pub(super) fn encode(input: Input, mode: TermMode, size: &Size) -> Vec<u8> {
    match input {
        Input::Text(text) => text.into_bytes(),
        Input::RightClickPaste {
            column,
            row,
            alt,
            control,
            ..
        } if mode.intersects(TermMode::MOUSE_MODE) => {
            if column >= usize::from(size.columns) || row >= usize::from(size.rows) {
                return Vec::new();
            }
            let click = |release| {
                encode_mouse(
                    column as u16,
                    row as u16,
                    2,
                    release,
                    modifiers(false, alt, control),
                    mode,
                )
            };
            let mut bytes = click(false);
            bytes.extend(click(true));
            bytes
        }
        Input::Paste(text) | Input::RightClickPaste { text, .. } => {
            let text = text.replace('\x1b', "");
            if mode.contains(TermMode::BRACKETED_PASTE) {
                let capacity = text.len() + 12;
                encode_event(Event::Paste(text), vec![0; capacity])
            } else {
                text.replace("\r\n", "\r").replace('\n', "\r").into_bytes()
            }
        }
        Input::Focus(focused) if mode.contains(TermMode::FOCUS_IN_OUT) => {
            let event = if focused {
                Event::FocusGained
            } else {
                Event::FocusLost
            };
            encode_event(event, vec![0; 3])
        }
        Input::Focus(_) => Vec::new(),
        Input::Key(key) => encode_key(key, mode),
        Input::Mouse {
            column,
            row,
            button,
            release,
            shift,
            alt,
            control,
        } => {
            if column >= usize::from(size.columns) || row >= usize::from(size.rows) {
                return Vec::new();
            }
            encode_mouse(
                column as u16,
                row as u16,
                button,
                release,
                modifiers(shift, alt, control),
                mode,
            )
        }
    }
}

fn encode_event(event: Event, mut bytes: Vec<u8>) -> Vec<u8> {
    let len = event.encode(&mut bytes, Encoding::Xterm).unwrap_or(0);
    bytes.truncate(len);
    bytes
}

fn modifiers(shift: bool, alt: bool, control: bool) -> KeyModifiers {
    let mut modifiers = KeyModifiers::empty();
    modifiers.set(KeyModifiers::SHIFT, shift);
    modifiers.set(KeyModifiers::ALT, alt);
    modifiers.set(KeyModifiers::CTRL, control);
    modifiers
}

fn encode_key(key: Key, mode: TermMode) -> Vec<u8> {
    let modifiers = modifiers(key.shift, key.alt, key.control);
    let code = match key.name.as_str() {
        "up" => KeyCode::Up,
        "down" => KeyCode::Down,
        "left" => KeyCode::Left,
        "right" => KeyCode::Right,
        "home" => KeyCode::Home,
        "end" => KeyCode::End,
        "pageup" => KeyCode::PageUp,
        "pagedown" => KeyCode::PageDown,
        "insert" => KeyCode::Insert,
        "delete" => KeyCode::Delete,
        "enter" => KeyCode::Enter,
        "backspace" => KeyCode::Backspace,
        "tab" => KeyCode::Tab,
        "escape" => KeyCode::Esc,
        "space" => KeyCode::Char(' '),
        name => {
            if let Some(number) = name.strip_prefix('f').and_then(|n| n.parse::<u8>().ok())
                && (1..=12).contains(&number)
            {
                KeyCode::F(number)
            } else {
                let mut characters = name.chars();
                match (characters.next(), characters.next()) {
                    (Some(character), None) => KeyCode::Char(character),
                    _ => return Vec::new(),
                }
            }
        }
    };

    if code == KeyCode::Enter
        && modifiers == KeyModifiers::SHIFT
        && mode.contains(TermMode::DISAMBIGUATE_ESC_CODES)
    {
        return b"\x1b[13;2u".to_vec();
    }

    // Preserve ASCII control bytes and avoid terminput 0.5.16's lossy char-to-u8 conversion.
    if let KeyCode::Char(character) = code
        && key.control
    {
        let byte = match character.to_ascii_uppercase() {
            ' ' => 0,
            c @ '@'..='_' => c as u8 & 31,
            _ => return Vec::new(),
        };
        return if key.alt { vec![27, byte] } else { vec![byte] };
    }

    // In 0.5.16 modified single-digit tilde keys overwrite the final '~'.
    let single_digit_tilde = matches!(
        code,
        KeyCode::PageUp | KeyCode::PageDown | KeyCode::Insert | KeyCode::Delete
    );
    let encoded_modifiers = if single_digit_tilde {
        KeyModifiers::empty()
    } else {
        modifiers
    };
    let mut bytes = encode_event(
        Event::Key(KeyEvent::new(code).modifiers(encoded_modifiers)),
        vec![0; 32],
    );
    if single_digit_tilde && !modifiers.is_empty() && bytes.last() == Some(&b'~') {
        bytes.pop();
        bytes.extend([b';', b'1' + modifiers.bits(), b'~']);
    }
    if modifiers.is_empty()
        && mode.contains(TermMode::APP_CURSOR)
        && matches!(
            code,
            KeyCode::Up
                | KeyCode::Down
                | KeyCode::Left
                | KeyCode::Right
                | KeyCode::Home
                | KeyCode::End
        )
        && let [27, prefix @ b'[', _] = bytes.as_mut_slice()
    {
        *prefix = b'O';
    }
    if code == KeyCode::Enter && mode.contains(TermMode::LINE_FEED_NEW_LINE) {
        bytes.push(b'\n');
    }
    bytes
}

fn encode_mouse(
    column: u16,
    row: u16,
    button: u8,
    release: bool,
    modifiers: KeyModifiers,
    mode: TermMode,
) -> Vec<u8> {
    use MouseButton::{Left, Middle, Right};
    use MouseEventKind::{Down, Drag, Moved, Scroll, Up};
    if !mode.intersects(TermMode::MOUSE_MODE) {
        return Vec::new();
    }
    let kind = match (button, release) {
        (0, false) => Down(Left),
        (1, false) => Down(Middle),
        (2, false) => Down(Right),
        (0, true) => Up(Left),
        (1, true) => Up(Middle),
        (2, true) => Up(Right),
        (32, false) => Drag(Left),
        (33, false) => Drag(Middle),
        (34, false) => Drag(Right),
        (35, false) => Moved,
        (64, false) => Scroll(ScrollDirection::Up),
        (65, false) => Scroll(ScrollDirection::Down),
        (66, false) => Scroll(ScrollDirection::Left),
        (67, false) => Scroll(ScrollDirection::Right),
        _ => return Vec::new(),
    };
    if (matches!(kind, Drag(_)) && !mode.intersects(TermMode::MOUSE_DRAG | TermMode::MOUSE_MOTION))
        || (kind == Moved && !mode.contains(TermMode::MOUSE_MOTION))
    {
        return Vec::new();
    }
    if mode.contains(TermMode::SGR_MOUSE) {
        return encode_event(
            Event::Mouse(MouseEvent {
                kind,
                column,
                row,
                modifiers,
            }),
            vec![0; 32],
        );
    }

    let code = (if release { 3 } else { button }) + (modifiers.bits() << 2);
    let mut bytes = vec![27, b'[', b'M', 32 + code];
    if mode.contains(TermMode::UTF8_MOUSE) {
        for coordinate in [column, row] {
            // Terminal dimensions fit in the two-byte UTF-8 mouse coordinate range.
            let character = char::from_u32(u32::from(coordinate) + 33).unwrap_or(' ');
            bytes.extend_from_slice(character.encode_utf8(&mut [0; 4]).as_bytes());
        }
    } else if column < 223 && row < 223 {
        bytes.extend([33 + column as u8, 33 + row as u8]);
    } else {
        return Vec::new();
    }
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(name: &str, shift: bool, alt: bool, control: bool) -> Key {
        Key {
            name: name.into(),
            shift,
            alt,
            control,
        }
    }

    #[test]
    fn shift_enter_only_disambiguates_while_requested() {
        let mut term = crate::Terminal::new(Size::default());
        let enter = |shift| Input::Key(key("enter", shift, false, false));
        assert_eq!(term.input(enter(true)), b"\r");
        // Codex pushes flags 1, 2 and 4, then probes for protocol support.
        term.advance_in(b"\x1b[>", "/tmp".as_ref());
        assert!(term.advance_in(b"7u\x1b[?u", "/tmp".as_ref()).is_empty());
        assert_eq!(term.input(enter(true)), b"\x1b[13;2u");
        assert_eq!(term.input(enter(false)), b"\r");
        assert_eq!(
            term.input(Input::Key(key("c", false, false, true))),
            b"\x03"
        );
        term.advance(b"\x1b[>6u");
        assert_eq!(term.input(enter(true)), b"\r");
        term.advance(b"\x1b[<u");
        assert_eq!(term.input(enter(true)), b"\x1b[13;2u");
        term.advance(b"\x1b[<u");
        assert_eq!(term.input(enter(true)), b"\r");
    }

    #[test]
    fn keyboard_modes_follow_screen_switches_and_reset() {
        let mut term = crate::Terminal::new(Size::default());
        let enter = || Input::Key(key("enter", true, false, false));
        term.advance(b"\x1b[>1u\x1b[?1049h");
        assert_eq!(term.input(enter()), b"\r");
        term.advance(b"\x1b[>7u\x1b[=1;3u");
        assert_eq!(term.input(enter()), b"\r");
        term.advance(b"\x1b[=1;2u");
        assert_eq!(term.input(enter()), b"\x1b[13;2u");
        term.advance(b"\x1b[=2u");
        assert_eq!(term.input(enter()), b"\r");
        term.advance(b"\x1b[?1049l");
        assert_eq!(term.input(enter()), b"\x1b[13;2u");
        term.advance(b"\x1b[<65535u");
        assert_eq!(term.input(enter()), b"\r");
        term.advance(b"\x1b[>1u\x1bc");
        assert_eq!(term.input(enter()), b"\r");
    }

    #[test]
    fn modified_keys_and_control_bytes_remain_compatible() {
        let mode = TermMode::APP_CURSOR;
        assert_eq!(
            encode_key(key("up", true, false, false), mode),
            b"\x1b[1;2A"
        );
        assert_eq!(
            encode_key(key("delete", false, false, true), mode),
            b"\x1b[3;5~"
        );
        assert_eq!(
            encode_key(key("f5", false, true, false), mode),
            b"\x1b[15;3~"
        );
        assert_eq!(encode_key(key("c", false, false, true), mode), b"\x03");
        assert_eq!(encode_key(key("[", false, true, true), mode), b"\x1b\x1b");
    }

    #[test]
    fn mouse_obeys_tracking_and_coordinate_modes() {
        let click = TermMode::MOUSE_REPORT_CLICK;
        let none = KeyModifiers::empty();
        assert_eq!(encode_mouse(0, 0, 0, false, none, click), b"\x1b[M !!");
        assert!(encode_mouse(0, 0, 32, false, none, click).is_empty());
        assert_eq!(
            encode_mouse(
                3,
                5,
                0,
                true,
                KeyModifiers::CTRL,
                click | TermMode::SGR_MOUSE
            ),
            b"\x1b[<16;4;6m"
        );
        assert_eq!(
            encode_mouse(223, 0, 0, false, none, click | TermMode::UTF8_MOUSE),
            b"\x1b[M \xc4\x80!"
        );
    }

    #[test]
    fn right_click_checks_mouse_mode_at_encoding_time() {
        let input = || Input::RightClickPaste {
            text: "secret".into(),
            column: 1,
            row: 2,
            alt: false,
            control: false,
        };
        let size = Size::default();
        assert_eq!(encode(input(), TermMode::empty(), &size), b"secret");
        assert_eq!(
            encode(
                input(),
                TermMode::MOUSE_REPORT_CLICK | TermMode::SGR_MOUSE,
                &size
            ),
            b"\x1b[<2;2;3M\x1b[<2;2;3m"
        );
    }

    #[test]
    fn paste_and_focus_use_negotiated_modes() {
        let size = Size::default();
        let paste = || Input::Paste("a\r\nb\x1b[201~".into());
        assert_eq!(encode(paste(), TermMode::empty(), &size), b"a\rb[201~");
        assert_eq!(
            encode(paste(), TermMode::BRACKETED_PASTE, &size),
            b"\x1b[200~a\r\nb[201~\x1b[201~"
        );
        assert!(encode(Input::Focus(true), TermMode::empty(), &size).is_empty());
        assert_eq!(
            encode(Input::Focus(false), TermMode::FOCUS_IN_OUT, &size),
            b"\x1b[O"
        );
    }
}
