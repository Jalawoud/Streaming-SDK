//! A controller provider never sees this list. The launcher can review the
//! current physical attachments without making an identifier persistent.
use super::*;
use std::sync::atomic::AtomicU16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::viewer) enum Action {
    Identify,
    Share(bool),
}

pub(super) fn selection(command: &str) -> Option<Selection> {
    let (slot, operation) = command.strip_prefix("device ")?.split_once(' ')?;
    let index = slot.parse::<usize>().ok()?.checked_sub(1)?;
    if index >= 16 || (index + 1).to_string() != slot {
        return None;
    }
    let action = match operation {
        "identify" => Action::Identify,
        "share" => Action::Share(true),
        "stop" => Action::Share(false),
        _ => return None,
    };
    Some(Selection::Device(index, action))
}

pub(crate) struct Attachment {
    pub(crate) token: u32,
    pub(crate) saved: bool,
    name: String,
    rumble: bool,
    power: AtomicU16,
    shared: AtomicBool,
    revoked: OnceLock<Arc<AtomicBool>>,
    pulse: Mutex<Option<Instant>>,
}

impl Attachment {
    pub(crate) fn new(token: u32, saved: bool, name: &str, rumble: bool) -> Self {
        // Keep the entire list below the private line limit, including
        // multibyte names. Never treat USB strings as prompt markup.
        let mut label = String::new();
        for ch in name
            .chars()
            .filter(|c| c.is_alphanumeric() || " ._()-+".contains(*c))
        {
            if label.len() + ch.len_utf8() > 60 {
                break;
            }
            label.push(ch);
        }
        Self {
            token,
            saved,
            name: label.trim().to_owned(),
            rumble,
            power: AtomicU16::new(255),
            shared: AtomicBool::new(false),
            revoked: OnceLock::new(),
            pulse: Mutex::default(),
        }
    }

    pub(crate) fn update_power(&self, state: u8, percent: u8) {
        self.power
            .store(u16::from_be_bytes([state, percent]), Ordering::Relaxed);
    }

    fn active(&self) -> bool {
        self.revoked
            .get()
            .is_some_and(|r| !r.load(Ordering::Acquire))
    }

    pub(crate) fn telemetry(&self) -> bool {
        self.saved || (self.shared.load(Ordering::Acquire) && self.active())
    }

    pub(crate) fn take_pulse(&self) -> bool {
        self.pulse
            .try_lock()
            .ok()
            .and_then(|mut p| p.take())
            .is_some_and(|at| at.elapsed() < Duration::from_secs(2) && self.active())
    }

    fn select(&self, action: Action, may_share: bool, revoked: &Arc<AtomicBool>) {
        if !Arc::ptr_eq(self.revoked.get_or_init(|| revoked.clone()), revoked) || !self.active() {
            return;
        }
        match action {
            Action::Identify if self.rumble => {
                if let Ok(mut pulse) = self.pulse.lock() {
                    *pulse = Some(Instant::now());
                }
            }
            Action::Share(on) if may_share && !self.saved => {
                self.shared.store(on, Ordering::Release);
            }
            _ => (),
        }
    }
}

#[derive(Default)]
pub(crate) struct Directory {
    pub(crate) source: Option<(String, String)>,
    pub(crate) slots: [Option<Arc<Attachment>>; 16],
}

impl Directory {
    fn menu(&self) -> Value {
        let mut rows = Vec::new();
        for (index, pad) in self.slots.iter().enumerate() {
            let Some(pad) = pad else { continue };
            let [state, percent] = pad.power.load(Ordering::Relaxed).to_be_bytes();
            rows.push(
                json!({"slot":index+1, "name":pad.name, "power":[state,percent],
                "identify":pad.rumble, "saved":pad.saved, "shared":pad.telemetry()}),
            );
        }
        json!({"devices":rows, "source":self.source})
    }
}

impl Controls {
    // Weak ownership binds a review to this broker, never a device index
    // or an assumed unique serial. Replacing the directory invalidates it.
    pub(crate) fn publish_devices(&self, devices: &Arc<Directory>) {
        if let Ok(mut current) = self.devices.try_lock()
            && current.as_ptr() != Arc::as_ptr(devices)
        {
            *current = Arc::downgrade(devices);
        }
    }

    pub(super) fn with_devices(&self, mut menu: Value) -> (Value, Option<Arc<Directory>>) {
        let active = self
            .devices
            .lock()
            .ok()
            .and_then(|v| v.upgrade())
            .filter(|d| d.slots.iter().any(Option::is_some));
        if active.is_some() {
            menu["controllers"] = Value::Bool(true);
        }
        (menu, active)
    }

    pub(super) fn review_devices(
        &self,
        launcher: &Arc<launcher::Launcher>,
        directory: &Arc<Directory>,
    ) {
        let Some(Selection::Device(index, action)) = launcher.choose(directory.menu()) else {
            return;
        };
        self.apply_device(directory, index, action, &launcher.revoked);
    }

