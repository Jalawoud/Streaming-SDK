//! SDL2 is already shipped with the viewer. Use its mapped buttons (A/B/X/Y
//! are positional) and let the existing GameStream sink present player one.
use super::{Contact, Family, Pad, Sample, TOUCHPAD_CLICK, Touchpad};
use sdl2::sys::{self, SDL_GameControllerAxis as Axis, SDL_GameControllerButton as Button};
use std::{ffi::CStr, ptr::NonNull};
use streaming_input::sdl::{SdlGamepad, SdlModel};

#[cfg(all(sdl_controllers, any(target_os = "linux", windows)))]
mod power;
#[cfg(any(target_os = "linux", windows, target_os = "macos"))]
pub(super) mod snapshot;

#[cfg(sdl_controllers)]
unsafe extern "C" {
    #[cfg(any(target_os = "linux", windows, target_os = "macos"))]
    fn ml_pad_feedback_select(
        handle: *mut sys::SDL_GameController,
        is_dualsense: i32,
        capabilities: *mut u16,
        owner: *mut u64,
    );
    fn ml_pad_feedback_select_scaled(
        handle: *mut sys::SDL_GameController,
        is_dualsense: i32,
        capabilities: *mut u16,
        owner: *mut u64,
        percent: u8,
    );
    fn ml_pad_feedback_remove(handle: *mut sys::SDL_GameController);
    fn ml_pad_feedback_reset();
    fn ml_pad_motion_rate(kind: u8) -> u16;
}

#[cfg(target_os = "linux")]
mod deck_poll;
#[cfg(target_os = "linux")]
pub(super) mod dualsense_lx;
#[cfg(target_os = "linux")]
mod linux_touch;

struct Controller {
    #[cfg(target_os = "linux")]
    guard: dualsense_lx::Attachment,
    #[cfg(target_os = "linux")]
    pointer: linux_touch::Pointer,
    #[cfg(target_os = "linux")]
    raw_touch: Option<linux_touch::Reader>,
    #[cfg(target_os = "linux")]
    retry_touch: Option<std::time::Instant>,
    id: sys::SDL_JoystickID,
    handle: NonNull<sys::SDL_GameController>,
    model: SdlModel,
    #[cfg(sdl_controllers)]
    supported_buttons: u32,
    #[cfg(sdl_controllers)]
    sensors: [Sensor; 2],
}

#[cfg(sdl_controllers)]
#[derive(Default)]
struct Sensor {
    rate: u16,
    next: Option<std::time::Instant>,
    value: Option<[f32; 3]>,
}

#[cfg(sdl_controllers)]
impl Sensor {
    fn read(&mut self, handle: *mut sys::SDL_GameController, i: usize) -> Option<[f32; 3]> {
        let rate = unsafe { ml_pad_motion_rate(i as u8 + 1) };
        self.read_at(handle, i, rate)
    }

    fn read_at(
        &mut self,
        handle: *mut sys::SDL_GameController,
        i: usize,
        rate: u16,
    ) -> Option<[f32; 3]> {
        use std::time::{Duration, Instant};
        use sys::{SDL_SensorType::*, SDL_bool::*};
        let kind = [SDL_SENSOR_ACCEL, SDL_SENSOR_GYRO][i];
        if rate != self.rate {
            self.rate = rate;
            self.next = None;
            self.value = None;
        }
        if unsafe { sys::SDL_GameControllerHasSensor(handle, kind) } != SDL_TRUE {
            return None;
        }
        let enabled = unsafe { sys::SDL_GameControllerIsSensorEnabled(handle, kind) } == SDL_TRUE;
        if (rate != 0) != enabled {
            self.next = None;
            self.value = None;
            let enable = if rate != 0 { SDL_TRUE } else { SDL_FALSE };
            if unsafe { sys::SDL_GameControllerSetSensorEnabled(handle, kind, enable) } != 0 {
                return None;
            }
        }
        if rate == 0 {
            return None;
        }
        let now = Instant::now();
        if self.next.is_none_or(|time| now >= time) {
            // Match M6's millisecond decimation and axis units.
            self.next = Some(now + Duration::from_millis(1000u64.div_ceil(rate.into())));
            let mut value = [0.0f32; 3];
            self.value = None;
            if unsafe { sys::SDL_GameControllerGetSensorData(handle, kind, value.as_mut_ptr(), 3) }
                == 0
            {
                self.value = Some(if i == 1 {
                    value.map(f32::to_degrees)
                } else {
                    value
                });
            }
        }
        self.value
    }
}

#[cfg(sdl_controllers)]
fn battery(level: sys::SDL_JoystickPowerLevel) -> Option<(u8, u8)> {
    use sys::SDL_JoystickPowerLevel::*;
    // M6's SDL2 mapping: there is no exact percentage, particularly on USB.
    Some(match level {
        SDL_JOYSTICK_POWER_UNKNOWN => (0, 255),
        SDL_JOYSTICK_POWER_WIRED => (3, 255),
        SDL_JOYSTICK_POWER_EMPTY => (2, 5),
        SDL_JOYSTICK_POWER_LOW => (2, 20),
        SDL_JOYSTICK_POWER_MEDIUM => (2, 50),
        SDL_JOYSTICK_POWER_FULL => (2, 90),
        _ => return None,
    })
}

const DUALSENSE: &str = "SDL DualSense";

pub(super) fn identity(model: SdlModel) -> (Family, &'static str) {
    use SdlModel::*;
    match model {
        Xbox360 | XboxOne | XboxSeries => (Family::Xbox, "SDL Xbox"),
        DualShock3 => (Family::PlayStation, "SDL DualShock 3"),
        DualShock4 => (Family::PlayStation, "SDL DualShock 4"),
        DualSense => (Family::PlayStation, DUALSENSE),
        SwitchPro => (Family::Nintendo, "SDL Switch Pro"),
        JoyCon => (Family::Nintendo, "SDL Joy-Con"),
        Steam => (Family::Steam, "SDL Steam Controller"),
        Unknown => (Family::Unknown, "SDL mapped gamepad"),
    }
}

