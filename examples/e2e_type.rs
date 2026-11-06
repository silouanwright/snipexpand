use evdev::{uinput::VirtualDevice, AttributeSet, EventType, InputEvent, KeyCode};
use std::sync::OnceLock;
use std::time::Duration;

fn event_delay() -> Duration {
    static DELAY: OnceLock<Duration> = OnceLock::new();
    *DELAY.get_or_init(|| {
        let millis = std::env::var("SNIPEXPAND_E2E_EVENT_DELAY_MS")
            .ok()
            .and_then(|value| value.parse().ok())
            .unwrap_or(90);
        Duration::from_millis(millis)
    })
}

fn label_event_delay() -> Duration {
    static DELAY: OnceLock<Duration> = OnceLock::new();
    *DELAY.get_or_init(|| {
        let millis = std::env::var("SNIPEXPAND_E2E_LABEL_EVENT_DELAY_MS")
            .ok()
            .and_then(|value| value.parse().ok())
            .unwrap_or(20);
        Duration::from_millis(millis)
    })
}

fn navigation_event_delay() -> Duration {
    static DELAY: OnceLock<Duration> = OnceLock::new();
    *DELAY.get_or_init(|| {
        let millis = std::env::var("SNIPEXPAND_E2E_NAVIGATION_EVENT_DELAY_MS")
            .ok()
            .and_then(|value| value.parse().ok())
            .unwrap_or(120);
        Duration::from_millis(millis)
    })
}

fn expansion_pause() -> Duration {
    static DELAY: OnceLock<Duration> = OnceLock::new();
    *DELAY.get_or_init(|| {
        let millis = std::env::var("SNIPEXPAND_E2E_EXPANSION_PAUSE_MS")
            .ok()
            .and_then(|value| value.parse().ok())
            .unwrap_or(250);
        Duration::from_millis(millis)
    })
}

fn emit_key_with_delay(
    device: &mut VirtualDevice,
    code: u16,
    delay: Duration,
) -> anyhow::Result<()> {
    device.emit(&[
        InputEvent::new(EventType::KEY.0, code, 1),
        InputEvent::new(EventType::SYNCHRONIZATION.0, 0, 0),
    ])?;
    std::thread::sleep(delay);
    device.emit(&[
        InputEvent::new(EventType::KEY.0, code, 0),
        InputEvent::new(EventType::SYNCHRONIZATION.0, 0, 0),
    ])?;
    std::thread::sleep(delay);
    Ok(())
}

fn emit_key(device: &mut VirtualDevice, code: u16) -> anyhow::Result<()> {
    emit_key_with_delay(device, code, event_delay())
}

fn emit_state_with_delay(
    device: &mut VirtualDevice,
    code: u16,
    value: i32,
    delay: Duration,
) -> anyhow::Result<()> {
    device.emit(&[InputEvent::new(EventType::KEY.0, code, value)])?;
    std::thread::sleep(delay);
    Ok(())
}

fn keycode(character: char) -> anyhow::Result<(u16, bool)> {
    let normalized = character.to_ascii_lowercase();
    let value = match character {
        '!' => (2, true),
        '#' => (4, true),
        ':' => (39, true),
        '<' => (51, true),
        '>' => (52, true),
        '?' => (53, true),
        '^' => (7, true),
        _ => match normalized {
            ';' => (39, false),
            ',' => (51, false),
            '-' => (12, false),
            '.' => (52, false),
            '/' => (53, false),
            '0' => (11, false),
            '1'..='9' => ((normalized as u16 - '1' as u16) + 2, false),
            'a'..='z' => (
                [
                    30, 48, 46, 32, 18, 33, 34, 35, 23, 36, 37, 38, 50, 49, 24, 25, 16, 19, 31, 20,
                    22, 47, 17, 45, 21, 44,
                ][(normalized as u8 - b'a') as usize],
                character.is_ascii_uppercase(),
            ),
            ' ' => (57, false),
            _ => anyhow::bail!("unsupported test character {character:?}"),
        },
    };
    Ok(value)
}

fn emit_character_with_delay(
    device: &mut VirtualDevice,
    character: char,
    delay: Duration,
) -> anyhow::Result<()> {
    let (code, shifted) = keycode(character)?;
    if shifted {
        emit_state_with_delay(device, 42, 1, delay)?; // Left Shift down
    }
    emit_key_with_delay(device, code, delay)?;
    if shifted {
        emit_state_with_delay(device, 42, 0, delay)?;
    }
    Ok(())
}

fn emit_character(device: &mut VirtualDevice, character: char) -> anyhow::Result<()> {
    emit_character_with_delay(device, character, event_delay())
}

