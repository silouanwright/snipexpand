//! Physical-key decoding checked against libxkbcommon for real XKB layouts.
use super::*;

const SHIFT: u32 = 42;
const ALTGR: u32 = 100;
const CAPS: u32 = 58;
const SPACE: u32 = 57;

/// Printable main-block keys: digits, letters, punctuation, and the ISO 102nd key.
fn printable_codes() -> impl Iterator<Item = u32> {
    (2..=13)
        .chain(16..=27)
        .chain(30..=41)
        .chain(43..=53)
        .chain([86])
}

const LAYOUTS: &[(&str, &str)] = &[
    ("us", ""),
    ("us", "intl"),
    ("us", "dvorak"),
    ("us", "colemak"),
    ("gb", ""),
    ("de", ""),
    ("fr", ""),
    ("es", ""),
    ("it", ""),
    ("ch", ""),
    ("se", ""),
    ("pl", ""),
    ("cz", ""),
    ("br", ""),
    ("ru", ""),
    ("gr", ""),
    ("il", ""),
    ("jp", ""),
];

/// Layouts whose right Alt is ISO_Level3_Shift (AltGr) rather than plain Alt.
const ALTGR_LAYOUTS: &[(&str, &str)] = &[
    ("us", "intl"),
    ("gb", ""),
    ("de", ""),
    ("fr", ""),
    ("es", ""),
    ("it", ""),
    ("ch", ""),
    ("se", ""),
    ("pl", ""),
    ("cz", ""),
    ("br", ""),
];

fn keymap(layout: &str, variant: &str, options: &str) -> xkb::Keymap {
    let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
    xkb::Keymap::new_from_names(
        &context,
        "evdev",
        "pc105",
        layout,
        variant,
        (!options.is_empty()).then(|| options.to_string()),
        xkb::KEYMAP_COMPILE_NO_FLAGS,
    )
    .unwrap_or_else(|| panic!("xkeyboard-config lacks {layout}({variant})"))
}

/// The character a client receives for `code` with the given keys held down.
fn reference(keymap: &xkb::Keymap, held: &[u32], code: u32) -> Option<char> {
    let mut state = xkb::State::new(keymap);
    for key in held {
        state.update_key(xkb::Keycode::new(key + 8), xkb::KeyDirection::Down);
    }
    let ch = char::from_u32(state.key_get_utf32(xkb::Keycode::new(code + 8)))?;
    (ch != '\0' && !ch.is_control()).then_some(ch)
}

fn mismatches(
    layout: &str,
    variant: &str,
    codes: impl Iterator<Item = u32>,
    levels: &[(bool, bool)],
) -> Vec<String> {
    let map = keymap(layout, variant, "");
    let decoded = KeymapLookup::build_from_xkb(&map);
    let mut found = Vec::new();
    for code in codes {
        for &(shift, altgr) in levels {
            let held: Vec<u32> = [(shift, SHIFT), (altgr, ALTGR)]
                .into_iter()
                .filter_map(|(on, key)| on.then_some(key))
                .collect();
            let want = reference(&map, &held, code);
            let got = decoded.decode(code, shift, altgr);
            if want != got {
                found.push(format!(
                    "{layout}({variant}) key {code} shift={shift} altgr={altgr}: xkb {want:?}, decoded {got:?}"
                ));
            }
        }
    }
    found
}

#[test]
fn base_and_shift_levels_match_xkb_on_common_layouts() {
    let found: Vec<String> = LAYOUTS
        .iter()
        .flat_map(|(layout, variant)| {
            mismatches(
                layout,
                variant,
                printable_codes(),
                &[(false, false), (true, false)],
            )
        })
        .collect();
    assert!(found.is_empty(), "{}", found.join("\n"));
}

#[test]
fn altgr_levels_match_xkb_on_level3_layouts() {
    let found: Vec<String> = ALTGR_LAYOUTS
        .iter()
        .flat_map(|(layout, variant)| {
            mismatches(
                layout,
                variant,
                printable_codes(),
                &[(false, true), (true, true)],
            )
        })
        .collect();
    assert!(found.is_empty(), "{}", found.join("\n"));
}

#[test]
fn non_us_layouts_decode_their_own_letters() {
    let cases = [
        ("de", 21, false, false, 'z'),
        ("de", 44, false, false, 'y'),
        ("de", 40, false, false, 'ä'),
        ("de", 16, false, true, '@'),
        ("fr", 16, false, false, 'a'),
        ("fr", 3, false, false, 'é'),
        ("fr", 2, true, false, '1'),
        ("ru", 39, false, false, 'ж'),
        ("ru", 18, true, false, 'У'),
        ("gr", 30, false, false, 'α'),
        ("il", 30, false, false, 'ש'),
    ];
    for (layout, code, shift, altgr, expected) in cases {
        let lookup = KeymapLookup::build_from_xkb(&keymap(layout, "", ""));
        assert_eq!(
            lookup.decode(code, shift, altgr),
            Some(expected),
            "{layout} key {code}"
        );
    }
}

#[test]
fn injection_table_round_trips_through_decode() {
    for (layout, variant) in LAYOUTS {
        let lookup = KeymapLookup::build_from_xkb(&keymap(layout, variant, ""));
        for (ch, info) in &lookup.table {
            if info.level > 3 || ch.is_control() {
                continue;
            }
            let decoded = lookup.decode(info.evdev_code, info.level & 1 == 1, info.level >= 2);
            assert_eq!(
                decoded,
                Some(*ch),
                "{layout}({variant}) {ch:?} via {}",
                info.evdev_code
            );
        }
    }
}

#[test]
fn only_the_first_layout_group_is_decoded() {
    // Documents current behavior: with "us,ru" the second group is never consulted.
    let lookup = KeymapLookup::build_from_xkb(&keymap("us,ru", "", "grp:alt_shift_toggle"));
    assert_eq!(lookup.decode(39, false, false), Some(';'));
    assert!(lookup.lookup('ж').is_none());
}

#[test]
#[ignore = "SNIPEXPAND-39: Shift or AltGr on keys without that level falls back in XKB but cancels input here"]
fn modifiers_on_keys_without_that_level_fall_back_like_xkb() {
    let found: Vec<String> = LAYOUTS
        .iter()
        .flat_map(|(layout, variant)| {
            mismatches(
                layout,
                variant,
                [SPACE].into_iter(),
                &[(true, false), (false, true)],
            )
        })
        .chain(mismatches("gr", "", printable_codes(), &[(false, true)]))
        .collect();
    assert!(found.is_empty(), "{}", found.join("\n"));
}

#[test]
#[ignore = "SNIPEXPAND-39: keys remapped to editing keysyms are decoded as control characters"]
fn remapped_editing_keys_are_never_decoded_as_text() {
    for (layout, variant, options) in [("us", "colemak", ""), ("us", "", "caps:backspace")] {
        let lookup = KeymapLookup::build_from_xkb(&keymap(layout, variant, options));
        let decoded = lookup.decode(CAPS, false, false);
        assert!(
            decoded.is_none_or(|ch| !ch.is_control()),
            "{layout}({variant}) {options}: Caps Lock decodes as {decoded:?}"
        );
    }
}
