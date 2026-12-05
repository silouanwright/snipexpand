//! Decodes physical key events through a live XKB state, the way a Wayland
//! client would: locked modifiers, level fallback, layout groups, keys the
//! layout remaps to editing actions, dead keys and Compose all follow the
//! keymap and the locale's compose table.
use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use xkbcommon::xkb;
use xkbcommon::xkb::compose;

/// What a key produces under the current keyboard state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decoded {
    Text(char),
    Backspace,
    Enter,
    Tab,
    /// Shift, Caps Lock, AltGr, group switches and other state-only keys,
    /// and dead keys or Compose keys that start or continue a sequence.
    Modifier,
    /// Anything else: function, navigation, media keys and unmapped codes.
    Other,
}

pub struct KeyDecoder {
    state: xkb::State,
    /// The keymap in libxkbcommon's canonical form, to recognise a resend.
    normalized: String,
    /// Devices holding each key down, so two keyboards sharing a key, or one
    /// unplugged with a key held, keep the state consistent.
    held: HashMap<u16, HashSet<PathBuf>>,
    /// Dead-key and Compose sequences in progress, as clients track them.
    compose: Option<compose::State>,
}

impl KeyDecoder {
    pub fn from_string(text: &str) -> Option<Self> {
        parse(text).map(Self::new)
    }

    /// Switch to a keymap the compositor sent later. Keys still held are
    /// pressed again in the new state; locks start cleared, as the compositor's
    /// own state does after a keymap change. Returns `false` for the same keymap.
    pub fn replace_keymap(&mut self, text: &str) -> bool {
        let Some(keymap) = parse(text) else {
            tracing::warn!("Ignoring a seat keymap that does not compile");
            return false;
        };
        let normalized = keymap.get_as_string(xkb::KEYMAP_FORMAT_TEXT_V1);
        if normalized == self.normalized {
            return false;
        }
        let mut state = xkb::State::new(&keymap);
        for code in self.held.keys() {
            state.update_key(keycode(*code), xkb::KeyDirection::Down);
        }
        self.state = state;
        self.normalized = normalized;
        if let Some(compose) = self.compose.as_mut() {
            compose.reset();
        }
        true
    }

    /// Combine dead keys and Compose sequences with this table.
    pub fn with_compose(mut self, table: &compose::Table) -> Self {
        self.compose = Some(compose::State::new(table, compose::STATE_NO_FLAGS));
        self
    }

    /// The compose table clients load for this session's locale.
    pub fn locale_compose_table() -> Option<compose::Table> {
        let locale = ["LC_ALL", "LC_CTYPE", "LANG"]
            .into_iter()
            .filter_map(std::env::var_os)
            .find(|value| !value.is_empty())
            .unwrap_or_else(|| OsString::from("C"));
        let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
        compose::Table::new_from_locale(&context, &locale, compose::COMPILE_NO_FLAGS).ok()
    }

    /// The system default keymap, for when the compositor sent none.
    pub fn system_default() -> Option<Self> {
        let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
        xkb::Keymap::new_from_names(&context, "", "", "", "", None, xkb::KEYMAP_COMPILE_NO_FLAGS)
            .map(Self::new)
    }

    pub fn new(keymap: xkb::Keymap) -> Self {
        let state = xkb::State::new(&keymap);
        let normalized = keymap.get_as_string(xkb::KEYMAP_FORMAT_TEXT_V1);
        Self {
            state,
            normalized,
            held: HashMap::new(),
            compose: None,
        }
    }

    /// Classify the key, then apply the event to the state. Press, repeat and
    /// release are all classified with the state from before the event.
    pub fn key(&mut self, device: &Path, code: u16, value: i32) -> Decoded {
        let mut decoded = self.classify(code);
        match value {
            1 => {
                decoded = self.compose(code, decoded);
                let holders = self.held.entry(code).or_default();
                let first = holders.is_empty();
                holders.insert(device.to_path_buf());
                if first {
                    self.state
                        .update_key(keycode(code), xkb::KeyDirection::Down);
                }
            }
            0 => self.release(device, code),
            _ => {}
        }
        decoded
    }

    /// Release every key the device still holds.
    pub fn disconnect(&mut self, device: &Path) {
        let codes: Vec<u16> = self
            .held
            .iter()
            .filter(|(_, holders)| holders.contains(device))
            .map(|(code, _)| *code)
            .collect();
        for code in codes {
            self.release(device, code);
        }
    }

