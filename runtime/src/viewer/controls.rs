//! Direct user actions on the paired launcher's private pipe. This module
//! does not implement a hook operation. Workers cannot read these rows,
//! answer a question, choose a controller or supply a setting name.
use super::*;
use std::sync::atomic::AtomicBool;
use streaming_client_plugins::viewer::LiveField;
#[cfg(all(
    any(sdl_controllers, test),
    any(target_os = "linux", windows, target_os = "macos")
))]
pub(crate) mod devices;

pub(crate) fn available() -> bool {
    launcher::current().is_some_and(|l| l.has_controls())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Selection {
    Field(usize, u16),
    Pad(PadAction),
    #[cfg(all(
        any(sdl_controllers, test),
        any(target_os = "linux", windows, target_os = "macos")
    ))]
    Devices,
    #[cfg(all(
        any(sdl_controllers, test),
        any(target_os = "linux", windows, target_os = "macos")
    ))]
    Device(usize, devices::Action),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PadAction {
    Guide,
    Mouse(bool),
}

impl Selection {
    pub(super) fn parse(command: &str) -> Option<Self> {
        match command {
            "guide" => Some(Self::Pad(PadAction::Guide)),
            "mouse-on" => Some(Self::Pad(PadAction::Mouse(true))),
            "mouse-off" => Some(Self::Pad(PadAction::Mouse(false))),
            #[cfg(all(
                any(sdl_controllers, test),
                any(target_os = "linux", windows, target_os = "macos")
            ))]
            "controllers" => Some(Self::Devices),
            #[cfg(all(
                any(sdl_controllers, test),
                any(target_os = "linux", windows, target_os = "macos")
            ))]
            _ if command.starts_with("device ") => devices::selection(command),
            _ => {
                let (row, offset) = command.strip_prefix("field ")?.split_once(' ')?;
                let row = row.parse().ok()?;
                (1..=16)
                    .contains(&row)
                    .then_some(Self::Field(row, offset.parse().ok()?))
            }
        }
    }
}

// The UI can only choose an offset within a previously displayed range.
// Keep the original values, revisions and weak instance references here.
fn options(field: &LiveField) -> Option<(Value, u16)> {
    let spec = &field.spec;
    match spec.kind.as_str() {
        "boolean" => Some((Value::Null, field.value.as_bool()? as u16)),
        "choice" if (1..=256).contains(&spec.choices.len()) => {
            let index = spec.choices.iter().position(|s| field.value == *s)?;
            Some((json!(spec.choices), index as u16))
        }
        "integer" => {
            let (min, max) = (
                i32::try_from(spec.min?).ok()?,
                i32::try_from(spec.max?).ok()?,
            );
            let current = i32::try_from(field.value.as_i64()?).ok()?;
            if !(min..=max).contains(&current) || max.checked_sub(min)? > i32::from(u16::MAX) {
                return None;
            }
            Some((json!([min, max]), (current - min) as u16))
        }
        _ => None,
    }
}

fn value(field: &LiveField, offset: u16) -> Option<Value> {
    let spec = &field.spec;
    let value = match spec.kind.as_str() {
        "boolean" if offset < 2 => Value::Bool(offset == 1),
        "choice" => Value::String(spec.choices.get(usize::from(offset))?.clone()),
        "integer" => json!(spec.min?.checked_add(i64::from(offset))?),
        _ => return None,
    };
    (field.value != value && field.accepts(&field.revision, &value)).then_some(value)
}

#[derive(Default)]
struct Pad {
    // Local attachment and incarnation, never serialized to the launcher.
    current: Option<(u32, bool)>,
    generation: u64,
    pending: Option<(Instant, PadAction, Arc<AtomicBool>)>,
}

impl Pad {
    fn observe(&mut self, current: Option<(u32, bool)>, ready: bool) -> Option<PadAction> {
        if current != self.current {
            self.current = current;
            self.generation = self.generation.wrapping_add(1);
            self.pending = None;
        }
        if !ready {
            return None;
        }
        self.pending
            .take()
            .filter(|(at, _, revoked)| {
                at.elapsed() < Duration::from_secs(2) && !revoked.load(Ordering::Acquire)
            })
            .map(|(_, action, _)| action)
    }

