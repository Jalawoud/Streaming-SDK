//! Local filters are independent of the core plugin Diagnostics setting.
//! Executable packages use the SDK. The legacy loader applies Landlock and
//! seccomp before any library constructor.
use std::sync::{Arc, Mutex};
#[cfg(target_os = "linux")]
use std::{
    env, io,
    os::fd::{FromRawFd, OwnedFd},
};

#[cfg(target_os = "linux")]
unsafe extern "C" {
    fn streaming_create_guest() -> i32;
}

// The authority scope owns the permission snapshot. Starting a subsequent
// unmanaged session must not inherit a previous managed worker grant.
struct LocalPermissions {
    #[cfg(target_os = "linux")]
    guest: Option<io::Result<OwnedFd>>,
    #[cfg(target_os = "linux")]
    gpu: String,
}

static LOCAL: Mutex<Option<Arc<LocalPermissions>>> = Mutex::new(None);

#[cfg(target_os = "linux")]
fn prepare_guest() -> io::Result<OwnedFd> {
    let raw = if let Some(value) = env::var_os("STREAMING_PLUGIN_USERNS_FD") {
        let fd = value
            .to_str()
            .and_then(|s| s.parse::<i32>().ok())
            .filter(|fd| *fd >= 3)
            .ok_or_else(|| io::Error::other("invalid guest namespace descriptor"))?;
        // SAFETY: keep the launcher's original descriptor private and own a
        // separate reference for the duration of this activation.
        unsafe {
            if libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) < 0 {
                return Err(io::Error::last_os_error());
            }
            libc::fcntl(fd, libc::F_DUPFD_CLOEXEC, 3)
        }
    } else {
        // SAFETY: the helper reaps the trusted namespace creator during startup.
        unsafe { streaming_create_guest() }
    };
    if raw < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: both paths return a fresh descriptor exclusively owned here.
    Ok(unsafe { OwnedFd::from_raw_fd(raw) })
}

pub(super) fn retire_local() {
    LOCAL.lock().unwrap().take();
}

pub(super) fn prepare_local(args: &[&str]) {
    let flags = match args {
        ["stream", _, _, flags @ ..] | ["video-fixture", _, flags @ ..] => flags,
        _ => return,
    };
    if flags.contains(&"--managed-plugins") {
        prepare_managed();
    }
}

pub(super) fn prepare_managed() {
    *LOCAL.lock().unwrap() = Some(Arc::new(LocalPermissions {
        #[cfg(target_os = "linux")]
        guest: (env::var("STREAMING_PLUGIN_GUEST_ADMIN").as_deref() == Ok("on"))
            .then(prepare_guest),
        #[cfg(target_os = "linux")]
        gpu: env::var("STREAMING_PLUGIN_GPU").unwrap_or_default(),
    }));
}

/// Validate the operator's permission request before starting *any* stage.
/// A provider failure may retire one worker. An invalid grant is a startup
/// error, never a request to silently drop that provider or try another mode.
pub(crate) fn check_local(filters: &[local::SelectedFilter]) -> crate::control::Result<()> {
    if filters.is_empty() {
        return Ok(());
    }
    let _permissions = LOCAL
        .lock()
        .unwrap()
        .clone()
        .ok_or("local filters not enabled for this command")?;
    #[cfg(target_os = "linux")]
    if filters.iter().any(|f| f.image.sdk_owner().is_none()) {
        // Executable workers cannot use the legacy loader's grants.
        worker::render_node(&_permissions.gpu)?;
        if let Some(Err(e)) = &_permissions.guest {
            return Err(format!("plugin guest administrator namespace unavailable: {e}").into());
        }
    }
    Ok(())
}

pub(crate) use streaming_client_plugins::local;
pub(crate) mod worker;
