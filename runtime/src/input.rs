//! Controller capture and report delivery are separate session-local providers.
#[cfg(test)]
use std::time::Duration;
use std::time::Instant;
use streaming_client_input::policy;
#[cfg(sdl_controllers)]
mod feedback;
#[cfg(sdl_controllers)]
pub(crate) mod haptics;
#[cfg(any(target_os = "linux", windows, target_os = "macos"))]
pub(crate) mod profile;
#[cfg(sdl_controllers)]
mod session_output;
#[cfg(sdl_controllers)]
pub(crate) use session_output::protocol_route;
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize)]
#[repr(C)]
pub struct Pad {
    buttons: u32,
    lt: u8,
    rt: u8,
    lx: i16,
    ly: i16,
    rx: i16,
    ry: i16,
}
pub use streaming_client_plugins::FaceMap;
/// Gamepad behavior for one session. Windows defaults to Xbox emulation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(not(windows), derive(Default))]
pub struct ControllerOptions {
    /// Swap A/B and X/Y. Mutually exclusive with a signed or managed map.
    pub swap_face_buttons: bool,
    /// Force Xbox controller emulation for the default slot.
    pub force: bool,
    pub background: bool,
    pub mouse: bool,
}

#[cfg(windows)]
impl Default for ControllerOptions {
    fn default() -> Self {
        Self {
            swap_face_buttons: false,
            force: true,
            background: false,
            mouse: false,
        }
    }
}

impl ControllerOptions {
    pub fn parse(s: &str) -> Option<Self> {
        let p = s.split(',').collect::<Vec<_>>();
        let [swap, force, bg, mouse] = *p.as_slice() else {
            return None;
        };
        if p.iter().any(|v| !matches!(*v, "0" | "1")) {
            return None;
        }
        Some(Self {
            swap_face_buttons: swap == "1",
            force: force == "1",
            background: bg == "1",
            mouse: mouse == "1",
        })
    }
}

#[derive(Clone, Copy, Default)]
pub struct Intent {
    pub face_map: Option<FaceMap>,
    // Keep the user's local menu convention separate from any additional
    // gameplay permutation composed during plugin selection.
    #[cfg(sdl_controllers)]
    swap_menu_faces: bool,
    pub force: bool,
    native_slot: bool,
    pub background: bool,
    pub mouse: bool,
}
impl Intent {
    fn force_xbox(self) -> bool {
        self.force && !self.native_slot
    }

    #[cfg(test)]
    pub fn parse(s: &str) -> Option<Self> {
        ControllerOptions::parse(s).map(Into::into)
    }
}

impl From<ControllerOptions> for Intent {
    fn from(options: ControllerOptions) -> Self {
        Self {
            face_map: options.swap_face_buttons.then_some(FaceMap::SWAP),
            #[cfg(sdl_controllers)]
            swap_menu_faces: options.swap_face_buttons,
            force: options.force,
            native_slot: false,
            background: options.background,
            mouse: options.mouse,
        }
    }
}

#[cfg(any(sdl_controllers, test))]
mod sdl;
#[cfg(all(target_os = "linux", sdl_controllers))]
pub(crate) use sdl::dualsense_lx::MODULE as DUALSENSE_GUARD;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Family {
    #[default]
    Unknown,
    Xbox,
    PlayStation,
    Nintendo,
    Steam,
}

// GameStream button flags and controller capability from Limelight.h.
const STANDARD_BUTTONS: u32 = 0xf3ff;
const DUAL_TOUCHPAD: u16 = 0x100;
const TOUCHPAD_CLICK: u32 = 0x10_0000;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Contact {
    x: f32,
    y: f32,
    pressure: f32,
}

#[derive(Clone, Copy, Default)]
struct Touchpad {
    // SDL joystick instance ID, so switching pads cannot turn one pad's
    // held finger into a move from a different pad.
    device: i32,
    fingers: [Option<Contact>; 2],
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Touch {
    Down(Contact),
    Move(Contact),
    Up(Contact),
}

#[derive(Clone, Copy)]
struct Attributes {
    len: u32,
    bytes: [u8; 256],
}

#[derive(Clone, Copy, Default)]
pub struct Feedback {
    attachment: u32,
    caps: u16,
    buttons: u32,
    attributes: Option<Attributes>,
    details: Option<crate::plugins::native::extra::Details>,
    speaker_owner: u64,
    motion: [Option<[f32; 3]>; 2],
    battery: Option<(u8, u8)>,
}

#[derive(Clone, Copy, Default, PartialEq, serde::Serialize)]
pub struct IndexedPad {
    family: u8,
    battery_supported: bool,
    state: Pad,
    battery: Option<(u8, u8)>,
    // Keep host-only attachment tokens out of protocol event payloads.
    #[serde(skip)]
    snapshot: Option<streaming_client_plugins::native::extra::PadSnapshot>,
}
#[derive(Clone, Copy, Default)]
pub struct Sample {
    additional: [Option<IndexedPad>; 15],
    second: Option<Touchpad>,
    primary: Option<Pad>,
    family: Family,
    // Slot bitmap from the local owner, never a mapper or a feedback capability.
    dualsense: u16,
    touchpad: Option<Touchpad>,
    feedback: Feedback,
    disconnect: bool,
    forward: bool,
    suppress_shortcuts: bool,
    // The trusted device owner has routed player one to a focused panel.
    // Other slots require a separate shared navigation approval.
    menu_captured: bool,
    menu_all: bool,
    // Focus of the playback window, independent of background forwarding.
    controls_focused: bool,
    // Physical attachment and buttons from the trusted owner only. Never
    // derive launcher gestures from a provider response or a feedback ID.
    controls_source: (u32, u32),
    // Same-image local request, never a network controller button.
    menu_request: Option<[u8; 32]>,
    // Primary-only input backends can still observe local chords on other
    // physical pads. Never combine buttons across devices.
    local_graph_down: u16,
    local_graph_any: u16,
    graph: Option<GraphState>,
}

const GRAPH_CHORD: u32 = 0x4320; // Select + L1 + R1 + X, before face remapping.

#[cfg(any(sdl_controllers, test))]
#[derive(Default)]
struct ControlsGesture {
    token: u32,
    armed: bool,
    captured: bool,
}

#[cfg(any(sdl_controllers, test))]
impl ControlsGesture {
    fn update(
        &mut self,
        (token, buttons): (u32, u32),
        focused: bool,
        eligible: bool,
        open: impl FnOnce() -> bool,
    ) -> bool {
        const CHORD: u32 = 0x4030; // Start + Back + X
        if !focused {
            // Unfocused snapshots can be neutral even while the user is
            // still holding the opener in the launcher.
            self.armed = false;
            return self.captured && token == self.token;
        }
        if token == 0 || self.token != token {
            self.token = token;
            self.captured = false;
            self.armed = false;
        }
        if buttons & CHORD == 0 {
            self.captured = false;
            self.armed = token != 0 && eligible;
        } else if !eligible {
            self.armed = false;
        } else if self.armed && buttons == CHORD {
            self.armed = false;
            self.captured = open();
        }
        self.captured
    }
}

#[derive(Clone, Copy, Default)]
struct GraphState {
    held: u16,
    local: u16,
    edge: bool,
}

impl Pad {
    #[cfg(any(target_os = "linux", windows))]
    fn take_menu_request(&mut self) -> bool {
        const REQUEST: u32 = 1 << 30; // STREAMING_PAD_REQUEST_MENU
        let requested = self.buttons & REQUEST != 0;
        self.buttons &= !REQUEST;
        requested
    }

    #[cfg(any(target_os = "linux", windows, target_os = "macos"))]
    pub(crate) fn valid_mapping(&self) -> bool {
        // No guide button, reserved bits or undocumented controller actions.
        self.buttons & !(STANDARD_BUTTONS | 0x3f0000) == 0
    }

    fn cooperate(&mut self, slot: u8, hooks: &crate::participation::ViewerHooks) {
        let mut value = crate::participation::Controller {
            buttons: self.buttons,
            lt: self.lt,
            rt: self.rt,
            lx: self.lx,
            ly: self.ly,
            rx: self.rx,
            ry: self.ry,
        };
        hooks.controller(slot, &mut value);
        *self = Self {
            buttons: value.buttons,
            lt: value.lt,
            rt: value.rt,
            lx: value.lx,
            ly: value.ly,
            rx: value.rx,
            ry: value.ry,
        };
    }
}

impl Sample {
    #[cfg(any(sdl_controllers, test))]
    fn route_menu(
        &mut self,
        cursor: &mut crate::viewer::navigation::Cursor,
        viewer: &crate::viewer::Viewer,
        focused: bool,
        panel: Option<&crate::desktop::Panel>,
        #[cfg(all(sdl_controllers, any(target_os = "linux", windows)))] keyboard: Option<
            &mut crate::viewer::navigation::keyboard::Keyboard,
        >,
    ) {
        let mut pads = [None; 16];
        let read = |p: Pad| (p.buttons, p.ly);
        pads[0] = self.primary.map(read);
        for (dst, pad) in pads[1..].iter_mut().zip(&self.additional) {
            *dst = pad.map(|p| read(p.state));
        }
        let mut enabled = focused && self.forward && !self.suppress_shortcuts;
        #[cfg(all(sdl_controllers, any(target_os = "linux", windows)))]
        if let Some(keys) = keyboard {
            // Retain the original samples for all existing leases. Only
            // the approved keyboard panel sees a generated toggle. A
            // delayed tap is replayed solely into the gameplay report.
            let mut game = pads;
            if keys.adjust(&mut game, enabled, panel) {
                if self.disconnect && pads.iter().flatten().any(|p| policy::disconnect(p.0)) {
                    self.disconnect = game.iter().flatten().any(|p| policy::disconnect(p.0));
                }
                if let (Some(pad), Some((buttons, _))) = (&mut self.primary, game[0]) {
                    pad.buttons = buttons;
                }
                for (pad, adjusted) in self.additional.iter_mut().zip(&game[1..]) {
                    if let (Some(pad), Some((buttons, _))) = (pad, adjusted) {
                        pad.state.buttons = *buttons;
                    }
                }
            }
        }
        enabled &= !self.disconnect;
        let captured = cursor.route_pads(
            &viewer.navigation,
            enabled,
            panel,
            &pads,
            self.menu_request.take(),
        );
        self.menu_captured = cursor.capture_pad;
        self.menu_all = cursor.capture_all;
        if !self.menu_all {
            for (pad, consumed) in self.additional.iter_mut().zip(&captured[1..]) {
                if let Some(pad) = pad {
                    pad.state.buttons &= !consumed;
                }
            }
        }
        if let Some(primary) = self.primary.as_mut() {
            // Keep the host graph chord visible to reserve_graph() on the
            // full-capture path. Suppress game reports at the final sink.
            if !self.menu_captured {
                primary.buttons &= !captured[0];
            }
        }
    }

    fn local_shortcuts(&mut self, index: usize, buttons: u32) {
        if index < 16 && buttons & GRAPH_CHORD != 0 {
            self.local_graph_any |= 1 << index;
            if buttons & GRAPH_CHORD == GRAPH_CHORD {
                self.local_graph_down |= 1 << index;
            }
        }
    }

    fn reserve_graph(&mut self, previous: GraphState) -> GraphState {
        let mut graph = GraphState {
            local: self.local_graph_down | (previous.local & self.local_graph_any),
            ..Default::default()
        };
        let mut suppress = |slot: usize, pad: &mut Pad| {
            let buttons = pad.buttons & GRAPH_CHORD;
            let mask = 1u16 << slot;
            if buttons == GRAPH_CHORD || (buttons != 0 && previous.held & mask != 0) {
                graph.held |= mask;
                pad.buttons &= !GRAPH_CHORD;
            }
        };
        if let Some(pad) = &mut self.primary {
            suppress(0, pad);
        }
        for (i, pad) in self.additional.iter_mut().enumerate() {
            if let Some(pad) = pad {
                suppress(i + 1, &mut pad.state);
            }
        }
        if !self.forward && self.suppress_shortcuts {
            graph.held |= previous.held;
            graph.local |= previous.local;
        }
        graph.edge = self.forward
            && !self.suppress_shortcuts
            && (graph.held & !previous.held != 0 || graph.local & !previous.local != 0);
        graph
    }
    fn contribute(&mut self, focused: bool, buttons: u32) {
        if focused && buttons != 0 {
            if self.primary.is_none() {
                self.family = Family::Xbox;
            }
            self.primary.get_or_insert_default().buttons |= buttons;
        }
    }
    fn add(&mut self, pad: Pad, family: Family, prefer: bool) {
        // Check each pad before focus suppression or remapping. Never combine
        // a chord across two devices or restrict it to the player-one pad.
        self.disconnect |= policy::disconnect(pad.buttons);
        if self.primary.is_none() || prefer {
            self.primary = Some(pad);
            self.family = family;
            self.touchpad = None;
        }
    }
}

#[cfg(all(
    test,
    sdl_controllers,
    any(target_os = "linux", all(windows, target_env = "gnu"))
))]
pub(crate) fn test_menu_report(
    pad: Pad,
    secondary: bool,
    cursor: &mut crate::viewer::navigation::Cursor,
    viewer: &crate::viewer::Viewer,
    panel: Option<&crate::desktop::Panel>,
    keys: Option<&mut crate::viewer::navigation::keyboard::Keyboard>,
) -> (u32, bool, bool) {
    let mut sample = Sample {
        forward: true,
        ..Sample::default()
    };
    if secondary {
        sample.add(Pad::default(), Family::Xbox, false);
        sample.additional[0] = Some(IndexedPad {
            state: pad,
            ..Default::default()
        });
    }
    sample.add(pad, Family::Xbox, false);
    sample.route_menu(cursor, viewer, true, panel, keys);
    (
        if secondary {
            sample.additional[0].unwrap().state.buttons
        } else {
            sample.primary.unwrap().buttons
        },
        sample.disconnect,
        sample.menu_all,
    )
}

