//! A signed Windows managed-seat release. Only the distribution decides names.
//! The host keeps one selection and read-only handles until process exit, so
//! a later update cannot substitute a controller after its worker was chosen.
mod policy;
pub use policy::PacingPolicy;
use sha2::{Digest, Sha256};
use std::{
    env,
    fs::{self, File},
    io::{Read, Write},
    path::{Path, PathBuf},
};
use streaming_updates::{Module, Result, TARGET};

pub const MODULE: Module = Module {
    id: "host.session.seats",
    contract: "managed-seat/1",
    bundled: env!("CARGO_PKG_VERSION"),
    target: TARGET,
    limit: 64 << 20,
    validate: |data| unpack(data).map(drop),
};

// These filenames are part of the signed managed-seat/1 installation layout.
pub const WORKER_SCRIPT: &str = "Amaterasu-Worker.ps1";
pub const SEAT_EXECUTABLE: &str = "amaterasu-seat.exe";
const NAMES: [&str; 7] = [
    "ManagedSeatController.ps1",
    "ManagedSeatController.cs",
    "ChildDesktop.cs",
    WORKER_SCRIPT,
    SEAT_EXECUTABLE,
    "AmaterasuSeat.addon64",
    "seat-pacing.bin",
];
pub const RELEASE_PREFIX: &str = "AmaterasuSeat-";
const CONFIG: &str = "streaming-modules.json";

fn valid_pe(data: &[u8], dll: bool) -> bool {
    let Some(offset) = data.get(60..64) else {
        return false;
    };
    let offset = u32::from_le_bytes(offset.try_into().unwrap()) as usize;
    let Some(header) = data.get(offset..).and_then(|b| b.first_chunk::<26>()) else {
        return false;
    };
    data.starts_with(b"MZ")
        && header.starts_with(b"PE\0\0\x64\x86")
        && (header[23] & 0x20 != 0) == dll
        && header[24..] == [0x0b, 0x02]
}

fn unpack(data: &[u8]) -> Result<[&[u8]; NAMES.len()]> {
    if data.len() > MODULE.limit {
        return Err("oversize seat package".into());
    }
    let mut rest = data
        .strip_prefix(b"SEAT01\n")
        .ok_or("invalid seat header")?;
    let mut parts: [&[u8]; NAMES.len()] = [&[]; NAMES.len()];
    for (i, slot) in parts.iter_mut().enumerate() {
        let size = u32::from_le_bytes(rest.split_off(..4).ok_or("short seat header")?.try_into()?)
            as usize;
        let bytes = rest.split_off(..size).ok_or("short seat member")?;
        let valid = match i {
            4 | 5 => valid_pe(bytes, i == 5),
            6 => PacingPolicy::decode(bytes).is_ok(),
            _ => {
                size <= 4 << 20
                    && !bytes.contains(&0)
                    && std::str::from_utf8(bytes).is_ok_and(|s| !s.trim().is_empty())
            }
        };
        if !valid {
            return Err("invalid managed seat member".into());
        }
        *slot = bytes;
    }
    if !rest.is_empty() {
        return Err("unexpected seat member".into());
    }
    Ok(parts)
}

fn app_root() -> Result<PathBuf> {
    Ok(env::current_exe()?
        .parent()
        .ok_or("missing host directory")?
        .to_owned())
}

fn ordinary(info: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const REPARSE_POINT: u32 = 0x400;
        info.file_attributes() & REPARSE_POINT == 0
    }
    #[cfg(not(windows))]
    {
        !info.is_symlink()
    }
}

// This controller runs in a privileged process. Never accept a user-scoped
// module pin or stage code next to a user-supplied path.
fn trusted_config(root: &Path) -> Result<bool> {
    let Some(config) = env::var_os("STREAMING_MODULES") else {
        return Ok(false);
    };
    let path = root.join(CONFIG);
    if config != path.as_os_str() {
        return Err("managed seat updates need streaming-modules.json beside the host".into());
    }
    let info = fs::symlink_metadata(&path)?;
    if !info.is_file() || !ordinary(&info) {
        return Err("expected regular machine module configuration".into());
    }
    Ok(true)
}

pub struct Selection {
    directory: PathBuf,
    pub pacing: PacingPolicy,
    _guards: Vec<File>,
}

impl Selection {
    pub fn directory(&self) -> &Path {
        &self.directory
    }
}