// These indices define the order of physical positions in sdl-gamepad/1.
// Only SDL owns the devices. The worker selects a primary and maps controls
// from anonymous controller classes whenever the topology changes.
const BUTTONS: [Button; 15] = [
    Button::SDL_CONTROLLER_BUTTON_A,
    Button::SDL_CONTROLLER_BUTTON_B,
    Button::SDL_CONTROLLER_BUTTON_X,
    Button::SDL_CONTROLLER_BUTTON_Y,
    Button::SDL_CONTROLLER_BUTTON_BACK,
    Button::SDL_CONTROLLER_BUTTON_START,
    Button::SDL_CONTROLLER_BUTTON_LEFTSTICK,
    Button::SDL_CONTROLLER_BUTTON_RIGHTSTICK,
    Button::SDL_CONTROLLER_BUTTON_LEFTSHOULDER,
    Button::SDL_CONTROLLER_BUTTON_RIGHTSHOULDER,
    Button::SDL_CONTROLLER_BUTTON_DPAD_UP,
    Button::SDL_CONTROLLER_BUTTON_DPAD_DOWN,
    Button::SDL_CONTROLLER_BUTTON_DPAD_LEFT,
    Button::SDL_CONTROLLER_BUTTON_DPAD_RIGHT,
    Button::SDL_CONTROLLER_BUTTON_TOUCHPAD,
];

struct Mapping {
    classes: Vec<u8>,
    primary: usize,
    invert: u8,
    #[cfg(target_os = "linux")]
    guard: bool,
    #[cfg(target_os = "linux")]
    guard_settings: Option<dualsense_lx::Settings>,
    #[cfg(target_os = "linux")]
    capture_pointer: bool,
    buttons: [u32; BUTTONS.len()],
    triggers: Vec<u16>,
}

impl Mapping {
    const LENGTH: usize = 5 + BUTTONS.len() + 255 * 2;

    fn request(classes: Vec<u8>) -> crate::control::Result<Self> {
        #[cfg(target_os = "linux")]
        let settings = classes
            .contains(&3)
            .then(dualsense_lx::Settings::load)
            .flatten();
        #[cfg(target_os = "linux")]
        let guard = settings.is_some();
        #[cfg(not(target_os = "linux"))]
        let guard = false;
        let map = Self::request_with(classes, guard, |request, size| {
            // A refused version closes an isolated channel. Open a fresh
            // one for a legacy worker, never switch to native execution.
            crate::plugins::sdk_worker::Builtin::new(Pads::MODULE.id)?.request(request, size)
        })?;
        #[cfg(target_os = "linux")]
        let map = Self {
            guard_settings: settings.filter(|_| map.guard),
            ..map
        };
        Ok(map)
    }

    fn request_with(
        classes: Vec<u8>,
        guard: bool,
        mut send: impl FnMut(&[u8], usize) -> crate::control::Result<Vec<u8>>,
    ) -> crate::control::Result<Self> {
        let mut ask = |version: &[u8], size| {
            let mut request = version.to_vec();
            request.extend_from_slice(&classes);
            send(&request, size)
        };
        #[cfg(target_os = "linux")]
        if guard && let Ok(response) = ask(b"sdl-gamepad/3", Self::LENGTH + 2) {
            let (&flag, mapping) = response.split_last().ok_or("empty SDL mapping")?;
            let mut map = Self::decode(classes, mapping).ok_or("invalid SDL mapping")?;
            if mapping.len() != Self::LENGTH + 1
                || flag > 1
                || (flag == 1 && map.classes[map.primary] != 3)
            {
                return Err("invalid SDL guard policy".into());
            }
            map.guard = flag == 1;
            return Ok(map);
        }
        #[cfg(not(target_os = "linux"))]
        let _ = guard;
        #[cfg(target_os = "linux")]
        let response = ask(b"sdl-gamepad/2", Self::LENGTH + 1)
            .or_else(|_| ask(b"sdl-gamepad/1", Self::LENGTH))?;
        #[cfg(not(target_os = "linux"))]
        let response = ask(b"sdl-gamepad/1", Self::LENGTH)?;
        Self::decode(classes, &response)
            .ok_or_else(|| "invalid SDL gamepad mapping from worker".into())
    }

    fn decode(classes: Vec<u8>, reply: &[u8]) -> Option<Self> {
        // A legacy worker cannot authorize a grab. Check the v2 flag and the
        // actual class independently of the worker's choice of primary.
        #[cfg(target_os = "linux")]
        let (reply, capture_pointer) = match reply.len() {
            Self::LENGTH => (reply, false),
            n if n == Self::LENGTH + 1 && reply[Self::LENGTH] <= 1 => {
                (&reply[..Self::LENGTH], reply[Self::LENGTH] == 1)
            }
            _ => return None,
        };
        if reply.len() != Self::LENGTH {
            return None;
        }
        let primary = u32::from_le_bytes(reply[..4].try_into().ok()?) as usize;
        let invert = reply[4];
        if primary >= classes.len() || invert & !0xf != 0 {
            return None;
        }
        #[cfg(target_os = "linux")]
        if capture_pointer && classes[primary] != 3 {
            return None;
        }
        let (positions, edges) = reply[5..].split_at(BUTTONS.len());
        let mut buttons = [0u32; BUTTONS.len()];
        for (mask, &bit) in buttons.iter_mut().zip(positions) {
            *mask = 1u32.checked_shl(bit.into())?;
        }
        // Require a bijection and keep the physical disconnect chord local.
        // A map must not move Start, Back or either shoulder to another key.
        if buttons.iter().fold(0, |all, bit| all | bit)
            != (super::STANDARD_BUTTONS | TOUCHPAD_CLICK)
            || buttons[4..6] != [0x0020, 0x0010]
            || buttons[8..10] != [0x0100, 0x0200]
        {
            return None;
        }
        let triggers: Vec<_> = edges
            .as_chunks::<2>()
            .0
            .iter()
            .copied()
            .map(u16::from_le_bytes)
            .collect();
        if triggers[0] == 0
            || triggers[254] > i16::MAX as u16
            || triggers.windows(2).any(|pair| pair[0] >= pair[1])
        {
            return None;
        }
        Some(Self {
            classes,
            primary,
            invert,
            #[cfg(target_os = "linux")]
            guard: false,
            #[cfg(target_os = "linux")]
            guard_settings: None,
            #[cfg(target_os = "linux")]
            capture_pointer,
            buttons,
            triggers,
        })
    }

