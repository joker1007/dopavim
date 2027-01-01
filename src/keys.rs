//! winit key events → nvim's `<C-x>` notation.
use winit::keyboard::{Key, ModifiersState, NamedKey};

fn name(k: NamedKey) -> Option<&'static str> {
    use NamedKey::*;
    Some(match k {
        Enter => "CR",
        Escape => "Esc",
        Backspace => "BS",
        Tab => "Tab",
        Space => "Space",
        Delete => "Del",
        Insert => "Insert",
        Home => "Home",
        End => "End",
        PageUp => "PageUp",
        PageDown => "PageDown",
        ArrowUp => "Up",
        ArrowDown => "Down",
        ArrowLeft => "Left",
        ArrowRight => "Right",
        F1 => "F1",
        F2 => "F2",
        F3 => "F3",
        F4 => "F4",
        F5 => "F5",
        F6 => "F6",
        F7 => "F7",
        F8 => "F8",
        F9 => "F9",
        F10 => "F10",
        F11 => "F11",
        F12 => "F12",
        _ => return None,
    })
}

pub fn modifiers(m: ModifiersState) -> String {
    [
        (m.control_key(), "C-"),
        (m.alt_key(), "M-"),
        (m.super_key(), "D-"),
        (m.shift_key(), "S-"),
    ]
    .iter()
    .filter_map(|(on, s)| on.then_some(*s))
    .collect()
}

pub fn escape(s: &str) -> String {
    s.replace('<', "<lt>")
}

pub fn to_nvim(key: &Key, m: ModifiersState) -> Option<String> {
    match key {
        Key::Named(NamedKey::Space) if m.is_empty() => Some(" ".into()),
        Key::Named(k) => Some(format!("<{}{}>", modifiers(m), name(*k)?)),
        Key::Character(s) => {
            // Shift is already part of the character, except in chords like <C-S-a>.
            let letter = s.chars().all(char::is_alphabetic);
            let shift =
                m.shift_key() && letter && (m - ModifiersState::SHIFT) != ModifiersState::empty();
            let m = if shift { m } else { m - ModifiersState::SHIFT };
            if m.is_empty() {
                return Some(escape(s));
            }
            let s = if letter {
                s.to_lowercase()
            } else {
                s.to_string()
            };
            Some(format!(
                "<{}{}>",
                modifiers(m),
                if s == "<" { "lt" } else { &s }
            ))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notation() {
        let (c, s, a) = (
            ModifiersState::CONTROL,
            ModifiersState::SHIFT,
            ModifiersState::ALT,
        );
        let none = ModifiersState::empty();
        let ch = |x: &str| Key::Character(x.into());
        for (key, m, want) in [
            (ch("a"), none, "a"),
            (ch("A"), s, "A"),
            (ch("<"), s, "<lt>"),
            (ch("<"), c | s, "<C-lt>"),
            (ch("w"), c, "<C-w>"),
            (ch("P"), c | s, "<C-S-p>"),
            (ch("x"), a, "<M-x>"),
            (ch("あ"), none, "あ"),
            (Key::Named(NamedKey::Space), none, " "),
            (Key::Named(NamedKey::Space), c, "<C-Space>"),
            (Key::Named(NamedKey::Tab), s, "<S-Tab>"),
            (Key::Named(NamedKey::Enter), none, "<CR>"),
        ] {
            assert_eq!(to_nvim(&key, m).as_deref(), Some(want));
        }
        assert_eq!(to_nvim(&Key::Named(NamedKey::Shift), s), None);
    }
}