#[derive(Clone, Copy, Default)]
pub struct LaunchPads {
    pub connected: u16,
    pub playstation: u16,
    pub dualsense: u16,
    pub haptics_pcm: bool,
}

#[cfg(any(sdl_controllers, test))]
impl Sample {
    fn launch(self, mut intent: Intent) -> (Intent, LaunchPads) {
        // A forced placeholder on the host is Xbox-compatible. Don't
        // reserve it in place of a PlayStation or Nintendo pad, even on resume.
        // Keep force for gcpersist and the final neutral report.
        intent.native_slot = matches!(
            self.family,
            Family::PlayStation | Family::Nintendo | Family::Steam
        );
        let mut pads = LaunchPads {
            connected: u16::from(intent.force || self.primary.is_some()),
            playstation: u16::from(self.family == Family::PlayStation),
            dualsense: 0,
            haptics_pcm: self.feedback.caps & streaming_compat::controller::HapticsPcm::CAPABILITY
                != 0,
        };
        for (i, pad) in self.additional.iter().enumerate() {
            if let Some(pad) = pad {
                pads.connected |= 2 << i;
                if pad.family == 2 {
                    pads.playstation |= 2 << i;
                }
            }
        }
        pads.dualsense = self.dualsense & pads.playstation & pads.connected;
        (intent, pads)
    }
}

pub trait Source {
    fn sample(&mut self) -> Sample;
}
/// Only copied pad state crosses into the transport worker. SDL2-compat's
/// device-index cache is also refreshed by SDL_PollEvent on the viewer thread.
#[cfg(any(sdl_controllers, test))]
#[derive(Clone, Default)]
pub struct PadFeed(std::sync::Arc<std::sync::Mutex<Sample>>);
#[cfg(any(sdl_controllers, test))]
impl PadFeed {
    fn new(mut initial: Sample) -> Self {
        initial.graph = Some(initial.reserve_graph(GraphState::default()));
        Self(std::sync::Arc::new(std::sync::Mutex::new(initial)))
    }
    fn publish(&self, mut next: Sample) {
        let mut current = self.0.lock().expect("pad feed");
        next.disconnect |= current.disconnect;
        let previous = current.graph.unwrap_or_default();
        let mut graph = next.reserve_graph(previous);
        // A complete down/up between two transport polls still toggles once.
        graph.edge |= previous.edge && !next.suppress_shortcuts && next.forward;
        next.graph = Some(graph);
        *current = next;
    }
}
#[cfg(any(sdl_controllers, test))]
impl Source for PadFeed {
    fn sample(&mut self) -> Sample {
        let mut current = self.0.lock().expect("pad feed");
        let sample = *current;
        current.disconnect = false;
        if let Some(graph) = &mut current.graph {
            graph.edge = false;
        }
        sample
    }
}
pub trait Sink {
    fn mouse(&mut self, _x: i16, _y: i16, _left: bool, _right: bool) {}
    fn pointer(&mut self, _event: crate::desktop::Message<'static>) -> bool {
        false
    }
    fn arrive(&mut self, family: Family, touchpad: bool, feedback: Feedback) -> bool;
    fn motion(&mut self, _kind: u8, _value: [f32; 3]) -> bool {
        true
    }
    fn battery(&mut self, _state: u8, _percent: u8) -> bool {
        true
    }
    fn touch(&mut self, _finger: u32, _event: Touch) -> bool {
        true
    }
    fn surface(&mut self, index: u8, finger: u32, event: Touch) -> bool {
        index == 0 && self.touch(finger, event)
    }
    fn slots(&mut self, _pads: &[Option<IndexedPad>; 15], _forward: bool) {}
    fn report(&mut self, state: Pad, active: bool) -> bool;
}

struct Pointer {
    attachment: u32,
    policy: policy::GamepadPointer,
    pressed: [bool; 5],
}

impl Pointer {
    fn deliver(&mut self, step: policy::PointerStep, sink: &mut impl Sink) {
        use crate::desktop::Message;
        let [x, y] = step.movement;
        if (x, y) != (0, 0) {
            sink.pointer(Message::Move { x, y });
        }
        for (index, down) in step.buttons.into_iter().enumerate() {
            let button = index as u8 + 1;
            if self.pressed[index] != down && sink.pointer(Message::Button { button, down }) {
                self.pressed[index] = down;
            }
        }
        let [x, y] = step.scroll;
        if (x, y) != (0, 0) {
            sink.pointer(Message::Scroll { x, y });
        }
    }
}

pub struct Route<S, T> {
    source: S,
    sink: T,
    live: bool,
    last: Option<Pad>,
    attachment: u32,
    announced_surfaces: u8,
    touchpad_click_announced: bool,
    surfaces: [Option<Touchpad>; 2],
    touch_failed: bool,
    last_motion: [Option<[f32; 3]>; 2],
    last_battery: Option<(u8, u8)>,
    failed: bool,
    intent: Intent,
    start: Option<Instant>,
    motion_policy: Option<policy::MotionPolicy>,
    mouse_mode: bool,
    pointer: Option<Pointer>,
    controls: Option<std::sync::Arc<crate::viewer::controls::Controls>>,
    guide: Option<(Instant, u32)>,
    graph: GraphState,
    stats_held: bool,
    stats_toggle: bool,
}
impl<S: Source, T: Sink> Route<S, T> {
    pub fn new(source: S, sink: T) -> Self {
        Self {
            source,
            sink,
            live: false,
            last: None,
            attachment: 0,
            announced_surfaces: 0,
            touchpad_click_announced: false,
            surfaces: [None; 2],
            touch_failed: false,
            last_motion: [None; 2],
            last_battery: None,
            failed: false,
            intent: Default::default(),
            start: None,
            motion_policy: if crate::plugins::authority::isolated() {
                crate::plugins::sdk_worker::Builtin::new("core.input-policy")
                    .and_then(|mut w| w.request(b"input-policy/1\n", 6))
                    .ok()
                    .and_then(|bytes| policy::MotionPolicy::parse(&bytes))
            } else {
                None
            },
            mouse_mode: false,
            pointer: None,
            controls: None,
            guide: None,
            graph: GraphState::default(),
            stats_held: false,
            stats_toggle: false,
        }
    }
    /// True means the session owner should disconnect locally, not quit the remote app.
    pub fn poll(&mut self) -> bool {
        self.poll_at(Instant::now())
    }
    pub(crate) fn install_controls(
        &mut self,
        controls: std::sync::Arc<crate::viewer::controls::Controls>,
    ) {
        self.controls = Some(controls);
    }