    fn release(&mut self, device: &Path, code: u16) {
        let Some(holders) = self.held.get_mut(&code) else {
            return;
        };
        if !holders.remove(device) || !holders.is_empty() {
            return;
        }
        self.held.remove(&code);
        self.state.update_key(keycode(code), xkb::KeyDirection::Up);
    }

    /// Feed a press to the compose state. A key that starts or continues a
    /// sequence produces no text; the key that completes it produces the
    /// composed character; a key that cancels it is dropped, as clients do.
    fn compose(&mut self, code: u16, decoded: Decoded) -> Decoded {
        let Some(compose) = self.compose.as_mut() else {
            return decoded;
        };
        let sym = self.state.key_get_one_sym(keycode(code));
        if compose.feed(sym) == compose::FeedResult::Ignored {
            return decoded;
        }
        match compose.status() {
            compose::Status::Nothing => decoded,
            compose::Status::Composing => Decoded::Modifier,
            compose::Status::Composed => {
                let text = compose.utf8().unwrap_or_default();
                compose.reset();
                let mut chars = text.chars();
                match (chars.next(), chars.next()) {
                    (Some(ch), None) if !ch.is_control() => Decoded::Text(ch),
                    _ => Decoded::Other,
                }
            }
            compose::Status::Cancelled => {
                compose.reset();
                Decoded::Other
            }
        }
    }

    fn classify(&self, code: u16) -> Decoded {
        let key = keycode(code);
        let sym = self.state.key_get_one_sym(key);
        match sym {
            xkb::Keysym::BackSpace => return Decoded::Backspace,
            xkb::Keysym::Return | xkb::Keysym::KP_Enter => return Decoded::Enter,
            xkb::Keysym::Tab | xkb::Keysym::ISO_Left_Tab => return Decoded::Tab,
            _ if sym.is_modifier_key() => return Decoded::Modifier,
            _ => {}
        }
        match char::from_u32(self.state.key_get_utf32(key)) {
            Some(ch) if ch != '\0' && !ch.is_control() => Decoded::Text(ch),
            _ => Decoded::Other,
        }
    }
}

fn parse(text: &str) -> Option<xkb::Keymap> {
    let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
    xkb::Keymap::new_from_string(
        &context,
        text.trim_end_matches('\0').to_string(),
        xkb::KEYMAP_FORMAT_TEXT_V1,
        xkb::KEYMAP_COMPILE_NO_FLAGS,
    )
}

fn keycode(evdev_code: u16) -> xkb::Keycode {
    xkb::Keycode::new(u32::from(evdev_code) + 8)
}

#[cfg(test)]
mod tests {
    use super::*;

    const KBD: &str = "/dev/input/event1";

    fn decoder(layout: &str, variant: &str, options: &str) -> KeyDecoder {
        let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
        let keymap = xkb::Keymap::new_from_names(
            &context,
            "evdev",
            "pc105",
            layout,
            variant,
            (!options.is_empty()).then(|| options.to_string()),
            xkb::KEYMAP_COMPILE_NO_FLAGS,
        )
        .unwrap_or_else(|| panic!("xkeyboard-config lacks {layout}({variant})"));
        KeyDecoder::new(keymap)
    }

    fn tap(decoder: &mut KeyDecoder, code: u16) -> Decoded {
        let decoded = decoder.key(Path::new(KBD), code, 1);
        decoder.key(Path::new(KBD), code, 0);
        decoded
    }

    #[test]
    fn caps_lock_toggles_letter_case() {
        let mut decoder = decoder("us", "", "");
        assert_eq!(tap(&mut decoder, 58), Decoded::Modifier);
        assert_eq!(tap(&mut decoder, 45), Decoded::Text('X'));
        assert_eq!(tap(&mut decoder, 2), Decoded::Text('1'));
        tap(&mut decoder, 58);
        assert_eq!(tap(&mut decoder, 45), Decoded::Text('x'));
    }

    #[test]
    fn shift_space_falls_back_to_space() {
        let mut decoder = decoder("us", "", "");
        decoder.key(Path::new(KBD), 42, 1);
        assert_eq!(tap(&mut decoder, 57), Decoded::Text(' '));
    }

    #[test]
    fn caps_remapped_to_backspace_is_an_edit() {
        for (variant, options) in [("colemak", ""), ("", "caps:backspace")] {
            let mut decoder = decoder("us", variant, options);
            assert_eq!(
                tap(&mut decoder, 58),
                Decoded::Backspace,
                "{variant} {options}"
            );
        }
    }

