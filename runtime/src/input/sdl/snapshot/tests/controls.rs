//! Scalar controller fixtures for SDL 2.24+ and SDL2-compat alike.
//! Touch and sensor fixtures use the separate SDL3 virtual device shim.
use super::sys::{self, SDL_GameControllerAxis as Axis, SDL_GameControllerButton as Button};
use std::{
    ffi::c_void,
    sync::atomic::{AtomicU32, Ordering},
};

static OUTPUT: [AtomicU32; 4] = [const { AtomicU32::new(0) }; 4];

pub(super) fn version() -> sys::SDL_version {
    let mut version = sys::SDL_version {
        major: 0,
        minor: 0,
        patch: 0,
    };
    // SAFETY: SDL writes one complete version record.
    unsafe { sys::SDL_GetVersion(&mut version) };
    version
}

unsafe extern "C" fn pulse<const CHANNEL: usize>(_: *mut c_void, low: u16, high: u16) -> i32 {
    OUTPUT[CHANNEL].store(u32::from(low) << 16 | u32::from(high), Ordering::Relaxed);
    // Native SDL2 returns zero on success. SDL2-compat forwards SDL3 bool.
    let v = version();
    i32::from(v.minor == 32 && v.patch >= 50)
}

pub(super) struct Analog {
    handle: *mut sys::SDL_Joystick,
    slot: usize,
}

impl Analog {
    fn open<const SLOT: usize>(stock: bool) -> Self {
        // SAFETY: SDL requires a zero-initialized descriptor. Static callbacks
        // record effects from this process's own virtual devices only.
        unsafe {
            assert_eq!(sys::SDL_NumJoysticks(), SLOT as i32);
            let mut d: sys::SDL_VirtualJoystickDesc = std::mem::zeroed();
            d.version = sys::SDL_VIRTUAL_JOYSTICK_DESC_VERSION as u16;
            d.type_ = sys::SDL_JoystickType::SDL_JOYSTICK_TYPE_GAMECONTROLLER as u16;
            d.naxes = Axis::SDL_CONTROLLER_AXIS_MAX as u16;
            d.nbuttons = Button::SDL_CONTROLLER_BUTTON_MAX as u16;
            d.name = c"SDK virtual controller".as_ptr();
            (d.vendor_id, d.product_id) = if stock {
                (0x28de, 0x1302)
            } else {
                (0x054c, 0x0ce6)
            };
            d.Rumble = Some(pulse::<SLOT>);
            d.RumbleTriggers = if SLOT == 0 {
                Some(pulse::<2>)
            } else {
                Some(pulse::<3>)
            };
            let index = sys::SDL_JoystickAttachVirtualEx(&d);
            assert!(index >= 0 && sys::SDL_JoystickIsVirtual(index) == sys::SDL_bool::SDL_TRUE);
            let handle = sys::SDL_JoystickOpen(index);
            assert!(!handle.is_null());
            let device = Self { handle, slot: SLOT };
            OUTPUT[SLOT].store(0, Ordering::Relaxed);
            OUTPUT[SLOT + 2].store(0, Ordering::Relaxed);
            let (lx, rx) = if SLOT == 0 {
                (1638, 16384)
            } else {
                (-3277, -24576)
            };
            assert_eq!(sys::SDL_JoystickSetVirtualButton(handle, SLOT as i32, 1), 0);
            device.axis(Axis::SDL_CONTROLLER_AXIS_LEFTX, lx);
            device.axis(Axis::SDL_CONTROLLER_AXIS_RIGHTX, rx);
            device.axis(Axis::SDL_CONTROLLER_AXIS_TRIGGERLEFT, i16::MIN);
            device.axis(Axis::SDL_CONTROLLER_AXIS_TRIGGERRIGHT, i16::MIN);
            device
        }
    }

    fn axis(&self, axis: Axis, value: i16) {
        // SAFETY: this object owns a live, verified virtual joystick.
        assert_eq!(
            unsafe { sys::SDL_JoystickSetVirtualAxis(self.handle, axis as i32, value) },
            0
        );
    }
    pub(super) fn press_trigger(&self) {
        self.axis(Axis::SDL_CONTROLLER_AXIS_TRIGGERLEFT, i16::MAX);
    }
    pub(super) fn motors(&self) -> u32 {
        OUTPUT[self.slot].load(Ordering::Relaxed)
    }
    pub(super) fn triggers(&self) -> u32 {
        OUTPUT[self.slot + 2].load(Ordering::Relaxed)
    }
}

impl Drop for Analog {
    fn drop(&mut self) {
        // SAFETY: device indices can change. Use the still-live instance ID.
        unsafe {
            let id = sys::SDL_JoystickInstanceID(self.handle);
            sys::SDL_JoystickClose(self.handle);
            if let Some(i) = (0..sys::SDL_NumJoysticks())
                .find(|&i| sys::SDL_JoystickGetDeviceInstanceID(i) == id)
            {
                sys::SDL_JoystickDetachVirtual(i);
            }
        }
    }
}

pub(super) fn twins() -> [Analog; 2] {
    [Analog::open::<0>(false), Analog::open::<1>(false)]
}

pub(super) fn stock() -> Analog {
    Analog::open::<0>(true)
}
