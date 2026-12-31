//! Route a declared shortcut without putting the controller and overlay
//! in the same worker. A keyboard-only panel uses private notifications.
//! A panel with its own hook keeps exclusive ownership of its actions.
use super::*;
use streaming_client_input::policy::{MenuGesture, MenuShortcut};

pub(crate) struct Binding {
    pub(crate) suffix: String,
    pub(crate) image: [u8; 32],
    pub(crate) shortcut: MenuShortcut,
    pub(crate) companion: bool,
    pub(crate) current: Current,
}

pub(crate) struct Keyboard {
    binding: Binding,
    generation: u64,
    review: Review,
    gestures: [MenuGesture; 16],
    peer: Weak<Lease>,
    seen: u64,
}

enum Review {
    New,
    Waiting(launcher::Question),
    Open(Arc<Lease>),
    Shared(Arc<AtomicBool>),
    Closed,
}

impl Keyboard {
    pub(crate) fn new(binding: Binding) -> Self {
        Self {
            binding,
            generation: fields::generation(),
            review: Review::New,
            gestures: Default::default(),
            peer: Weak::new(),
            seen: 0,
        }
    }

    pub(crate) fn active(&mut self, nav: &Navigation) -> bool {
        if matches!(self.review, Review::New | Review::Waiting(_)) {
            let Some(launcher) = launcher::current() else {
                return false;
            };
            self.review(nav, &launcher);
        }
        self.lease().is_some()
    }

    fn lease(&self) -> Option<Arc<Lease>> {
        match &self.review {
            Review::Open(lease) if lease.current() => Some(lease.clone()),
            Review::Shared(revoked)
                if !revoked.load(Ordering::Acquire) && (self.binding.current)() =>
            {
                self.peer.upgrade().filter(|lease| lease.current())
            }
            _ => None,
        }
    }

    // A publisher cannot turn a declined or player-one-only approval into
    // shared navigation. Never keep a hook alive, or follow a replacement
    // after a review has started.
    fn shared_owner(&mut self, nav: &Navigation) -> bool {
        if let Some(lease) = self.peer.upgrade() {
            return lease.current();
        }
        let epoch = nav.epoch.load(Ordering::Acquire);
        if self.seen == epoch {
            return false;
        }
        let Ok(slots) = nav.leases.try_lock() else {
            return false;
        };
        self.seen = epoch;
        let Some(lease) = slots.iter().filter_map(Weak::upgrade).find(|lease| {
            lease.menu_focus == MenuFocus::All
                && !lease.synchronous
                && lease.suffix == self.binding.suffix
                && lease.image == Some(self.binding.image)
                && lease.current()
        }) else {
            return false;
        };
        self.peer = Arc::downgrade(&lease);
        true
    }

    fn review(&mut self, nav: &Navigation, launcher: &Arc<launcher::Launcher>) {
        if launcher.revoked.load(Ordering::Acquire)
            || self.generation != fields::generation()
            || !(self.binding.current)()
        {
            self.review = Review::Closed;
            return;
        }
        // Input sampling can start before the launcher's hello arrives.
        // A missing hello and a busy confirmation slot are both retryable.
        if !launcher.active() {
            return;
        }
        match &self.review {
            Review::New => {
                if self.binding.companion && !self.shared_owner(nav) {
                    return;
                }
                if let Some(question) = launcher.ask_panel_keys(&self.binding) {
                    self.review = Review::Waiting(question);
                }
            }
            Review::Waiting(question) => {
                let Some(allowed) = question.panel_keys(self.binding.companion) else {
                    return;
                };
                self.review = Review::Closed;
                if !allowed {
                    return;
                }
                if self.binding.companion {
                    if self.peer.upgrade().is_some_and(|lease| lease.current()) {
                        self.review = Review::Shared(launcher.revoked.clone());
                    }
                } else if let Some(lease) = nav.register(
                    &self.binding.suffix,
                    Some(self.binding.image),
                    launcher.revoked.clone(),
                    self.binding.current.clone(),
                    None,
                    MenuFocus::All,
                ) && lease.generation == self.generation
                    && lease.current()
                {
                    self.review = Review::Open(lease);
                }
            }
            _ => (),
        }
    }

    fn owns(&self, panel: &Panel) -> bool {
        panel.focus && panel.name == self.binding.suffix && panel.image == Some(self.binding.image)
    }

    pub(super) fn detach(&mut self, slot: usize) {
        self.gestures[slot] = MenuGesture::default();
    }

