//! Translate GTK key events into the byte sequences a terminal expects.

use gtk4::gdk::{Key, ModifierType};

const ESC: u8 = 0x1b;

fn cursor_seq(final_byte: u8, app_cursor: bool) -> Vec<u8> {
    if app_cursor {
        vec![ESC, b'O', final_byte]
    } else {
        vec![ESC, b'[', final_byte]
    }
}

fn tilde(code: &str) -> Vec<u8> {
    format!("\x1b[{}~", code).into_bytes()
}

pub fn key_to_bytes(key: Key, mods: ModifierType, app_cursor: bool) -> Option<Vec<u8>> {
    let ctrl = mods.contains(ModifierType::CONTROL_MASK);
    let alt = mods.contains(ModifierType::ALT_MASK);

    // Special keys first.
    let special: Option<Vec<u8>> = if key == Key::Return || key == Key::KP_Enter {
        Some(vec![b'\r'])
    } else if key == Key::BackSpace {
        Some(vec![0x7f])
    } else if key == Key::Tab {
        Some(vec![b'\t'])
    } else if key == Key::ISO_Left_Tab {
        Some(b"\x1b[Z".to_vec())
    } else if key == Key::Escape {
        Some(vec![ESC])
    } else if key == Key::Up {
        Some(cursor_seq(b'A', app_cursor))
    } else if key == Key::Down {
        Some(cursor_seq(b'B', app_cursor))
    } else if key == Key::Right {
        Some(cursor_seq(b'C', app_cursor))
    } else if key == Key::Left {
        Some(cursor_seq(b'D', app_cursor))
    } else if key == Key::Home {
        Some(cursor_seq(b'H', app_cursor))
    } else if key == Key::End {
        Some(cursor_seq(b'F', app_cursor))
    } else if key == Key::Page_Up {
        Some(tilde("5"))
    } else if key == Key::Page_Down {
        Some(tilde("6"))
    } else if key == Key::Insert {
        Some(tilde("2"))
    } else if key == Key::Delete {
        Some(tilde("3"))
    } else if key == Key::F1 {
        Some(b"\x1bOP".to_vec())
    } else if key == Key::F2 {
        Some(b"\x1bOQ".to_vec())
    } else if key == Key::F3 {
        Some(b"\x1bOR".to_vec())
    } else if key == Key::F4 {
        Some(b"\x1bOS".to_vec())
    } else if key == Key::F5 {
        Some(tilde("15"))
    } else if key == Key::F6 {
        Some(tilde("17"))
    } else if key == Key::F7 {
        Some(tilde("18"))
    } else if key == Key::F8 {
        Some(tilde("19"))
    } else if key == Key::F9 {
        Some(tilde("20"))
    } else if key == Key::F10 {
        Some(tilde("21"))
    } else if key == Key::F11 {
        Some(tilde("23"))
    } else if key == Key::F12 {
        Some(tilde("24"))
    } else {
        None
    };
    if let Some(mut bytes) = special {
        if alt {
            let mut prefixed = vec![ESC];
            prefixed.append(&mut bytes);
            return Some(prefixed);
        }
        return Some(bytes);
    }

    let ch = key.to_unicode()?;
    let bytes: Vec<u8> = if ctrl {
        // Control characters for ASCII letters and a few symbols.
        let lower = ch.to_ascii_lowercase();
        if lower.is_ascii_alphabetic() {
            vec![(lower as u8) & 0x1f]
        } else {
            match ch {
                '@' | ' ' => vec![0x00],
                '[' => vec![0x1b],
                '\\' => vec![0x1c],
                ']' => vec![0x1d],
                '^' => vec![0x1e],
                '_' | '-' => vec![0x1f],
                '?' => vec![0x7f],
                _ => ch.to_string().into_bytes(),
            }
        }
    } else {
        let mut buf = [0u8; 4];
        ch.encode_utf8(&mut buf).as_bytes().to_vec()
    };

    if alt {
        let mut prefixed = vec![ESC];
        prefixed.extend_from_slice(&bytes);
        Some(prefixed)
    } else {
        Some(bytes)
    }
}