    fn select(&mut self, generation: u64, action: PadAction, revoked: Arc<AtomicBool>) -> bool {
        let Some((_, mouse)) = self.current else {
            return false;
        };
        if self.generation != generation || action == PadAction::Mouse(mouse) {
            return false;
        }
        self.pending = Some((Instant::now(), action, revoked));
        true
    }
}

#[derive(Default)]
pub(crate) struct Controls {
    showing: AtomicBool,
    last: Mutex<Option<Instant>>,
    pad: Mutex<Pad>,
    #[cfg(all(
        any(sdl_controllers, test),
        any(target_os = "linux", windows, target_os = "macos")
    ))]
    devices: Mutex<std::sync::Weak<devices::Directory>>,
}

impl Controls {
    #[cfg(test)]
    pub(crate) fn test_pad(&self, action: PadAction) -> bool {
        let mut pad = self.pad.lock().unwrap();
        let generation = pad.generation;
        pad.select(generation, action, Arc::default())
    }

    pub(crate) fn showing(&self) -> bool {
        self.showing.load(Ordering::Acquire)
    }

    pub(crate) fn poll_pad(&self, state: Option<(u32, bool)>, ready: bool) -> Option<PadAction> {
        let mut pad = self.pad.try_lock().ok()?;
        pad.observe(state, ready && !self.showing())
    }

    // Never resolve packages, read profile data or wait for user input on
    // the video or controller thread. Only one panel per playback.
    pub(crate) fn open(self: &Arc<Self>) -> bool {
        let Some(launcher) = launcher::current().filter(|l| l.has_controls()) else {
            return false;
        };
        let Ok(mut last) = self.last.try_lock() else {
            return false;
        };
        if self.showing() || last.is_some_and(|at| at.elapsed() < Duration::from_secs(1)) {
            return false;
        }
        *last = Some(Instant::now());
        self.showing.store(true, Ordering::Release);
        let owner = self.clone();
        if std::thread::Builder::new()
            .name("viewer-controls".into())
            .spawn(move || {
                owner.run(&launcher);
                owner.showing.store(false, Ordering::Release);
            })
            .is_err()
        {
            self.showing.store(false, Ordering::Release);
            return false;
        }
        true
    }