    pub(crate) fn adjust(&mut self, pads: &mut Pads, focused: bool, panel: Option<&Panel>) -> bool {
        let Some(lease) = self.lease() else {
            return false;
        };
        let now_ms = lease.now();
        let fresh = now_ms.saturating_sub(lease.heartbeat.load(Ordering::Acquire)) <= EXPIRY_MS;
        if !focused || !lease.current() || panel.is_some_and(|p| !self.owns(p)) {
            self.gestures = Default::default();
            return false;
        }
        let mut consumed = false;
        let mut toggle = false;
        // A controller with a companion hook already supplies the opener
        // for player one. Its long-hold disconnect must reach the game client.
        let first = usize::from(self.binding.companion);
        for (gesture, pad) in self.gestures.iter_mut().zip(pads.iter_mut()).skip(first) {
            let Some((buttons, _)) = pad else {
                *gesture = MenuGesture::default();
                continue;
            };
            if !fresh {
                let held = gesture.after_gap(now_ms, *buttons);
                consumed |= held != *buttons;
                *buttons = held;
                continue;
            }
            let step = gesture.sample(self.binding.shortcut, now_ms, *buttons, panel.is_some());
            toggle |= step.toggle;
            consumed |= *buttons != step.buttons;
            *buttons = step.buttons;
        }
        if toggle {
            // For the keyboard observer the opener itself is a toggle.
            lease.push(if self.binding.companion && panel.is_some() {
                BACK_EVENT
            } else {
                OPEN_EVENT
            });
        }
        consumed
    }

    pub(crate) fn deliver(&self, mut offer: impl FnMut(&str, &str) -> bool) -> bool {
        if matches!(self.review, Review::Shared(_)) {
            // Only the hook can drain its queue or renew its heartbeat.
            return self.lease().is_some();
        }
        let Review::Open(lease) = &self.review else {
            return false;
        };
        let Some(actions) = lease.read() else {
            return false;
        };
        actions
            .into_iter()
            .all(|action| lease.current() && offer(&self.binding.suffix, action))
    }

    pub(crate) fn retire(&mut self) {
        self.review = Review::Closed;
    }