    fn apply(&self, sample: SdlGamepad) -> Pad {
        // Preserve SDK mappings for paddles and miscellaneous buttons that
        // are outside the worker's fixed vocabulary.
        let mut buttons = sample.moonlight().buttons & !(super::STANDARD_BUTTONS | TOUCHPAD_CLICK);
        for (button, bit) in BUTTONS.into_iter().zip(self.buttons) {
            if sample.buttons & (1 << button as u32) != 0 {
                buttons |= bit;
            }
        }
        let [lx, ly, rx, ry, lt, rt] = sample.axes;
        Pad {
            buttons,
            lt: self.trigger(lt),
            rt: self.trigger(rt),
            lx: self.stick(0, lx),
            ly: self.stick(1, ly),
            rx: self.stick(2, rx),
            ry: self.stick(3, ry),
        }
    }

    fn trigger(&self, value: i16) -> u8 {
        self.triggers
            .partition_point(|edge| *edge <= value.max(0) as u16) as u8
    }

    fn stick(&self, axis: u8, value: i16) -> i16 {
        if self.invert & (1 << axis) != 0 {
            value.saturating_neg()
        } else {
            value
        }
    }
}

// Use the same selection for capability discovery and polling. Guide is local
// to the viewer. Applications using SdlGamepad directly can still forward it.
fn mapped_buttons(mut include: impl FnMut(Button) -> bool) -> u32 {
    use Button::*;
    let mut bits = 0;
    for button in BUTTONS.into_iter().chain([
        SDL_CONTROLLER_BUTTON_MISC1,
        SDL_CONTROLLER_BUTTON_PADDLE1,
        SDL_CONTROLLER_BUTTON_PADDLE2,
        SDL_CONTROLLER_BUTTON_PADDLE3,
        SDL_CONTROLLER_BUTTON_PADDLE4,
    ]) {
        if include(button) {
            bits |= 1 << (button as u32);
        }
    }
    bits
}

impl Controller {
    fn class(&self) -> u8 {
        match self.model {
            SdlModel::DualSense => 3,
            SdlModel::DualShock3 | SdlModel::DualShock4 => 1,
            // Steam and Nintendo pads have the same selection priority.
            SdlModel::SwitchPro | SdlModel::JoyCon | SdlModel::Steam => 2,
            _ => 0,
        }
    }
    #[cfg(sdl_controllers)]
    fn battery(&self) -> Option<(u8, u8)> {
        // SAFETY: this controller owns the live handle and its joystick.
        let stick = unsafe { sys::SDL_GameControllerGetJoystick(self.handle.as_ptr()) };
        if stick.is_null() {
            return None;
        }
        #[cfg(any(target_os = "linux", windows))]
        if let Some(reading) = power::sample(self.id, stick.cast()) {
            return Some(reading);
        }
        battery(unsafe { sys::SDL_JoystickCurrentPowerLevel(stick) })
    }

    fn raw_sample(&mut self) -> SdlGamepad {
        let handle = self.handle.as_ptr();
        let mut sample = SdlGamepad::default();
        // SAFETY: the handle remains open and SDL's joystick lock keeps the sample coherent.
        sample.buttons = mapped_buttons(|button| unsafe {
            sys::SDL_GameControllerGetButton(handle, button) != 0
        });
        let axis = |a| unsafe { sys::SDL_GameControllerGetAxis(handle, a) };
        sample.axes = [
            axis(Axis::SDL_CONTROLLER_AXIS_LEFTX),
            axis(Axis::SDL_CONTROLLER_AXIS_LEFTY),
            axis(Axis::SDL_CONTROLLER_AXIS_RIGHTX),
            axis(Axis::SDL_CONTROLLER_AXIS_RIGHTY),
            axis(Axis::SDL_CONTROLLER_AXIS_TRIGGERLEFT),
            axis(Axis::SDL_CONTROLLER_AXIS_TRIGGERRIGHT),
        ];
        #[cfg(target_os = "linux")]
        {
            sample.axes[0] = self.guard.filter(sample.axes[0], sample.axes[1]);
        }
        sample
    }
    #[cfg(target_os = "linux")]
    fn raw_surface(&mut self, missing: bool) -> Option<(bool, Touchpad)> {
        if self.model != SdlModel::DualSense {
            return None;
        }
        // evdev may appear before its associated hidraw node is readable.
        let now = std::time::Instant::now();
        if self.raw_touch.is_none() && missing && self.retry_touch.is_none_or(|next| now >= next) {
            self.raw_touch = linux_touch::Reader::open(self.handle);
            if self.raw_touch.is_none() && self.retry_touch.is_none() {
                eprintln!("[input] DualSense touch unavailable, retrying while connected");
            }
            self.retry_touch = Some(now + std::time::Duration::from_secs(1));
        }
        let reading = self.raw_touch.as_mut()?.sample(self.id);
        if reading.is_none() {
            self.raw_touch = None;
            self.retry_touch = None;
        }
        reading
    }

    fn touchpad(&self, index: i32) -> Option<Touchpad> {
        let handle = self.handle.as_ptr();
        if unsafe { sys::SDL_GameControllerGetNumTouchpads(handle) } <= index {
            return None;
        }
        let count = unsafe { sys::SDL_GameControllerGetNumTouchpadFingers(handle, index) };
        if count <= 0 {
            return None;
        }
        let fingers = std::array::from_fn(|i| {
            if i as i32 >= count {
                return None;
            }
            let mut down = 0;
            let mut contact = Contact {
                x: 0.0,
                y: 0.0,
                pressure: 0.0,
            };
            let result = unsafe {
                sys::SDL_GameControllerGetTouchpadFinger(
                    handle,
                    index,
                    i as i32,
                    &mut down,
                    &mut contact.x,
                    &mut contact.y,
                    &mut contact.pressure,
                )
            };
            (result == 0 && down != 0).then_some(contact)
        });
        Some(Touchpad {
            device: self.id,
            fingers,
        })
    }
}