fn recenter_nvim_insert(device: &mut VirtualDevice) -> anyhow::Result<()> {
    emit_key_with_delay(device, 88, navigation_event_delay()) // F12
}

fn type_demo_comment(
    device: &mut VirtualDevice,
    comment: &str,
    submit: bool,
) -> anyhow::Result<()> {
    for character in format!("# {comment}").chars() {
        emit_character_with_delay(device, character, label_event_delay())?;
    }
    if submit {
        emit_key_with_delay(device, 28, label_event_delay())?;
        std::thread::sleep(Duration::from_millis(500));
    }
    Ok(())
}

fn create_device() -> anyhow::Result<VirtualDevice> {
    let mut keys = AttributeSet::<KeyCode>::new();
    for code in 1u16..=248 {
        keys.insert(KeyCode::new(code));
    }
    Ok(VirtualDevice::builder()?
        .name("snipexpand e2e source")
        .with_keys(&keys)?
        .build()?)
}

fn run_batch(
    path: &str,
    pause_ms: u64,
    no_final_enter: bool,
    separator_enters: usize,
    nvim_conclusion_path: Option<&str>,
) -> anyhow::Result<()> {
    let trigger_file = std::fs::read_to_string(path)?;
    let triggers: Vec<_> = trigger_file
        .lines()
        .filter(|line| !line.is_empty())
        .collect();
    let mut device = create_device()?;
    std::thread::sleep(Duration::from_millis(1500));
    for (index, instruction) in triggers.iter().enumerate() {
        let (label, trigger) = instruction
            .split_once(" => ")
            .map_or((None, *instruction), |(label, trigger)| {
                (Some(label), trigger)
            });
        if let Some(label) = label {
            for character in format!("## {label}").chars() {
                emit_character_with_delay(&mut device, character, label_event_delay())?;
            }
            emit_key_with_delay(&mut device, 28, label_event_delay())?;
            std::thread::sleep(Duration::from_millis(300));
        }
        for character in trigger.chars() {
            emit_character(&mut device, character)?;
        }
        std::thread::sleep(Duration::from_millis(200));
        if !(no_final_enter && index + 1 == triggers.len()) {
            for _ in 0..separator_enters {
                emit_key(&mut device, 28)?;
            }
            if nvim_conclusion_path.is_some() && index + 3 >= triggers.len() {
                recenter_nvim_insert(&mut device)?;
            }
            std::thread::sleep(Duration::from_millis(pause_ms));
        }
    }
    if let Some(path) = nvim_conclusion_path {
        std::thread::sleep(Duration::from_millis(pause_ms));
        let navigation_delay = navigation_event_delay();
        emit_key_with_delay(&mut device, 1, navigation_delay)?; // Escape
        emit_character_with_delay(&mut device, 'G', navigation_delay)?;
        emit_character_with_delay(&mut device, 'o', navigation_delay)?;
        emit_key_with_delay(&mut device, 28, navigation_delay)?;
        recenter_nvim_insert(&mut device)?;

        let conclusion = std::fs::read_to_string(path)?;
        let lines: Vec<_> = conclusion.lines().collect();
        for (index, line) in lines.iter().enumerate() {
            for character in line.chars() {
                emit_character_with_delay(&mut device, character, label_event_delay())?;
            }
            if index + 1 < lines.len() {
                emit_key_with_delay(&mut device, 28, label_event_delay())?;
            }
        }
        std::thread::sleep(Duration::from_millis(pause_ms));
    }
    std::thread::sleep(Duration::from_millis(500));
    Ok(())
}

