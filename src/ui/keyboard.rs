//! The kitty keyboard protocol, only where the terminal says it has it: with it cx sees
//! a bare Shift pressed and released, and the New card and a device's launch keys turn
//! to the resume look while it is held (Shift+letter resumes). Every other key reads as
//! it did before (`normalize`); the flags are popped whenever cx gives the terminal to
//! something else (an attach, a subprocess, exit, a panic's unwind) and pushed again
//! when it comes back (`runtime::Screen`).
use crossterm::event::{
    KeyCode, KeyEvent, KeyEventKind, KeyModifiers, KeyboardEnhancementFlags, ModifierKeyCode,
};

/// What cx asks for: every key as an escape code with press / repeat / release (a bare
/// Shift is a key then), and the shifted key's own character (`C`, not `c` + Shift, so
/// Shift+letter reads as the capital it always was).
pub(super) fn flags() -> KeyboardEnhancementFlags {
    KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES
        | KeyboardEnhancementFlags::REPORT_ALL_KEYS_AS_ESCAPE_CODES
        | KeyboardEnhancementFlags::REPORT_ALTERNATE_KEYS
        | KeyboardEnhancementFlags::REPORT_EVENT_TYPES
}

/// Whether to ask the terminal at all: `CX_KITTY_KEYBOARD=0` never does, and neither does
/// a dumb or Linux console (nothing there answers).
pub(super) fn wanted(env: &dyn Fn(&str) -> Option<String>) -> bool {
    if env("CX_KITTY_KEYBOARD").is_some_and(|v| v == "0" || v == "off") {
        return false;
    }
    !env("TERM").is_some_and(|t| t == "dumb" || t == "linux")
}

/// The terminal's keyboard state as cx set it: whether it has the protocol, and whether
/// cx's flags are on its stack now.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(super) struct Enhancement {
    pub supported: bool,
    pub pushed: bool,
}
impl Enhancement {
    /// Push cx's flags (once), where the terminal has the protocol.
    pub(super) fn push(&mut self, out: &mut impl std::io::Write) -> std::io::Result<()> {
        if self.supported && !self.pushed {
            crossterm::execute!(out, crossterm::event::PushKeyboardEnhancementFlags(flags()))?;
            self.pushed = true;
        }
        Ok(())
    }
    /// Pop them (when pushed): before anything else reads the terminal's keys. True when
    /// they were on the stack.
    pub(super) fn pop(&mut self, out: &mut impl std::io::Write) -> std::io::Result<bool> {
        if !self.pushed {
            return Ok(false);
        }
        self.pushed = false;
        crossterm::execute!(out, crossterm::event::PopKeyboardEnhancementFlags)?;
        Ok(true)
    }
}

/// Just after the pop, with cx's input thread parked: the keys the terminal encoded
/// before it took the pop (a release a moment after Enter, say) are read and dropped
/// here, so none reaches the attach that reads the terminal next as an escape code it
/// would print. One round trip: a query the terminal answers after the pop (crossterm
/// keeps the events read meanwhile, which are then drained).
pub(super) fn settle() {
    let _ = crossterm::terminal::supports_keyboard_enhancement();
    while crossterm::event::poll(std::time::Duration::ZERO).unwrap_or(false) {
        if crossterm::event::read().is_err() {
            break;
        }
    }
}

/// A bare Shift's press or repeat (true) or release (false). None: any other key.
pub(super) fn shift_change(key: &KeyEvent) -> Option<bool> {
    match key.code {
        KeyCode::Modifier(ModifierKeyCode::LeftShift | ModifierKeyCode::RightShift) => {
            Some(key.kind != KeyEventKind::Release)
        }
        _ => None,
    }
}

/// Keys only the protocol reports, which never meant anything to cx: a bare modifier
/// (Shift is read by `shift_change` first) and the lock keys.
pub(super) fn silent(key: &KeyEvent) -> bool {
    matches!(
        key.code,
        KeyCode::Modifier(_) | KeyCode::CapsLock | KeyCode::NumLock | KeyCode::ScrollLock
    )
}

/// A key as the legacy encoding gave it: a capital letter carries Shift (crossterm sets
/// it there), and a letter reported as itself plus Shift (a terminal without alternate
/// keys) is its capital.
pub(super) fn normalize(mut key: KeyEvent) -> KeyEvent {
    if let KeyCode::Char(c) = key.code {
        if key.modifiers.contains(KeyModifiers::SHIFT) && c.is_ascii_lowercase() {
            key.code = KeyCode::Char(c.to_ascii_uppercase());
        } else if c.is_uppercase() {
            key.modifiers |= KeyModifiers::SHIFT;
        }
    }
    key
}