    // The Guide bit is never accepted from a mapper. Only the separate
    // user control can generate a single, time-limited, unmodified press.
    fn local_controls(&mut self, sample: &mut Sample, now: Instant) -> bool {
        use crate::viewer::controls::PadAction;
        let (attachment, physical) = sample.controls_source;
        if self
            .pointer
            .as_ref()
            .is_some_and(|p| p.attachment != attachment)
        {
            self.release_mouse();
        }
        let Some(controls) = &self.controls else {
            return false;
        };
        let device = sample
            .primary
            .filter(|_| attachment != 0)
            .map(|_| (attachment, self.mouse_mode));
        let ready = sample.controls_focused && sample.forward && !sample.menu_captured;
        let action = controls.poll_pad(
            device,
            ready && physical == 0 && sample.primary.is_some_and(|p| p.buttons == 0),
        );
        if controls.showing() {
            sample.menu_captured = true;
        }
        if !ready || sample.menu_captured || device.is_none() || sample.suppress_shortcuts {
            self.guide = None;
            return false;
        }
        match action {
            Some(PadAction::Guide) => {
                self.pause_mouse();
                self.guide = Some((now, attachment));
            }
            Some(PadAction::Mouse(enabled)) => {
                self.guide = None;
                self.release_mouse();
                self.mouse_mode = enabled;
                if enabled {
                    self.pointer = Some(Pointer {
                        attachment,
                        policy: Default::default(),
                        pressed: [false; 5],
                    });
                }
            }
            None => (),
        }
        if self.guide.is_some_and(|(start, token)| {
            token == attachment
                && now.saturating_duration_since(start) < std::time::Duration::from_millis(300)
        }) {
            sample.menu_captured = true;
            return true;
        }
        self.guide = None;
        false
    }
    fn poll_at(&mut self, now: Instant) -> bool {
        let mut sample = self.source.sample();
        if sample.disconnect {
            self.stop();
            return true;
        }
        self.graph = sample
            .graph
            .unwrap_or_else(|| sample.reserve_graph(self.graph));
        self.stats_toggle |= self.graph.edge;
        let family = if self.intent.force_xbox() {
            Family::Xbox
        } else {
            sample.family
        };
        // Only the selected pad is routed to player one. Focus loss sends
        // neutral while keeping that player attached.
        let guide = self.local_controls(&mut sample, now);
        let forward_primary = sample.forward && !sample.menu_captured;
        let state = sample
            .primary
            .map(|p| if forward_primary { p } else { Pad::default() });
        let touchpad = sample.touchpad.filter(|_| !self.intent.force_xbox());
        let mut feedback = if self.intent.force_xbox() && sample.family == Family::PlayStation {
            Feedback::default()
        } else {
            sample.feedback
        };
        if family == Family::Steam && touchpad.is_some() && sample.second.is_some() {
            feedback.caps |= DUAL_TOUCHPAD;
        }
        let mut state = state;
        if let Some(p) = &mut state {
            if forward_primary {
                let buttons = p.buttons;
                if let Some(map) = self.intent.face_map {
                    p.buttons = map.apply(buttons);
                }
                let frame = policy::Frame {
                    held_ns: self.start.map_or(u64::MAX, |at| {
                        now.saturating_duration_since(at)
                            .as_nanos()
                            .min(u128::from(u64::MAX - 1)) as u64
                    }),
                    buttons,
                    mapped: p.buttons,
                    lx: p.lx,
                    ly: p.ly,
                    enabled: (self.intent.mouse || self.mouse_mode).into(),
                    mouse: self.mouse_mode.into(),
                };
                let motion = match self.motion_policy {
                    Some(table) => table.apply(frame),
                    None => policy::controller(frame),
                };
                if motion.stats != 0 {
                    self.pause_mouse();
                    self.stats_toggle |= !self.stats_held && !sample.suppress_shortcuts;
                    self.stats_held = true;
                    self.release_contacts();
                    self.sink.slots(&sample.additional, false);
                    self.last_motion = [None; 2];
                    self.update(Some(Pad::default()), family, touchpad.is_some(), feedback);
                    return false;
                }
                self.start =
                    (self.intent.mouse && motion.hold != 0).then_some(self.start.unwrap_or(now));
                if (motion.mouse != 0) != self.mouse_mode {
                    if motion.mouse != 0 {
                        self.mouse_mode = true;
                    } else {
                        self.release_mouse();
                    }
                    println!(
                        "[input] controller mouse emulation {}",
                        if self.mouse_mode {
                            "enabled"
                        } else {
                            "disabled"
                        }
                    );
                }
                if self.mouse_mode {
                    if let Some(pointer) = self.pointer.as_mut() {
                        let step = pointer
                            .policy
                            .step(now, [p.lx, p.ly], [p.rx, p.ry], p.buttons);
                        pointer.deliver(step, &mut self.sink);
                    } else {
                        self.sink
                            .mouse(motion.x, motion.y, motion.left != 0, motion.right != 0);
                    }
                    *p = Pad::default();
                }
            } else {
                // Never forward a new action or count a hold release on focus loss.
                self.pause_mouse();
            }
        } else {
            self.release_mouse();
        }
        self.stats_held = false;
        // Process only real, focused reports after the reserved local chords.
        // Implicit neutral releases and placeholders must bypass every effect.
        if sample.forward
            && (!self.mouse_mode || self.pointer.is_some())
            && let Some(hooks) = crate::HOOKS.get()
        {
            if forward_primary
                && !self.mouse_mode
                && let Some(p) = &mut state
            {
                p.cooperate(0, hooks);
            }
            for (index, pad) in sample.additional.iter_mut().enumerate() {
                if !sample.menu_all
                    && let Some(p) = pad
                {
                    p.state.cooperate(index as u8 + 1, hooks);
                }
            }
        }
        // Once a game has seen player one, keep the same virtual device for
        // this stream. A physical reconnect should resume input, not make the
        // host remove and recreate the controller the game was using.
        if (self.live || self.intent.force_xbox()) && state.is_none() {
            state = Some(Pad::default());
        }
        if guide {
            state = Some(Pad {
                buttons: 0x0400,
                ..Pad::default()
            });
        }
        self.update(state, family, touchpad.is_some(), feedback);
        let forwarding = self.announced_surfaces > 0
            && self.last.is_some()
            && forward_primary
            && !self.mouse_mode;
        self.update_touch(0, touchpad.filter(|_| forwarding));
        self.update_touch(
            1,
            sample
                .second
                .filter(|_| forwarding && self.announced_surfaces > 1),
        );
        if self.live {
            self.sink.slots(
                &sample.additional,
                sample.forward && !sample.menu_all && (!self.mouse_mode || self.pointer.is_some()),
            );
        }
        if self.live && self.last.is_some() {
            self.telemetry(feedback, forward_primary && !self.mouse_mode);
        }
        false
    }
    pub fn take_stats_toggle(&mut self) -> bool {
        std::mem::take(&mut self.stats_toggle)
    }
    fn update(
        &mut self,
        state: Option<Pad>,
        family: Family,
        touchpad: bool,
        mut feedback: Feedback,
    ) {
        let ok = match state {
            Some(mut p) => {
                // A DualSense may replace the handheld after player one
                // was announced, or its touch surface may appear later.
                let late_touch = touchpad
                    && (self.announced_surfaces == 0
                        || (family == Family::PlayStation && !self.touchpad_click_announced));
                let changed = feedback.attachment != 0 && self.attachment != feedback.attachment;
                if changed && self.live {
                    self.release_contacts();
                    self.last_motion = [None; 2];
                    self.last_battery = None;
                    self.last = None;
                    if self.surfaces.iter().any(Option::is_some) {
                        return;
                    }
                }
                if !self.live || late_touch || changed {
                    // A mapped click can exist without finger tracking. Steam's
                    // two touch surfaces do not imply a Sony touchpad button.
                    if feedback.buttons == 0 {
                        feedback.buttons = STANDARD_BUTTONS;
                    }
                    if touchpad && family != Family::Steam {
                        feedback.buttons |= TOUCHPAD_CLICK;
                    }
                    if !self.sink.arrive(family, touchpad, feedback) {
                        self.warn();
                        return;
                    }
                    self.last = None;
                    self.attachment = feedback.attachment;
                    self.live = true;
                    self.announced_surfaces = if touchpad {
                        1 + u8::from(feedback.caps & DUAL_TOUCHPAD != 0)
                    } else {
                        0
                    };
                    self.touchpad_click_announced = feedback.buttons & TOUCHPAD_CLICK != 0;
                }
                if !self.touchpad_click_announced {
                    p.buttons &= !TOUCHPAD_CLICK;
                }
                if self.last == Some(p) {
                    true
                } else if self.sink.report(p, true) {
                    self.last = Some(p);
                    true
                } else {
                    false
                }
            }
            None if self.live => {
                if self.sink.report(Pad::default(), false) {
                    self.last = None;
                    self.live = false;
                    true
                } else {
                    false
                }
            }
            None => true,
        };
        if ok { self.failed = false } else { self.warn() }
    }
    fn telemetry(&mut self, feedback: Feedback, forwarding: bool) {
        for (i, (old, new)) in self.last_motion.iter_mut().zip(feedback.motion).enumerate() {
            if let Some(value) = new.filter(|_| forwarding) {
                if *old != Some(value) && self.sink.motion(i as u8 + 1, value) {
                    *old = Some(value);
                }
            } else {
                *old = None;
            }
        }
        if let Some((state, percent)) = feedback.battery {
            if self.last_battery != feedback.battery && self.sink.battery(state, percent) {
                self.last_battery = feedback.battery;
            }
        } else {
            self.last_battery = None;
        }
    }
    fn release_contacts(&mut self) {
        for surface in 0..2 {
            self.update_touch(surface, None);
        }
    }
    fn update_touch(&mut self, surface: usize, next: Option<Touchpad>) {
        let release = self.surfaces[surface]
            .is_some_and(|old| next.is_none_or(|new| old.device != new.device));
        if release && !self.send_fingers(surface, [None; 2]) {
            return;
        }
        if release {
            self.surfaces[surface] = None;
        }
        if let Some(next) = next {
            self.surfaces[surface].get_or_insert_with(|| Touchpad {
                device: next.device,
                ..Default::default()
            });
            self.send_fingers(surface, next.fingers);
        }
    }
    fn send_fingers(&mut self, surface: usize, next: [Option<Contact>; 2]) -> bool {
        let Some(current) = self.surfaces[surface].as_mut() else {
            return true;
        };
        let mut ok = true;
        for (i, (previous, new)) in current.fingers.iter_mut().zip(next).enumerate() {
            let event = match (*previous, new) {
                (old, new) if old == new => continue,
                (None, Some(contact)) => Touch::Down(contact),
                (Some(_), Some(contact)) => Touch::Move(contact),
                (Some(contact), None) => Touch::Up(contact),
                (None, None) => continue,
            };
            if self.sink.surface(surface as u8, i as u32, event) {
                *previous = new;
            } else {
                ok = false;
            }
        }
        if !ok && !self.touch_failed {
            crate::incident::warn(
                "input.touch",
                "Controller touchpad update not delivered",
                "Transport did not accept a touch event",
                "Retrying while connected",
            );
        }
        self.touch_failed = !ok;
        ok
    }
    fn warn(&mut self) {
        if !self.failed {
            crate::incident::warn(
                "input.report",
                "Controller update not delivered",
                "Transport did not accept controller arrival or state",
                "Retrying while connected",
            );
            self.failed = true;
        }
    }
    fn pause_mouse(&mut self) {
        if let Some(pointer) = self.pointer.as_mut() {
            pointer.policy = Default::default();
            pointer.deliver(Default::default(), &mut self.sink);
        } else if self.mouse_mode {
            self.sink.mouse(0, 0, false, false);
        }
        self.start = None;
    }
    fn release_mouse(&mut self) {
        self.pause_mouse();
        self.pointer = None;
        self.mouse_mode = false;
    }
    pub fn stop(&mut self) {
        self.guide = None;
        if let Some(controls) = &self.controls {
            controls.poll_pad(None, false);
        }
        self.release_mouse();
        self.release_contacts();
        self.sink.slots(&[None; 15], false);
        // A zero active mask asks the host to remove the device explicitly.
        // If persistence was requested at launch, just release held inputs
        // and let the host decide whether to retain the device at teardown.
        self.update(
            (self.live && self.intent.force).then_some(Pad::default()),
            Family::Unknown,
            false,
            Feedback::default(),
        );
    }
}
#[cfg(sdl_controllers)]
mod session_pads {
    use crate::session::extended::{self, input as ext_pad};
    fn set_state(p: &Pad, player: u8, mask: u16) -> bool {
        if extended::active() {
            ext_pad::state(
                player,
                mask,
                p.buttons,
                [p.lt, p.rt],
                [p.lx, p.ly, p.rx, p.ry],
            )
        } else {
            unsafe { ml_pad_send(p, player, mask) == 0 }
        }
    }
    fn set_battery(player: u8, state: u8, percent: u8) -> bool {
        if extended::active() {
            ext_pad::battery(player, state, percent)
        } else {
            unsafe { ml_pad_slot_battery(player, state, percent) == 0 }
        }
    }
    fn set_motion(player: u8, kind: u8, [x, y, z]: [f32; 3]) -> bool {
        if extended::active() {
            ext_pad::motion(player, kind, [x, y, z])
        } else {
            // SAFETY: scalar values for the trusted host-assigned slot.
            unsafe { ml_pad_motion(player, kind, x, y, z) == 0 }
        }
    }

    fn set_touch(player: u8, surface: u8, finger: u32, event: Touch) -> bool {
        let (kind, contact, pressure) = match event {
            Touch::Down(c) => (1, c, c.pressure),
            Touch::Up(c) => (2, c, 0.0),
            Touch::Move(c) => (3, c, c.pressure),
        };
        if extended::active() {
            ext_pad::touch(
                player,
                surface,
                kind,
                finger,
                [contact.x, contact.y, pressure],
            )
        } else {
            // SAFETY: no references cross into the transport.
            unsafe {
                ml_pad_touch(
                    player, surface, kind, finger, contact.x, contact.y, pressure,
                ) == 0
            }
        }
    }

    // Commit only samples that the transport accepted. Release every held
    // finger before detaching a slot or assigning a new physical controller.
    pub(super) fn slot_telemetry(
        previous: &mut IndexedPad,
        next: Option<&IndexedPad>,
        mut motion: impl FnMut(u8, [f32; 3]) -> bool,
        mut touch: impl FnMut(u8, u32, Touch) -> bool,
    ) -> bool {
        let current = next.and_then(|p| p.snapshot).unwrap_or_default();
        if previous.snapshot.is_none() && current.token == 0 {
            return true;
        }
        let last = previous.snapshot.get_or_insert_default();
        if current.token != 0 {
            last.token = current.token;
        }
        let mut ok = true;
        for i in 0..2 {
            let mask = 1 << i;
            if current.motion & mask == 0 {
                last.motion &= !mask;
            } else if last.motion & mask == 0 || last.sensor[i] != current.sensor[i] {
                if motion(i as u8 + 1, current.sensor[i]) {
                    last.motion |= mask;
                    last.sensor[i] = current.sensor[i];
                } else {
                    ok = false;
                }
            }
            for j in 0..2 {
                let mask = 1 << j;
                let before = last.fingers[i] & mask != 0;
                let after = current.fingers[i] & mask != 0;
                let point = |[x, y, pressure]: [f32; 3]| Contact { x, y, pressure };
                let event = match (before, after) {
                    (false, false) => continue,
                    (true, false) => Touch::Up(point(last.contact[i][j])),
                    (false, true) => Touch::Down(point(current.contact[i][j])),
                    (true, true) if last.contact[i][j] != current.contact[i][j] => {
                        Touch::Move(point(current.contact[i][j]))
                    }
                    _ => continue,
                };
                if touch(i as u8, j as u32, event) {
                    last.fingers[i] = (last.fingers[i] & !mask) | (current.fingers[i] & mask);
                    last.contact[i][j] = current.contact[i][j];
                } else {
                    ok = false;
                }
            }
        }
        ok
    }
    fn attach(player: u8, mask: u16, family: u8, caps: u16) -> bool {
        if extended::active() {
            ext_pad::arrive(
                player,
                mask,
                family,
                0xf3ff
                    | if caps & 8 != 0 && family != 4 {
                        TOUCHPAD_CLICK
                    } else {
                        0
                    },
                caps,
                0,
                None,
            )
        } else {
            unsafe { ml_pad_attach_slot(player, mask, family, caps) == 0 }
        }
    }
    use super::*;
    use crate::{
        control::Result,
        plugins::native::{Controller, Controllers, Factory, Instance},
    };
    unsafe extern "C" {
        #[cfg(windows)]
        fn ml_pad_is_foreground() -> i32;
        #[cfg(windows)]
        fn ml_pad_read(p: *mut Pad) -> u32;
        #[cfg(any(target_os = "linux", windows, target_os = "macos"))]
        fn streaming_external_input_focus(enabled: i32);
        #[cfg(any(target_os = "linux", windows, target_os = "macos"))]
        fn streaming_external_input_primary() -> u64;
        fn ml_pad_attribute_size(family: u8, caps: u16) -> i32;
        fn ml_pad_arrive(
            mask: u16,
            family: i32,
            touchpad: i32,
            output: u16,
            speaker_owner: u64,
            buttons: u32,
            attributes: *const u8,
            length: u32,
        ) -> i32;
        fn ml_pad_touch(
            player: u8,
            surface: u8,
            event: u8,
            finger: u32,
            x: f32,
            y: f32,
            pressure: f32,
        ) -> i32;
        fn ml_pad_motion(player: u8, kind: u8, x: f32, y: f32, z: f32) -> i32;
        fn ml_pad_attach_slot(player: u8, mask: u16, family: u8, caps: u16) -> i32;
        fn ml_pad_slot_battery(player: u8, state: u8, percent: u8) -> i32;
        fn ml_pad_send(p: *const Pad, player: u8, mask: u16) -> i32;
    }
    #[cfg(windows)]
    const XINPUT_SLOTS: usize = 4;
    #[cfg(windows)]
    #[derive(Default)]
    struct XInput {
        mask: u32,
        primary: usize,
    }
    #[cfg(windows)]
    crate::plugins::builtin!(XInput, "xinput", "XInput fallback", "controller-source/1");
    #[cfg(windows)]
    pub(crate) const XINPUT_MODULE: crate::plugins::Descriptor = XInput::MODULE;
    #[cfg(windows)]
    impl XInput {
        fn read(&mut self) -> Result<(Sample, Option<&'static str>)> {
            let mut pads = [Pad::default(); XINPUT_SLOTS];
            // SAFETY: exactly one writable Pad per XInput slot.
            let mask = unsafe { ml_pad_read(pads.as_mut_ptr()) };
            if mask == 0 {
                self.mask = 0;
                return Ok((Sample::default(), None));
            }
            if mask != self.mask {
                let mut request = b"xinput/1".to_vec();
                request.push(mask.try_into()?);
                let reply = crate::plugins::sdk_worker::Builtin::new(Self::MODULE.id)?
                    .request(&request, 1)?;
                let [index] = reply.as_slice() else {
                    return Err("invalid XInput worker response".into());
                };
                if usize::from(*index) >= XINPUT_SLOTS || mask & (1 << *index) == 0 {
                    return Err("XInput worker selected an unavailable slot".into());
                }
                self.primary = usize::from(*index);
                self.mask = mask;
            }
            let mut sample = Sample::default();
            for (i, pad) in pads.into_iter().enumerate() {
                if mask & (1 << i) != 0 {
                    sample.add(pad, Family::Xbox, i == self.primary);
                    if i != self.primary {
                        sample.local_shortcuts(i, pad.buttons);
                    }
                }
            }
            Ok((sample, Some("XInput")))
        }
    }
    crate::plugins::builtin!(
        sdl::Pads,
        "sdl-gamepad",
        "SDL mapped gamepads",
        "controller-source/1"
    );
    pub(crate) const SDL_MODULE: crate::plugins::Descriptor = sdl::Pads::MODULE;

