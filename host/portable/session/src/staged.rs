//! Load the only signed library from the supervisor's read-only staging
//! area. No path arguments, aliases or native approval are accepted.
use std::{env, path::PathBuf};
use streaming_host_sdk::privileges::{EffectiveGrants, Level, NATIVE_APPROVAL_ENV};
use streaming_portable_session::bindings::{Host, TrustedLibrary};

pub(super) fn grants() -> Option<EffectiveGrants> {
    if env::args_os().count() != 1
        || env::var_os(NATIVE_APPROVAL_ENV).is_some()
        || env::var_os("STREAMING_UNIT_COUNT").as_deref() != Some("1".as_ref())
    {
        return None;
    }
    let grants = EffectiveGrants::from_env().ok()??;
    (grants.level() == Level::User).then_some(grants)
}

pub(super) fn load() -> Option<Host> {
    #[cfg(target_os = "linux")]
    let file = PathBuf::from("/unit/0.so");
    #[cfg(windows)]
    let file: PathBuf = env::current_exe()
        .ok()?
        .with_file_name("unit")
        .join("0.dll");
    #[cfg(not(any(target_os = "linux", windows)))]
    let file: PathBuf = None?;
    // SAFETY: the operator approves this signed ABI implementation and its
    // dependencies for execution in this dedicated sandbox. The supervisor
    // pins the only staged image until after all callbacks and destruction.
    #[allow(unsafe_code)]
    let library = unsafe { TrustedLibrary::new(&file) };
    Host::load_trusted(library).ok()
}