fn run_live_reload_demo() -> anyhow::Result<()> {
    let mut device = create_device()?;
    std::thread::sleep(Duration::from_millis(1500));

    for character in ";list".chars() {
        emit_character(&mut device, character)?;
    }
    std::thread::sleep(Duration::from_millis(1500));
    emit_key_with_delay(&mut device, 28, label_event_delay())?;
    std::thread::sleep(Duration::from_millis(500));

    type_demo_comment(&mut device, "How about adding a flag?", true)?;
    std::thread::sleep(Duration::from_millis(1400));
    for character in "nvim snippets.yml".chars() {
        emit_character_with_delay(&mut device, character, label_event_delay())?;
    }
    emit_key_with_delay(&mut device, 28, label_event_delay())?;
    std::thread::sleep(Duration::from_millis(2000));

    emit_character_with_delay(&mut device, 'O', navigation_event_delay())?;
    for character in "# Snippets are just simple YAML".chars() {
        emit_character_with_delay(&mut device, character, label_event_delay())?;
    }
    std::thread::sleep(Duration::from_millis(750));
    emit_key_with_delay(&mut device, 1, navigation_event_delay())?; // Escape
    emit_key_with_delay(&mut device, 87, navigation_event_delay())?; // F11
    std::thread::sleep(Duration::from_millis(300));

    for character in " -la".chars() {
        emit_character_with_delay(&mut device, character, event_delay())?;
    }
    std::thread::sleep(Duration::from_millis(1000));

    emit_key_with_delay(&mut device, 1, navigation_event_delay())?; // Escape
    for character in ":wq".chars() {
        emit_character_with_delay(&mut device, character, navigation_event_delay())?;
    }
    emit_key_with_delay(&mut device, 28, navigation_event_delay())?;
    std::thread::sleep(Duration::from_millis(2000));

    for character in ";list".chars() {
        emit_character(&mut device, character)?;
    }
    std::thread::sleep(Duration::from_millis(1500));
    emit_key_with_delay(&mut device, 28, label_event_delay())?;
    std::thread::sleep(Duration::from_millis(750));
    type_demo_comment(
        &mut device,
        "All snippets reload on save; no restart command required!",
        false,
    )?;
    std::thread::sleep(Duration::from_millis(2500));
    Ok(())
}

fn type_trigger(device: &mut VirtualDevice, trigger: &str) -> anyhow::Result<()> {
    for character in trigger.chars().chain(std::iter::once(' ')) {
        emit_character(device, character)?;
    }
    std::thread::sleep(expansion_pause());
    Ok(())
}

fn run_compatibility_suite() -> anyhow::Result<()> {
    run_compatibility_cases(false)
}

fn run_compatibility_clipboard_suite() -> anyhow::Result<()> {
    run_compatibility_cases(true)
}

fn run_undo_stress() -> anyhow::Result<()> {
    let mut device = create_device()?;
    std::thread::sleep(Duration::from_millis(1500));
    for character in "SENTINEL".chars() {
        emit_character(&mut device, character)?;
    }
    emit_key(&mut device, 28)?;
    for _ in 0..20 {
        type_trigger(&mut device, ";undo")?;
        emit_key(&mut device, 14)?;
        std::thread::sleep(expansion_pause());
        emit_key(&mut device, 28)?;
    }
    std::thread::sleep(Duration::from_millis(500));
    emit_state_with_delay(&mut device, 29, 1, event_delay())?;
    emit_key(&mut device, 30)?;
    emit_key(&mut device, 46)?;
    emit_state_with_delay(&mut device, 29, 0, event_delay())?;
    std::thread::sleep(Duration::from_millis(500));
    Ok(())
}

fn run_compatibility_cases(copy_result: bool) -> anyhow::Result<()> {
    let mut device = create_device()?;
    std::thread::sleep(Duration::from_millis(1500));

    for trigger in [";ascii", ";unicode", ";multi"] {
        type_trigger(&mut device, trigger)?;
        emit_key(&mut device, 28)?; // Enter
    }

    type_trigger(&mut device, ";cursor")?;
    for character in "CURSOR".chars() {
        emit_character(&mut device, character)?;
    }
    emit_key(&mut device, 107)?; // End
    emit_key(&mut device, 28)?; // Enter

    type_trigger(&mut device, ";undo")?;
    emit_key(&mut device, 14)?; // Backspace restores the original trigger.

    // Undo injects text asynchronously, just like an expansion. Let it settle
    // before the next physical key can interleave with the restored trigger.
    std::thread::sleep(expansion_pause());
    emit_key(&mut device, 28)?; // Enter

    for _ in 0..20 {
        type_trigger(&mut device, ";burst")?;
    }

    std::thread::sleep(Duration::from_millis(500));
    if copy_result {
        emit_state_with_delay(&mut device, 29, 1, event_delay())?; // Ctrl down
        emit_key(&mut device, 30)?; // A
        emit_key(&mut device, 46)?; // C
        emit_state_with_delay(&mut device, 29, 0, event_delay())?; // Ctrl up
    } else {
        emit_key(&mut device, 1)?; // Escape
        for character in ":wq".chars() {
            emit_character(&mut device, character)?;
        }
        emit_key(&mut device, 28)?; // Enter
    }
    std::thread::sleep(Duration::from_millis(500));
    Ok(())
}