    #[cfg(test)]
    pub(crate) fn approve(&mut self, nav: &Navigation) {
        let launcher = Arc::new(launcher::Launcher::default());
        assert!(launcher.receive("viewer hello 0123456789abcdef0123456789abcdef"));
        self.review(nav, &launcher);
        assert!(launcher.receive(if self.binding.companion {
            "viewer 1 allow-panel-shortcut"
        } else {
            "viewer 1 allow-panel-keys"
        }));
        self.review(nav, &launcher);
        assert!(self.active(nav));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn binding(live: Arc<AtomicBool>) -> Keyboard {
        Keyboard::new(Binding {
            suffix: ".test".into(),
            image: [7; 32],
            shortcut: MenuShortcut::Four,
            companion: false,
            current: Arc::new(move || live.load(Ordering::Acquire)),
        })
    }

    fn paired() -> Arc<launcher::Launcher> {
        let owner = Arc::new(launcher::Launcher::default());
        assert!(owner.receive("viewer hello 0123456789abcdef0123456789abcdef"));
        owner
    }

    fn pads(index: usize, mask: u32) -> Pads {
        let mut pads = [None; 16];
        pads[index] = Some((mask, 0));
        pads
    }

    #[test]
    fn only_the_dedicated_approval_can_enable_keys() {
        let nav = Navigation::default();
        for answer in [
            "deny",
            "allow",
            "allow-focus",
            "allow-controllers",
            "applied",
        ] {
            let owner = paired();
            let mut keys = binding(Arc::new(true.into()));
            keys.review(&nav, &owner);
            assert!(matches!(keys.review, Review::Waiting(_)));
            owner.receive("viewer 2 allow-panel-keys");
            keys.review(&nav, &owner);
            assert!(matches!(keys.review, Review::Waiting(_)));
            assert!(owner.receive(&format!("viewer 1 {answer}")));
            keys.review(&nav, &owner);
            assert!(matches!(keys.review, Review::Closed));
            assert!(!keys.adjust(&mut pads(0, 0x330), true, None));
            assert!(!keys.deliver(|_, _| panic!("no route")));
        }
    }

    #[test]
    fn paired_approval_waits_for_hello_and_the_active_review() {
        let owner = Arc::new(launcher::Launcher::default());
        let nav = Navigation::default();
        let mut keys = binding(Arc::new(true.into()));
        keys.review(&nav, &owner);
        assert!(matches!(keys.review, Review::New));
        assert!(owner.receive("viewer hello 0123456789abcdef0123456789abcdef"));
        let other = owner.ask_panel_keys(&keys.binding).unwrap();
        keys.review(&nav, &owner);
        assert!(matches!(keys.review, Review::New));
        drop(other);
        keys.review(&nav, &owner);
        assert!(owner.receive("viewer 2 allow-panel-keys"));
        keys.review(&nav, &owner);
        assert!(keys.active(&nav));
        assert!(!keys.adjust(&mut pads(15, 0), true, None));
        assert!(keys.adjust(&mut pads(15, 0x330), true, None));
        assert!(owner.receive("viewer revoke"));
        assert!(!keys.active(&nav));
        assert!(!keys.deliver(|_, _| panic!("queued action survived revoke")));
    }

    #[test]
    fn changed_selection_or_generation_cannot_inherit_an_answer() {
        let nav = Navigation::default();
        for change_selection in [true, false] {
            let owner = paired();
            let live = Arc::new(AtomicBool::new(true));
            let mut keys = binding(live.clone());
            keys.review(&nav, &owner);
            assert!(owner.receive("viewer 1 allow-panel-keys"));
            if change_selection {
                live.store(false, Ordering::Release);
            } else {
                keys.generation = keys.generation.wrapping_sub(1);
            }
            keys.review(&nav, &owner);
            assert!(matches!(keys.review, Review::Closed));
        }
    }

    #[test]
    fn covered_stale_or_replaced_panels_receive_no_gestures() {
        let nav = Navigation::default();
        let live = Arc::new(AtomicBool::new(true));
        let mut keys = binding(live.clone());
        keys.approve(&nav);
        let other = Panel {
            name: ".test".into(),
            image: Some([9; 32]),
            focus: true,
            ..Default::default()
        };
        for (focused, panel) in [(true, Some(&other)), (false, None)] {
            keys.adjust(&mut pads(0, 0), true, None);
            let mut sample = pads(0, 0x330);
            assert!(!keys.adjust(&mut sample, focused, panel));
            assert!(!keys.adjust(&mut sample, true, None));
            assert_eq!(sample, pads(0, 0x330));
        }
        let Review::Open(lease) = &mut keys.review else {
            panic!()
        };
        lease.heartbeat.store(0, Ordering::Release);
        std::thread::sleep(Duration::from_millis(EXPIRY_MS + 1));
        assert!(!keys.adjust(&mut pads(0, 0), true, None));
        assert!(keys.deliver(|_, _| panic!("stale action")));
        assert!(!keys.adjust(&mut pads(0, 0x330), true, None));
        keys.adjust(&mut pads(0, 0), true, None);
        assert!(keys.adjust(&mut pads(0, 0x330), true, None));
        live.store(false, Ordering::Release);
        assert!(!keys.deliver(|_, _| panic!("worker gone")));
    }

    #[test]
    fn one_panel_cannot_have_both_a_hook_and_a_keyboard_owner() {
        let nav = Navigation::default();
        let hook = || {
            nav.grant(
                "core.session-hooks.test",
                Some([7; 32]),
                Default::default(),
                Arc::new(|| true),
                &BTreeSet::from([Grant::Navigation]),
                MenuFocus::All,
            )
        };
        let first = hook().unwrap();
        let owner = paired();
        let mut keys = binding(Arc::new(true.into()));
        keys.review(&nav, &owner);
        assert!(owner.receive("viewer 1 allow-panel-keys"));
        keys.review(&nav, &owner);
        assert!(matches!(keys.review, Review::Closed));
        drop(first);
        let mut new = binding(Arc::new(true.into()));
        new.approve(&nav);
        assert!(hook().is_none());
        new.retire();
        assert!(hook().is_some());
    }
    #[test]
    fn supplemental_shortcuts_use_only_the_same_approved_shared_hook() {
        let nav = Navigation::default();
        let mut keys = binding(Arc::new(true.into()));
        keys.binding.companion = true;
        let owner = paired();
        let grant = |name, image, scope| {
            nav.grant(
                name,
                Some(image),
                owner.revoked.clone(),
                Arc::new(|| true),
                &BTreeSet::from([Grant::Navigation]),
                scope,
            )
            .unwrap()
        };
        let _wrong = grant("core.session-hooks.test", [9; 32], MenuFocus::All);
        let _other = grant("core.session-hooks.other", [7; 32], MenuFocus::All);
        let player = grant("core.session-hooks.test", [7; 32], MenuFocus::PlayerOne);
        keys.review(&nav, &owner);
        assert!(matches!(keys.review, Review::New));
        drop(player);
        let shared = grant("core.session-hooks.test", [7; 32], MenuFocus::All);
        keys.review(&nav, &owner);
        assert!(owner.receive("viewer 1 allow-panel-shortcut"));
        keys.review(&nav, &owner);
        assert!(keys.active(&nav));
        let mut sample = pads(0, 0);
        sample[1] = Some((0, 0));
        assert!(!keys.adjust(&mut sample, true, None));
        sample[0] = Some((0x330, 0));
        sample[1] = Some((0x330, 0));
        assert!(keys.adjust(&mut sample, true, None));
        assert_eq!(sample[0], Some((0x330, 0)));
        assert_eq!(sample[1], Some((0, 0)));
        assert!(keys.deliver(|_, _| panic!("a hook must never receive keyboard events")));
        assert_eq!(shared.read().unwrap(), ["open"]);
        drop(shared);
        let _replacement = grant("core.session-hooks.test", [7; 32], MenuFocus::All);
        assert!(!keys.active(&nav));
        assert!(!keys.adjust(&mut pads(1, 0x330), true, None));
    }

    #[test]
    fn a_new_attachment_cannot_finish_a_previous_devices_shortcut() {
        let nav = Navigation::default();
        let mut keys = binding(Arc::new(true.into()));
        keys.binding.shortcut = MenuShortcut::Pair;
        keys.approve(&nav);
        let mut cursor = Cursor::default();
        let mut tokens = [0; 16];
        tokens[0] = 1;
        tokens[15] = 2;
        cursor.attachments(tokens, Some(&mut keys));
        let mut sample = pads(0, 0);
        sample[15] = Some((0, 0));
        keys.adjust(&mut sample, true, None);
        cursor.route_pads(&nav, true, None, &sample, None);
        sample[0] = Some((0x10, 0));
        sample[15] = Some((0x10, 0));
        assert!(keys.adjust(&mut sample, true, None));
        tokens[15] = 3;
        cursor.attachments(tokens, Some(&mut keys));
        assert!(!keys.adjust(&mut pads(15, 0x30), true, None));
        assert_eq!(
            cursor.route_pads(&nav, true, None, &pads(15, OPEN), None)[15],
            0
        );
        assert!(keys.deliver(|_, _| panic!("inherited a held shortcut")));
        cursor.attachments(tokens, Some(&mut keys));
        cursor.route_pads(&nav, true, None, &pads(15, 0), None);
        assert_eq!(
            cursor.route_pads(&nav, true, None, &pads(15, OPEN), None)[15],
            OPEN
        );
        let mut events = Vec::new();
        assert!(keys.deliver(|_, action| {
            events.push(action.to_owned());
            true
        }));
        assert_eq!(events, ["open"]);
        tokens[15] = 4;
        cursor.attachments(tokens, Some(&mut keys));
        assert_eq!(
            cursor.route_pads(&nav, true, None, &pads(15, OPEN), None)[15],
            0
        );
    }

    #[test]
    fn revoking_the_shortcut_alone_cannot_consume_input_for_a_live_hook() {
        let owner = paired();
        let nav = Navigation::default();
        let hook = nav
            .grant(
                "core.session-hooks.test",
                Some([7; 32]),
                Default::default(),
                Arc::new(|| true),
                &BTreeSet::from([Grant::Navigation]),
                MenuFocus::All,
            )
            .unwrap();
        let mut keys = binding(Arc::new(true.into()));
        keys.binding.companion = true;
        keys.review(&nav, &owner);
        assert!(owner.receive("viewer 1 allow-panel-shortcut"));
        keys.review(&nav, &owner);
        assert!(keys.active(&nav));
        keys.adjust(&mut pads(0, 0), true, None);
        owner.revoked.store(true, Ordering::Release);
        assert!(!keys.active(&nav));
        let mut sample = pads(0, 0x330);
        assert!(!keys.adjust(&mut sample, true, None));
        assert_eq!(sample, pads(0, 0x330));
        assert!(hook.read().unwrap().is_empty());
    }

    #[test]
    fn a_keyboard_answer_cannot_change_secondary_controller_behavior() {
        let owner = paired();
        let nav = Navigation::default();
        let _hook = nav
            .grant(
                "core.session-hooks.test",
                Some([7; 32]),
                owner.revoked.clone(),
                Arc::new(|| true),
                &BTreeSet::from([Grant::Navigation]),
                MenuFocus::All,
            )
            .unwrap();
        let mut keys = binding(Arc::new(true.into()));
        keys.binding.companion = true;
        keys.review(&nav, &owner);
        assert!(owner.receive("viewer 1 allow-panel-keys"));
        keys.review(&nav, &owner);
        assert!(matches!(keys.review, Review::Closed));
    }
}
