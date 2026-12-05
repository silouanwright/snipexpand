# Keyboard and input tests

SnipExpand reads raw evdev keys and decodes them through a live `xkb::State`
built from the keymap it gets from the Wayland seat (`src/decoder.rs`). These tests check that decoding against real layouts,
modifiers, and devices. Two layers cover it:

- **Unit tests** in `src/injector_layouts.rs` and `src/decoder.rs` compare the
  decoder with an `xkb::State` reference on 18 layouts. They run with `cargo test --locked`.
- **The VM input campaign** types raw keycodes into Firefox in the disposable
  Omarchy guest and compares the field text with the expected result.

## Running

```sh
SNIPEXPAND_VM_CAMPAIGN=input python3 tests/vm/run.py
```

The campaign is separate from the release gate and is not part of `full`. Its
result is in `input-result.json` in the run's artifact folder. It passes when
every case either passes or fails in the way its follow-up issue describes. A
known failure that starts passing fails the campaign, so the `known` marker gets
removed when the bug is fixed.

Run selected cases with a comma-separated list, for example the optional
suspend case:

```sh
SNIPEXPAND_VM_CAMPAIGN=input SNIPEXPAND_VM_INPUT_ONLY=suspend-resume python3 tests/vm/run.py
```

All typing goes through uinput devices inside the guest (`examples/e2e_type.rs
--keys`). Nothing touches the host desktop.

## Results (2026-11-13, desktop-20261023-v1 image)

| Area | Cases | Result |
| --- | --- | --- |
| Non-US layouts | `de` letters and AltGr `@`, `fr` accent, `ru`, `us(dvorak)` | Pass |
| Held modifiers | Shift held across a trigger, Ctrl shortcut cancels | Pass |
| Shift+Space and Caps Lock | Shift+Space ends a trigger, Caps Lock letters, Caps remapped to Backspace | Pass (fixed in SNIPEXPAND-39) |
| Second layout group | `us,ru` after a group switch | Pass (fixed in SNIPEXPAND-40) |
| Dead keys and Compose | `us(intl)` dead acute, Compose `' e` | Pass (fixed in SNIPEXPAND-41, 2026-12-05) |
| Key repeat | Held key before a trigger, held key inside or at the end of a trigger | Pass (fixed in SNIPEXPAND-42) |
| Layout change at runtime | `us` to `de` while the daemon runs, then two expansions | Pass (fixed in SNIPEXPAND-43) |
| Fast typing | Ten triggers at 5 ms per key | Pass (fixed in SNIPEXPAND-44, 2026-12-05) |
| Multiple keyboards and hotplug | Shift on a second keyboard; unplug with Shift held | Pass |
| Suspend and resume | `rtcwake -m freeze` | Not run: the guest never woke |

The decoder feeds every key press and release from all keyboards into one XKB
state, so Caps Lock, level fallback (Shift+Space), group switches, and keys a
layout remaps to BackSpace, Return or Tab behave as they do in a client. The
unit tests cover the same cases as the VM.

### Key repeat

Wayland clients repeat a held key themselves, using the compositor's
`repeat_info` delay and rate, so the kernel's repeat events do not say how many
characters reached the screen. When a text key is held past that delay, the
daemon restarts its buffer from one copy of the held character and drops a
pending expansion. A trigger therefore cannot fire on text that repeat has
changed, and the next word still starts after a non-boundary character.

### Dead keys and Compose

Key presses also go through an `xkb::compose` state built from the compose
table for the daemon's locale (`LC_ALL`, `LC_CTYPE`, then `LANG`), as clients
do. A dead key or Compose key adds nothing to the buffer, the key that
completes a sequence adds the composed character, and a key that cancels a
sequence clears the buffer. A locale without a compose table logs a warning
and leaves dead keys uncomposed. Sequences that compose to more than one
character are not matched.

### Keys typed during an expansion

From the moment a trigger matches until its expansion (or an undo) is typed,
the daemon grabs the physical keyboards (`EVIOCGRAB`), so new keys reach only
the daemon. It decodes them as usual and replays them in order through the
virtual keyboard, then releases the grab. A keyboard is grabbed only when the
compositor has none of its keys down, and released only when none of the keys
pressed during the grab are still down, nothing is left unread, and every
held-back key has been replayed. Otherwise libinput would treat a key as stuck,
or a later key could overtake a held-back one.

While keys are held back, the daemon waits at least 2 ms after each key it
types or replays, and pauses once (`injection_settle_ms`) before replaying the
first key after an expansion. Without that pacing, Firefox dropped keys in the
`fast-typing-5ms` case when the fixture's `wayland_injection_delay_ms: 0` was
used: 0 of 3 runs passed, against 6 of 6 with it.

### Keymap changes and the startup keymap

Hyprland sends a seat's keymap from the last keyboard that was used, which can
be a removed device or our own virtual keyboard. The daemon keeps its
`wl_keyboard` open and switches to every new keymap the compositor sends.
Before decoding a press from another keyboard, it asks the compositor for a
sync (at most 20 ms), so the keymap sent for that key arrives first. The
daemon's own virtual keyboards upload keymaps named `snipexpand…`; those are
ignored when the compositor sends them back. The campaign no longer taps Shift before
starting the daemon.

### Suspend

On the desktop-20261023-v1 image, `rtcwake -m freeze` never woke the guest and
SSH stopped responding. The `suspend-resume` case is therefore optional and runs
only when named. It needs an image with working s2idle or S3 wakeup.

## IME and Fcitx5

The guest runs Fcitx5 5.1.23 with `QT_IM_MODULE=fcitx` and
`XMODIFIERS=@im=fcitx`, and no active input method (keyboard mode). In that
mode Fcitx5 passes keys through, and every layout result above matched plain
XKB.

SnipExpand decodes physical keys, not the text an input method commits. With an
active composing input method (Pinyin, Anthy, Hangul), a trigger matches the
keys that were pressed, not the committed text. A trigger written in CJK text
cannot match, and an ASCII trigger can expand while the IME is still composing.
This follows from the design and was not run: it needs a guest image with
those input methods installed.