    enum Devices {
        Virtual,
        Local(Option<sdl::Pads>),
        Package(Instance<Controllers>),
        #[cfg(any(target_os = "linux", windows, target_os = "macos"))]
        Broker(Box<sdl::snapshot::Broker>),
    }
    pub type AttributeSize = fn(u8, u16) -> i32;
    pub fn gamestream_attributes(family: u8, caps: u16) -> i32 {
        unsafe { ml_pad_attribute_size(family, caps) }
    }
    #[cfg(any(target_os = "linux", windows, target_os = "macos"))]
    fn legacy_primary() -> (u32, u32) {
        // SAFETY: consume the trusted SDL snapshot once on the viewer
        // thread immediately after this source's controller poll.
        let raw = unsafe { streaming_external_input_primary() };
        let sdl = streaming_input::sdl::SdlGamepad {
            buttons: raw as u32,
            ..Default::default()
        };
        ((raw >> 32) as u32, sdl.moonlight().buttons)
    }

    #[cfg(any(target_os = "linux", windows))]
    fn take_pulse(
        pulse: &mut policy::MenuPulse,
        source: &Instance<Controllers>,
        trusted: (u32, u32),
        pad: Option<&mut Pad>,
    ) -> Option<[u8; 32]> {
        let buttons = pad.as_ref().map_or(0, |p| p.buttons);
        let shortcut = if buttons == policy::MENU_OPEN {
            source.menu_shortcut()
        } else {
            None
        };
        if pulse.translated(shortcut, trusted, buttons) {
            // Strip the synthetic input even if the paired menu is
            // disabled, denied or no longer running.
            pad?.buttons = 0;
            return source.image_digest();
        }
        None
    }

    #[cfg(all(test, any(target_os = "linux", all(windows, target_env = "gnu"))))]
    pub(crate) fn test_primary_pulse(
        pulse: &mut policy::MenuPulse,
        source: &Instance<Controllers>,
        mut pad: Pad,
    ) -> (u32, Option<[u8; 32]>) {
        let request = take_pulse(pulse, source, legacy_primary(), Some(&mut pad));
        (pad.buttons, request)
    }

    pub struct LocalPads {
        attributes: Option<AttributeSize>,
        #[cfg(any(target_os = "linux", windows))]
        pulse: policy::MenuPulse,
        #[cfg(any(target_os = "linux", windows, target_os = "macos"))]
        review: Option<sdl::snapshot::legacy::Review>,
        #[cfg(windows)]
        xinput: XInput,
        devices: Devices,
        background: bool,
        focused: bool,
        forwarding: Option<bool>,
        selected: Option<&'static str>,
        battery_failed: bool,
    }
    impl LocalPads {
        fn new(
            background: bool,
            factory: Option<Factory<Controllers>>,
            attributes: Option<AttributeSize>,
            synthetic: bool,
        ) -> Result<Self> {
            let devices = match factory {
                _ if synthetic => Devices::Virtual,
                #[cfg(any(target_os = "linux", windows, target_os = "macos"))]
                Some(factory) if factory.maps_snapshots() => Devices::Broker(Box::new(
                    sdl::snapshot::Broker::open(profile::Profile::existing()?, Some(factory))?,
                )),
                Some(factory) => Devices::Package(factory.controllers()?),
                #[cfg(any(target_os = "linux", windows, target_os = "macos"))]
                None if let Some(profile) =
                    profile::Profile::existing()?.filter(profile::Profile::customized) =>
                {
                    Devices::Broker(Box::new(sdl::snapshot::Broker::open(Some(profile), None)?))
                }
                None => Devices::Local(
                    sdl::Pads::open()
                        .map_err(|error| {
                            let outcome = if cfg!(windows) {
                                "Using XInput fallback"
                            } else {
                                "Gamepad input unavailable"
                            };
                            crate::incident::warn(
                                "input.sdl",
                                "SDL gamepad capture did not start",
                                error,
                                outcome,
                            );
                        })
                        .ok(),
                ),
            };
            Ok(Self {
                #[cfg(windows)]
                xinput: XInput::default(),
                #[cfg(any(target_os = "linux", windows))]
                pulse: policy::MenuPulse::default(),
                #[cfg(any(target_os = "linux", windows, target_os = "macos"))]
                review: match &devices {
                    Devices::Package(p) => sdl::snapshot::legacy::Review::open(p),
                    _ => None,
                },
                devices,
                attributes,
                background,
                focused: false,
                forwarding: None,
                selected: None,
                battery_failed: false,
            })
        }
        fn read(&mut self) -> Result<(Sample, Option<&'static str>)> {
            let result = match &mut self.devices {
                #[cfg(any(target_os = "linux", windows, target_os = "macos"))]
                Devices::Broker(broker) => {
                    // No fallback through XInput may reveal a hidden controller.
                    return broker.read(self.background || self.focused, self.focused);
                }
                Devices::Virtual => {
                    return Ok((
                        Sample {
                            primary: Some(Pad::default()),
                            family: Family::PlayStation,
                            ..Default::default()
                        },
                        Some("synthetic haptics controller"),
                    ));
                }
                Devices::Local(mapped) => mapped
                    .as_mut()
                    .map(|pads| pads.viewer_read(self.focused))
                    .transpose()?
                    .unwrap_or_default(),
                Devices::Package(source) => {
                    let mut devices = [Controller::default(); 16];
                    #[cfg(any(target_os = "linux", windows, target_os = "macos"))]
                    if self.focused
                        && let Some(review) = &self.review
                    {
                        review.prepare(source);
                    }
                    let n = source.controllers(&mut devices)?;
                    #[cfg(any(target_os = "linux", windows, target_os = "macos"))]
                    if let Some(review) = &mut self.review {
                        review.observe(source);
                    }
                    let mut sample = Sample::default();
                    #[cfg(any(target_os = "linux", windows, target_os = "macos"))]
                    {
                        sample.controls_source = legacy_primary();
                    }
                    #[cfg(any(target_os = "linux", windows))]
                    {
                        sample.menu_request = take_pulse(
                            &mut self.pulse,
                            source,
                            sample.controls_source,
                            devices[..n].first_mut().map(|p| &mut p.state),
                        );
                    }
                    for (index, pad) in devices[..n].iter_mut().enumerate() {
                        // Consume the local bit before any disconnect, launch,
                        // remapping, observation or network path sees it.
                        #[cfg(any(target_os = "linux", windows))]
                        if pad.state.take_menu_request() && index == 0 {
                            sample.menu_request = source.image_digest();
                        }
                        let family = match pad.family {
                            0 => Family::Unknown,
                            1 => Family::Xbox,
                            2 => Family::PlayStation,
                            3 => Family::Nintendo,
                            4 => Family::Steam,
                            _ => return Err("invalid controller family from provider".into()),
                        };
                        // The session still owns the disconnect chord, focus
                        // suppression, face mapping, arrival and release.
                        sample.add(pad.state, family, false);
                        if index > 0 && source.attached(index as u8)? {
                            sample.additional[index - 1] = Some(IndexedPad {
                                family: pad.family as u8,
                                state: pad.state,
                                battery_supported: source.has_indexed_battery(),
                                // A failed reading never detaches the device.
                                battery: source.battery_at(index as u8).unwrap_or_default(),
                                snapshot: None,
                            });
                        }
                    }
                    if n != 0 && source.reports_battery() {
                        // Only the host maps source capabilities to Limelight.h.
                        sample.feedback.caps |= 0x40; // LI_CCAP_BATTERY_STATE
                        match source.battery() {
                            Ok(reading) => {
                                self.battery_failed = false;
                                sample.feedback.battery = reading;
                            }
                            Err(error) if !self.battery_failed => {
                                self.battery_failed = true;
                                crate::incident::warn(
                                    "input.battery",
                                    "Controller battery update skipped",
                                    error,
                                    "Gamepad input continues while battery reporting retries",
                                );
                            }
                            Err(_) => {}
                        }
                    }
                    if n != 0
                        && let Some(d) = source.details()?
                    {
                        let size = self
                            .attributes
                            .map_or(0, |size| size(devices[0].family as u8, d.capabilities));
                        if size < 0 {
                            return Err(
                                "unsupported controller capabilities for this family".into()
                            );
                        }
                        if size > 0 {
                            let mut attr = Attributes {
                                len: size as u32,
                                bytes: [0; 256],
                            };
                            let out = attr
                                .bytes
                                .get_mut(..size as usize)
                                .ok_or("oversized device attributes")?;
                            source.attributes(0, out)?;
                            sample.feedback.attributes = Some(attr);
                        }
                        sample.feedback.caps |= d.capabilities;
                        sample.feedback.buttons = d.buttons;
                        sample.feedback.details = Some(d);
                        if d.capabilities & 0x108 == 0x108
                            && let Some(s) = source.surface()?
                        {
                            sample.second = Some(Touchpad {
                                device: d.device as i32,
                                fingers: std::array::from_fn(|i| {
                                    let [x, y, pressure] = s.contact[i];
                                    (s.fingers & (1 << i) != 0).then_some(Contact {
                                        x,
                                        y,
                                        pressure,
                                    })
                                }),
                            });
                        }
                        if d.capabilities & 8 != 0 {
                            sample.touchpad = Some(Touchpad {
                                device: d.device as i32,
                                fingers: std::array::from_fn(|i| {
                                    let [x, y, pressure] = d.contact[i];
                                    (d.fingers & (1 << i) != 0).then_some(Contact {
                                        x,
                                        y,
                                        pressure,
                                    })
                                }),
                            });
                        }
                        sample.feedback.motion = std::array::from_fn(|i| {
                            (d.motion & (1 << i) != 0 && d.capabilities & (0x10 << i) != 0)
                                .then_some(d.sensor[i])
                        });
                    }
                    return Ok((sample, (n != 0).then_some("package controller")));
                }
            };
            #[cfg(windows)]
            if result.1.is_none() {
                // Don't read both backends when SDL has mapped pads: they may
                // describe the same controller. XInput is a compatibility fallback.
                return self.xinput.read();
            }
            Ok(result)
        }
        fn sample(&mut self) -> Result<Sample> {
            // A separate OS viewer window can own focus on Windows; keep the
            // process-wide foreground check alongside the SDL window flag.
            #[cfg(windows)]
            let focused = unsafe { ml_pad_is_foreground() != 0 };
            #[cfg(windows)]
            {
                self.focused = focused;
            }
            #[cfg(not(windows))]
            let focused = self.focused;
            #[cfg(any(target_os = "linux", windows, target_os = "macos"))]
            if matches!(self.devices, Devices::Package(_)) {
                // Apply focus to the snapshot before it reaches an isolated
                // provider, in addition to gating the returned reports below.
                // SAFETY: one mode consumed on the current viewer thread.
                // Background controls cannot authorize feedback payloads.
                let mode = if focused {
                    1
                } else if self.background {
                    2
                } else {
                    0
                };
                unsafe { streaming_external_input_focus(mode) };
            }
            let (mut sample, selected) = self.read()?;
            if selected != self.selected {
                println!(
                    "[input] player one source: {}",
                    selected.unwrap_or("no local gamepad")
                );
                self.selected = selected;
            }
            if let Devices::Local(Some(pads)) = &mut self.devices {
                let percent = if focused { pads.controls.rumble() } else { 100 };
                sample.feedback = pads.feedback_scaled(percent);
            }
            sample.forward = self.background || focused;
            sample.suppress_shortcuts = !focused;
            if self.forwarding != Some(sample.forward) {
                self.forwarding = Some(sample.forward);
                println!(
                    "[input] gamepad forwarding {} (foreground: {focused}, background input: {})",
                    if sample.forward { "enabled" } else { "paused" },
                    self.background
                );
            }
            Ok(sample)
        }
    }

    #[derive(Default)]
    pub struct Network {
        mouse: [bool; 2],
        mask: u16,
        slots: [Option<IndexedPad>; 15],
    }
    impl Sink for Network {
        fn pointer(&mut self, event: crate::desktop::Message<'static>) -> bool {
            crate::session::send_desktop(event)
        }
        fn mouse(&mut self, x: i16, y: i16, left: bool, right: bool) {
            if extended::active() {
                use crate::desktop::Message;
                if x != 0 || y != 0 {
                    extended::desktop(Message::Move { x, y });
                }
                for (i, down) in [left, right].into_iter().enumerate() {
                    if self.mouse[i] != down
                        && extended::desktop(Message::Button {
                            button: if i == 0 { 1 } else { 3 },
                            down,
                        })
                    {
                        self.mouse[i] = down;
                    }
                }
                return;
            }
            unsafe extern "C" {
                fn LiSendMouseMoveEvent(x: i16, y: i16) -> i32;
                fn LiSendMouseButtonEvent(action: i8, button: i32) -> i32;
            }
            if x != 0 || y != 0 {
                unsafe { LiSendMouseMoveEvent(x, y) };
            }
            for (i, pressed) in [left, right].into_iter().enumerate() {
                if self.mouse[i] != pressed
                    && unsafe {
                        LiSendMouseButtonEvent(
                            if pressed { 7 } else { 8 },
                            if i == 0 { 1 } else { 3 },
                        )
                    } == 0
                {
                    self.mouse[i] = pressed;
                }
            }
        }