fn directory(root: &Path, bytes: &[u8]) -> PathBuf {
    root.join(format!("{RELEASE_PREFIX}{:x}", Sha256::digest(bytes)))
}

fn lock(path: &Path, directory: bool) -> Result<File> {
    let info = fs::symlink_metadata(path)?;
    if !ordinary(&info)
        || if directory {
            !info.is_dir()
        } else {
            !info.is_file()
        }
    {
        return Err("unexpected managed seat path".into());
    }
    let mut open = File::options();
    open.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        const BACKUP_SEMANTICS: u32 = 0x0200_0000;
        const SHARE_READ: u32 = 1;
        open.share_mode(SHARE_READ)
            .custom_flags(OPEN_REPARSE_POINT | BACKUP_SEMANTICS);
    }
    let file = open.open(path)?;
    if !ordinary(&file.metadata()?) {
        return Err("unexpected managed seat link".into());
    }
    Ok(file)
}

fn verify(path: PathBuf, parts: [&[u8]; NAMES.len()]) -> Result<Selection> {
    let mut guards = vec![lock(&path, true)?];
    if fs::read_dir(&path)?.take(NAMES.len() + 1).count() != NAMES.len() {
        return Err("unexpected managed seat contents".into());
    }
    for (name, bytes) in NAMES.into_iter().zip(parts) {
        let mut file = lock(&path.join(name), false)?;
        let mut actual = Vec::new();
        (&mut file)
            .take(bytes.len() as u64 + 1)
            .read_to_end(&mut actual)?;
        if actual != bytes {
            return Err("installed seat member changed".into());
        }
        guards.push(file);
    }
    Ok(Selection {
        directory: path,
        pacing: PacingPolicy::decode(parts[6])?,
        _guards: guards,
    })
}

// Invoked only after SDK signature, target, version, size and digest checks.
// Stage and verify before the SDK advances its current release pointer.
fn stage(bytes: &[u8]) -> Result<()> {
    let root = app_root()?;
    let parts = unpack(bytes)?;
    let path = directory(&root, bytes);
    if !path.try_exists()? {
        let tmp = tempfile::Builder::new()
            .prefix(".seat-stage-")
            .tempdir_in(&root)?;
        for (name, data) in NAMES.into_iter().zip(parts) {
            let mut file = File::create_new(tmp.path().join(name))?;
            file.write_all(data)?;
            file.sync_all()?;
        }
        fs::rename(tmp.path(), &path)?;
        let _ = tmp.keep();
    }
    verify(path, parts).map(drop)
}

fn verify_staged(bytes: &[u8]) -> Result<()> {
    verify(directory(&app_root()?, bytes), unpack(bytes)?).map(drop)
}

/// The updater must apply the same installation boundary as the single-module CLI.
pub fn updater_module(action: &str) -> Result<Module<'static>> {
    if !trusted_config(&app_root()?)? {
        return Err("missing machine module configuration".into());
    }
    Ok(Module {
        validate: if matches!(action, "update" | "tick") {
            stage
        } else {
            verify_staged
        },
        ..MODULE
    })
}

pub fn command(action: &str) -> Result<()> {
    streaming_updates::command(&updater_module(action)?, action)
}

/// Call once per host process. If this fails the caller logs a warning and
/// retains the whole bundled set. It must never mix individual members.
pub fn selected() -> Result<Option<Selection>> {
    let root = app_root()?;
    if !trusted_config(&root)? {
        return Ok(None);
    }
    let Some(update) = streaming_updates::selected(&MODULE)? else {
        return Ok(None);
    };
    let parts = unpack(&update.bytes)?;
    verify(directory(&root, &update.bytes), parts).map(Some)
}

/// The worker itself remains with the base installation. A signed seat release
/// lives exactly one level below it. Never take a worker path from the network.
pub fn worker_for_helper(helper: &Path) -> std::io::Result<PathBuf> {
    let parent = helper.parent().ok_or(std::io::ErrorKind::InvalidInput)?;
    let staged = parent
        .file_name()
        .and_then(|s| s.to_str())
        .and_then(|s| s.strip_prefix(RELEASE_PREFIX))
        .is_some_and(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()));
    let root = if staged {
        parent.parent().ok_or(std::io::ErrorKind::InvalidInput)?
    } else {
        parent
    };
    Ok(root.join("vibeshine-core.exe"))
}

#[cfg(test)]
mod tests;