impl Drop for Controller {
    fn drop(&mut self) {
        // SAFETY: close exactly the reference obtained in SDL_GameControllerOpen.
        unsafe {
            #[cfg(sdl_controllers)]
            ml_pad_feedback_remove(self.handle.as_ptr());
            sys::SDL_GameControllerClose(self.handle.as_ptr());
        }
    }
}

struct JoystickLock;
impl JoystickLock {
    fn acquire() -> Self {
        unsafe { sys::SDL_LockJoysticks() };
        Self
    }
}
impl Drop for JoystickLock {
    fn drop(&mut self) {
        unsafe { sys::SDL_UnlockJoysticks() };
    }
}

pub struct Pads {
    pub(super) controls: crate::viewer::controller::Cursor,
    controllers: Vec<Controller>,
    mapping: Option<Mapping>,
    #[cfg(target_os = "linux")]
    poll: Option<deck_poll::Poll>,
    #[cfg(sdl_controllers)]
    selected: Option<sys::SDL_JoystickID>,
}
impl Pads {
    pub fn open() -> Result<Self, String> {
        // SDL's Android joystick driver calls Java during initialization.
        // SDL_SetMainReady alone does not provide a JVM in a native process.
        #[cfg(target_os = "android")]
        if !crate::android::has_jvm() {
            return Err("Android gamepad capture requires SDL initialized by a JVM".into());
        }
        // The viewer opens, polls and drops these handles on its SDL event
        // thread; the transport worker receives only plain sampled state.
        // Still read physical state in the background for the local chord.
        unsafe {
            sys::SDL_SetHint(
                sys::SDL_HINT_JOYSTICK_ALLOW_BACKGROUND_EVENTS
                    .as_ptr()
                    .cast(),
                c"1".as_ptr(),
            );
            // DualSense over Bluetooth needs enhanced reports for touch.
            // Set the SDL2 hint (also understood by SDL2-compat) before opening pads.
            sys::SDL_SetHint(
                sys::SDL_HINT_JOYSTICK_HIDAPI_PS4_RUMBLE.as_ptr().cast(),
                c"1".as_ptr(),
            );
            sys::SDL_SetHint(
                sys::SDL_HINT_JOYSTICK_HIDAPI_PS5_RUMBLE.as_ptr().cast(),
                c"1".as_ptr(),
            );
            sys::SDL_SetHint(c"SDL_JOYSTICK_ENHANCED_REPORTS".as_ptr(), c"1".as_ptr());
            // Respect application hints and environment overrides. Mobile
            // apps decide when to request Bluetooth access themselves.
            #[cfg(any(target_os = "linux", target_os = "macos", windows))]
            sys::SDL_SetHintWithPriority(
                sys::SDL_HINT_JOYSTICK_HIDAPI_STEAM.as_ptr().cast(),
                c"1".as_ptr(),
                sys::SDL_HintPriority::SDL_HINT_DEFAULT,
            );
            if sys::SDL_InitSubSystem(sys::SDL_INIT_GAMECONTROLLER) != 0 {
                return Err(CStr::from_ptr(sys::SDL_GetError())
                    .to_string_lossy()
                    .into_owned());
            }
            // Don't disable the entire joystick/gamepad event groups: SDL2
            // maps that to SDL3's flags, including device add/remove events.
            // The viewer drains events; polling below still reads the state.
        }
        Ok(Self {
            controls: Default::default(),
            controllers: Vec::new(),
            mapping: None,
            #[cfg(target_os = "linux")]
            poll: None,
            #[cfg(sdl_controllers)]
            selected: None,
        })
    }

    pub fn read(&mut self) -> crate::control::Result<(Sample, Option<&'static str>)> {
        self.read_matching(|_| true)
    }

    #[cfg(target_os = "linux")]
    fn update_pointer(&mut self, selected: Option<sys::SDL_JoystickID>) {
        let selected =
            selected.filter(|_| self.mapping.as_ref().is_some_and(|m| m.capture_pointer));
        for pad in &mut self.controllers {
            let claim = selected == Some(pad.id) && pad.model == SdlModel::DualSense;
            pad.pointer.update(claim, pad.handle);
        }
    }

    #[cfg(sdl_controllers)]
    pub(super) fn viewer_read(
        &mut self,
        focused: bool,
    ) -> crate::control::Result<(Sample, Option<&'static str>)> {
        let result = if focused {
            self.read()
        } else {
            self.read_active(|_| true, false)
        };
        #[cfg(target_os = "linux")]
        {
            // Do not acquire from a cached frame: the Deck update thread may
            // be holding SDL's lock. Releasing on focus loss needs no SDL call.
            if !focused || result.is_err() {
                self.update_pointer(None);
                self.release_guards();
            } else if !self.updating() {
                let surface = result.as_ref().ok().and_then(|(s, _)| s.touchpad.as_ref());
                self.update_pointer(self.selected.filter(|_| surface.is_some()));
            }
        }
        let (mut sample, selected) = result?;
        // A pending poll may return the previous frame. Do not refresh its
        // timestamp or deliver that frame to a newly approved observer.
        if !focused || !self.updating() {
            self.controls.observe(
                sample
                    .primary
                    .filter(|_| focused)
                    .map(|p| [p.lx, p.ly, p.rx, p.ry]),
            );
        }
        if focused && let Some(p) = &mut sample.primary {
            self.controls
                .sticks(&mut p.lx, &mut p.ly, &mut p.rx, &mut p.ry);
        }
        Ok((sample, selected))
    }

    pub(super) fn updating(&self) -> bool {
        #[cfg(target_os = "linux")]
        if let Some(poll) = &self.poll {
            return poll.pending;
        }
        false
    }