        fn arrive(&mut self, family: Family, touchpad: bool, feedback: Feedback) -> bool {
            // Keep the values in sync with LI_CTYPE_* in Limelight.h.
            let wire = match family {
                Family::Unknown => 0,
                Family::Xbox => 1,
                Family::PlayStation => 2,
                Family::Nintendo => 3,
                Family::Steam => 4,
            };
            let buttons = feedback.buttons;
            let (attributes, length) = feedback
                .attributes
                .as_ref()
                .map_or((std::ptr::null(), 0), |v| (v.bytes.as_ptr(), v.len));
            if extended::active() {
                let caps = feedback.caps | if touchpad { 8 } else { 0 };
                let descriptor = feedback
                    .attributes
                    .as_ref()
                    .and_then(|a| a.bytes.get(..a.len as usize));
                return ext_pad::arrive(
                    0,
                    self.mask | 1,
                    wire as u8,
                    buttons,
                    caps,
                    feedback.speaker_owner,
                    descriptor,
                );
            }
            let sent = unsafe {
                ml_pad_arrive(
                    self.mask | 1,
                    wire,
                    touchpad.into(),
                    feedback.caps,
                    feedback.speaker_owner,
                    buttons,
                    attributes,
                    length,
                )
            } == 0;
            if sent {
                println!(
                    "[input] player one announced as {family:?} (touchpad: {touchpad}, output caps: {:#06x})",
                    feedback.caps
                );
            }
            sent
        }
        fn motion(&mut self, kind: u8, xyz: [f32; 3]) -> bool {
            set_motion(0, kind, xyz)
        }
        fn battery(&mut self, state: u8, percent: u8) -> bool {
            set_battery(0, state, percent)
        }
        fn surface(&mut self, surface: u8, finger: u32, event: Touch) -> bool {
            set_touch(0, surface, finger, event)
        }
        fn slots(&mut self, pads: &[Option<IndexedPad>; 15], forward: bool) {
            for (i, (previous, pad)) in self.slots.iter_mut().zip(pads).enumerate() {
                let player = (i + 1) as u8;
                let bit = 1u16 << player;
                // Remove or replace one destination without detaching its peers.
                let telemetry = |old: &mut IndexedPad, next: Option<&IndexedPad>| {
                    slot_telemetry(
                        old,
                        next,
                        |kind, xyz| set_motion(player, kind, xyz),
                        |surface, finger, event| set_touch(player, surface, finger, event),
                    )
                };
                if let Some(old) = previous.as_mut()
                    && pad.is_none_or(|p| {
                        p.family != old.family
                            || p.snapshot.map(|s| s.token) != old.snapshot.map(|s| s.token)
                    })
                {
                    if !telemetry(old, None) {
                        continue;
                    }
                    if !set_state(&Pad::default(), player, self.mask & !bit) {
                        continue;
                    }
                    self.mask &= !bit;
                    *previous = None;
                }
                let Some(pad) = pad else { continue };
                if previous.is_none() {
                    let caps = pad.snapshot.map_or(0, |s| s.capabilities)
                        | if pad.battery_supported { 64 } else { 0 };
                    if !attach(player, self.mask | bit, pad.family, caps) {
                        continue;
                    }
                    self.mask |= bit;
                }
                let state = if forward { pad.state } else { Pad::default() };
                let old = previous.get_or_insert_with(|| IndexedPad {
                    family: pad.family,
                    battery_supported: pad.battery_supported,
                    snapshot: pad.snapshot.map(|s| {
                        streaming_client_plugins::native::extra::PadSnapshot {
                            token: s.token,
                            ..Default::default()
                        }
                    }),
                    ..Default::default()
                });
                telemetry(old, forward.then_some(pad));
                if old.state != state && set_state(&state, player, self.mask) {
                    old.state = state;
                }
                if let Some((state, percent)) = pad.battery {
                    if old.battery != pad.battery && set_battery(player, state, percent) {
                        old.battery = pad.battery;
                    }
                } else {
                    old.battery = None;
                }
            }
        }
        fn report(&mut self, p: Pad, active: bool) -> bool {
            self.mask = if active { self.mask | 1 } else { 0 };
            set_state(&p, 0, self.mask)
        }
    }
    pub fn status() -> Result<Option<&'static str>> {
        let factory = Factory::<Controllers>::select(&mut crate::plugins::preferences())?;
        Ok(
            LocalPads::new(false, factory, Some(gamestream_attributes), false)?
                .read()?
                .1,
        )
    }
    pub struct Capture {
        pads: LocalPads,
        feed: PadFeed,
        navigation: crate::viewer::navigation::Cursor,
        #[cfg(all(sdl_controllers, any(target_os = "linux", windows)))]
        keyboard: std::cell::OnceCell<Option<crate::viewer::navigation::keyboard::Keyboard>>,
        controls_gesture: ControlsGesture,
        haptics: Option<haptics::Endpoint>,
    }
    impl Capture {
        pub fn open(
            intent: Intent,
            focused: bool,
            factory: Option<Factory<Controllers>>,
            attributes: Option<AttributeSize>,
            output: Option<haptics::HapticsOutput>,
        ) -> Result<(Self, PadFeed, Intent, LaunchPads)> {
            policy::prepare();
            let synthetic = output
                .as_ref()
                .is_some_and(haptics::HapticsOutput::synthetic);
            let mut pads = LocalPads::new(intent.background, factory, attributes, synthetic)?;
            pads.focused = focused;
            let mut initial = pads.sample()?;
            let haptics = output
                .map(|o| haptics::Endpoint::attach(o, &mut initial))
                .transpose()?;
            if let Devices::Package(p) = &mut pads.devices {
                feedback::select(
                    initial
                        .feedback
                        .details
                        .filter(|_| focused)
                        .map(|v| (v.device, v.capabilities)),
                    p,
                );
            }
            let (intent, launch_pads) = initial.launch(intent);
            let feed = PadFeed::new(initial);
            Ok((
                Self {
                    pads,
                    feed: feed.clone(),
                    navigation: crate::viewer::navigation::Cursor::for_input(
                        intent.swap_menu_faces,
                    ),
                    #[cfg(all(sdl_controllers, any(target_os = "linux", windows)))]
                    keyboard: Default::default(),
                    controls_gesture: Default::default(),
                    haptics,
                },
                feed,
                intent,
                launch_pads,
            ))
        }
        #[cfg(test)]
        pub fn refresh(&mut self, focused: bool, buttons: u32) -> Result<()> {
            self.refresh_viewer(focused, buttons, &Default::default(), None)
        }
        pub fn refresh_viewer(
            &mut self,
            focused: bool,
            buttons: u32,
            viewer: &crate::viewer::Viewer,
            desktop: Option<&mut crate::desktop::Capture>,
        ) -> Result<()> {
            let panel = desktop.as_deref().and_then(|d| d.focused_panel());
            self.pads.focused = focused;
            match &mut self.pads.devices {
                Devices::Local(Some(pads)) => pads.controls.refresh(&viewer.controllers),
                #[cfg(any(target_os = "linux", windows, target_os = "macos"))]
                Devices::Broker(broker) => broker.refresh_controls(&viewer.controllers),
                _ => (),
            }
            let mut sample = self.pads.sample()?;
            #[cfg(any(target_os = "linux", windows, target_os = "macos"))]
            if let Devices::Broker(broker) = &self.pads.devices {
                viewer.controls.publish_devices(&broker.devices);
            } else if let Some(review) = &self.pads.review {
                viewer.controls.publish_devices(&review.directory);
            }
            sample.controls_focused = focused && !sample.suppress_shortcuts;
            // Use the trusted primary even for a remapped controller.
            let captured = self.controls_gesture.update(
                sample.controls_source,
                sample.controls_focused,
                sample.forward && !sample.disconnect && panel.is_none(),
                || viewer.controls.open(),
            ) || viewer.controls.showing();
            if captured {
                sample.menu_request = None;
                sample.primary = sample.primary.map(|_| Pad::default());
            }
            #[cfg(all(sdl_controllers, any(target_os = "linux", windows)))]
            if let (Some(desktop), Devices::Package(source)) =
                (desktop.as_deref(), &self.pads.devices)
            {
                self.keyboard.get_or_init(|| desktop.keyboard_menu(source));
            }
            #[cfg(all(sdl_controllers, any(target_os = "linux", windows)))]
            if let Some(review) = &self.pads.review {
                self.navigation.attachments(
                    std::array::from_fn(|slot| {
                        review.directory.slots[slot].as_ref().map_or(0, |p| p.token)
                    }),
                    self.keyboard.get_mut().and_then(Option::as_mut),
                );
            }
            #[cfg(all(sdl_controllers, any(target_os = "linux", windows)))]
            let mut keyboard = self
                .keyboard
                .get_mut()
                .and_then(Option::as_mut)
                .and_then(|k| k.active(&viewer.navigation).then_some(k));
            let navigation_focus = focused && !captured;
            #[cfg(all(sdl_controllers, any(target_os = "linux", windows)))]
            let navigation_focus = navigation_focus
                && (keyboard.is_none() || desktop.as_deref().is_some_and(|d| d.keyboard_ready()));
            sample.route_menu(
                &mut self.navigation,
                viewer,
                navigation_focus,
                panel,
                #[cfg(all(sdl_controllers, any(target_os = "linux", windows)))]
                keyboard.as_deref_mut(),
            );
            #[cfg(all(sdl_controllers, any(target_os = "linux", windows)))]
            if let Some(keys) = keyboard
                && let Some(desktop) = desktop
                && !keys.deliver(|suffix, action| desktop.keyboard_action(suffix, action))
            {
                keys.retire();
            }
            sample.menu_captured |= captured;
            sample.contribute(focused, buttons);
            if let Some(output) = &mut self.haptics {
                if sample.family == Family::PlayStation {
                    sample.feedback.caps |= streaming_compat::controller::HapticsPcm::CAPABILITY;
                }
                output.drain();
            }
            if let Devices::Package(p) = &mut self.pads.devices {
                feedback::select(
                    sample
                        .feedback
                        .details
                        .filter(|_| focused)
                        .map(|v| (v.device, v.capabilities)),
                    p,
                );
            }
            self.feed.publish(sample);
            Ok(())
        }
        pub fn feedback_ready(&self) -> bool {
            !matches!(&self.pads.devices, Devices::Local(Some(pads)) if pads.updating())
        }
        pub fn local_feedback(
            &mut self,
            at: Instant,
            r: crate::plugins::native::extra::LocalFeedback,
        ) {
            if !self.pads.focused {
                return;
            }
            let (provider, controls) = match &mut self.pads.devices {
                #[cfg(any(target_os = "linux", windows, target_os = "macos"))]
                Devices::Broker(broker) => {
                    if let Some((motors, duration)) =
                        feedback::local_effect(at, r.low, r.high, r.duration_ms)
                    {
                        broker.local(motors, duration);
                    }
                    return;
                }
                Devices::Package(p) => (Some(p), None),
                Devices::Virtual => return,
                Devices::Local(pads) => (None, pads.as_ref().map(|p| &p.controls)),
            };
            feedback::local(provider, controls, at, r.low, r.high, r.duration_ms)
        }
    }
    impl Drop for Capture {
        fn drop(&mut self) {
            if let Devices::Package(p) = &mut self.pads.devices {
                feedback::retire(p);
            }
        }
    }
    pub fn route(intent: Intent, feed: PadFeed) -> Route<PadFeed, Network> {
        let mut r = Route::new(feed, Network::default());
        r.intent = intent;
        r
    }
}
#[cfg(sdl_controllers)]
pub(crate) use session_pads::SDL_MODULE;
#[cfg(windows)]
pub(crate) use session_pads::XINPUT_MODULE;
#[cfg(all(
    test,
    sdl_controllers,
    any(target_os = "linux", all(windows, target_env = "gnu"))
))]
pub(crate) use session_pads::test_primary_pulse;
#[cfg(sdl_controllers)]
pub use session_pads::{AttributeSize, Capture, gamestream_attributes, route, status};
#[cfg(test)]
mod tests {
    use super::*;
    struct Source1(Option<Pad>);
    impl Source for Source1 {
        fn sample(&mut self) -> Sample {
            let mut sample = Sample {
                forward: true,
                ..Sample::default()
            };
            if let Some(pad) = self.0 {
                sample.add(pad, Family::Xbox, false);
            }
            sample
        }
    }
    #[derive(Default)]
    struct Recorder(Vec<(Pad, bool)>, Vec<Family>, bool, Option<Pad>);
    impl Sink for Recorder {
        fn arrive(&mut self, family: Family, _touchpad: bool, _feedback: Feedback) -> bool {
            self.1.push(family);
            true
        }
        fn report(&mut self, s: Pad, a: bool) -> bool {
            if std::mem::take(&mut self.2) {
                return false;
            }
            self.0.push((s, a));
            true
        }
        fn slots(&mut self, pads: &[Option<IndexedPad>; 15], forward: bool) {
            self.3 = pads[0].filter(|_| forward).map(|pad| pad.state);
        }
    }

