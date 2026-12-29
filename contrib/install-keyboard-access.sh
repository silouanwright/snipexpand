#!/bin/sh
set -eu
PATH=/usr/sbin:/usr/bin:/sbin:/bin
export PATH

# Called with the bundled rules as literal arguments, without shell interpolation.
# /dev/uinput lives in its own rule file so upgrades from <= v0.5.0 stay idempotent
# without triggering cmp -s conflicts against an existing 71-snipexpand-keyboard.rules.
keyboard_rule=/etc/udev/rules.d/71-snipexpand-keyboard.rules
uinput_rule=/etc/udev/rules.d/71-snipexpand-uinput.rules

install_rule() {
    target="$1"
    content="$2"
    if [ -e "$target" ] || [ -L "$target" ]; then
        if ! printf '%s' "$content" | cmp -s - "$target"; then
            printf 'Refusing to overwrite a different existing rule: %s\n' "$target" >&2
            exit 1
        fi
    else
        printf '%s' "$content" | install -Dm644 /dev/stdin "$target"
    fi
}

install_rule "$keyboard_rule" "$1"
install_rule "$uinput_rule" "$2"
udevadm control --reload-rules
udevadm trigger --action=change --subsystem-match=input --property-match=ID_INPUT_KEYBOARD=1 --settle
udevadm trigger --action=change --subsystem-match=misc --sysname-match=uinput --settle