    // Caller holds the joystick lock. Retire handles after releasing it.
    fn discover(
        &mut self,
        matches: impl Fn(sys::SDL_JoystickID) -> bool,
        #[cfg_attr(not(target_os = "linux"), allow(unused_variables))] allow_async: bool,
    ) -> Vec<Controller> {
        // Retiring feedback can join the PCM worker, which may be using SDL.
        let retired: Vec<_> = self
            .controllers
            .extract_if(.., |pad| unsafe {
                sys::SDL_GameControllerGetAttached(pad.handle.as_ptr()) != sys::SDL_bool::SDL_TRUE
            })
            .collect();
        for index in 0..unsafe { sys::SDL_NumJoysticks() } {
            let id = unsafe { sys::SDL_JoystickGetDeviceInstanceID(index) };
            if id < 0
                || !matches(id)
                || self.controllers.iter().any(|pad| pad.id == id)
                || unsafe { sys::SDL_IsGameController(index) != sys::SDL_bool::SDL_TRUE }
            {
                continue;
            }
            if let Some(handle) = NonNull::new(unsafe { sys::SDL_GameControllerOpen(index) }) {
                #[cfg(target_os = "linux")]
                if allow_async
                    && self.poll.is_none()
                    && unsafe {
                        sys::SDL_GameControllerGetVendor(handle.as_ptr()) == 0x28de
                            && sys::SDL_GameControllerGetProduct(handle.as_ptr()) == 0x1205
                    }
                {
                    self.poll = deck_poll::Poll::open();
                }
                let model = unsafe {
                    SdlModel::from_sdl2(
                        sys::SDL_GameControllerGetType(handle.as_ptr()) as i32,
                        sys::SDL_GameControllerGetVendor(handle.as_ptr()),
                        sys::SDL_GameControllerGetProduct(handle.as_ptr()),
                    )
                };
                // Keep the standard buttons available for desktop mappings.
                // Query optional controls once, while opening the device.
                #[cfg(sdl_controllers)]
                let supported_buttons = SdlGamepad {
                    buttons: mapped_buttons(|button| unsafe {
                        sys::SDL_GameControllerHasButton(handle.as_ptr(), button)
                            == sys::SDL_bool::SDL_TRUE
                    }),
                    ..Default::default()
                }
                .moonlight()
                .buttons
                    | super::STANDARD_BUTTONS;
                self.controllers.push(Controller {
                    id,
                    handle,
                    #[cfg(target_os = "linux")]
                    guard: Default::default(),
                    #[cfg(target_os = "linux")]
                    pointer: Default::default(),
                    #[cfg(target_os = "linux")]
                    raw_touch: None,
                    #[cfg(target_os = "linux")]
                    retry_touch: None,
                    model,
                    #[cfg(sdl_controllers)]
                    supported_buttons,
                    #[cfg(sdl_controllers)]
                    sensors: Default::default(),
                });
            }
        }
        retired
    }

    fn read_matching(
        &mut self,
        matches: impl Fn(sys::SDL_JoystickID) -> bool,
    ) -> crate::control::Result<(Sample, Option<&'static str>)> {
        self.read_active(matches, true)
    }

    #[cfg(target_os = "linux")]
    fn release_guards(&mut self) {
        for pad in &mut self.controllers {
            pad.guard = Default::default();
        }
    }

    fn read_active(
        &mut self,
        matches: impl Fn(sys::SDL_JoystickID) -> bool,
        _focused: bool,
    ) -> crate::control::Result<(Sample, Option<&'static str>)> {
        // SAFETY: the subsystem is live; update cached state and discover
        // hotplug explicitly. Lock device indexes across enumeration and open.
        #[cfg(target_os = "linux")]
        if let Some(poll) = &mut self.poll {
            match poll.ready() {
                Some(false) => return Ok(poll.previous),
                Some(true) => (),
                None => self.poll = None,
            }
        }
        #[cfg(target_os = "linux")]
        if self.poll.is_none() {
            unsafe { sys::SDL_GameControllerUpdate() };
        }
        #[cfg(not(target_os = "linux"))]
        unsafe {
            sys::SDL_GameControllerUpdate()
        };
        let mut lock = JoystickLock::acquire();
        let retired = self.discover(matches, true);
        if self.controllers.is_empty() {
            self.mapping = None;
        } else if self.mapping.as_ref().is_none_or(|map| {
            !self
                .controllers
                .iter()
                .map(Controller::class)
                .eq(map.classes.iter().copied())
        }) {
            // Never block the SDL event and audio threads while starting a
            // worker. The open handles remain owned by this event thread.
            drop(lock);
            let classes: Vec<_> = self.controllers.iter().map(Controller::class).collect();
            self.mapping = Some(Mapping::request(classes)?);
            lock = JoystickLock::acquire();
        }

        let mut sample = Sample::default();
        let mut selected = None;
        #[cfg(sdl_controllers)]
        {
            self.selected = None;
        }
        if let Some(map) = &self.mapping {
            for (index, pad) in self.controllers.iter_mut().enumerate() {
                let (family, label) = identity(pad.model);
                #[cfg(target_os = "linux")]
                pad.guard.update(
                    map.guard_settings
                        .as_ref()
                        .filter(|_| _focused && index == map.primary),
                    pad.handle,
                );
                let raw = pad.raw_sample();
                let state = map.apply(raw);
                sample.add(state, family, index == map.primary);
                if index != map.primary {
                    sample.local_shortcuts(index, state.buttons);
                    continue;
                }
                // SDL's first instance ID can be zero. Reserve zero for
                // an absent controller in the owner's controls record.
                sample.controls_source = ((pad.id as u32).wrapping_add(1), raw.moonlight().buttons);
                sample.dualsense = u16::from(pad.model == SdlModel::DualSense);
                sample.touchpad = match family {
                    Family::PlayStation | Family::Steam => pad.touchpad(0),
                    _ => None,
                };
                sample.second = if family == Family::Steam && sample.touchpad.is_some() {
                    pad.touchpad(1)
                } else {
                    None
                };
                #[cfg(target_os = "linux")]
                if let Some((click, surface)) = pad.raw_surface(sample.touchpad.is_none()) {
                    sample.touchpad = Some(surface);
                    if click {
                        sample.primary.get_or_insert_default().buttons |= TOUCHPAD_CLICK;
                    }
                }
                selected = Some(label);
                #[cfg(sdl_controllers)]
                {
                    self.selected = Some(pad.id);
                }
            }
        }
        drop(lock);
        drop(retired);
        #[cfg(target_os = "linux")]
        if let Some(poll) = &mut self.poll {
            poll.previous = (sample, selected);
        }
        Ok((sample, selected))
    }

