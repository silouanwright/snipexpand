use std::collections::{HashMap, HashSet, VecDeque};
use std::os::fd::{AsFd, AsRawFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use evdev::{Device, EventType, KeyCode};

/// A single key event forwarded from the kernel via evdev.
#[derive(Debug, Clone)]
pub struct KeyEvent {
    pub device: PathBuf,
    pub code: u16,  // Linux evdev keycode
    pub value: i32, // 0=release, 1=press, 2=repeat
    /// The compositor never saw this event because the device was grabbed;
    /// it must be replayed through the virtual keyboard.
    pub held_back: bool,
}

#[derive(Debug, Clone)]
pub enum KeyboardEvent {
    Key(KeyEvent),
    Disconnected(PathBuf),
}

/// Merges key events from all physical keyboards into a single async stream.
pub struct KeyboardStream {
    rx: tokio::sync::mpsc::UnboundedReceiver<KeyboardEvent>,
    actor: tokio::task::JoinHandle<()>,
    hold: Arc<KeyHold>,
}

impl KeyboardStream {
    /// Discover keyboards, start per-device reader tasks, and start the hotplug watcher.
    pub async fn new() -> anyhow::Result<Self> {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<KeyboardEvent>();
        let (done_tx, done_rx) = tokio::sync::mpsc::unbounded_channel::<PathBuf>();

        // One actor owns the active-device set and periodically reconciles it.
        // This is reliable across udev event variants and makes shutdown immediate.
        let hold = Arc::new(KeyHold::default());
        let actor = tokio::spawn(hotplug_actor(tx, done_rx, done_tx, Arc::clone(&hold)));

        Ok(Self { rx, actor, hold })
    }

    /// Holds physical keys back from the compositor while an expansion is typed.
    pub fn hold(&self) -> Arc<KeyHold> {
        Arc::clone(&self.hold)
    }

    /// Returns the next key event, or `None` if all senders have been dropped.
    pub async fn next_event(&mut self) -> Option<KeyboardEvent> {
        self.rx.recv().await
    }
}

impl Drop for KeyboardStream {
    fn drop(&mut self) {
        self.actor.abort();
    }
}

// ---------------------------------------------------------------------------
// Holding keys back during injection
// ---------------------------------------------------------------------------

const EVIOCGRAB: libc::c_ulong = 0x4004_4590;

/// Grabs physical keyboards (`EVIOCGRAB`) so keys typed while an expansion is
/// injected reach only the daemon, which replays them afterwards in order.
///
/// A device is grabbed only while the compositor holds none of its keys down,
/// and released only once every key pressed during the grab is up again.
/// Otherwise libinput would count a key as held forever and swallow it.
/// It is also released only with nothing left unread, so no later key can
/// reach the compositor ahead of a held-back one. Kernel timestamps decide
/// which events the grab hid from the compositor.
#[derive(Default)]
pub struct KeyHold {
    state: Mutex<HoldState>,
    unreplayed: AtomicUsize,
}

#[derive(Default)]
struct HoldState {
    wanted: bool,
    devices: HashMap<PathBuf, DeviceHold>,
}

#[derive(Default)]
struct DeviceHold {
    fd: Option<OwnedFd>,
    grabbed: bool,
    windows: VecDeque<(SystemTime, Option<SystemTime>)>,
    /// Pressed keys the compositor has seen go down but not up.
    outside: HashSet<u16>,
    /// Keys pressed while grabbed and not yet released.
    captured: HashSet<u16>,
}

impl DeviceHold {
    fn captures(&self, time: SystemTime) -> bool {
        self.windows
            .iter()
            .any(|(start, end)| time >= *start && end.is_none_or(|end| time <= end))
    }

    fn try_grab(&mut self) {
        if self.grabbed || !self.outside.is_empty() {
            return;
        }
        let start = SystemTime::now();
        if set_grab(self.fd.as_ref(), true) {
            self.grabbed = true;
            if self.windows.len() == 8 {
                self.windows.pop_front();
            }
            self.windows.push_back((start, None));
        }
    }

    fn try_ungrab(&mut self) {
        if !self.grabbed || !self.captured.is_empty() || has_unread_events(self.fd.as_ref()) {
            return;
        }
        set_grab(self.fd.as_ref(), false);
        self.grabbed = false;
        if let Some((_, end)) = self.windows.back_mut() {
            *end = Some(SystemTime::now());
        }
    }
}

fn has_unread_events(fd: Option<&OwnedFd>) -> bool {
    let Some(fd) = fd else {
        return false;
    };
    let mut poll = libc::pollfd {
        fd: fd.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    // SAFETY: one valid pollfd, zero timeout.
    unsafe { libc::poll(&mut poll, 1, 0) > 0 }
}

fn set_grab(fd: Option<&OwnedFd>, grab: bool) -> bool {
    let Some(fd) = fd else {
        return true;
    };
    // SAFETY: EVIOCGRAB takes an int by value on a valid evdev descriptor.
    let result = unsafe { libc::ioctl(fd.as_raw_fd(), EVIOCGRAB as _, libc::c_int::from(grab)) };
    if result != 0 {
        tracing::warn!(
            "EVIOCGRAB({grab}) failed: {}",
            std::io::Error::last_os_error()
        );
    }
    result == 0
}

impl KeyHold {
    fn register(&self, path: &Path, fd: Option<OwnedFd>, pressed: HashSet<u16>) {
        let mut state = self.state.lock().unwrap();
        let wanted = state.wanted;
        let device = state.devices.entry(path.to_path_buf()).or_default();
        *device = DeviceHold {
            fd,
            outside: pressed,
            ..DeviceHold::default()
        };
        if wanted {
            device.try_grab();
        }
    }

    fn unregister(&self, path: &Path) {
        self.state.lock().unwrap().devices.remove(path);
    }

    /// Records an event from the device reader and reports whether the grab
    /// hid it from the compositor.
    fn classify(&self, path: &Path, time: SystemTime, code: u16, value: i32) -> bool {
        let mut state = self.state.lock().unwrap();
        let wanted = state.wanted;
        let Some(device) = state.devices.get_mut(path) else {
            return false;
        };
        let held_back = device.captures(time);
        match (value, held_back) {
            (1, true) => {
                device.captured.insert(code);
            }
            (1, false) => {
                device.outside.insert(code);
            }
            (0, _) => {
                if !device.captured.remove(&code) {
                    device.outside.remove(&code);
                }
            }
            _ => {}
        }
        if wanted {
            device.try_grab();
        }
        if held_back {
            self.unreplayed.fetch_add(1, Ordering::SeqCst);
        }
        held_back
    }

    /// Start holding keys back, on each device as soon as it has no key down.
    pub fn hold(&self) {
        let mut state = self.state.lock().unwrap();
        state.wanted = true;
        for device in state.devices.values_mut() {
            device.try_grab();
        }
    }

    /// Stop holding keys back. Call only once every held-back event received
    /// so far has been replayed; a device stays grabbed while it has unread
    /// events or a held-back key down, so call again after the next event.
    pub fn release(&self) {
        let mut state = self.state.lock().unwrap();
        state.wanted = false;
        for device in state.devices.values_mut() {
            device.try_ungrab();
        }
    }

    /// Whether keys are wanted held back or any device is still grabbed.
    pub fn active(&self) -> bool {
        let state = self.state.lock().unwrap();
        state.wanted || state.devices.values().any(|device| device.grabbed)
    }

    /// Held-back events the daemon has received but not replayed yet.
    pub fn unreplayed(&self) -> usize {
        self.unreplayed.load(Ordering::SeqCst)
    }

    pub fn replayed(&self) {
        self.unreplayed.fetch_sub(1, Ordering::SeqCst);
    }
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// Count keyboards this process can actually open, regardless of group membership.
pub fn accessible_keyboard_count() -> anyhow::Result<usize> {
    Ok(discover_keyboards()?.len())
}

/// Scan `/dev/input/event*` and return paths + already-opened devices for confirmed keyboards.
fn discover_keyboards() -> anyhow::Result<Vec<(PathBuf, evdev::Device)>> {
    let mut keyboards = Vec::new();
    let dir = std::fs::read_dir("/dev/input")?;
    for entry in dir.flatten() {
        let path = entry.path();
        let name = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_string();
        if !name.starts_with("event") {
            continue;
        }
        if let Ok(device) = evdev::Device::open(&path) {
            if is_keyboard(&device) && !is_virtual(&device) {
                keyboards.push((path, device));
            }
        }
    }
    Ok(keyboards)
}

/// Returns `true` if `device` supports EV_KEY and has KEY_A, KEY_Z, and KEY_SPACE.
fn is_keyboard(device: &Device) -> bool {
    let Some(keys) = device.supported_keys() else {
        return false;
    };
    device.supported_events().contains(EventType::KEY)
        && keys.contains(KeyCode::KEY_A)
        && keys.contains(KeyCode::KEY_Z)
        && keys.contains(KeyCode::KEY_SPACE)
}

/// Returns `true` for SnipExpand's own uinput keyboard to prevent feedback.
fn is_virtual(device: &Device) -> bool {
    device.name().is_some_and(is_own_virtual_keyboard)
}

fn is_own_virtual_keyboard(name: &str) -> bool {
    name.eq_ignore_ascii_case("snipexpand virtual keyboard")
}

/// Runs the event loop for a single keyboard device.
///
/// Accepts an already-opened device to avoid double-open.
/// Forwards key events to `tx`, and signals `done_tx` when it exits.
fn run_device_reader(
    mut device: evdev::Device,
    path: PathBuf,
    tx: tokio::sync::mpsc::UnboundedSender<KeyboardEvent>,
    done_tx: tokio::sync::mpsc::UnboundedSender<PathBuf>,
    hold: Arc<KeyHold>,
) {
    let result = read_device_loop(&mut device, &path, &tx, &hold);
    hold.unregister(&path);
    if let Err(e) = result {
        if e.downcast_ref::<std::io::Error>()
            .and_then(std::io::Error::raw_os_error)
            == Some(19)
        {
            tracing::info!("Keyboard disconnected: {:?}", path);
        } else {
            tracing::warn!("Device reader exited for {:?}: {}", path, e);
        }
    }
    let _ = tx.send(KeyboardEvent::Disconnected(path.clone()));
    // Notify hotplug actor that this device is no longer active.
    let _ = done_tx.send(path);
}

fn read_device_loop(
    device: &mut evdev::Device,
    path: &std::path::Path,
    tx: &tokio::sync::mpsc::UnboundedSender<KeyboardEvent>,
    hold: &KeyHold,
) -> anyhow::Result<()> {
    loop {
        for event in device.fetch_events()? {
            if event.event_type() == evdev::EventType::KEY {
                let held_back = hold.classify(path, event.timestamp(), event.code(), event.value());
                tracing::debug!(
                    code = event.code(),
                    value = event.value(),
                    held_back,
                    "Keyboard event"
                );
                if tx
                    .send(KeyboardEvent::Key(KeyEvent {
                        device: path.to_path_buf(),
                        code: event.code(),
                        value: event.value(),
                        held_back,
                    }))
                    .is_err()
                {
                    return Ok(()); // receiver dropped
                }
            }
        }
    }
}

/// Reconciles `/dev/input` and spawns readers for new keyboard devices.
/// Also tracks active devices via `done_rx` so replug works correctly.
async fn hotplug_actor(
    tx: tokio::sync::mpsc::UnboundedSender<KeyboardEvent>,
    mut done_rx: tokio::sync::mpsc::UnboundedReceiver<PathBuf>,
    done_tx: tokio::sync::mpsc::UnboundedSender<PathBuf>,
    hold: Arc<KeyHold>,
) {
    let mut active: HashSet<std::path::PathBuf> = HashSet::new();
    let mut interval = tokio::time::interval(std::time::Duration::from_millis(500));

    loop {
        tokio::select! {
            path = done_rx.recv() => {
                match path {
                    Some(p) => { active.remove(&p); tracing::info!("Device removed from active set: {:?}", p); }
                    None => break,
                }
            }
            _ = interval.tick() => {
                reconcile_keyboards(&mut active, &tx, &done_tx, &hold);
            }
        }
    }
}

fn reconcile_keyboards(
    active: &mut HashSet<PathBuf>,
    tx: &tokio::sync::mpsc::UnboundedSender<KeyboardEvent>,
    done_tx: &tokio::sync::mpsc::UnboundedSender<PathBuf>,
    hold: &Arc<KeyHold>,
) {
    let keyboards = match discover_keyboards() {
        Ok(keyboards) => keyboards,
        Err(error) => {
            tracing::warn!("Failed to scan keyboard devices: {}", error);
            return;
        }
    };

    for (path, device) in keyboards {
        if !active.insert(path.clone()) {
            continue;
        }
        tracing::info!(
            "Reading keyboard: {:?} ({})",
            path,
            device.name().unwrap_or("unknown")
        );
        let pressed = device
            .get_key_state()
            .map(|keys| keys.iter().map(|key| key.code()).collect())
            .unwrap_or_default();
        hold.register(&path, device.as_fd().try_clone_to_owned().ok(), pressed);
        let tx = tx.clone();
        let done_tx = done_tx.clone();
        let hold = Arc::clone(hold);
        std::thread::spawn(move || run_device_reader(device, path, tx, done_tx, hold));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    const KBD: &str = "/dev/input/event1";

    fn at(ms: u64) -> SystemTime {
        SystemTime::UNIX_EPOCH + Duration::from_millis(ms)
    }

    fn device_hold() -> KeyHold {
        let hold = KeyHold::default();
        hold.register(Path::new(KBD), None, HashSet::new());
        hold
    }

    fn grabbed(hold: &KeyHold) -> bool {
        hold.state.lock().unwrap().devices[Path::new(KBD)].grabbed
    }

    #[test]
    fn grab_waits_until_the_compositor_has_no_key_down() {
        let hold = device_hold();
        let now = SystemTime::now();
        assert!(!hold.classify(Path::new(KBD), now, 57, 1));
        hold.hold();
        assert!(!grabbed(&hold), "space is still down outside the grab");
        assert!(!hold.classify(Path::new(KBD), now, 57, 0));
        assert!(grabbed(&hold));
        let later = SystemTime::now() + Duration::from_millis(1);
        assert!(hold.classify(Path::new(KBD), later, 44, 1));
        assert_eq!(hold.unreplayed(), 1);
        hold.replayed();
        assert_eq!(hold.unreplayed(), 0);
    }

    #[test]
    fn release_waits_until_held_back_keys_are_up() {
        let hold = device_hold();
        hold.hold();
        assert!(grabbed(&hold));
        let later = SystemTime::now() + Duration::from_millis(1);
        assert!(hold.classify(Path::new(KBD), later, 44, 1));
        hold.release();
        assert!(
            grabbed(&hold),
            "z was pressed during the grab and is still down"
        );
        assert!(hold.active());
        assert!(hold.classify(Path::new(KBD), later, 44, 0));
        assert!(
            grabbed(&hold),
            "only the daemon releases, after replaying z"
        );
        hold.release();
        assert!(!grabbed(&hold));
        assert!(!hold.active());
    }

    #[test]
    fn events_are_classified_by_their_kernel_time() {
        let hold = device_hold();
        {
            let mut state = hold.state.lock().unwrap();
            let device = state.devices.get_mut(Path::new(KBD)).unwrap();
            device.windows.push_back((at(100), Some(at(200))));
            device.windows.push_back((at(300), None));
        }
        assert!(!hold.classify(Path::new(KBD), at(50), 30, 1));
        assert!(hold.classify(Path::new(KBD), at(150), 31, 1));
        assert!(!hold.classify(Path::new(KBD), at(250), 32, 1));
        assert!(hold.classify(Path::new(KBD), at(350), 33, 1));
        assert!(!hold.classify(Path::new("/dev/input/event9"), at(350), 33, 1));
    }

    #[test]
    fn ignores_only_our_virtual_keyboard() {
        assert!(is_own_virtual_keyboard("snipexpand virtual keyboard"));
        assert!(is_own_virtual_keyboard("SnipExpand Virtual Keyboard"));
        assert!(!is_own_virtual_keyboard("keyd virtual keyboard"));
    }
}
