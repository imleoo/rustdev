//! 把 crossterm 的按键翻译成终端字节。

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

/// 前缀键：Ctrl-]（与 `rd-host attach` 的分离键一致）。终端有焦点时所有按键都交给程序，只有它例外。
pub fn is_prefix(k: &KeyEvent) -> bool {
    k.code == KeyCode::Char(']') && k.modifiers.contains(KeyModifiers::CONTROL)
}

pub fn key_bytes(k: &KeyEvent, app_cursor: bool) -> Option<Vec<u8>> {
    let (ctrl, alt, shift) = (k.modifiers.contains(KeyModifiers::CONTROL), k.modifiers.contains(KeyModifiers::ALT), k.modifiers.contains(KeyModifiers::SHIFT));
    let arrow = |c: char| -> Vec<u8> {
        if alt {
            format!("\x1b\x1b[{c}").into_bytes()
        } else if ctrl {
            format!("\x1b[1;5{c}").into_bytes()
        } else if shift {
            format!("\x1b[1;2{c}").into_bytes()
        } else if app_cursor {
            format!("\x1bO{c}").into_bytes()
        } else {
            format!("\x1b[{c}").into_bytes()
        }
    };
    let mut out = match k.code {
        KeyCode::Char(c) if ctrl => match c.to_ascii_lowercase() {
            'a'..='z' => vec![c.to_ascii_lowercase() as u8 - b'a' + 1],
            '@' | ' ' => vec![0],
            '[' => vec![0x1b],
            '\\' => vec![0x1c],
            ']' => vec![0x1d],
            _ => return None,
        },
        KeyCode::Char(c) => c.to_string().into_bytes(),
        KeyCode::Enter if alt => b"\x1b\r".to_vec(),
        KeyCode::Enter => b"\r".to_vec(),
        KeyCode::Backspace => vec![0x7f],
        KeyCode::Tab => b"\t".to_vec(),
        KeyCode::BackTab => b"\x1b[Z".to_vec(),
        KeyCode::Esc => vec![0x1b],
        KeyCode::Up => arrow('A'),
        KeyCode::Down => arrow('B'),
        KeyCode::Right => arrow('C'),
        KeyCode::Left => arrow('D'),
        KeyCode::Home => b"\x1b[H".to_vec(),
        KeyCode::End => b"\x1b[F".to_vec(),
        KeyCode::PageUp => b"\x1b[5~".to_vec(),
        KeyCode::PageDown => b"\x1b[6~".to_vec(),
        KeyCode::Delete => b"\x1b[3~".to_vec(),
        KeyCode::Insert => b"\x1b[2~".to_vec(),
        KeyCode::F(n) => match n {
            1..=4 => format!("\x1bO{}", (b'P' + n - 1) as char).into_bytes(),
            5 => b"\x1b[15~".to_vec(),
            6..=8 => format!("\x1b[{}~", 17 + n - 6).into_bytes(),
            9 | 10 => format!("\x1b[{}~", 20 + n - 9).into_bytes(),
            11 | 12 => format!("\x1b[{}~", 23 + n - 11).into_bytes(),
            _ => return None,
        },
        _ => return None,
    };
    // Alt+字符：前面加 ESC（大多数终端程序的约定）
    if alt && matches!(k.code, KeyCode::Char(_) | KeyCode::Backspace) && !ctrl {
        out.insert(0, 0x1b);
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn k(code: KeyCode, m: KeyModifiers) -> KeyEvent {
        KeyEvent::new(code, m)
    }

    #[test]
    fn printable_and_control_keys() {
        let n = KeyModifiers::NONE;
        assert_eq!(key_bytes(&k(KeyCode::Char('a'), n), false), Some(b"a".to_vec()));
        assert_eq!(key_bytes(&k(KeyCode::Char('中'), n), false), Some("中".as_bytes().to_vec()));
        assert_eq!(key_bytes(&k(KeyCode::Char('c'), KeyModifiers::CONTROL), false), Some(vec![3]));
        assert_eq!(key_bytes(&k(KeyCode::Char('x'), KeyModifiers::ALT), false), Some(b"\x1bx".to_vec()));
        assert_eq!(key_bytes(&k(KeyCode::Enter, n), false), Some(b"\r".to_vec()));
        assert_eq!(key_bytes(&k(KeyCode::Backspace, n), false), Some(vec![0x7f]));
        assert_eq!(key_bytes(&k(KeyCode::BackTab, KeyModifiers::SHIFT), false), Some(b"\x1b[Z".to_vec()));
    }

    #[test]
    fn arrows_follow_the_application_cursor_mode() {
        let n = KeyModifiers::NONE;
        assert_eq!(key_bytes(&k(KeyCode::Up, n), false), Some(b"\x1b[A".to_vec()));
        assert_eq!(key_bytes(&k(KeyCode::Up, n), true), Some(b"\x1bOA".to_vec()));
        assert_eq!(key_bytes(&k(KeyCode::Left, KeyModifiers::CONTROL), false), Some(b"\x1b[1;5D".to_vec()));
    }

    #[test]
    fn function_keys() {
        let n = KeyModifiers::NONE;
        assert_eq!(key_bytes(&k(KeyCode::F(1), n), false), Some(b"\x1bOP".to_vec()));
        assert_eq!(key_bytes(&k(KeyCode::F(5), n), false), Some(b"\x1b[15~".to_vec()));
        assert_eq!(key_bytes(&k(KeyCode::F(12), n), false), Some(b"\x1b[24~".to_vec()));
    }

    #[test]
    fn only_ctrl_right_bracket_is_the_prefix() {
        assert!(is_prefix(&k(KeyCode::Char(']'), KeyModifiers::CONTROL)));
        assert!(!is_prefix(&k(KeyCode::Char(']'), KeyModifiers::NONE)));
        assert!(!is_prefix(&k(KeyCode::Char('a'), KeyModifiers::CONTROL)));
    }
}