    #[cfg(all(sdl_controllers, test, target_os = "linux"))]
    pub fn feedback(&mut self) -> super::Feedback {
        self.feedback_scaled(100)
    }

    #[cfg(sdl_controllers)]
    pub fn feedback_scaled(&mut self, percent: u8) -> super::Feedback {
        #[cfg(target_os = "linux")]
        if let Some(poll) = &self.poll
            && poll.pending
        {
            return poll.previous.0.feedback;
        }
        let selected = self
            .controllers
            .iter_mut()
            .find(|pad| Some(pad.id) == self.selected);
        let (handle, dualsense) = selected
            .as_ref()
            .map_or((std::ptr::null_mut(), false), |pad| {
                (pad.handle.as_ptr(), pad.model == SdlModel::DualSense)
            });
        let mut result = super::Feedback::default();
        // The viewer alone owns the handle. Never open endpoints while holding
        // the joystick lock (the PCM backend may call back into SDL).
        unsafe {
            ml_pad_feedback_select_scaled(
                handle,
                dualsense.into(),
                &mut result.caps,
                &mut result.speaker_owner,
                percent,
            );
        }
        if let Some(pad) = selected {
            result.buttons = pad.supported_buttons;
            result.motion = std::array::from_fn(|i| pad.sensors[i].read(handle, i));
            result.battery = pad.battery();
        }
        #[cfg(target_os = "linux")]
        if let Some(poll) = &mut self.poll {
            poll.previous.0.feedback = result;
        }
        result
    }
}

