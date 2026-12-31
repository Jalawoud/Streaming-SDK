//! Stage the verified executable once, lock it and compare the entire image.
//! AppContainers get read and execute access only. Native images live under
//! Program Files with an administrator-only protected DACL.
use super::{Package, SystemLibrary, check, cleanup_warning, wide};
use std::{
    ffi::OsString,
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    os::windows::{
        ffi::{OsStrExt, OsStringExt},
        fs::{MetadataExt, OpenOptionsExt},
    },
    path::{Component, Path, PathBuf, Prefix},
    ptr::null_mut,
};
use windows_sys::Win32::{
    Foundation::LocalFree,
    Security::{
        Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1},
        SECURITY_ATTRIBUTES,
    },
    Storage::FileSystem::{
        CreateDirectoryW, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS,
        FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE,
        GetDriveTypeW, GetVolumeInformationW,
    },
    System::{SystemServices::FILE_PERSISTENT_ACLS, WindowsProgramming::DRIVE_FIXED},
    UI::Shell::{FOLDERID_LocalAppData, FOLDERID_ProgramFiles, KF_FLAG_DEFAULT_PATH},
};

// The shell and COM libraries load desktop components. Keep them out of
// the worker's import table in service and SSH sessions without a desktop.
pub(super) fn local_folder() -> io::Result<PathBuf> {
    known_folder(&FOLDERID_LocalAppData, 0)
}

fn known_folder(id: &windows_sys::core::GUID, flags: u32) -> io::Result<PathBuf> {
    use windows_sys::core::{GUID, w};
    type KnownFolder =
        unsafe extern "system" fn(*const GUID, u32, *mut std::ffi::c_void, *mut *mut u16) -> i32;
    type TaskMemFree = unsafe extern "system" fn(*const std::ffi::c_void);
    let mut raw = null_mut();
    // SAFETY: the shell owns the source of this path, independent of inherited
    // TEMP and PATH. Release its allocated string even on an API failure.
    let path = unsafe {
        let shell = SystemLibrary::load(w!("shell32.dll"))?;
        let com = SystemLibrary::load(w!("ole32.dll"))?;
        let known_folder: KnownFolder = std::mem::transmute(shell.symbol(c"SHGetKnownFolderPath")?);
        let free: TaskMemFree = std::mem::transmute(com.symbol(c"CoTaskMemFree")?);
        let status = known_folder(id, flags, null_mut(), &mut raw);
        if status != 0 || raw.is_null() {
            free(raw.cast());
            return Err(io::Error::other(
                "required Windows known folder unavailable",
            ));
        }
        let mut len = 0;
        while *raw.add(len) != 0 {
            len += 1;
        }
        let path = OsString::from_wide(std::slice::from_raw_parts(raw, len));
        free(raw.cast());
        PathBuf::from(path)
    };
    if !matches!(path.components().next(), Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::VerbatimDisk(_) | Prefix::Disk(_)))
    {
        return Err(io::ErrorKind::Unsupported.into());
    }
    Ok(path)
}

fn lock_directory(path: &Path) -> io::Result<File> {
    let directory = OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let info = directory.metadata()?;
    if !info.is_dir() || info.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(directory)
}

fn make_directory(path: &Path, acl: &str) -> io::Result<()> {
    let path: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
    let acl = wide(acl);
    let mut descriptor = null_mut();
    // SAFETY: all SIDs are OS-provided or well-known. Set a protected
    // DACL during creation, never open an existing staging directory.
    unsafe {
        check(ConvertStringSecurityDescriptorToSecurityDescriptorW(
            acl.as_ptr(),
            SDDL_REVISION_1,
            &mut descriptor,
            null_mut(),
        ))?;
        let attributes = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor,
            bInheritHandle: 0,
        };
        let result = check(CreateDirectoryW(path.as_ptr(), &attributes));
        LocalFree(descriptor);
        result
    }
}