    #[cfg(any(target_os = "linux", windows))]
    #[test]
    fn local_menu_request_never_becomes_a_game_button() {
        let mut pad = Pad {
            buttons: (1 << 30) | 0x1000,
            ..Default::default()
        };
        assert!(pad.take_menu_request());
        assert_eq!(pad.buttons, 0x1000);
        assert!(!pad.take_menu_request());
    }

    #[test]
    fn launcher_chord_uses_a_physical_edge_and_requires_focused_release() {
        let mut gesture = ControlsGesture::default();
        let closed = || panic!("unexpected launcher request");
        assert!(!gesture.update((1, 0x4030), true, true, closed));
        assert!(!gesture.update((1, 0), true, true, closed));
        assert!(!gesture.update((1, 0x20), true, true, closed));
        assert!(gesture.update((1, 0x4030), true, true, || true));
        assert!(gesture.update((1, 0), false, true, closed));
        assert!(gesture.update((1, 0x4030), true, true, closed));
        assert!(gesture.update((1, 0x10), true, true, closed));
        assert!(!gesture.update((1, 0), true, true, closed));
        assert!(!gesture.update((1, 0x4030), true, false, closed));
        assert!(!gesture.update((1, 0x4030), true, true, closed));
        assert!(!gesture.update((1, 0), true, true, closed));
        assert!(!gesture.update((2, 0x4030), true, true, closed));
        assert!(!gesture.update((2, 0), true, true, closed));
        assert!(!gesture.update((2, 0x4030), true, true, || false));
        assert!(!gesture.update((2, 0x4030), true, true, closed));
    }

    #[test]
    fn local_guide_is_a_single_focused_pulse_and_mouse_is_independent_of_hold_start() {
        use crate::viewer::controls::{Controls, PadAction};
        let controls = std::sync::Arc::new(Controls::default());
        let neutral = Pad::default();
        let mut sample = Sample {
            forward: true,
            controls_focused: true,
            primary: Some(neutral),
            controls_source: (8, 0),
            ..Default::default()
        };
        let feed = PadFeed::new(sample);
        let mut route = Route::new(feed.clone(), Recorder::default());
        route.install_controls(controls.clone());
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        route.poll_at(at(0));
        assert!(controls.test_pad(PadAction::Guide));
        sample.controls_focused = false; // background forwarding is insufficient
        feed.publish(sample);
        route.poll_at(at(10));
        assert_eq!(route.sink.0.last(), Some(&(neutral, true)));
        sample.controls_focused = true;
        feed.publish(sample);
        route.poll_at(at(20));
        let guide = Pad {
            buttons: 0x400,
            ..neutral
        };
        assert_eq!(route.sink.0.last(), Some(&(guide, true)));
        #[cfg(any(target_os = "linux", windows, target_os = "macos"))]
        assert!(!guide.valid_mapping());
        sample.primary = Some(Pad {
            buttons: 0x1000,
            lx: 10800,
            ..neutral
        });
        feed.publish(sample);
        route.poll_at(at(319));
        assert_eq!(route.sink.0.last(), Some(&(guide, true)));
        route.poll_at(at(320));
        assert_eq!(route.sink.0.last(), Some(&(sample.primary.unwrap(), true)));
        sample.primary = Some(neutral);
        feed.publish(sample);
        route.poll_at(at(330));
        assert!(controls.test_pad(PadAction::Mouse(true)));
        route.poll_at(at(340));
        route.poll_at(at(350));
        assert!(route.mouse_mode && !route.intent.mouse);
        assert!(controls.test_pad(PadAction::Mouse(false)));
        route.poll_at(at(360));
        assert!(!route.mouse_mode);
        route.poll_at(at(370));
        assert!(controls.test_pad(PadAction::Guide));
        route.poll_at(at(380));
        assert_eq!(route.sink.0.last(), Some(&(guide, true)));
        sample.controls_source = (9, 0);
        feed.publish(sample);
        route.poll_at(at(390));
        assert_eq!(route.sink.0.last(), Some(&(neutral, true)));
        assert!(route.guide.is_none());
        route.stop();
        assert!(!controls.test_pad(PadAction::Guide));
    }
    #[test]
    fn manual_pointer_tracks_its_attachment_and_releases_at_focus_boundaries() {
        use crate::desktop::Message;
        use crate::viewer::controls::{Controls, PadAction};
        #[derive(Default)]
        struct Probe {
            mouse: [bool; 5],
            movement: Vec<[i16; 2]>,
            scroll: Vec<[i8; 2]>,
            second: Option<Pad>,
            primary: Option<Pad>,
        }
        impl Sink for Probe {
            fn arrive(&mut self, _: Family, _: bool, _: Feedback) -> bool {
                true
            }
            fn report(&mut self, state: Pad, active: bool) -> bool {
                self.primary = active.then_some(state);
                true
            }
            fn slots(&mut self, pads: &[Option<IndexedPad>; 15], forward: bool) {
                self.second = pads[0].filter(|_| forward).map(|p| p.state);
            }
            fn pointer(&mut self, event: Message<'static>) -> bool {
                match event {
                    Message::Move { x, y } => self.movement.push([x, y]),
                    Message::Scroll { x, y } => self.scroll.push([x, y]),
                    Message::Button { button, down } => {
                        let state = &mut self.mouse[usize::from(button - 1)];
                        assert_ne!(*state, down);
                        *state = down;
                    }
                    _ => panic!("unexpected pointer event"),
                }
                true
            }
        }
        let neutral = Pad::default();
        let second = Pad {
            buttons: 0x1000,
            ..neutral
        };
        let mut sample = Sample {
            forward: true,
            controls_focused: true,
            primary: Some(neutral),
            controls_source: (23, 0),
            ..Default::default()
        };
        sample.additional[0] = Some(IndexedPad {
            state: second,
            ..Default::default()
        });
        let controls = std::sync::Arc::new(Controls::default());
        let feed = PadFeed::new(sample);
        let mut route = Route::new(feed.clone(), Probe::default());
        route.install_controls(controls.clone());
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        route.poll_at(at(0));
        assert!(controls.test_pad(PadAction::Mouse(true)));
        route.poll_at(at(5));
        sample.primary = Some(Pad {
            buttons: 0x7309,
            rx: i16::MIN,
            ..neutral
        });
        feed.publish(sample);
        route.poll_at(at(55));
        route.poll_at(at(65));
        assert_eq!(route.sink.primary, Some(neutral));
        assert_eq!(route.sink.second, Some(second));
        assert_eq!(route.sink.mouse, [true; 5]);
        assert_eq!(route.sink.movement[0], [-62, 0]);
        assert_eq!(route.sink.scroll, [[1, 1]]);
        sample.forward = false;
        sample.controls_focused = false;
        feed.publish(sample);
        route.poll_at(at(75));
        assert_eq!(route.sink.mouse, [false; 5]);
        assert_eq!(route.sink.second, None);
        sample.forward = true;
        sample.controls_focused = true;
        sample.primary = Some(neutral);
        feed.publish(sample);
        route.poll_at(at(80));
        assert!(controls.test_pad(PadAction::Guide));
        route.poll_at(at(90));
        assert_eq!(route.sink.primary.unwrap().buttons, 0x400);
        route.poll_at(at(395));
        assert!(route.mouse_mode);
        sample.primary = Some(Pad {
            buttons: 0x10,
            ..neutral
        });
        feed.publish(sample);
        route.poll_at(at(400));
        sample.primary = Some(neutral);
        feed.publish(sample);
        route.poll_at(at(1500));
        assert!(route.mouse_mode); // Hold-Start is disabled.
        sample.controls_source = (24, 0);
        feed.publish(sample);
        route.poll_at(at(1510));
        assert!(!route.mouse_mode);
        assert!(route.pointer.is_none());
    }

    #[test]
    fn focused_menu_releases_only_player_one_and_resumes_after_close() {
        let primary = Pad {
            buttons: 0x1000,
            lx: 123,
            ..Default::default()
        };
        let second = Pad {
            buttons: 0x2000,
            ..Default::default()
        };
        let mut sample = Sample {
            forward: true,
            primary: Some(primary),
            ..Default::default()
        };
        sample.additional[0] = Some(IndexedPad {
            state: second,
            ..Default::default()
        });
        let feed = PadFeed::new(sample);
        let mut route = Route::new(feed.clone(), Recorder::default());
        for captured in [false, true, false] {
            sample.menu_captured = captured;
            feed.publish(sample);
            assert!(!route.poll());
            assert_eq!(
                route.sink.0.last().copied(),
                Some((if captured { Pad::default() } else { primary }, true))
            );
            assert_eq!(route.sink.3, Some(second));
        }
        assert_eq!(route.sink.1.len(), 1);
    }
    #[test]
    fn shared_menu_pauses_game_reports_without_detaching_other_slots() {
        let pad = Pad {
            buttons: 0x4000,
            lt: 201,
            rx: 2345,
            ..Default::default()
        };
        let mut sample = Sample {
            forward: true,
            primary: Some(pad),
            ..Default::default()
        };
        sample.additional[0] = Some(IndexedPad {
            state: pad,
            ..Default::default()
        });
        let feed = PadFeed::new(sample);
        let mut route = Route::new(feed.clone(), Recorder::default());
        for captured in [false, true, false] {
            sample.menu_captured = captured;
            sample.menu_all = captured;
            feed.publish(sample);
            assert!(!route.poll());
            assert_eq!(
                route.sink.0.last().copied(),
                Some((if captured { Pad::default() } else { pad }, true))
            );
            assert_eq!(route.sink.3, (!captured).then_some(pad));
        }
        assert_eq!(route.sink.1.len(), 1);
    }

    #[test]
    fn worker_reads_latest_pad_state_and_retains_a_short_disconnect_chord() {
        let feed = PadFeed::new(Sample::default());
        let mut worker = feed.clone();
        feed.publish(Sample {
            disconnect: true,
            ..Default::default()
        });
        let pad = Pad {
            buttons: 0x1000,
            ..Default::default()
        };
        feed.publish(Sample {
            primary: Some(pad),
            forward: true,
            ..Default::default()
        });
        std::thread::spawn(move || {
            let sample = worker.sample();
            assert_eq!(sample.primary, Some(pad));
            assert!(sample.forward && sample.disconnect);
            assert!(!worker.sample().disconnect);
        })
        .join()
        .unwrap();
    }

    #[derive(Default)]
    struct TouchRecorder {
        arrival: Vec<(Family, bool)>,
        caps: u16,
        buttons: u32,
        events: Vec<(u32, Touch)>,
        second: Vec<(u32, Touch)>,
        reports: Vec<(Pad, bool)>,
        motion: Vec<(u8, [f32; 3])>,
        battery: Vec<(u8, u8)>,
        fail_next_touch: bool,
    }
    impl Sink for TouchRecorder {
        fn arrive(&mut self, family: Family, touchpad: bool, feedback: Feedback) -> bool {
            self.caps = feedback.caps;
            self.buttons = feedback.buttons;
            self.arrival.push((family, touchpad));
            true
        }
        fn report(&mut self, state: Pad, active: bool) -> bool {
            self.reports.push((state, active));
            true
        }
        fn motion(&mut self, kind: u8, value: [f32; 3]) -> bool {
            assert!(!self.reports.is_empty());
            self.motion.push((kind, value));
            true
        }
        fn battery(&mut self, state: u8, percent: u8) -> bool {
            assert!(!self.reports.is_empty());
            self.battery.push((state, percent));
            true
        }
        fn surface(&mut self, index: u8, finger: u32, event: Touch) -> bool {
            if index == 0 {
                return self.touch(finger, event);
            }
            assert_eq!(index, 1);
            self.second.push((finger, event));
            true
        }
        fn touch(&mut self, finger: u32, event: Touch) -> bool {
            assert!(!self.arrival.is_empty() && !self.reports.is_empty());
            if std::mem::take(&mut self.fail_next_touch) {
                return false;
            }
            self.events.push((finger, event));
            true
        }
    }