fn run_probe_copy(trigger: &str) -> anyhow::Result<()> {
    // Validate before creating a device or clearing the target field.
    for character in trigger.chars() {
        keycode(character)?;
    }
    let mut device = create_device()?;
    std::thread::sleep(Duration::from_millis(1500));
    emit_state_with_delay(&mut device, 29, 1, event_delay())?;
    emit_key(&mut device, 30)?; // Ctrl+A
    emit_state_with_delay(&mut device, 29, 0, event_delay())?;
    emit_key(&mut device, 14)?; // Clear synthetic test text.
    type_trigger(&mut device, trigger)?;
    emit_state_with_delay(&mut device, 29, 1, event_delay())?;
    emit_key(&mut device, 30)?;
    emit_key(&mut device, 46)?; // Ctrl+C
    emit_state_with_delay(&mut device, 29, 0, event_delay())?;
    std::thread::sleep(Duration::from_millis(500));
    Ok(())
}

fn run_multiline_probe() -> anyhow::Result<()> {
    let mut device = create_device()?;
    std::thread::sleep(Duration::from_millis(1500));
    type_trigger(&mut device, ";multi")?;
    emit_key(&mut device, 28)?; // Enter after the expansion.
    for character in "NEXT".chars() {
        emit_character(&mut device, character)?;
    }
    std::thread::sleep(Duration::from_millis(250));
    emit_key(&mut device, 1)?; // Escape
    for character in ":wq".chars() {
        emit_character(&mut device, character)?;
    }
    emit_key(&mut device, 28)?;
    Ok(())
}

fn create_named_device(name: &str) -> anyhow::Result<VirtualDevice> {
    let mut keys = AttributeSet::<KeyCode>::new();
    for code in 1u16..=248 {
        keys.insert(KeyCode::new(code));
    }
    Ok(VirtualDevice::builder()?
        .name(name)
        .with_keys(&keys)?
        .build()?)
}

/// Replays raw evdev keycodes, independent of the active XKB layout.
///
/// Tokens: `N` taps keycode N, `+N`/`-N` press/release, `hN:MS` holds N for MS
/// milliseconds with physical-keyboard repeat events, `wMS` waits, `tMS` sets the
/// transition delay, `dI` selects keyboard 0 or 1, and `x1` unplugs keyboard 1.
fn run_key_script(script: &str) -> anyhow::Result<()> {
    let mut devices = vec![Some(create_named_device("snipexpand e2e source")?)];
    if script.split_whitespace().any(|token| token == "d1") {
        devices.push(Some(create_named_device("snipexpand e2e second source")?));
    }
    std::thread::sleep(Duration::from_millis(1500));
    let mut delay = event_delay();
    let mut current = 0;
    for token in script.split_whitespace() {
        let split = token
            .find(|c: char| c.is_ascii_digit())
            .unwrap_or(token.len());
        let (kind, rest) = token.split_at(split);
        match kind {
            "w" => std::thread::sleep(Duration::from_millis(rest.parse()?)),
            "t" => delay = Duration::from_millis(rest.parse()?),
            "d" => {
                current = rest.parse()?;
                anyhow::ensure!(
                    devices.get(current).is_some_and(Option::is_some),
                    "no keyboard {current}"
                );
            }
            "x" => {
                let index: usize = rest.parse()?;
                anyhow::ensure!(
                    index > 0 && index < devices.len(),
                    "cannot unplug keyboard {index}"
                );
                devices[index] = None;
            }
            _ => {
                let device = devices[current]
                    .as_mut()
                    .ok_or_else(|| anyhow::anyhow!("keyboard {current} is unplugged"))?;
                match kind {
                    "" => emit_key_with_delay(device, rest.parse()?, delay)?,
                    "+" => {
                        emit_state_with_delay(device, rest.parse()?, 1, Duration::ZERO)?;
                        device.emit(&[InputEvent::new(EventType::SYNCHRONIZATION.0, 0, 0)])?;
                        std::thread::sleep(delay);
                    }
                    "-" => {
                        emit_state_with_delay(device, rest.parse()?, 0, Duration::ZERO)?;
                        device.emit(&[InputEvent::new(EventType::SYNCHRONIZATION.0, 0, 0)])?;
                        std::thread::sleep(delay);
                    }
                    "h" => {
                        let (code, millis) = rest
                            .split_once(':')
                            .ok_or_else(|| anyhow::anyhow!("hold needs CODE:MS"))?;
                        let code: u16 = code.parse()?;
                        let hold = Duration::from_millis(millis.parse()?);
                        let start = std::time::Instant::now();
                        let sync = InputEvent::new(EventType::SYNCHRONIZATION.0, 0, 0);
                        device.emit(&[InputEvent::new(EventType::KEY.0, code, 1), sync])?;
                        std::thread::sleep(Duration::from_millis(600).min(hold));
                        // A physical keyboard reports autorepeat as value 2 while held.
                        while start.elapsed() < hold {
                            device.emit(&[InputEvent::new(EventType::KEY.0, code, 2), sync])?;
                            std::thread::sleep(Duration::from_millis(33));
                        }
                        device.emit(&[InputEvent::new(EventType::KEY.0, code, 0), sync])?;
                        std::thread::sleep(delay);
                    }
                    _ => anyhow::bail!("unknown key script token {token:?}"),
                }
            }
        }
    }
    std::thread::sleep(Duration::from_millis(500));
    Ok(())
}