fn lock_local_parents(path: &Path) -> io::Result<Vec<File>> {
    if !path.is_absolute()
        || !matches!(path.components().next(), Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_)))
    {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let parents: Vec<_> = path.ancestors().collect();
    let root: Vec<_> = parents
        .last()
        .unwrap()
        .as_os_str()
        .encode_wide()
        .chain([0])
        .collect();
    let mut flags = 0;
    // SAFETY: root is a NUL-terminated local drive root. The flags
    // pointer is the only requested output from GetVolumeInformationW.
    unsafe {
        if GetDriveTypeW(root.as_ptr()) != DRIVE_FIXED {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        check(GetVolumeInformationW(
            root.as_ptr(),
            null_mut(),
            0,
            null_mut(),
            null_mut(),
            &mut flags,
            null_mut(),
            0,
        ))?;
    }
    if flags & FILE_PERSISTENT_ACLS == 0 {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    parents.into_iter().rev().map(lock_directory).collect()
}

/// Open an existing data file without passing any handle to the child.
/// Lock each ancestor against replacement until the leaf handle is pinned.
pub fn open_data_file(path: &Path, read: bool, write: bool) -> io::Result<(File, (u64, u64))> {
    validate_leaf(path)?;
    let _locks = lock_local_parents(path.parent().ok_or(io::ErrorKind::PermissionDenied)?)?;
    open_locked_leaf(path, read, write)
}

fn validate_leaf(path: &Path) -> io::Result<()> {
    let deny = io::ErrorKind::PermissionDenied;
    if path.components().skip(1).any(|part| match part {
        Component::RootDir => false,
        Component::Normal(name) => name
            .to_str()
            .is_none_or(|s| s.contains(':') || s.ends_with(['.', ' '])),
        _ => true,
    }) {
        return Err(deny.into());
    }
    Ok(())
}

// Caller holds a complete checked local directory chain for this path.
fn open_locked_leaf(path: &Path, read: bool, write: bool) -> io::Result<(File, (u64, u64))> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, FILE_TYPE_DISK, GetFileInformationByHandle, GetFileType,
    };
    let deny = io::ErrorKind::PermissionDenied;
    let file = OpenOptions::new()
        .read(read)
        .write(write)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(deny.into());
    }
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: file owns this handle and info is a valid writable output.
    unsafe {
        if GetFileType(file.as_raw_handle()) != FILE_TYPE_DISK {
            return Err(deny.into());
        }
        check(GetFileInformationByHandle(file.as_raw_handle(), &mut info))?;
    }
    let index = (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow);
    if index == 0 || info.nNumberOfLinks != 1 {
        return Err(deny.into());
    }
    Ok((file, (u64::from(info.dwVolumeSerialNumber), index)))
}

/// Accept a canonicalized drive path from an application package. Keep
/// the same local-drive, parent lock and leaf checks as a normal path.
/// Other verbatim namespaces, including UNC paths, remain unsupported.
fn package_path(path: &Path) -> io::Result<&Path> {
    let mut parts = path.components();
    match parts.next() {
        Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::VerbatimDisk(_)) => {
            let raw = path.to_str().ok_or(io::ErrorKind::PermissionDenied)?;
            Ok(Path::new(
                raw.strip_prefix(r"\\?\")
                    .ok_or(io::ErrorKind::PermissionDenied)?,
            ))
        }
        _ => Ok(path),
    }
}

pub fn open_package_file(path: &Path) -> io::Result<File> {
    open_package_file_with_id(path).map(|(file, _)| file)
}

/// Resolve the volume and file identity on the same checked handle as the
/// package read. For application-side installation refresh only.
pub fn open_package_file_with_id(path: &Path) -> io::Result<(File, (u64, u64))> {
    open_data_file(package_path(path)?, true, false)
}

/// Recheck a bounded set of package files together. A parent chain is
/// locked once for the duration of this pass. Never retain these locks on
/// application or profile directories between checks.
pub fn open_package_files(paths: &[&Path]) -> io::Result<Vec<(File, (u64, u64))>> {
    use std::collections::{BTreeMap, btree_map::Entry};
    if paths.len() > 128 {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let mut locks = BTreeMap::new();
    let mut files = Vec::with_capacity(paths.len());
    for path in paths {
        let path = package_path(path)?;
        validate_leaf(path)?;
        let parent = path.parent().ok_or(io::ErrorKind::PermissionDenied)?;
        if let Entry::Vacant(entry) = locks.entry(parent) {
            entry.insert(lock_local_parents(parent)?);
        }
        files.push(open_locked_leaf(path, true, false)?);
    }
    Ok(files)
}

/// Pin the package's local directory chain throughout enumeration. Each
/// selected file still passes through open_package_file before staging.
pub fn read_package_dir(path: &Path) -> io::Result<Vec<OsString>> {
    let path = package_path(path)?;
    let _locks = lock_local_parents(path)?;
    let mut names = Vec::new();
    for entry in fs::read_dir(path)? {
        if names.len() >= 4096 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "oversized package directory",
            ));
        }
        names.push(entry?.file_name());
    }
    Ok(names)
}