    #[cfg(any(target_os = "linux", all(windows, target_env = "gnu")))]
    #[test]
    fn package_controller_battery_uses_existing_route_and_recovers_after_invalid_readings() {
        use crate::plugins::native::{Controllers, Factory};
        use std::{fs, process::Command};

        let root = tempfile::tempdir().unwrap();
        fs::write(root.path().join("controller-source.json"), r#"{
            "id":"core.controller-source.test","name":"Fixture","contract":"controller-source/1",
            "settings":[{"key":"test","kind":"choice","label":"Test","choices":["✓","other"],"default":"✓"}]
        }"#).unwrap();
        let mut cc = Command::new(if cfg!(windows) { "gcc" } else { "cc" });
        if !cfg!(windows) {
            cc.args(["-fPIC", "-pthread"]);
        }
        let name = format!(
            "core.controller-source.test.{}",
            std::env::consts::DLL_EXTENSION
        );
        assert!(
            cc.current_dir(env!("CARGO_MANIFEST_DIR"))
                .args([
                    "-std=c11",
                    "-shared",
                    "-Inative",
                    r#"-DSLOT="controller-source""#,
                    "native/tests/media_provider.c",
                    "-o"
                ])
                .arg(root.path().join(name))
                .status()
                .unwrap()
                .success()
        );

        let factory = Factory::<Controllers>::fixture(root.path()).unwrap();
        let intent = Intent {
            background: true,
            ..Default::default()
        };
        let (mut capture, feed, _, _) = Capture::open(
            intent,
            true,
            Some(factory),
            Some(gamestream_attributes),
            None,
        )
        .unwrap();
        assert_eq!(feed.clone().sample().feedback.caps, 0x40);
        let mut route = Route::new(feed, TouchRecorder::default());
        route.poll();
        // The fixture repeats the reading, returns two out-of-range values,
        // omits a sample and fails once. No bad data can replace pad state.
        for _ in 2..=6 {
            capture.refresh(true, 0).unwrap();
            route.poll();
            assert_eq!(route.sink.battery, [(2, 70)]);
            assert_eq!(route.sink.reports.len(), 1);
            assert_eq!(route.sink.reports[0].0.buttons, 0x1000);
        }
        for _ in 7..=8 {
            capture.refresh(true, 0).unwrap();
            route.poll();
        }
        assert_eq!(route.sink.battery, [(2, 70), (3, 255), (5, 100)]);
        assert_eq!(route.sink.arrival, [(Family::Xbox, false)]);
    }

    #[test]
    fn second_surface_releases_independently_and_virtual_buttons_preserve_physical_state() {
        let finger = Contact {
            x: 0.1,
            y: 0.3,
            pressure: 0.5,
        };
        let mut sample = Sample {
            primary: Some(Pad {
                buttons: 0x2000,
                ..Default::default()
            }),
            family: Family::Steam,
            forward: true,
            touchpad: Some(Touchpad {
                device: 10,
                fingers: [Some(finger), None],
            }),
            second: Some(Touchpad {
                device: 10,
                fingers: [None, Some(finger)],
            }),
            ..Sample::default()
        };
        sample.additional[2] = Some(IndexedPad {
            family: 2,
            ..Default::default()
        });
        let (_, launch) = sample.launch(Default::default());
        assert_eq!((launch.connected, launch.playstation), (9, 8));
        let mut mixed = sample;
        mixed.contribute(true, 0x1000);
        let feed = PadFeed::new(mixed);
        let mut route = Route::new(feed.clone(), TouchRecorder::default());
        route.poll();
        assert_eq!(route.sink.arrival, [(Family::Steam, true)]);
        assert_eq!(route.sink.caps & DUAL_TOUCHPAD, DUAL_TOUCHPAD);
        assert_eq!(route.sink.buttons, STANDARD_BUTTONS);
        assert_eq!(route.sink.reports.last().unwrap().0.buttons, 0x3000);
        sample.second = None;
        sample.contribute(false, 0x1000);
        feed.publish(sample);
        route.poll();
        assert_eq!(route.sink.reports.last().unwrap().0.buttons, 0x2000);
        assert_eq!(
            route.sink.second,
            [(1, Touch::Down(finger)), (1, Touch::Up(finger))]
        );
        assert_eq!(route.sink.events, [(0, Touch::Down(finger))]);
        route.stop();
        assert_eq!(route.sink.events.last(), Some(&(0, Touch::Up(finger))));
    }

    #[test]
    fn motion_is_focus_gated_and_battery_changes_are_routed_once() {
        let still = [0.0, 0.0, 9.8];
        let moving = [1.0, 0.0, 9.8];
        let mut sample = Sample {
            primary: Some(Pad::default()),
            forward: true,
            feedback: Feedback {
                motion: [Some(still), None],
                battery: Some((2, 50)),
                ..Default::default()
            },
            ..Default::default()
        };
        let feed = PadFeed::new(sample);
        let mut route = Route::new(feed.clone(), TouchRecorder::default());
        route.poll();
        route.poll();
        sample.forward = false;
        sample.feedback.motion[0] = Some(moving);
        sample.feedback.battery = Some((2, 20));
        feed.publish(sample);
        route.poll();
        assert_eq!(route.sink.motion, [(1, still)]);
        assert_eq!(route.sink.battery, [(2, 50), (2, 20)]);
        sample.forward = true;
        feed.publish(sample);
        route.poll();
        assert_eq!(route.sink.motion, [(1, still), (1, moving)]);
    }

    #[test]
    fn mapped_click_and_paddles_work_without_touch_tracking() {
        let buttons = TOUCHPAD_CLICK | 0x21_0000;
        let mut sample = Sample {
            primary: Some(Pad {
                buttons,
                ..Default::default()
            }),
            family: Family::PlayStation,
            feedback: Feedback {
                buttons: STANDARD_BUTTONS | buttons,
                ..Default::default()
            },
            forward: true,
            ..Default::default()
        };
        sample.contribute(true, 0x1000);
        let mut route = Route::new(PadFeed::new(sample), TouchRecorder::default());
        route.intent.face_map = Some(FaceMap::SWAP);
        route.poll();
        assert_eq!(route.sink.arrival, [(Family::PlayStation, false)]);
        assert_eq!(route.sink.buttons, STANDARD_BUTTONS | buttons);
        assert_eq!(route.sink.reports[0].0.buttons, buttons | 0x2000);
        assert!(route.sink.events.is_empty());
    }

    #[cfg(sdl_controllers)]
    #[test]
    fn indexed_touch_and_motion_retry_independently_and_release_before_reuse() {
        use session_pads::slot_telemetry;
        let mut previous = IndexedPad::default();
        let mut current = streaming_client_plugins::native::extra::PadSnapshot {
            token: 19,
            slot: 2,
            motion: 3,
            sensor: [[1.0, 2.0, 3.0], [0.25, -9.0, 0.0]],
            fingers: [1, 2],
            ..Default::default()
        };
        current.contact[0][0] = [0.1, 0.2, 0.3];
        current.contact[1][1] = [0.4, 0.5, 0.6];
        let mut next = IndexedPad {
            snapshot: Some(current),
            ..Default::default()
        };
        let mut motion = Vec::new();
        let mut touches = Vec::new();
        assert!(!slot_telemetry(
            &mut previous,
            Some(&next),
            |sensor, value| {
                motion.push((sensor, value));
                sensor == 1
            },
            |surface, finger, event| {
                touches.push((surface, finger, event));
                surface == 0
            }
        ));
        assert!(slot_telemetry(
            &mut previous,
            Some(&next),
            |sensor, value| {
                motion.push((sensor, value));
                true
            },
            |surface, finger, event| {
                touches.push((surface, finger, event));
                true
            }
        ));
        assert_eq!(
            motion,
            [
                (1, current.sensor[0]),
                (2, current.sensor[1]),
                (2, current.sensor[1])
            ]
        );
        assert_eq!(touches.len(), 3);
        assert!(matches!(touches[0], (0, 0, Touch::Down(_))));
        assert!(matches!(touches[2], (1, 1, Touch::Down(_))));
        next.snapshot.as_mut().unwrap().contact[0][0][0] += 0.1;
        assert!(slot_telemetry(
            &mut previous,
            Some(&next),
            |_, _| panic!("duplicate motion"),
            |surface, finger, event| {
                assert!(matches!((surface, finger, event), (0, 0, Touch::Move(_))));
                true
            }
        ));
        assert!(!slot_telemetry(
            &mut previous,
            None,
            |_, _| unreachable!(),
            |surface, _, event| {
                assert!(matches!(event, Touch::Up(_)));
                surface == 1
            }
        ));
        assert!(slot_telemetry(
            &mut previous,
            None,
            |_, _| unreachable!(),
            |surface, finger, event| {
                assert!(matches!((surface, finger, event), (0, 0, Touch::Up(_))));
                true
            }
        ));
        assert_eq!(previous.snapshot.unwrap().fingers, [0, 0]);
    }

    #[test]
    fn replacement_primary_announces_the_new_attachment_and_repeats_identical_readings() {
        let mut s = Sample {
            primary: Some(Pad::default()),
            forward: true,
            family: Family::Xbox,
            feedback: Feedback {
                attachment: 44,
                battery: Some((2, 19)),
                ..Default::default()
            },
            ..Default::default()
        };
        let feed = PadFeed::new(s);
        let mut route = Route::new(feed.clone(), TouchRecorder::default());
        route.poll();
        route.poll();
        s.family = Family::PlayStation;
        s.feedback.attachment = 45;
        feed.publish(s);
        route.poll();
        assert_eq!(
            route.sink.arrival,
            [(Family::Xbox, false), (Family::PlayStation, false)]
        );
        assert_eq!(route.sink.battery, [(2, 19), (2, 19)]);
    }

    #[test]
    fn switching_pads_does_not_add_unannounced_touch_controls() {
        let contact = Contact {
            x: 0.3,
            y: 0.4,
            pressure: 0.5,
        };
        let surface = Touchpad {
            device: 9,
            fingers: [Some(contact), None],
        };
        let mut sample = Sample {
            primary: Some(Pad::default()),
            family: Family::Steam,
            forward: true,
            touchpad: Some(surface),
            ..Default::default()
        };
        let feed = PadFeed::new(sample);
        let mut route = Route::new(feed.clone(), TouchRecorder::default());
        route.poll();
        sample.primary.as_mut().unwrap().buttons = TOUCHPAD_CLICK | 0x1000;
        sample.feedback.buttons = STANDARD_BUTTONS | TOUCHPAD_CLICK;
        sample.second = Some(surface);
        feed.publish(sample);
        route.poll();
        assert_eq!(route.sink.events, [(0, Touch::Down(contact))]);
        assert!(route.sink.second.is_empty());
        assert_eq!(route.sink.reports.last().unwrap().0.buttons, 0x1000);
    }

    #[test]
    fn dualsense_replaces_a_steam_pad_with_touch_but_no_click() {
        let mut sample = Sample {
            primary: Some(Pad::default()),
            family: Family::Steam,
            touchpad: Some(Touchpad {
                device: 1,
                fingers: [None, None],
            }),
            forward: true,
            ..Default::default()
        };
        let feed = PadFeed::new(sample);
        let mut route = Route::new(feed.clone(), TouchRecorder::default());
        route.poll();
        sample.family = Family::PlayStation;
        sample.touchpad.as_mut().unwrap().device = 2;
        sample.primary.as_mut().unwrap().buttons = TOUCHPAD_CLICK;
        feed.publish(sample);
        route.poll();
        route.poll();
        assert_eq!(
            route.sink.arrival,
            [(Family::Steam, true), (Family::PlayStation, true)]
        );
        assert_eq!(route.sink.reports.last().unwrap().0.buttons, TOUCHPAD_CLICK);
    }

    #[test]
    fn late_touchpad_announces_before_first_click() {
        let mut sample = Sample {
            primary: Some(Pad::default()),
            family: Family::PlayStation,
            forward: true,
            ..Default::default()
        };
        let feed = PadFeed::new(sample);
        let mut route = Route::new(feed.clone(), TouchRecorder::default());
        route.poll();
        sample.primary.as_mut().unwrap().buttons = TOUCHPAD_CLICK;
        sample.touchpad = Some(Touchpad {
            device: 1,
            fingers: [None, None],
        });
        feed.publish(sample);
        route.poll();
        route.poll();
        assert_eq!(
            route.sink.arrival,
            [(Family::PlayStation, false), (Family::PlayStation, true)]
        );
        assert_eq!(route.sink.reports.last().unwrap().0.buttons, TOUCHPAD_CLICK);
    }

    #[test]
    fn touchpad_forwards_click_and_two_fingers_and_releases_on_focus_loss() {
        let a = Contact {
            x: 0.1,
            y: 0.2,
            pressure: 1.0,
        };
        let b = Contact { x: 0.4, ..a };
        let c = Contact { y: 0.7, ..b };
        let pad = Pad {
            buttons: TOUCHPAD_CLICK | 0x1000,
            ..Default::default()
        };
        let mut sample = Sample {
            primary: Some(pad),
            family: Family::PlayStation,
            forward: true,
            touchpad: Some(Touchpad {
                device: 1,
                fingers: [Some(a), None],
            }),
            ..Default::default()
        };
        let feed = PadFeed::new(sample);
        let mut route = Route::new(feed.clone(), TouchRecorder::default());
        route.intent.face_map = Some(FaceMap::SWAP);
        route.poll();
        route.poll(); // Unchanged contacts and buttons are not resent.
        sample.touchpad.as_mut().unwrap().fingers = [Some(b), Some(c)];
        feed.publish(sample);
        route.poll();
        sample.forward = false;
        feed.publish(sample);
        route.poll();
        route.stop();
        assert_eq!(route.sink.arrival, [(Family::PlayStation, true)]);
        assert_eq!(
            route.sink.events,
            [
                (0, Touch::Down(a)),
                (0, Touch::Move(b)),
                (1, Touch::Down(c)),
                (0, Touch::Up(b)),
                (1, Touch::Up(c)),
            ]
        );
        assert_eq!(
            route.sink.reports,
            [
                (
                    Pad {
                        buttons: TOUCHPAD_CLICK | 0x2000,
                        ..pad
                    },
                    true
                ),
                (Pad::default(), true),
                (Pad::default(), false),
            ]
        );
    }