/// Copies the focused field, then clears it, using US-layout shortcut keycodes.
fn run_copy_clear() -> anyhow::Result<()> {
    let mut device = create_device()?;
    std::thread::sleep(Duration::from_millis(1500));
    emit_state_with_delay(&mut device, 29, 1, event_delay())?;
    emit_key(&mut device, 30)?; // Ctrl+A
    emit_key(&mut device, 46)?; // Ctrl+C
    emit_state_with_delay(&mut device, 29, 0, event_delay())?;
    std::thread::sleep(Duration::from_millis(300));
    emit_key(&mut device, 14)?; // Backspace clears the selection.
    std::thread::sleep(Duration::from_millis(300));
    Ok(())
}

fn main() -> anyhow::Result<()> {
    let mut args = std::env::args().skip(1);
    let trigger = args.next().unwrap_or_else(|| ";snipexpand".to_string());
    if trigger == "--live-reload-demo" {
        return run_live_reload_demo();
    }
    if trigger == "--probe-copy" {
        let probe = args
            .next()
            .ok_or_else(|| anyhow::anyhow!("missing probe trigger"))?;
        return run_probe_copy(&probe);
    }
    if trigger == "--keys" {
        let script = args
            .next()
            .ok_or_else(|| anyhow::anyhow!("missing key script"))?;
        return run_key_script(&script);
    }
    if trigger == "--copy-clear" {
        return run_copy_clear();
    }
    if trigger == "--undo-stress-copy" {
        return run_undo_stress();
    }
    if trigger == "--copy-event-log" {
        let mut device = create_device()?;
        std::thread::sleep(Duration::from_millis(1500));
        emit_key(&mut device, 66)?; // F8 arms fixture event-log copying.
        emit_state_with_delay(&mut device, 29, 1, event_delay())?;
        emit_key(&mut device, 46)?; // Ctrl+C
        emit_state_with_delay(&mut device, 29, 0, event_delay())?;
        std::thread::sleep(Duration::from_millis(500));
        return Ok(());
    }
    if trigger == "--compatibility" {
        return run_compatibility_suite();
    }
    if trigger == "--compatibility-copy" {
        return run_compatibility_clipboard_suite();
    }
    if trigger == "--compatibility-multiline" {
        return run_multiline_probe();
    }
    if trigger == "--batch-file" {
        let path = args
            .next()
            .ok_or_else(|| anyhow::anyhow!("missing batch path"))?;
        let pause_ms = args.next().map_or(Ok(100), |value| value.parse())?;
        let options: Vec<_> = args.collect();
        let no_final_enter = options.iter().any(|arg| arg == "--no-final-enter");
        let separator_enters = if options.iter().any(|arg| arg == "--blank-lines") {
            2
        } else {
            1
        };
        let nvim_conclusion_path = options
            .windows(2)
            .find(|pair| pair[0] == "--nvim-conclusion-file")
            .map(|pair| pair[1].as_str());
        return run_batch(
            &path,
            pause_ms,
            no_final_enter,
            separator_enters,
            nvim_conclusion_path,
        );
    }
    let suffix = args.next().unwrap_or_default();
    let options: Vec<_> = args.collect();
    let undo = options.iter().any(|arg| arg == "--undo");
    let no_terminator = options.iter().any(|arg| arg == "--no-terminator");
    let mut device = create_device()?;

    // Allow SnipExpand's device reconciler and the compositor to discover the device.
    std::thread::sleep(Duration::from_millis(1500));
    for character in trigger.chars().chain((!no_terminator).then_some(' ')) {
        emit_character(&mut device, character)?;
    }
    std::thread::sleep(Duration::from_millis(1500));
    if undo {
        emit_key(&mut device, 14)?; // Backspace undoes the expansion.
        std::thread::sleep(Duration::from_millis(1500));
    }
    for character in suffix.chars() {
        emit_character(&mut device, character)?;
    }
    emit_key(&mut device, 28)?; // Enter submits the expanded line.
    std::thread::sleep(Duration::from_millis(500));
    Ok(())
}
