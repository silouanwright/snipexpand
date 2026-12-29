use std::io::IsTerminal;
use std::process::Command;

use anyhow::Context;

// Kept separate from KEYBOARD_RULE so upgrades from <= v0.5.0 remain idempotent
// under the installer's refuse-to-overwrite cmp -s check.
const KEYBOARD_RULE: &str = include_str!("../contrib/71-snipexpand-keyboard.rules");
const UINPUT_RULE: &str = include_str!("../contrib/71-snipexpand-uinput.rules");
const INSTALL_SCRIPT: &str = include_str!("../contrib/install-keyboard-access.sh");

pub fn install_keyboard_access() -> anyhow::Result<()> {
    let authorization = if std::io::stdin().is_terminal() {
        "sudo"
    } else {
        "pkexec"
    };
    println!(
        "Installing keyboard and fallback /dev/uinput udev rules for the active local desktop session."
    );
    println!("Administrator authentication is required; input-group membership is unchanged.");
    let status = Command::new(authorization)
        .args([
            "/bin/sh",
            "-c",
            INSTALL_SCRIPT,
            "snipexpand-keyboard-access",
            KEYBOARD_RULE,
            UINPUT_RULE,
        ])
        .status()
        .with_context(|| {
            format!(
                "Could not run {authorization}; see the manual keyboard-access setup in the README"
            )
        })?;
    if !status.success() {
        anyhow::bail!("Keyboard permission setup failed ({status}). Check the authentication or udev error above and retry.");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn rule_install_is_idempotent_and_preserves_existing_custom_rules() {
        let dir = tempfile::tempdir().unwrap();
        let keyboard_rule = dir.path().join("keyboard.rules");
        let uinput_rule = dir.path().join("uinput.rules");
        let log = dir.path().join("udev-calls");
        let udev = dir.path().join("udevadm");
        std::fs::write(
            &udev,
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> \"$SNIPEXPAND_TEST_LOG\"\n",
        )
        .unwrap();
        std::fs::set_permissions(&udev, std::fs::Permissions::from_mode(0o755)).unwrap();
        // Exercise the bundled script with only its system destinations and
        // udev executable redirected into an unprivileged test directory.
        let script = INSTALL_SCRIPT
            .replace(
                "keyboard_rule=/etc/udev/rules.d/71-snipexpand-keyboard.rules",
                "keyboard_rule=\"$3\"",
            )
            .replace(
                "uinput_rule=/etc/udev/rules.d/71-snipexpand-uinput.rules",
                "uinput_rule=\"$4\"",
            )
            .replace("\nudevadm ", "\n\"$5\" ");
        let run = || {
            Command::new("/bin/sh")
                .args([
                    "-c",
                    &script,
                    "test-keyboard-access",
                    KEYBOARD_RULE,
                    UINPUT_RULE,
                ])
                .arg(&keyboard_rule)
                .arg(&uinput_rule)
                .arg(&udev)
                .env("SNIPEXPAND_TEST_LOG", &log)
                .output()
                .unwrap()
        };
        assert!(run().status.success());
        assert_eq!(
            std::fs::read_to_string(&keyboard_rule).unwrap(),
            KEYBOARD_RULE
        );
        assert_eq!(std::fs::read_to_string(&uinput_rule).unwrap(), UINPUT_RULE);
        assert_eq!(
            std::fs::metadata(&keyboard_rule)
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o644
        );
        assert_eq!(
            std::fs::metadata(&uinput_rule)
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o644
        );
        assert!(run().status.success());
        let calls = std::fs::read_to_string(&log).unwrap();
        assert_eq!(calls.matches("control --reload-rules").count(), 2);
        assert_eq!(
            calls
                .matches("--property-match=ID_INPUT_KEYBOARD=1 --settle")
                .count(),
            2
        );
        assert_eq!(
            calls
                .matches("--subsystem-match=misc --sysname-match=uinput --settle")
                .count(),
            2
        );

        std::fs::write(&keyboard_rule, "# Custom administrator rule\n").unwrap();
        let conflict = run();
        assert!(!conflict.status.success());
        assert!(String::from_utf8_lossy(&conflict.stderr).contains("Refusing to overwrite"));
        assert_eq!(
            std::fs::read_to_string(&keyboard_rule).unwrap(),
            "# Custom administrator rule\n"
        );
        assert_eq!(std::fs::read_to_string(&log).unwrap(), calls);

        std::fs::write(&keyboard_rule, KEYBOARD_RULE).unwrap();
        std::fs::write(&uinput_rule, "# Custom uinput rule\n").unwrap();
        let uinput_conflict = run();
        assert!(!uinput_conflict.status.success());
        assert!(String::from_utf8_lossy(&uinput_conflict.stderr).contains("Refusing to overwrite"));
        assert_eq!(
            std::fs::read_to_string(&uinput_rule).unwrap(),
            "# Custom uinput rule\n"
        );
        assert_eq!(std::fs::read_to_string(&log).unwrap(), calls);
    }
}