    #[test]
    fn group_toggle_switches_to_the_second_layout() {
        let mut decoder = decoder("us,ru", "", "grp:alt_shift_toggle");
        assert_eq!(tap(&mut decoder, 39), Decoded::Text(';'));
        decoder.key(Path::new(KBD), 56, 1);
        assert_eq!(decoder.key(Path::new(KBD), 42, 1), Decoded::Modifier);
        decoder.key(Path::new(KBD), 42, 0);
        decoder.key(Path::new(KBD), 56, 0);
        assert_eq!(tap(&mut decoder, 39), Decoded::Text('ж'));
        assert_eq!(tap(&mut decoder, 44), Decoded::Text('я'));
    }

    #[test]
    fn shift_held_on_two_keyboards_needs_both_released() {
        let mut decoder = decoder("us", "", "");
        let (first, second) = (
            Path::new("/dev/input/event1"),
            Path::new("/dev/input/event2"),
        );
        decoder.key(first, 42, 1);
        decoder.key(second, 42, 1);
        decoder.key(first, 42, 0);
        assert_eq!(decoder.key(first, 45, 1), Decoded::Text('X'));
        decoder.key(first, 45, 0);
        decoder.disconnect(second);
        assert_eq!(decoder.key(first, 45, 1), Decoded::Text('x'));
    }

    fn text(layout: &str) -> String {
        decoder(layout, "", "").normalized
    }

    #[test]
    fn a_new_keymap_takes_effect_and_keeps_held_keys() {
        let mut decoder = decoder("us", "", "");
        assert_eq!(tap(&mut decoder, 44), Decoded::Text('z'));
        assert!(!decoder.replace_keymap(&text("us")));
        decoder.key(Path::new(KBD), 42, 1);
        assert!(decoder.replace_keymap(&text("de")));
        assert_eq!(tap(&mut decoder, 44), Decoded::Text('Y'));
        decoder.key(Path::new(KBD), 42, 0);
        assert_eq!(tap(&mut decoder, 40), Decoded::Text('ä'));
        assert!(!decoder.replace_keymap("not a keymap"));
        assert_eq!(tap(&mut decoder, 21), Decoded::Text('z'));
    }

    const COMPOSE: &str = "<dead_acute> <e> : \"é\" eacute\n\
                           <Multi_key> <apostrophe> <e> : \"é\" eacute\n";

    fn composing(layout: &str, variant: &str, options: &str) -> KeyDecoder {
        let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
        let table = compose::Table::new_from_buffer(
            &context,
            COMPOSE,
            "C",
            compose::FORMAT_TEXT_V1,
            compose::COMPILE_NO_FLAGS,
        )
        .unwrap();
        decoder(layout, variant, options).with_compose(&table)
    }

    #[test]
    fn dead_acute_composes_with_the_next_letter() {
        let mut decoder = composing("us", "intl", "");
        assert_eq!(tap(&mut decoder, 46), Decoded::Text('c'));
        assert_eq!(tap(&mut decoder, 40), Decoded::Modifier);
        assert_eq!(tap(&mut decoder, 18), Decoded::Text('é'));
        assert_eq!(tap(&mut decoder, 18), Decoded::Text('e'));
    }

    #[test]
    fn compose_key_sequence_produces_one_character() {
        let mut decoder = composing("us", "", "compose:ralt");
        assert_eq!(tap(&mut decoder, 100), Decoded::Modifier);
        assert_eq!(tap(&mut decoder, 40), Decoded::Modifier);
        decoder.key(Path::new(KBD), 42, 1);
        assert_eq!(
            tap(&mut decoder, 18),
            Decoded::Other,
            "Shift+E is not in the table"
        );
        decoder.key(Path::new(KBD), 42, 0);
        assert_eq!(tap(&mut decoder, 40), Decoded::Text('\''));
    }

    #[test]
    fn a_key_outside_the_sequence_cancels_it() {
        let mut decoder = composing("us", "intl", "");
        assert_eq!(tap(&mut decoder, 40), Decoded::Modifier);
        assert_eq!(tap(&mut decoder, 45), Decoded::Other);
        assert_eq!(tap(&mut decoder, 45), Decoded::Text('x'));
    }

    #[test]
    fn repeat_and_release_do_not_change_the_state() {
        let mut decoder = decoder("us", "", "");
        decoder.key(Path::new(KBD), 58, 2);
        decoder.key(Path::new(KBD), 58, 0);
        assert_eq!(tap(&mut decoder, 45), Decoded::Text('x'));
    }
}