    #[test]
    fn touchpad_retries_release_before_reusing_finger_ids_on_pad_switch() {
        let contact = Contact {
            x: 0.5,
            y: 0.5,
            pressure: 1.0,
        };
        let mut sample = Sample {
            primary: Some(Pad::default()),
            family: Family::PlayStation,
            forward: true,
            touchpad: Some(Touchpad {
                device: 1,
                fingers: [Some(contact), None],
            }),
            ..Default::default()
        };
        let feed = PadFeed::new(sample);
        let mut route = Route::new(feed.clone(), TouchRecorder::default());
        route.poll();
        sample.touchpad.as_mut().unwrap().device = 2;
        feed.publish(sample);
        route.sink.fail_next_touch = true;
        route.poll();
        assert_eq!(route.sink.events, [(0, Touch::Down(contact))]);
        route.poll();
        route.stop();
        assert_eq!(route.sink.arrival, [(Family::PlayStation, true)]);
        assert_eq!(
            route.sink.events,
            [
                (0, Touch::Down(contact)),
                (0, Touch::Up(contact)),
                (0, Touch::Down(contact)),
                (0, Touch::Up(contact)),
            ]
        );
    }

    #[test]
    fn mapped_report_preserves_axes_and_non_face_buttons() {
        let p = Pad {
            buttons: 0x5011,
            lx: -123,
            rt: 211,
            ..Default::default()
        };
        let mut r = Route::new(Source1(Some(p)), Recorder::default());
        r.intent.face_map = FaceMap::parse(&[3, 1, 0, 2]);
        assert!(!r.poll());
        r.stop();
        assert_eq!(
            r.sink.0,
            [
                (
                    Pad {
                        buttons: 0x9011,
                        ..p
                    },
                    true
                ),
                (Pad::default(), false)
            ]
        );
    }
    #[test]
    fn disconnect_chord_releases_prior_state_without_forwarding_chord() {
        let p = Pad {
            buttons: 0x30,
            ..Default::default()
        };
        let mut route = Route::new(Source1(Some(p)), Recorder::default());
        assert!(!route.poll());
        route.source.0 = Some(Pad {
            buttons: 0x330,
            ..p
        });
        assert!(route.poll());
        assert_eq!(route.sink.0, [(p, true), (Pad::default(), false)]);
    }
    #[test]
    fn disconnect_checks_each_pad_even_when_host_forwarding_is_suppressed() {
        struct TwoPads([Pad; 2], bool);
        impl Source for TwoPads {
            fn sample(&mut self) -> Sample {
                let mut sample = Sample {
                    forward: self.1,
                    ..Sample::default()
                };
                for pad in self.0 {
                    sample.add(pad, Family::Xbox, false);
                }
                sample
            }
        }
        let pad = |buttons| Pad {
            buttons,
            ..Pad::default()
        };
        let mut route = Route::new(TwoPads([pad(0x30), pad(0x300)], true), Recorder::default());
        assert!(!route.poll()); // Half the chord on each pad doesn't count.
        route.source.1 = false;
        assert!(!route.poll()); // Focus loss neutralizes player one.
        route.source.0[1] = pad(0x330);
        assert!(route.poll()); // Complete chord on the non-primary pad.
        assert_eq!(
            route.sink.0,
            [
                (pad(0x30), true),
                (Pad::default(), true),
                (Pad::default(), false),
            ]
        );
    }
    #[test]
    fn stats_chord_is_local_and_edge_triggered() {
        let chord = Some(Pad {
            buttons: 0x4320,
            ..Default::default()
        });
        let mut route = Route::new(Source1(chord), Recorder::default());
        assert!(!route.poll());
        assert!(route.take_stats_toggle());
        route.poll();
        assert!(!route.take_stats_toggle());
        assert_eq!(route.sink.0, [(Pad::default(), true)]);
        route.source.0 = None;
        route.poll();
        route.source.0 = chord;
        route.poll();
        assert!(route.take_stats_toggle());
    }
    #[test]
    fn graph_shortcut_is_per_pad_focus_scoped_and_latched_until_full_release() {
        let mut sample = Sample {
            primary: Some(Pad {
                buttons: 0x320,
                ..Default::default()
            }),
            forward: true,
            ..Default::default()
        };
        sample.additional[1] = Some(IndexedPad {
            state: Pad {
                buttons: 0x4000,
                ..Default::default()
            },
            ..Default::default()
        });
        let feed = PadFeed::new(sample);
        let mut route = Route::new(feed.clone(), Recorder::default());
        let mut poll = |sample: Sample| {
            feed.publish(sample);
            assert!(!route.poll());
            route.take_stats_toggle()
        };
        assert!(!poll(sample)); // split across two devices
        sample.additional[1].as_mut().unwrap().state.buttons = GRAPH_CHORD | 0x2000;
        assert!(poll(sample));
        assert_eq!(
            feed.0.lock().unwrap().additional[1].unwrap().state.buttons,
            0x2000
        );
        assert!(!poll(sample));
        sample.additional[1].as_mut().unwrap().state.buttons = 0x320;
        assert!(!poll(sample));
        assert_eq!(
            feed.0.lock().unwrap().additional[1].unwrap().state.buttons,
            0
        );
        sample.additional[1].as_mut().unwrap().state.buttons = GRAPH_CHORD;
        assert!(!poll(sample)); // partial release does not re-arm
        sample.primary.as_mut().unwrap().buttons = GRAPH_CHORD;
        assert!(poll(sample)); // independent primary press
        sample.primary.as_mut().unwrap().buttons = 0;
        sample.additional[1].as_mut().unwrap().state.buttons = 0;
        assert!(!poll(sample));
        sample.suppress_shortcuts = true;
        sample.primary.as_mut().unwrap().buttons = GRAPH_CHORD;
        assert!(!poll(sample)); // background input enabled but viewer not focused
        sample.suppress_shortcuts = false;
        assert!(!poll(sample)); // still held
        sample.primary.as_mut().unwrap().buttons = 0;
        assert!(!poll(sample));
        let mut tap = sample;
        tap.primary.as_mut().unwrap().buttons = GRAPH_CHORD;
        feed.publish(tap);
        assert!(poll(sample)); // short tap between polls
        assert!(!poll(sample));
        sample.local_shortcuts(2, GRAPH_CHORD);
        assert!(poll(sample)); // SDL primary-only mode
        assert!(!poll(sample));
    }
    #[test]
    fn start_is_forwarded_and_mouse_mode_only_switches_on_long_release() {
        let start = Pad {
            buttons: 0x10,
            ..Pad::default()
        };
        let neutral = Pad::default();
        let mut route = Route::new(Source1(Some(start)), Recorder::default());
        route.intent.mouse = true;
        let now = Instant::now();
        let at = |ms| now + Duration::from_millis(ms);

        route.poll_at(at(0));
        assert_eq!(route.sink.0, [(start, true)]);
        route.source.0 = Some(neutral);
        route.poll_at(at(700));
        assert!(!route.mouse_mode);
        assert_eq!(route.sink.0, [(start, true), (neutral, true)]);

        route.source.0 = Some(start);
        route.poll_at(at(900));
        route.poll_at(at(1700));
        assert!(!route.mouse_mode);
        assert_eq!(route.sink.0.last(), Some(&(start, true)));
        route.source.0 = Some(neutral);
        route.poll_at(at(1710));
        assert!(route.mouse_mode);
        assert_eq!(route.sink.0.last(), Some(&(neutral, true)));

        let a = Pad {
            buttons: 0x1000,
            ..Pad::default()
        };
        route.source.0 = Some(a);
        route.poll_at(at(1750));
        assert_eq!(route.sink.0.last(), Some(&(neutral, true)));
        route.source.0 = Some(start);
        route.poll_at(at(1800));
        route.source.0 = Some(a);
        route.poll_at(at(2560));
        assert!(!route.mouse_mode);
        assert_eq!(route.sink.0.last(), Some(&(a, true)));
    }

    #[test]
    fn losing_focus_does_not_count_as_releasing_a_long_start_press() {
        let start = Pad {
            buttons: 0x10,
            ..Pad::default()
        };
        let feed = PadFeed::new(Sample {
            primary: Some(start),
            forward: true,
            ..Default::default()
        });
        let mut route = Route::new(feed.clone(), Recorder::default());
        route.intent.mouse = true;
        let now = Instant::now();
        route.poll_at(now);
        feed.publish(Sample {
            primary: Some(start),
            forward: false,
            ..Default::default()
        });
        route.poll_at(now + Duration::from_secs(1));
        assert!(!route.mouse_mode);
        assert_eq!(route.sink.0, [(start, true), (Pad::default(), true)]);
    }

    #[test]
    fn launch_model_only_describes_present_playstation_slots() {
        let mut sample = Sample {
            primary: Some(Pad::default()),
            family: Family::PlayStation,
            dualsense: u16::MAX,
            ..Default::default()
        };
        sample.additional[0] = Some(IndexedPad {
            family: 1,
            ..Default::default()
        });
        sample.additional[2] = Some(IndexedPad {
            family: 2,
            ..Default::default()
        });
        let intent = Intent::parse("0,1,0,0").unwrap();
        let (_, pads) = sample.launch(intent);
        assert_eq!(
            (pads.connected, pads.playstation, pads.dualsense),
            (11, 9, 9)
        );
        sample.dualsense = 0;
        assert_eq!(sample.launch(intent).1.dualsense, 0);
    }

    #[test]
    fn connected_native_families_bypass_forced_xbox_and_keep_their_slot() {
        let start = Intent::parse("0,1,0,0").unwrap();
        let (empty_intent, empty_pads) = Sample::default().launch(start);
        assert!(empty_intent.force);
        assert_eq!((empty_pads.connected, empty_pads.playstation), (1, 0));

        let pad = Pad {
            buttons: 0x1000,
            ..Pad::default()
        };
        let mut sample = Sample {
            forward: true,
            ..Sample::default()
        };
        sample.add(pad, Family::Xbox, false);
        let (xbox_intent, xbox_pads) = sample.launch(start);
        assert!(xbox_intent.force);
        assert_eq!((xbox_pads.connected, xbox_pads.playstation), (1, 0));
        for (family, psmap) in [(Family::PlayStation, 1), (Family::Nintendo, 0)] {
            sample.add(pad, family, true);
            let (intent, pads) = sample.launch(start);
            assert!(intent.force);
            assert!(!intent.force_xbox());
            assert_eq!((pads.connected, pads.playstation), (1, psmap));

            let feed = PadFeed::new(sample);
            let mut route = Route::new(feed.clone(), Recorder::default());
            route.intent = intent;
            route.poll();
            feed.publish(Sample::default());
            route.poll();
            feed.publish(sample);
            route.poll();
            assert_eq!(route.sink.1, [family]);
            assert_eq!(
                route.sink.0,
                [(pad, true), (Pad::default(), true), (pad, true)]
            );
            route.stop();
            assert_eq!(route.sink.0.last(), Some(&(Pad::default(), true)));

            let (ordinary, _) = sample.launch(Intent::default());
            let mut route = Route::new(feed, Recorder::default());
            route.intent = ordinary;
            route.poll();
            route.stop();
            assert_eq!(route.sink.0, [(pad, true), (Pad::default(), false)]);
        }
    }

    #[test]
    fn forced_player_one_stays_attached_through_focus_loss_and_hotplug() {
        let pressed = Pad {
            buttons: 0x1000,
            ..Default::default()
        };
        let mut route = Route::new(Source1(None), Recorder::default());
        route.intent = Intent::parse("0,1,0,0").unwrap();
        route.poll(); // No local pad at startup.
        route.source.0 = Some(pressed);
        route.poll(); // Pad connects and sends a button.
        route.source.0 = Some(Pad::default());
        route.poll(); // Unfocused: the source sends neutral, not detach.
        route.source.0 = None;
        route.poll(); // Actual unplug: player one stays attached in force mode.
        route.source.0 = Some(pressed);
        route.poll(); // No new arrival on replug.
        route.stop();
        assert_eq!(route.sink.1, [Family::Xbox]);
        assert_eq!(
            route.sink.0,
            [
                (Pad::default(), true),
                (pressed, true),
                (Pad::default(), true),
                (pressed, true),
                (Pad::default(), true),
            ]
        );
    }
    #[test]
    fn late_player_one_reconnects_to_the_same_slot_without_force() {
        let p = Pad {
            buttons: 0x1000,
            rt: 222,
            ly: -23456,
            ..Default::default()
        };
        let mut r = Route::new(Source1(None), Recorder::default());
        r.poll();
        assert!(r.sink.1.is_empty()); // Don't create a controller before one is seen.
        r.source.0 = Some(p);
        r.sink.2 = true;
        r.poll(); // First state report fails and will be retried.
        r.poll();
        r.source.0 = None;
        r.sink.2 = true;
        r.poll(); // A failed neutral report is also retried.
        r.poll();
        r.poll();
        r.source.0 = Some(p);
        r.poll();
        r.stop();
        r.stop();
        assert_eq!(
            r.sink.0,
            [
                (p, true),
                (Pad::default(), true),
                (p, true),
                (Pad::default(), false)
            ]
        );
        assert_eq!(r.sink.1, [Family::Xbox]);
    }
}
