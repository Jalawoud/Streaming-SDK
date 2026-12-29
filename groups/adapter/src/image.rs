//! The trusted launcher stages a bounded ordered set of immutable snapshots.
//! Never search from a caller-provided directory or resolve a dependency's
//! factory as the provider's own entry point.
use crate::ffi::Query;
use libloading::Library;
use std::path::{Path, PathBuf};
use streaming_host_sdk::interfaces::InterfaceError as Error;

pub fn installed(count: usize) -> Result<Vec<PathBuf>, Error> {
    if !(1..=8).contains(&count) {
        return Err(Error::InvalidContract);
    }
    #[cfg(target_os = "linux")]
    let root = PathBuf::from("/unit");
    #[cfg(windows)]
    let root = std::env::current_exe()
        .map_err(|_| Error::Unavailable)?
        .with_file_name("unit");
    let suffix = std::env::consts::DLL_EXTENSION;
    Ok((0..count)
        .map(|index| root.join(format!("{index}.{suffix}")))
        .collect())
}

const SYMBOL: &[u8] = b"streaming_peer_query_v1\0";

#[cfg(target_os = "linux")]
pub fn load(path: &Path) -> Result<(Library, Query), Error> {
    use libloading::os::unix::{Library as UnixLibrary, RTLD_LOCAL, RTLD_NOW};
    use std::{ffi::CStr, mem::MaybeUninit, os::unix::ffi::OsStrExt};
    if !path.is_absolute() {
        return Err(Error::InvalidContract);
    }
    // SAFETY: this isolated worker executes only host-staged images. The
    // test harness uses its own known C fixtures. Keep the image alive for
    // all accesses to its factory, table and instance.
    unsafe {
        let image =
            UnixLibrary::open(Some(path), RTLD_LOCAL | RTLD_NOW).map_err(|_| Error::Unavailable)?;
        let query = *image
            .get::<Query>(SYMBOL)
            .map_err(|_| Error::IncompatibleVersion)?;
        let mut info = MaybeUninit::<libc::Dl_info>::uninit();
        if libc::dladdr(query as *const _, info.as_mut_ptr()) == 0 {
            return Err(Error::IncompatibleVersion);
        }
        let source = info.assume_init().dli_fname;
        if source.is_null() || CStr::from_ptr(source).to_bytes() != path.as_os_str().as_bytes() {
            return Err(Error::IncompatibleVersion);
        }
        Ok((image.into(), query))
    }
}

#[cfg(windows)]
pub fn load(path: &Path) -> Result<(Library, Query), Error> {
    use libloading::os::windows::{LOAD_LIBRARY_SEARCH_SYSTEM32, Library as WindowsLibrary};
    use windows_sys::Win32::System::LibraryLoader::{
        GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
        GetModuleHandleExW,
    };
    if !path.is_absolute() {
        return Err(Error::InvalidContract);
    }
    // SAFETY: the staging directory is pinned for this activation. Limit
    // dependency lookup to System32. The library owns the original module
    // reference across the query and all callbacks, including close.
    unsafe {
        let image = WindowsLibrary::load_with_flags(path, LOAD_LIBRARY_SEARCH_SYSTEM32)
            .map_err(|_| Error::Unavailable)?;
        let query = *image
            .get::<Query>(SYMBOL)
            .map_err(|_| Error::IncompatibleVersion)?;
        let mut origin = std::ptr::null_mut();
        let found = GetModuleHandleExW(
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
            query as *const u16,
            &mut origin,
        );
        let handle = image.into_raw();
        let image = WindowsLibrary::from_raw(handle);
        if found == 0 || origin as usize != handle as usize {
            return Err(Error::IncompatibleVersion);
        }
        Ok((image.into(), query))
    }
}