    fn apply_device(
        &self,
        directory: &Arc<Directory>,
        index: usize,
        action: Action,
        revoked: &Arc<AtomicBool>,
    ) {
        let Ok(current) = self.devices.lock() else {
            return;
        };
        if current.as_ptr() == Arc::as_ptr(directory)
            && let Some(pad) = directory.slots.get(index).and_then(Option::as_ref)
        {
            pad.select(action, directory.source.is_some(), revoked);
        }
    }

    #[cfg(test)]
    pub(crate) fn test_device(&self, command: &str, revoked: &Arc<AtomicBool>) {
        let (_, active) = self.with_devices(json!({}));
        let Some(Selection::Device(index, action)) = selection(command) else {
            panic!("bad device command")
        };
        self.apply_device(&active.unwrap(), index, action, revoked);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pair(first: u32) -> Arc<Directory> {
        Arc::new(Directory {
            source: Some(("core.controller-source.example".into(), "f".repeat(16))),
            slots: std::array::from_fn(|i| {
                (i < 2)
                    .then(|| Arc::new(Attachment::new(first + i as u32, false, "Two alike", true)))
            }),
        })
    }

    #[test]
    fn selections_are_canonical_and_local_to_the_device_submenu() {
        for text in [
            "device 0 share",
            "device 01 identify",
            "device 17 stop",
            "device 1 share ",
            "device +1 share",
            "device 1",
            "device 2 all",
            "device 1 share\n",
        ] {
            assert_eq!(selection(text), None, "{text}");
        }
        assert_eq!(Selection::parse("controllers"), Some(Selection::Devices));
        assert_eq!(
            selection("device 16 stop"),
            Some(Selection::Device(15, Action::Share(false)))
        );
        assert_eq!(
            selection("device 2 identify"),
            Some(Selection::Device(1, Action::Identify))
        );
    }

    #[test]
    fn two_identical_names_are_independent_and_the_old_review_expires_on_replacement() {
        let controls = Controls::default();
        let old = pair(100);
        let revoked = Arc::default();
        controls.publish_devices(&old);
        let (menu, held) = controls.with_devices(json!({}));
        assert_eq!(menu, json!({"controllers":true}));
        let first = old.slots[0].as_ref().unwrap();
        let second = old.slots[1].as_ref().unwrap();
        controls.apply_device(&old, 1, Action::Share(true), &revoked);
        assert!(!first.telemetry() && second.telemetry());
        controls.apply_device(&old, 1, Action::Share(false), &revoked);
        assert!(!second.telemetry());
        let replacement = pair(102);
        controls.publish_devices(&replacement);
        let stale = held.unwrap();
        controls.apply_device(&stale, 1, Action::Share(true), &revoked);
        controls.apply_device(&stale, 0, Action::Identify, &revoked);
        assert!(!first.take_pulse() && !second.telemetry());
        assert!(
            replacement
                .slots
                .iter()
                .flatten()
                .all(|pad| !pad.telemetry() && !pad.take_pulse())
        );
        drop(replacement);
        assert_eq!(controls.with_devices(json!({})).0, json!({}));
    }

    #[test]
    fn private_labels_and_power_fit_the_launcher_without_identifiers() {
        let mut directory = Directory::default();
        directory.source = Some(("p".repeat(160), "a".repeat(16)));
        for (i, row) in directory.slots.iter_mut().enumerate() {
            let hostile = format!("<\"A&>\u{202e}\n{}", "漢字".repeat(50));
            let pad = Attachment::new(42_000_000 + i as u32, false, &hostile, true);
            pad.update_power(2, 79);
            assert!(pad.name.starts_with("A漢") && pad.name.len() <= 60);
            *row = Some(Arc::new(pad));
        }
        let mut menu = directory.menu();
        menu["ticket"] = json!(u64::MAX.to_string());
        assert_eq!(menu["devices"][15]["power"], json!([2, 79]));
        assert_eq!(menu["devices"][15]["slot"], json!(16));
        let text = menu.to_string();
        assert!(text.len() <= 4000 && !text.contains("42000000") && !text.contains("token"));
    }

    #[test]
    fn pulse_is_once_and_short_lived_and_approval_ends_with_the_launcher() {
        let pad = Attachment::new(1, false, "", true);
        let revoked = Arc::new(AtomicBool::new(false));
        pad.select(Action::Identify, false, &revoked);
        assert!(pad.take_pulse() && !pad.take_pulse());
        pad.select(Action::Identify, false, &revoked);
        *pad.pulse.lock().unwrap() = Some(Instant::now() - Duration::from_secs(3));
        assert!(!pad.take_pulse());
        pad.select(Action::Share(true), false, &revoked);
        assert!(!pad.telemetry());
        pad.select(Action::Share(true), true, &revoked);
        assert!(pad.telemetry());
        pad.select(Action::Identify, true, &revoked);
        revoked.store(true, Ordering::Release);
        assert!(!pad.take_pulse() && !pad.telemetry());
        pad.select(Action::Share(true), true, &Arc::default());
        assert!(!pad.telemetry());
        let saved = Attachment::new(2, true, "Saved", false);
        saved.select(Action::Share(false), true, &Arc::default());
        assert!(saved.telemetry());
        let other = Attachment::new(3, false, "No motors", false);
        other.select(Action::Identify, true, &Arc::default());
        assert!(!other.take_pulse());
    }
}
