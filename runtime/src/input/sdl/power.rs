//! SDL2-compat reduces SDL3's battery states to coarse SDL2 bins. Recover
//! the device reading only from the already loaded backend and only when
//! both libraries identify the *same open joystick*. Never match by model,
//! order, XInput slot, or instance number alone.
use std::{ffi::c_void, sync::OnceLock};

type Lookup = unsafe extern "C" fn(u32) -> *mut c_void;
type Read = unsafe extern "C" fn(*mut c_void, *mut i32) -> i32;

struct Backend {
    lookup: Lookup,
    read: Read,
}

impl Backend {
    fn loaded() -> Option<Self> {
        // SAFETY: exact SDL3 exports with C calling convention. Retain one
        // module reference for the lifetime of the cached functions. Neither
        // path searches for a library on disk or loads another SDL.
        unsafe {
            #[cfg(target_os = "linux")]
            let (lookup, read) = {
                let module = libc::dlopen(
                    c"libSDL3.so.0".as_ptr(),
                    libc::RTLD_NOLOAD | libc::RTLD_LAZY,
                );
                if module.is_null() {
                    return None;
                }
                let lookup = libc::dlsym(module, c"SDL_GetJoystickFromID".as_ptr());
                let read = libc::dlsym(module, c"SDL_GetJoystickPowerInfo".as_ptr());
                if lookup.is_null() || read.is_null() {
                    libc::dlclose(module);
                    return None;
                }
                (lookup, read)
            };
            #[cfg(windows)]
            let (lookup, read) = {
                #[link(name = "kernel32")]
                unsafe extern "system" {
                    fn GetModuleHandleExA(
                        flags: u32,
                        name: *const i8,
                        module: *mut *mut c_void,
                    ) -> i32;
                    fn GetProcAddress(module: *mut c_void, name: *const i8) -> *mut c_void;
                    fn FreeLibrary(module: *mut c_void) -> i32;
                }
                let mut module = std::ptr::null_mut();
                if GetModuleHandleExA(0, c"SDL3.dll".as_ptr(), &mut module) == 0 {
                    return None;
                }
                let lookup = GetProcAddress(module, c"SDL_GetJoystickFromID".as_ptr());
                let read = GetProcAddress(module, c"SDL_GetJoystickPowerInfo".as_ptr());
                if lookup.is_null() || read.is_null() {
                    FreeLibrary(module);
                    return None;
                }
                (lookup, read)
            };
            Some(Self {
                lookup: std::mem::transmute::<*mut c_void, Lookup>(lookup),
                read: std::mem::transmute::<*mut c_void, Read>(read),
            })
        }
    }

    fn sample(&self, id: i32, joystick: *mut c_void) -> Option<(u8, u8)> {
        if joystick.is_null() || id < 0 {
            return None;
        }
        // SDL2-compat exposes zero-based IDs for SDL3's one-based IDs.
        // If the mapping or ABI ever differs, keep the SDL2 fallback.
        let attached = unsafe { (self.lookup)(id as u32 + 1) };
        if attached != joystick {
            return None;
        }
        let mut percent = -1;
        // SAFETY: the owner holds this attachment open. Only pass the SDL3
        // pointer returned by the lookup, never cast a foreign handle.
        let state = unsafe { (self.read)(attached, &mut percent) };
        reading(state, percent)
    }
}

pub(super) fn sample(id: i32, joystick: *mut c_void) -> Option<(u8, u8)> {
    static BACKEND: OnceLock<Option<Backend>> = OnceLock::new();
    BACKEND
        .get_or_init(Backend::loaded)
        .as_ref()?
        .sample(id, joystick)
}

fn reading(state: i32, percent: i32) -> Option<(u8, u8)> {
    // SDL_PowerState -> LI_BATTERY_STATE_*. 255 means unavailable.
    let percent = match percent {
        -1 => 255,
        0..=100 => percent as u8,
        _ => return None,
    };
    Some(match state {
        0 => (0, 255),
        1 => (2, percent),
        2 => (1, 255),
        3 => (3, percent),
        4 => (5, percent),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_charge_and_unknown_remain_distinct() {
        assert_eq!(reading(0, 0), Some((0, 255)));
        assert_eq!(reading(1, 0), Some((2, 0)));
        assert_eq!(reading(1, 63), Some((2, 63)));
        assert_eq!(reading(2, -1), Some((1, 255)));
        assert_eq!(reading(3, 81), Some((3, 81)));
        assert_eq!(reading(3, -1), Some((3, 255)));
        assert_eq!(reading(4, 100), Some((5, 100)));
        assert_eq!(reading(-1, 50), None);
        assert_eq!(reading(5, 50), None);
        assert_eq!(reading(3, -2), None);
        assert_eq!(reading(3, 101), None);
    }

    #[test]
    fn open_object_must_match_before_querying_battery() {
        static FIRST: u8 = 1;
        static OTHER: u8 = 2;
        unsafe extern "C" fn lookup(id: u32) -> *mut c_void {
            assert_eq!(id, 4);
            std::ptr::from_ref(&FIRST).cast_mut().cast()
        }
        unsafe extern "C" fn read(_: *mut c_void, percent: *mut i32) -> i32 {
            unsafe { *percent = 73 };
            3
        }
        let backend = Backend { lookup, read };
        let joystick = std::ptr::from_ref(&FIRST).cast_mut().cast();
        assert_eq!(backend.sample(3, joystick), Some((3, 73)));
        assert_eq!(
            backend.sample(3, std::ptr::from_ref(&OTHER).cast_mut().cast()),
            None
        );
        assert_eq!(backend.sample(-1, joystick), None);
        assert_eq!(backend.sample(3, std::ptr::null_mut()), None);
    }
}
