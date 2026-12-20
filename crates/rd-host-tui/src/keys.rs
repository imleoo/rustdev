//! 把 crossterm 的按键翻译成终端字节。

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

/// 前缀键：Ctrl-]（与 `rd-host attach` 的分离键一致）。终端有焦点时所有按键都交给程序，只有它例外。
///
/// 普通终端发的是字节 `0x1d`，crossterm 0.29 在没有增强键盘协议时把 `0x1c..=0x1f` 解码成
/// `Ctrl-4 / Ctrl-5 / Ctrl-6 / Ctrl-7`（见它的 `parse.rs`），不是 `Ctrl-\ / Ctrl-] / Ctrl-^ / Ctrl-_`；
/// 开了增强协议的终端才会给出 `Ctrl-]`。两种都要认，否则前缀在大多数终端里根本不工作。
pub fn is_prefix(k: &KeyEvent) -> bool {
    k.modifiers.contains(KeyModifiers::CONTROL) && matches!(k.code, KeyCode::Char(']' | '5'))
}

pub fn key_bytes(k: &KeyEvent, app_cursor: bool) -> Option<Vec<u8>> {
    let (ctrl, alt, shift) = (
        k.modifiers.contains(KeyModifiers::CONTROL),
        k.modifiers.contains(KeyModifiers::ALT),
        k.modifiers.contains(KeyModifiers::SHIFT),
    );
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
            // 0x1c..=0x1f：增强协议下是 Ctrl-\ Ctrl-] Ctrl-^ Ctrl-_，普通终端下 crossterm 解成 Ctrl-4..7，两种都转回原字节
            '\\' | '4' => vec![0x1c],
            ']' | '5' => vec![0x1d],
            '^' | '6' => vec![0x1e],
            '_' | '7' => vec![0x1f],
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
        assert_eq!(
            key_bytes(&k(KeyCode::Char('a'), n), false),
            Some(b"a".to_vec())
        );
        assert_eq!(
            key_bytes(&k(KeyCode::Char('中'), n), false),
            Some("中".as_bytes().to_vec())
        );
        assert_eq!(
            key_bytes(&k(KeyCode::Char('c'), KeyModifiers::CONTROL), false),
            Some(vec![3])
        );
        assert_eq!(
            key_bytes(&k(KeyCode::Char('x'), KeyModifiers::ALT), false),
            Some(b"\x1bx".to_vec())
        );
        assert_eq!(
            key_bytes(&k(KeyCode::Enter, n), false),
            Some(b"\r".to_vec())
        );
        assert_eq!(
            key_bytes(&k(KeyCode::Backspace, n), false),
            Some(vec![0x7f])
        );
        assert_eq!(
            key_bytes(&k(KeyCode::BackTab, KeyModifiers::SHIFT), false),
            Some(b"\x1b[Z".to_vec())
        );
    }

    #[test]
    fn arrows_follow_the_application_cursor_mode() {
        let n = KeyModifiers::NONE;
        assert_eq!(
            key_bytes(&k(KeyCode::Up, n), false),
            Some(b"\x1b[A".to_vec())
        );
        assert_eq!(
            key_bytes(&k(KeyCode::Up, n), true),
            Some(b"\x1bOA".to_vec())
        );
        assert_eq!(
            key_bytes(&k(KeyCode::Left, KeyModifiers::CONTROL), false),
            Some(b"\x1b[1;5D".to_vec())
        );
    }

    #[test]
    fn function_keys() {
        let n = KeyModifiers::NONE;
        assert_eq!(
            key_bytes(&k(KeyCode::F(1), n), false),
            Some(b"\x1bOP".to_vec())
        );
        assert_eq!(
            key_bytes(&k(KeyCode::F(5), n), false),
            Some(b"\x1b[15~".to_vec())
        );
        assert_eq!(
            key_bytes(&k(KeyCode::F(12), n), false),
            Some(b"\x1b[24~".to_vec())
        );
    }

    /// 普通终端发的原始字节 0x1d，crossterm 0.29 解成 `Ctrl-5`（`parse.rs`：`0x1c..=0x1f` → `'4'..='7'`），不是 `Ctrl-]`。
    /// 以前只认 `Ctrl-]`：前缀在没有增强键盘协议的终端里根本不工作，后面的 `p` `q` `x` 进了正在运行的程序。
    #[test]
    fn the_prefix_works_as_decoded_from_the_raw_byte_and_control_bytes_round_trip() {
        let c = KeyModifiers::CONTROL;
        assert!(is_prefix(&k(KeyCode::Char('5'), c)), "0x1d 被解成 Ctrl-5");
        assert!(
            !is_prefix(&k(KeyCode::Char('5'), KeyModifiers::NONE)),
            "普通的 5 不是前缀"
        );
        assert!(!is_prefix(&k(KeyCode::Char('4'), c)) && !is_prefix(&k(KeyCode::Char('6'), c)));
        // 这几个原始字节解出来的键，转回终端时必须还是原来的字节（以前 Ctrl-4/6/7 直接被吞掉）
        for (raw, decoded) in [(0x1c, '4'), (0x1d, '5'), (0x1e, '6'), (0x1f, '7')] {
            assert_eq!(
                key_bytes(&k(KeyCode::Char(decoded), c), false),
                Some(vec![raw]),
                "0x{raw:02x}"
            );
        }
        // 开了增强协议的终端给出的是原来的符号，同样要对
        for (raw, sym) in [(0x1c, '\\'), (0x1d, ']'), (0x1e, '^'), (0x1f, '_')] {
            assert_eq!(key_bytes(&k(KeyCode::Char(sym), c), false), Some(vec![raw]));
        }
    }

    #[test]
    fn only_ctrl_right_bracket_is_the_prefix() {
        assert!(is_prefix(&k(KeyCode::Char(']'), KeyModifiers::CONTROL)));
        assert!(!is_prefix(&k(KeyCode::Char(']'), KeyModifiers::NONE)));
        assert!(!is_prefix(&k(KeyCode::Char('a'), KeyModifiers::CONTROL)));
    }
}