/// Select the same runtime already loaded by the trusted player, including
/// developer builds using an SDK directory. Never search for or load a DLL
/// on the plugin's behalf. Static players may ship SDL2 beside the adapter.
pub fn desktop_sdl() -> io::Result<PathBuf> {
    use windows_sys::Win32::System::LibraryLoader::{GetModuleFileNameW, GetModuleHandleExW};
    let mut handle = null_mut();
    // SAFETY: the UTF-16 constant is terminated. On success the retained
    // reference prevents unloading until after we have copied its path.
    if unsafe { GetModuleHandleExW(0, windows_sys::core::w!("SDL2.dll"), &mut handle) } == 0 {
        return Ok(std::env::current_exe()?.with_file_name("SDL2.dll"));
    }
    let library = SystemLibrary(handle);
    let mut path = vec![0u16; 32768];
    // SAFETY: module remains loaded and the slice has the declared capacity.
    let n = unsafe { GetModuleFileNameW(library.0, path.as_mut_ptr(), path.len() as u32) } as usize;
    if n == 0 || n >= path.len() {
        return Err(io::Error::other("desktop SDL runtime path unavailable"));
    }
    Ok(OsString::from_wide(&path[..n]).into())
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub enum ClientImage {
    Provider,
    GpuEffect,
    AudioOutput,
}

/// Fixed package layout. No filename or directory is chosen by plugin code.
pub struct ClientFiles {
    pub provider: Vec<u8>,
    pub overlay_launcher: Option<String>,
    pub shader_pack: Option<Vec<u8>>,
    pub image: ClientImage,
    pub stock_vrr: Option<Vec<u8>>,
    /// The trusted adapter exports SDL calls through this proxy. Its real
    /// SDL runtime can be a standalone SDL2 or a desktop compatibility build.
    pub sdl: Option<SdlFiles>,
    pub stats: bool,
}

pub struct SdlFiles {
    pub proxy: Vec<u8>,
    /// Empty for the audio-only facade with no real SDL delegates.
    pub real: Vec<u8>,
    pub sdl3: Option<Vec<u8>>,
    pub iconv: Option<Vec<u8>>,
}

pub(super) struct Image {
    directory: PathBuf,
    _parents: Vec<File>,
    lock: Option<File>,
    directories: Vec<(PathBuf, Option<File>)>,
    files: Vec<(PathBuf, Option<File>)>,
}

impl Image {
    pub(super) fn new(
        bytes: &[u8],
        user: &str,
        package: &str,
        app_data: &Path,
        files: Package<'_>,
    ) -> io::Result<Self> {
        // A per-launch package SID is useful only on an ACL-enforcing volume.
        // Keep the entire local path locked until the reaper releases it.
        let parent_locks = lock_local_parents(package_path(app_data)?)?;
        let directory = app_data.join(format!("StreamingSDK.{package}"));
        let acl = format!(
            "D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;{user})(A;OICI;FRFX;;;{package})(A;OICI;RC;;;OW)"
        );
        let mut image = Self::create(bytes, directory, parent_locks, &acl)?;
        if let Package::Scene { files, .. } = files {
            image.stage_scene(files, &acl)?;
        } else if let Package::Broker(Some(libraries)) = files {
            if !(1..=8).contains(&libraries.len()) {
                return Err(io::ErrorKind::InvalidInput.into());
            }
            let unit = image.directory.join("unit");
            image.subdirectory(&unit, &acl)?;
            let mut remaining: usize = 128 << 20;
            for (index, library) in libraries.iter().enumerate() {
                if library.len() > 64 << 20 || library.len() > remaining {
                    return Err(io::ErrorKind::InvalidInput.into());
                }
                remaining -= library.len();
                image.stage(unit.join(format!("{index}.dll")), library)?;
            }
        } else if let Package::Plugin(Some(package)) = files {
            let plugins = image.directory.join("core-plugins");
            image.subdirectory(&plugins, &acl)?;
            let name = match package.image {
                ClientImage::Provider => "provider.dll",
                ClientImage::GpuEffect if package.stock_vrr.is_none() && package.sdl.is_some() => {
                    "isolated-gpu-effect.dll"
                }
                ClientImage::AudioOutput
                    if package.stock_vrr.is_none() && package.sdl.is_some() && !package.stats =>
                {
                    "isolated-audio-output.dll"
                }
                _ => return Err(io::ErrorKind::InvalidInput.into()),
            };
            image.stage(plugins.join(name), &package.provider)?;
            if let Some(data) = &package.shader_pack {
                if package.image != ClientImage::GpuEffect
                    || !data.starts_with(b"MZ")
                    || !(64..=64 << 20).contains(&data.len())
                {
                    return Err(io::ErrorKind::InvalidInput.into());
                }
                image.stage(image.shader_path(), data)?;
            }
            if let Some(id) = &package.overlay_launcher {
                if package.image != ClientImage::Provider
                    || package.sdl.as_ref().is_none_or(|sdl| sdl.real.is_empty())
                    || !id.starts_with("core.launcher-ui.")
                    || id.len() > 64
                    || !id.bytes().all(|c| {
                        c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'.' || c == b'-'
                    })
                {
                    return Err(io::ErrorKind::InvalidInput.into());
                }
                // Legacy overlays read this fixed relative path. The worker
                // has no access to the launcher's actual installation.
                let ui = image.directory.join("UI");
                image.subdirectory(&ui, &acl)?;
                let binding = ui.join("core-plugins");
                image.subdirectory(&binding, &acl)?;
                image.stage(
                    binding.join("launcher-ui.json"),
                    format!(r#"{{"id":"{id}"}}"#).as_bytes(),
                )?;
            }
            if let Some(bridge) = &package.stock_vrr {
                image.stage(plugins.join("core.vrr.dll"), bridge)?;
            }
            if let Some(sdl) = &package.sdl {
                image.stage(image.directory.join("SDL2.dll"), &sdl.proxy)?;
                if !sdl.real.is_empty() {
                    image.stage(image.directory.join("SDL2_real.dll"), &sdl.real)?;
                } else if sdl.sdl3.is_some() || sdl.iconv.is_some() {
                    return Err(io::ErrorKind::InvalidInput.into());
                }
                if let Some(sdl3) = &sdl.sdl3 {
                    image.stage(image.directory.join("SDL3.dll"), sdl3)?;
                    if let Some(iconv) = &sdl.iconv {
                        image.stage(image.directory.join("libiconv-2.dll"), iconv)?;
                    }
                }
            }
        }
        Ok(image)
    }

    /// Use the machine's default Program Files location. Reject network
    /// drives, redirecting links and volumes unable to enforce the DACL.
    pub(super) fn native(bytes: &[u8]) -> io::Result<Self> {
        let programs = known_folder(&FOLDERID_ProgramFiles, KF_FLAG_DEFAULT_PATH as u32)?;
        let locks = lock_local_parents(&programs)?;
        let directory = programs.join(format!(
            "StreamingSDK.Native.{:032x}",
            super::identity::nonce()?
        ));
        // A filtered token for the same desktop user must not be able to
        // modify the files, including via the owner's implicit WRITE_DAC.
        Self::create(
            bytes,
            directory,
            locks,
            "D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;RC;;;OW)",
        )
    }

    fn create(bytes: &[u8], directory: PathBuf, parents: Vec<File>, acl: &str) -> io::Result<Self> {
        make_directory(&directory, acl)?;
        let mut image = Self {
            directory,
            _parents: parents,
            lock: None,
            directories: Vec::new(),
            files: Vec::new(),
        };
        image.lock = Some(lock_directory(&image.directory)?);
        image.stage(image.directory.join("worker.exe"), bytes)?;
        Ok(image)
    }

    fn subdirectory(&mut self, path: &Path, acl: &str) -> io::Result<()> {
        make_directory(path, acl)?;
        self.directories.push((path.to_owned(), None));
        self.directories.last_mut().unwrap().1 = Some(lock_directory(path)?);
        Ok(())
    }

    fn stage_scene(&mut self, files: &[(PathBuf, Vec<u8>)], acl: &str) -> io::Result<()> {
        let mut remaining: usize = 512 << 20;
        let mut names = std::collections::BTreeSet::from([String::from("worker.exe")]);
        let mut directories = std::collections::BTreeSet::new();
        if files.is_empty() || files.len() > 4096 {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        for (name, data) in files {
            let key = scene_name(name)?;
            if !names.insert(key) {
                return Err(io::ErrorKind::AlreadyExists.into());
            }
            remaining = remaining
                .checked_sub(data.len())
                .ok_or(io::ErrorKind::InvalidInput)?;
            let mut current = self.directory.clone();
            for part in name.parent().unwrap().components() {
                current.push(part);
                if directories.insert(current.clone()) {
                    if directories.len() > 1024 {
                        return Err(io::ErrorKind::InvalidInput.into());
                    }
                    self.subdirectory(&current, acl)?;
                }
            }
            self.stage(self.directory.join(name), data)?;
        }
        Ok(())
    }

    fn stage(&mut self, path: PathBuf, bytes: &[u8]) -> io::Result<()> {
        if bytes.is_empty() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        {
            let mut writer = OpenOptions::new()
                .write(true)
                .create_new(true)
                .share_mode(0)
                .open(&path)?;
            self.files.push((path.clone(), None));
            writer.write_all(bytes)?;
        }
        // A write handle would prevent mapping this executable. Re-open it
        // without write/delete sharing and compare the entire pinned image.
        let mut file = OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(&path)?;
        let info = file.metadata()?;
        if !info.is_file()
            || info.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
            || info.len() != bytes.len() as u64
        {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let mut buffer = [0u8; 16384];
        for chunk in bytes.chunks(buffer.len()) {
            let block = &mut buffer[..chunk.len()];
            file.read_exact(block)?;
            if block != chunk {
                return Err(io::ErrorKind::InvalidData.into());
            }
        }
        self.files.last_mut().unwrap().1 = Some(file);
        Ok(())
    }

    pub(super) fn shader_path(&self) -> PathBuf {
        self.directory.join("shaders.bin")
    }

    pub(super) fn path(&self) -> Vec<u16> {
        self.directory
            .join("worker.exe")
            .as_os_str()
            .encode_wide()
            .chain([0])
            .collect()
    }
}

// Accept a portable subset of relative names. Reject device aliases,
// drive-relative names, UNC paths, streams and parent/current components
// before joining the name to the private, locked staging directory.
pub(super) fn scene_name(path: &Path) -> io::Result<String> {
    let invalid = io::ErrorKind::InvalidInput;
    let raw = path.to_str().ok_or(invalid)?;
    if raw.len() > 240 {
        return Err(invalid.into());
    }
    for part in raw.split(['/', '\\']) {
        if part.is_empty()
            || part.ends_with(['.', ' '])
            || !part
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"-_+ .".contains(&c))
        {
            return Err(invalid.into());
        }
        let base = part
            .split('.')
            .next()
            .unwrap()
            .trim_end()
            .to_ascii_uppercase();
        if matches!(base.as_str(), "CON" | "PRN" | "AUX" | "NUL")
            || (base.len() == 4
                && base.as_bytes()[3].is_ascii_digit()
                && (base.starts_with("COM") || base.starts_with("LPT")))
        {
            return Err(invalid.into());
        }
    }
    Ok(raw.replace('\\', "/").to_ascii_lowercase())
}

impl Drop for Image {
    fn drop(&mut self) {
        for (path, lock) in self.files.drain(..).rev() {
            drop(lock);
            if fs::remove_file(path).is_err() {
                cleanup_warning("Windows could not remove a staged worker file");
            }
        }
        for (path, lock) in self.directories.drain(..).rev() {
            drop(lock);
            if fs::remove_dir(path).is_err() {
                cleanup_warning("Windows could not remove a staged worker directory");
            }
        }
        drop(self.lock.take());
        // Remove only our empty directory. Never follow unknown children.
        if fs::remove_dir(&self.directory).is_err() {
            cleanup_warning("Windows could not remove the staging directory");
        }
    }
}