    fn run(&self, launcher: &Arc<launcher::Launcher>) {
        let mut fields = fields::Fields::for_user();
        fields.refresh();
        let mut rows = Vec::new();
        let mut handles = Vec::new();
        // One launcher line is at most 4096 bytes, including framing.
        let mut remaining = 3800usize;
        for (handle, field) in fields.user_rows() {
            let Some((range, selected)) = options(field) else {
                continue;
            };
            let row = json!({"handle":handle,"owner":field.owner,"key":field.key,
                "label":field.spec.label,"kind":field.spec.kind,"range":range,"selected":selected});
            if let Some(left) = remaining.checked_sub(row.to_string().len() + 1) {
                remaining = left;
                rows.push(row);
                handles.push(handle);
            }
        }
        let (pad_at_open, mouse) = {
            let Ok(pad) = self.pad.lock() else { return };
            (pad.generation, pad.current.map(|(_, mouse)| mouse))
        };
        let menu = json!({"fields":rows,"mouse":mouse});
        #[cfg(all(
            any(sdl_controllers, test),
            any(target_os = "linux", windows, target_os = "macos")
        ))]
        let (menu, directory) = self.with_devices(menu);
        let Some(choice) = launcher.choose(menu) else {
            return;
        };
        match choice {
            #[cfg(all(
                any(sdl_controllers, test),
                any(target_os = "linux", windows, target_os = "macos")
            ))]
            Selection::Devices => {
                if let Some(devices) = directory {
                    self.review_devices(launcher, &devices);
                }
            }
            Selection::Pad(action) if mouse.is_some() && launcher.active() => {
                if let Ok(mut pad) = self.pad.lock() {
                    pad.select(pad_at_open, action, launcher.revoked.clone());
                }
            }
            Selection::Field(handle, offset) if handles.contains(&handle) => {
                let selected = fields
                    .user_rows()
                    .find(|(n, _)| *n == handle)
                    .and_then(|(_, field)| value(field, offset));
                if let Some(selected) = selected {
                    match fields.save_user(handle, &selected, launcher) {
                        Ok(reply) => {
                            println!("[viewer] user setting {}", String::from_utf8_lossy(&reply))
                        }
                        Err(_) => {
                            eprintln!("[viewer] setting unavailable or changed during review")
                        }
                    }
                }
            }
            _ => (),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Use the actual private control channel. Only the launcher knows the
    // effective game profile. Its final response, followed by EOF, is the
    // only way an approved timing change can close this session.
    #[test]
    #[ignore = "requires the paired client viewer_worker timing test"]
    fn qt_launcher_timing() -> Result<()> {
        let case = std::env::var("STREAMING_VIEWER_TEST_CASE")?;
        let expect_close = match case.as_str() {
            "timing-on" | "timing-off" | "timing-replaced" | "timing-vsync" | "timing-rate"
            | "timing-auto" => true,
            "timing-deny" | "timing-cancel" | "timing-stale" | "timing-rate-stale" => false,
            _ => return Err("unknown launcher timing test".into()),
        };
        let stop = Arc::new(AtomicBool::new(false));
        println!("\nlive media connection started");
        launcher::listen(stop.clone())?;
        let start = Instant::now();
        let wait = || {
            assert!(
                start.elapsed() < Duration::from_secs(15),
                "launcher timeout"
            );
            std::thread::sleep(Duration::from_millis(5));
        };
        while !available() {
            wait();
        }
        let controls = Arc::new(Controls::default());
        assert!(controls.open());
        while controls.showing() || (expect_close && !stop.load(Ordering::Acquire)) {
            wait();
        }
        assert_eq!(stop.load(Ordering::Acquire), expect_close);
        assert_ne!(available(), expect_close);
        println!("test-effects controls closed={expect_close}");
        Ok(())
    }

    #[test]
    fn direct_pad_choices_are_live_only_once_and_bound_to_the_attachment() {
        let mut pad = Pad::default();
        let first = Some((42, false));
        let second = Some((43, false));
        let revoked = Arc::new(AtomicBool::new(false));
        let select = |pad: &mut Pad| pad.select(pad.generation, PadAction::Guide, revoked.clone());
        assert!(!select(&mut pad));
        assert!(pad.observe(first, true).is_none());
        let token = pad.generation;
        assert!(select(&mut pad));
        assert!(pad.observe(first, false).is_none());
        assert_eq!(pad.observe(first, true), Some(PadAction::Guide));
        assert!(pad.observe(first, true).is_none());
        assert!(select(&mut pad));
        assert!(pad.observe(second, true).is_none());
        assert!(!pad.select(token, PadAction::Guide, revoked.clone()));
        assert!(select(&mut pad));
        pad.pending.as_mut().unwrap().0 -= Duration::from_secs(3);
        assert!(pad.observe(second, true).is_none());
        assert!(select(&mut pad));
        revoked.store(true, Ordering::Release);
        assert!(pad.observe(second, true).is_none());
    }

    #[test]
    fn user_offsets_only_select_values_in_the_original_typed_range() {
        let mut field = LiveField {
            owner: "core.video-draw.demo".into(), contract: "video-draw/1".into(),
            key: "strength".into(), value: json!(2), revision: "1".into(),
            spec: serde_json::from_value(json!({"key":"strength","label":"Strength","kind":"integer","min":-2,"max":8,"default":2})).unwrap(),
        };
        assert_eq!(options(&field), Some((json!([-2, 8]), 4)));
        assert_eq!(value(&field, 10), Some(json!(8)));
        assert_eq!(value(&field, 0), Some(json!(-2)));
        assert_eq!(value(&field, 4), None);
        assert_eq!(value(&field, 11), None);
        field.spec.max = Some(i64::MAX);
        assert_eq!(options(&field), None);
        field.spec.kind = "choice".into();
        field.spec.choices = vec!["Off".into(), "Fast".into(), "Balanced".into()];
        field.value = json!("Fast");
        assert_eq!(
            options(&field),
            Some((json!(["Off", "Fast", "Balanced"]), 1))
        );
        assert_eq!(value(&field, 2), Some(json!("Balanced")));
        assert_eq!(value(&field, 3), None);
        field.spec.kind = "boolean".into();
        field.value = json!(true);
        assert_eq!(options(&field), Some((Value::Null, 1)));
        assert_eq!(value(&field, 0), Some(json!(false)));
        assert_eq!(value(&field, 2), None);
    }
}