/// Whether a key press shows Shift is no longer held (its release was lost: the window
/// lost focus, say): any press but a capital or a key with Shift.
pub(super) fn ends_shift(key: &KeyEvent) -> bool {
    key.kind == KeyEventKind::Press
        && !key.modifiers.contains(KeyModifiers::SHIFT)
        && !matches!(key.code, KeyCode::Char(c) if c.is_uppercase())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::KeyEventState;

    fn ev(code: KeyCode, modifiers: KeyModifiers, kind: KeyEventKind) -> KeyEvent {
        KeyEvent {
            code,
            modifiers,
            kind,
            state: KeyEventState::NONE,
        }
    }

    #[test]
    fn flags_are_pushed_once_and_popped_once_only_where_supported() {
        let mut out = Vec::new();
        let mut none = Enhancement::default();
        none.push(&mut out).unwrap();
        none.pop(&mut out).unwrap();
        assert!(
            out.is_empty(),
            "a terminal without the protocol is never told"
        );
        let mut k = Enhancement {
            supported: true,
            pushed: false,
        };
        k.push(&mut out).unwrap();
        k.push(&mut out).unwrap();
        let bits = flags().bits();
        assert_eq!(out, format!("\x1b[>{bits}u").into_bytes(), "pushed once");
        out.clear();
        assert!(k.pop(&mut out).unwrap());
        assert!(!k.pop(&mut out).unwrap());
        assert_eq!(out, b"\x1b[<1u", "popped once");
        assert!(!k.pushed);
    }

    #[test]
    fn bare_shift_is_tracked_and_other_keys_read_as_before() {
        let shift = KeyCode::Modifier(ModifierKeyCode::LeftShift);
        let held = ev(shift, KeyModifiers::SHIFT, KeyEventKind::Press);
        let repeat = ev(shift, KeyModifiers::SHIFT, KeyEventKind::Repeat);
        let up = ev(shift, KeyModifiers::NONE, KeyEventKind::Release);
        assert_eq!(shift_change(&held), Some(true));
        assert_eq!(shift_change(&repeat), Some(true));
        assert_eq!(shift_change(&up), Some(false));
        assert!(
            silent(&held)
                && silent(&ev(
                    KeyCode::CapsLock,
                    KeyModifiers::NONE,
                    KeyEventKind::Press
                ))
        );
        let c = ev(KeyCode::Char('c'), KeyModifiers::NONE, KeyEventKind::Press);
        assert_eq!(shift_change(&c), None);
        assert!(!silent(&c));
        // Shift+c: `C` with Shift, as the legacy encoding read it, whichever way it came.
        for k in [
            ev(KeyCode::Char('C'), KeyModifiers::NONE, KeyEventKind::Press),
            ev(KeyCode::Char('c'), KeyModifiers::SHIFT, KeyEventKind::Press),
        ] {
            let n = normalize(k);
            assert_eq!(
                (n.code, n.modifiers),
                (KeyCode::Char('C'), KeyModifiers::SHIFT)
            );
            assert!(!ends_shift(&n));
        }
        assert_eq!(normalize(c), c);
        assert!(
            ends_shift(&c),
            "a plain press ends a Shift whose release was lost"
        );
        let release = ev(
            KeyCode::Char('c'),
            KeyModifiers::NONE,
            KeyEventKind::Release,
        );
        assert!(!ends_shift(&release));
    }

    #[test]
    fn the_protocol_is_asked_for_unless_turned_off() {
        let env = |pairs: &'static [(&'static str, &'static str)]| {
            move |k: &str| {
                pairs
                    .iter()
                    .find(|(n, _)| *n == k)
                    .map(|(_, v)| v.to_string())
            }
        };
        assert!(wanted(&env(&[("TERM", "xterm-kitty")])));
        assert!(!wanted(&env(&[
            ("TERM", "xterm-kitty"),
            ("CX_KITTY_KEYBOARD", "0")
        ])));
        assert!(!wanted(&env(&[("TERM", "linux")])));
        assert!(!wanted(&env(&[("TERM", "dumb")])));
    }
}
