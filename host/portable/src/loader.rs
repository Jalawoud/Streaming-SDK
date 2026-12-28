//! Keep one process-lifetime reference per image. Swift and Objective-C
//! metadata may still reference a library after its final instance is gone.
//! Never hold the cache lock while running constructors or plugin code.
use crate::ffi::*;
use std::collections::HashMap;
use std::ffi::CStr;
use std::path::Path;
use std::sync::{LazyLock, Mutex};

pub(super) type Entry = unsafe extern "C" fn(u32, usize, *mut vs_plugin) -> vs_status;

static IMAGES: LazyLock<Mutex<HashMap<String, Entry>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

pub(super) fn load(name: &CStr) -> Result<Entry, vs_status> {
    let key = name.to_str().map_err(|_| VS_INVALID)?;
    if !Path::new(key).is_absolute() {
        return Err(VS_INVALID);
    }
    let images = || IMAGES.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(&entry) = images().get(key) {
        return Ok(entry);
    }
    let (handle, entry) = platform::open(name)?;
    let mut cache = images();
    if let Some(&existing) = cache.get(key) {
        drop(cache);
        // A racing load installed the permanent reference.
        unsafe { platform::release(handle) };
        return Ok(existing);
    }
    cache.insert(key.to_owned(), entry);
    Ok(entry)
}

#[cfg(unix)]
mod platform {
    use super::*;
    use std::ffi::{c_char, c_int, c_void};
    use std::os::unix::{ffi::OsStrExt, fs::MetadataExt};

    #[repr(C)]
    struct DlInfo {
        filename: *const c_char,
        base: *const c_void,
        symbol_name: *const c_char,
        symbol_address: *const c_void,
    }

    #[cfg_attr(not(target_vendor = "apple"), link(name = "dl"))]
    unsafe extern "C" {
        fn dlopen(path: *const c_char, flags: c_int) -> *mut c_void;
        fn dlclose(handle: *mut c_void) -> c_int;
        fn dlsym(handle: *mut c_void, name: *const c_char) -> *mut c_void;
        fn dladdr(address: *const c_void, info: *mut DlInfo) -> c_int;
    }

    // dlsym can also resolve a dependency. Only the selected image may
    // supply the factory. Accept alternate paths to the same file.
    unsafe fn owns_entry(name: &CStr, address: *mut c_void) -> bool {
        let mut info = std::mem::MaybeUninit::<DlInfo>::zeroed();
        if unsafe { dladdr(address, info.as_mut_ptr()) } == 0 {
            return false;
        }
        let filename = unsafe { info.assume_init() }.filename;
        if filename.is_null() {
            return false;
        }
        // SAFETY: the loader's reference remains held through this check.
        let origin = unsafe { CStr::from_ptr(filename) };
        if name == origin {
            return true;
        }
        let identity = |path: &CStr| {
            std::fs::metadata(std::ffi::OsStr::from_bytes(path.to_bytes()))
                .ok()
                .map(|file| (file.dev(), file.ino()))
        };
        identity(name).is_some_and(|id| identity(origin) == Some(id))
    }

    pub(super) fn open(name: &CStr) -> Result<(*mut c_void, Entry), vs_status> {
        // Bionic keeps a distinct LP32 ABI where flag 2 means GLOBAL.
        const RTLD_NOW: c_int = if cfg!(all(target_os = "android", target_pointer_width = "32")) {
            0
        } else {
            2
        };
        const RTLD_LOCAL: c_int = if cfg!(target_vendor = "apple") { 4 } else { 0 };
        // SAFETY: name is absolute and NUL terminated. The host trusts the
        // image, dependencies, constructors and v1 entry point.
        unsafe {
            let handle = dlopen(name.as_ptr(), RTLD_NOW | RTLD_LOCAL);
            if handle.is_null() {
                return Err(VS_UNAVAILABLE);
            }
            let mut raw = dlsym(handle, c"streaming_plugin_v1".as_ptr());
            if raw.is_null() {
                raw = dlsym(handle, c"vibeshine_plugin_v1".as_ptr());
            }
            if raw.is_null() || !owns_entry(name, raw) {
                release(handle);
                return Err(VS_INCOMPATIBLE);
            }
            Ok((handle, std::mem::transmute::<*mut c_void, Entry>(raw)))
        }
    }

    pub(super) unsafe fn release(handle: *mut c_void) {
        unsafe { dlclose(handle) };
    }
}

#[cfg(windows)]
mod platform {
    use super::*;
    use std::ffi::{c_char, c_void};

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn LoadLibraryExW(path: *const u16, file: *mut c_void, flags: u32) -> *mut c_void;
        fn FreeLibrary(handle: *mut c_void) -> i32;
        fn GetProcAddress(handle: *mut c_void, name: *const c_char) -> *mut c_void;
    }

    pub(super) fn open(name: &CStr) -> Result<(*mut c_void, Entry), vs_status> {
        let path: Vec<_> = name
            .to_str()
            .map_err(|_| VS_INVALID)?
            .encode_utf16()
            .chain([0])
            .collect();
        // Resolve private dependencies beside the plugin, or in System32.
        const LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR: u32 = 0x100;
        const LOAD_LIBRARY_SEARCH_SYSTEM32: u32 = 0x800;
        // SAFETY: the path is absolute, UTF-16, NUL terminated and valid
        // for this call. The host trusts this image and its dependencies.
        unsafe {
            let handle = LoadLibraryExW(
                path.as_ptr(),
                std::ptr::null_mut(),
                LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32,
            );
            if handle.is_null() {
                return Err(VS_UNAVAILABLE);
            }
            let mut raw = GetProcAddress(handle, c"streaming_plugin_v1".as_ptr());
            if raw.is_null() {
                raw = GetProcAddress(handle, c"vibeshine_plugin_v1".as_ptr());
            }
            if raw.is_null() {
                release(handle);
                return Err(VS_INCOMPATIBLE);
            }
            Ok((handle, std::mem::transmute::<*mut c_void, Entry>(raw)))
        }
    }

    pub(super) unsafe fn release(handle: *mut c_void) {
        unsafe { FreeLibrary(handle) };
    }
}