impl Drop for Pads {
    fn drop(&mut self) {
        #[cfg(target_os = "linux")]
        {
            // Release desktop input before joining a potentially slow USB poll.
            self.update_pointer(None);
            drop(self.poll.take());
        }
        #[cfg(sdl_controllers)]
        unsafe {
            ml_pad_feedback_reset()
        };
        self.controllers.clear();
        unsafe { sys::SDL_QuitSubSystem(sys::SDL_INIT_GAMECONTROLLER) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn controller_broker_rejects_invalid_worker_mappings() {
        let good = crate::plugins::sdk_worker::Builtin::new("core.sdl-gamepad")
            .unwrap()
            .request(b"sdl-gamepad/1\x00\x03", Mapping::LENGTH)
            .unwrap();
        let decode = |bytes: &[u8]| Mapping::decode(vec![0, 3], bytes);
        let map = decode(&good).unwrap();
        assert_eq!(map.primary, 1);
        #[cfg(target_os = "linux")]
        {
            assert!(!map.capture_pointer);
            let mut v2 = good.clone();
            v2.push(1);
            assert!(decode(&v2).unwrap().capture_pointer);
            assert!(Mapping::decode(vec![3, 0], &v2).is_none());
            v2[Mapping::LENGTH] = 2;
            assert!(decode(&v2).is_none());
            assert!(Mapping::request(vec![0, 3]).unwrap().capture_pointer);
        }
        assert_eq!(map.trigger(-1), 0);
        assert_eq!(map.trigger(32767), 255);
        assert_eq!(map.stick(1, i16::MIN), i16::MAX);
        for raw in [i16::MIN, -1, 0, 1, i16::MAX] {
            let pressed = SdlGamepad {
                axes: [raw; 6],
                ..Default::default()
            };
            let state = map.apply(pressed);
            let expected = pressed.moonlight();
            assert_eq!([state.lx, state.ly, state.rx, state.ry], expected.sticks);
            assert_eq!([state.lt, state.rt], expected.triggers);
        }
        assert!(decode(&good[1..]).is_none());
        let mut changed_chord = good.clone();
        changed_chord.swap(5, 5 + 4); // A exchanged with Back
        assert!(decode(&changed_chord).is_none());
        for (field, invalid) in [
            (0, 2),
            (4, 16),
            (5, 32),
            (5, good[6]),
            (20, 0),
            (22, 1),
            (Mapping::LENGTH - 1, 255),
        ] {
            let mut reply = good.clone();
            reply[field] = invalid;
            assert!(decode(&reply).is_none(), "field {field}");
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn guard_requires_opt_in_and_a_matching_provider_claim() {
        let negotiate = |class, opt_in, flag: Option<u8>| {
            Mapping::request_with(vec![class], opt_in, |request, size| {
                if request.starts_with(b"sdl-gamepad/3") && flag.is_none() {
                    return Err("legacy provider".into());
                }
                let mut reply = crate::plugins::sdk_worker::Builtin::new("core.sdl-gamepad")?
                    .request(request, size)?;
                if request.starts_with(b"sdl-gamepad/3") {
                    reply[Mapping::LENGTH + 1] = flag.unwrap();
                }
                Ok(reply)
            })
        };
        assert!(!negotiate(3, false, Some(1)).unwrap().guard);
        assert!(!negotiate(3, true, None).unwrap().guard);
        assert!(!negotiate(3, true, Some(0)).unwrap().guard);
        assert!(negotiate(3, true, Some(1)).unwrap().guard);
        assert!(negotiate(3, true, Some(2)).is_err());
        assert!(negotiate(0, true, Some(1)).is_err());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn legacy_worker_and_declined_claim_never_suppress_a_pointer() {
        let mut requests = Vec::new();
        let map = Mapping::request_with(vec![0, 3], false, |request, size| {
            requests.push((request.to_vec(), size));
            if request.starts_with(b"sdl-gamepad/2") {
                return Err("unsupported version".into());
            }
            crate::plugins::sdk_worker::Builtin::new("core.sdl-gamepad")?.request(request, size)
        })
        .unwrap();
        assert_eq!(
            requests,
            [
                (b"sdl-gamepad/2\x00\x03".to_vec(), Mapping::LENGTH + 1),
                (b"sdl-gamepad/1\x00\x03".to_vec(), Mapping::LENGTH),
            ]
        );
        assert_eq!(map.primary, 1);
        assert!(!map.capture_pointer);
        let declined = Mapping::request_with(vec![3], false, |request, size| {
            let mut reply = crate::plugins::sdk_worker::Builtin::new("core.sdl-gamepad")?
                .request(request, size)?;
            reply[Mapping::LENGTH] = 0;
            Ok(reply)
        })
        .unwrap();
        assert!(!declined.capture_pointer);
    }

    struct VirtualPad {
        id: sys::SDL_JoystickID,
        handle: *mut sys::SDL_Joystick,
    }

    impl VirtualPad {
        fn attach(dualsense: bool) -> Self {
            if dualsense {
                Self::with_ids(0x054c, 0x0ce6)
            } else {
                Self::with_ids(0, 0)
            }
        }

        fn with_ids(vendor: u16, product: u16) -> Self {
            // SDL requires the descriptor to be zeroed before setting fields.
            let mut desc: sys::SDL_VirtualJoystickDesc = unsafe { std::mem::zeroed() };
            desc.version = sys::SDL_VIRTUAL_JOYSTICK_DESC_VERSION as u16;
            desc.type_ = sys::SDL_JoystickType::SDL_JOYSTICK_TYPE_GAMECONTROLLER as u16;
            desc.naxes = Axis::SDL_CONTROLLER_AXIS_MAX as u16;
            desc.nbuttons = Button::SDL_CONTROLLER_BUTTON_MAX as u16;
            desc.name = if vendor == 0x054c {
                c"Fixture DualSense"
            } else {
                c"Fixture handheld"
            }
            .as_ptr();
            desc.vendor_id = vendor;
            desc.product_id = product;
            let _lock = JoystickLock::acquire();
            let index = unsafe { sys::SDL_JoystickAttachVirtualEx(&desc) };
            assert!(index >= 0);
            let handle = unsafe { sys::SDL_JoystickOpen(index) };
            assert!(!handle.is_null());
            Self {
                id: unsafe { sys::SDL_JoystickInstanceID(handle) },
                handle,
            }
        }

        fn press(&self, button: Button) {
            assert_eq!(
                unsafe { sys::SDL_JoystickSetVirtualButton(self.handle, button as i32, 1) },
                0
            );
        }

        fn axis(&self, axis: Axis, value: i16) {
            assert_eq!(
                unsafe { sys::SDL_JoystickSetVirtualAxis(self.handle, axis as i32, value) },
                0
            );
        }
    }

    impl Drop for VirtualPad {
        fn drop(&mut self) {
            let _lock = JoystickLock::acquire();
            let index = (0..unsafe { sys::SDL_NumJoysticks() })
                .find(|&i| unsafe { sys::SDL_JoystickGetDeviceInstanceID(i) } == self.id);
            unsafe {
                sys::SDL_JoystickClose(self.handle);
                if let Some(index) = index {
                    sys::SDL_JoystickDetachVirtual(index);
                }
            }
        }
    }

    #[cfg(sdl_controllers)]
    #[test]
    fn battery_states_match_m6() {
        use sys::SDL_JoystickPowerLevel::*;
        assert_eq!(battery(SDL_JOYSTICK_POWER_UNKNOWN), Some((0, 255)));
        assert_eq!(battery(SDL_JOYSTICK_POWER_WIRED), Some((3, 255)));
        assert_eq!(battery(SDL_JOYSTICK_POWER_EMPTY), Some((2, 5)));
        assert_eq!(battery(SDL_JOYSTICK_POWER_LOW), Some((2, 20)));
        assert_eq!(battery(SDL_JOYSTICK_POWER_MEDIUM), Some((2, 50)));
        assert_eq!(battery(SDL_JOYSTICK_POWER_FULL), Some((2, 90)));
    }

    #[test]
    fn identifies_supported_families_and_does_not_guess_unknown_pads() {
        use sys::SDL_GameControllerType::*;
        let cases = [
            (SDL_CONTROLLER_TYPE_XBOX360, Family::Xbox, "SDL Xbox"),
            (SDL_CONTROLLER_TYPE_XBOXONE, Family::Xbox, "SDL Xbox"),
            (
                SDL_CONTROLLER_TYPE_PS3,
                Family::PlayStation,
                "SDL DualShock 3",
            ),
            (
                SDL_CONTROLLER_TYPE_PS4,
                Family::PlayStation,
                "SDL DualShock 4",
            ),
            (SDL_CONTROLLER_TYPE_PS5, Family::PlayStation, DUALSENSE),
            (
                SDL_CONTROLLER_TYPE_NINTENDO_SWITCH_PRO,
                Family::Nintendo,
                "SDL Switch Pro",
            ),
            (
                SDL_CONTROLLER_TYPE_NINTENDO_SWITCH_JOYCON_LEFT,
                Family::Nintendo,
                "SDL Joy-Con",
            ),
            (
                SDL_CONTROLLER_TYPE_NINTENDO_SWITCH_JOYCON_RIGHT,
                Family::Nintendo,
                "SDL Joy-Con",
            ),
            (
                SDL_CONTROLLER_TYPE_NINTENDO_SWITCH_JOYCON_PAIR,
                Family::Nintendo,
                "SDL Joy-Con",
            ),
            (
                SDL_CONTROLLER_TYPE_UNKNOWN,
                Family::Unknown,
                "SDL mapped gamepad",
            ),
        ];
        for (kind, family, label) in cases {
            assert_eq!(
                identity(SdlModel::from_sdl2(kind as i32, 0, 0)),
                (family, label)
            );
        }
        assert_eq!(
            identity(SdlModel::from_sdl2(0, 0x054c, 0x0ce6)),
            (Family::PlayStation, DUALSENSE)
        );
        assert_eq!(
            identity(SdlModel::from_sdl2(0, 0x28de, 0x1302)),
            (Family::Steam, "SDL Steam Controller")
        );
    }

    #[test]
    fn viewer_maps_extended_controls_and_reserves_guide() {
        let reply = crate::plugins::sdk_worker::Builtin::new("core.sdl-gamepad")
            .unwrap()
            .request(b"sdl-gamepad/1\x00", Mapping::LENGTH)
            .unwrap();
        let map = Mapping::decode(vec![0], &reply).unwrap();
        use Button::*;
        for (button, expected) in [
            (SDL_CONTROLLER_BUTTON_GUIDE, 0),
            (SDL_CONTROLLER_BUTTON_MISC1, 0x20_0000),
            (SDL_CONTROLLER_BUTTON_PADDLE1, 0x01_0000),
            (SDL_CONTROLLER_BUTTON_PADDLE2, 0x02_0000),
            (SDL_CONTROLLER_BUTTON_PADDLE3, 0x04_0000),
            (SDL_CONTROLLER_BUTTON_PADDLE4, 0x08_0000),
            (SDL_CONTROLLER_BUTTON_TOUCHPAD, 0x10_0000),
        ] {
            let sample = SdlGamepad {
                buttons: mapped_buttons(|b| b == button),
                ..Default::default()
            };
            assert_eq!(sample.moonlight().buttons, expected);
            assert_eq!(map.apply(sample).buttons, expected);
        }
    }

    #[cfg(target_os = "android")]
    #[test]
    fn android_controller_capture_respects_jvm_availability() {
        use crate::input::{Capture, Source};
        if crate::android::has_jvm() {
            return maps_dualsense_and_switches_player_one_on_hotplug();
        }
        assert!(matches!(Pads::open(), Err(reason) if reason.contains("JVM")));
        // Desktop mappings can still supply virtual buttons without a local pad.
        let (mut capture, mut feed, _, launch) =
            Capture::open(Default::default(), true, None, None, None).unwrap();
        assert_eq!(launch.connected, 0);
        capture.refresh(true, 0x1000).unwrap();
        assert_eq!(feed.sample().primary.unwrap().buttons, 0x1000);
        capture.refresh(true, 0).unwrap();
        assert!(feed.sample().primary.is_none());
    }

    #[cfg_attr(not(target_os = "android"), test)]
    fn maps_dualsense_and_switches_player_one_on_hotplug() {
        let mut capture = Pads::open().unwrap();
        #[cfg(target_os = "linux")]
        deck_poll::check_stalled_update(&mut capture);
        let handheld = VirtualPad::attach(false);
        handheld.press(Button::SDL_CONTROLLER_BUTTON_B);
        let (sample, label) = capture.read_matching(|id| id == handheld.id).unwrap();
        assert_eq!(label, Some("SDL mapped gamepad"));
        assert_eq!(sample.primary.unwrap().buttons, 0x2000);
        assert_eq!(sample.dualsense, 0);

        let dualsense = VirtualPad::attach(true);
        let dualsense_id = dualsense.id;
        let handheld_id = handheld.id;
        let matches = |id| id == handheld_id || id == dualsense_id;
        assert_eq!(
            capture.read_matching(matches).unwrap().1,
            Some("SDL DualSense")
        );
        dualsense.press(Button::SDL_CONTROLLER_BUTTON_A);
        dualsense.press(Button::SDL_CONTROLLER_BUTTON_DPAD_UP);
        dualsense.axis(Axis::SDL_CONTROLLER_AXIS_LEFTX, -12000);
        dualsense.axis(Axis::SDL_CONTROLLER_AXIS_LEFTY, i16::MIN);
        dualsense.axis(Axis::SDL_CONTROLLER_AXIS_RIGHTX, 23000);
        dualsense.axis(Axis::SDL_CONTROLLER_AXIS_RIGHTY, 30000);
        dualsense.axis(Axis::SDL_CONTROLLER_AXIS_TRIGGERLEFT, 0); // halfway on virtual raw axis
        dualsense.axis(Axis::SDL_CONTROLLER_AXIS_TRIGGERRIGHT, i16::MAX);
        let (sample, label) = capture.read_matching(matches).unwrap();
        assert_eq!(label, Some("SDL DualSense"));
        assert_eq!(sample.dualsense, 1);
        assert_eq!(
            sample.primary,
            Some(Pad {
                buttons: 0x1001,
                lt: 127,
                rt: 255,
                lx: -12000,
                ly: 32767,
                rx: 23000,
                ry: -30000,
            })
        );
        assert_eq!(sample.family, Family::PlayStation);
        assert!(!sample.disconnect);

        for button in [
            Button::SDL_CONTROLLER_BUTTON_START,
            Button::SDL_CONTROLLER_BUTTON_BACK,
            Button::SDL_CONTROLLER_BUTTON_LEFTSHOULDER,
            Button::SDL_CONTROLLER_BUTTON_RIGHTSHOULDER,
        ] {
            handheld.press(button);
        }
        assert!(capture.read_matching(matches).unwrap().0.disconnect); // non-primary pad
        drop(dualsense);
        let (sample, label) = capture.read_matching(matches).unwrap();
        assert_eq!(label, Some("SDL mapped gamepad"));
        assert_eq!(sample.primary.unwrap().buttons, 0x2330);
        assert_eq!(sample.family, Family::Unknown);
        drop(handheld);
        // No attached handles remain, even after SDL reindexes the devices.
        assert!(capture.read_matching(matches).unwrap().0.primary.is_none());

        let reconnected = VirtualPad::attach(true);
        assert_ne!(reconnected.id, dualsense_id);
        reconnected.press(Button::SDL_CONTROLLER_BUTTON_Y);
        let (sample, label) = capture.read_matching(|id| id == reconnected.id).unwrap();
        assert_eq!(label, Some("SDL DualSense"));
        assert_eq!(sample.primary.unwrap().buttons, 0x8000);
        #[cfg(target_os = "linux")]
        {
            assert!(capture.poll.is_none());
            let deck = VirtualPad::with_ids(0x28de, 0x1205);
            let reconnected_id = reconnected.id;
            let matches = |id| id == deck.id || id == reconnected_id;
            assert_eq!(capture.read_matching(matches).unwrap().1, Some(DUALSENSE));
            assert!(capture.poll.is_some());
            drop(reconnected);
            deck.press(Button::SDL_CONTROLLER_BUTTON_A);
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
            loop {
                let (sample, name) = capture.read_matching(matches).unwrap();
                if name != Some(DUALSENSE) {
                    assert_eq!(sample.primary.unwrap().buttons, 0x1000);
                    break;
                }
                assert!(std::time::Instant::now() < deadline);
                std::thread::yield_now();
            }
        }
    }
}
