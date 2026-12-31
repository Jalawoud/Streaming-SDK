//! Native launch boundary for an already verified Windows worker image.
//! At launch only explicit pipe handles are inherited. No host process
//! environment, desktop command or publisher-selected path is accepted.
#![cfg(windows)]
#![allow(unsafe_code)]

mod identity;
mod image;
pub use identity::{account, eligible_user_session, native_account};
pub use image::{
    ClientFiles, ClientImage, SdlFiles, desktop_sdl, open_data_file, open_package_file,
    open_package_file_with_id, open_package_files, read_package_dir,
};

use std::{
    collections::BTreeMap,
    io,
    os::windows::{
        ffi::OsStrExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
        process::ExitStatusExt,
    },
    process::ExitStatus,
    ptr::{null, null_mut},
};
use streaming_host_sdk::{lifecycle::CleanupFailure, logging::Logger};
use windows_sys::Win32::{
    Foundation::{
        FreeLibrary, HANDLE, HANDLE_FLAG_INHERIT, HMODULE, SetHandleInformation, WAIT_OBJECT_0,
        WAIT_TIMEOUT,
    },
    Security::SECURITY_CAPABILITIES,
    Storage::FileSystem::{FILE_TYPE_PIPE, GetFileType},
    System::{
        JobObjects::{
            CreateJobObjectW, IsProcessInJob, JOB_OBJECT_LIMIT_ACTIVE_PROCESS,
            JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
            JobObjectExtendedLimitInformation, SetInformationJobObject, TerminateJobObject,
        },
        LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW},
        SystemInformation::{
            GetSystemDirectoryW, GetSystemWindowsDirectoryW, GetWindowsDirectoryW,
        },
        Threading::{
            CREATE_SUSPENDED, CREATE_UNICODE_ENVIRONMENT, CreateProcessAsUserW, DETACHED_PROCESS,
            DeleteProcThreadAttributeList, EXTENDED_STARTUPINFO_PRESENT, GetExitCodeProcess,
            InitializeProcThreadAttributeList, LPPROC_THREAD_ATTRIBUTE_LIST,
            PROC_THREAD_ATTRIBUTE_ALL_APPLICATION_PACKAGES_POLICY,
            PROC_THREAD_ATTRIBUTE_HANDLE_LIST, PROC_THREAD_ATTRIBUTE_JOB_LIST,
            PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES, PROCESS_INFORMATION, ResumeThread,
            STARTF_USESTDHANDLES, STARTUPINFOEXW, STARTUPINFOW, TerminateProcess,
            UpdateProcThreadAttribute, WaitForSingleObject,
        },
        WindowsProgramming::PROCESS_CREATION_ALL_APPLICATION_PACKAGES_OPT_OUT,
    },
};

// Resolve host-side entry points only when used. A self-hosted console
// worker must remain headless even in a noninteractive Windows session.
struct SystemLibrary(HMODULE);
// SAFETY: the module reference is process-wide. A reaper may release it.
unsafe impl Send for SystemLibrary {}
impl SystemLibrary {
    // The argument must be a NUL-terminated static DLL name.
    unsafe fn load(name: *const u16) -> io::Result<Self> {
        let module = unsafe { LoadLibraryExW(name, null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32) };
        if module.is_null() {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(module))
    }

    fn symbol(&self, name: &std::ffi::CStr) -> io::Result<unsafe extern "system" fn() -> isize> {
        unsafe { GetProcAddress(self.0, name.as_ptr().cast()) }
            .ok_or(io::ErrorKind::Unsupported.into())
    }
}
impl Drop for SystemLibrary {
    fn drop(&mut self) {
        unsafe {
            FreeLibrary(self.0);
        }
    }
}

fn check(ok: i32) -> io::Result<()> {
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

fn stage(label: &'static str) -> impl FnOnce(io::Error) -> io::Error {
    move |error| io::Error::new(error.kind(), format!("{label}: {error}"))
}

fn cleanup_warning(reason: &'static str) {
    CleanupFailure::new(reason).warn(
        &Logger::stderr("windows-worker"),
        "Windows worker cleanup was incomplete",
        "The host continues teardown. The retired instance may need operator cleanup.",
    );
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

fn environment(
    vars: &[(String, String)],
    app_data: Option<&std::path::Path>,
) -> io::Result<Vec<u16>> {
    let mut values = BTreeMap::new();
    for (name, value) in vars {
        if !name.starts_with("STREAMING_")
            || matches!(
                name.as_str(),
                "STREAMING_SHADER_PACK" | "STREAMING_SHADER_TRANSLATOR"
            )
            || !name
                .bytes()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
            || value.contains('\0')
            || values.insert(name.as_str(), value.as_str()).is_some()
        {
            return Err(io::ErrorKind::InvalidInput.into());
        }
    }
    let mut root = [0u16; 260];
    let directory = if app_data.is_some() {
        GetWindowsDirectoryW
    } else {
        GetSystemWindowsDirectoryW
    };
    let len = unsafe { directory(root.as_mut_ptr(), root.len() as u32) } as usize;
    if len == 0 || len >= root.len() {
        return Err(io::Error::other("Windows directory unavailable"));
    }
    // AppContainer profile lookup fails with ERROR_ENVVAR_NOT_FOUND without
    // LOCALAPPDATA. Use the shell's known folder, not the host environment.
    let mut block = Vec::new();
    if let Some(app_data) = app_data {
        block.extend("LOCALAPPDATA=".encode_utf16());
        block.extend(app_data.as_os_str().encode_wide());
        block.push(0);
    }
    block.extend("SystemRoot=".encode_utf16());
    block.extend_from_slice(&root[..=len]);
    for (name, value) in values {
        block.extend(wide(&format!("{name}={value}")));
    }
    block.push(0);
    Ok(block)
}

fn job() -> io::Result<OwnedHandle> {
    // SAFETY: the host alone owns this unnamed, noninheritable job.
    unsafe {
        let handle = CreateJobObjectW(null(), null());
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        let job = OwnedHandle::from_raw_handle(handle);
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags =
            JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_ACTIVE_PROCESS;
        limits.BasicLimitInformation.ActiveProcessLimit = 1;
        check(SetInformationJobObject(
            handle,
            JobObjectExtendedLimitInformation,
            (&raw const limits).cast(),
            size_of_val(&limits) as u32,
        ))?;
        Ok(job)
    }
}

/// Initialized only after allocating a sufficiently large, aligned buffer.
struct Attributes(Vec<usize>);
impl Attributes {
    fn list(&mut self) -> LPPROC_THREAD_ATTRIBUTE_LIST {
        self.0.as_mut_ptr().cast()
    }
    fn new(count: u32) -> io::Result<Self> {
        let mut bytes = 0;
        // SAFETY: the first call queries the required storage. Windows owns
        // the layout. Keep it stable through DeleteProcThreadAttributeList.
        unsafe {
            InitializeProcThreadAttributeList(null_mut(), count, 0, &mut bytes);
            if bytes == 0 {
                return Err(io::Error::last_os_error());
            }
            let mut storage = vec![0usize; bytes.div_ceil(size_of::<usize>())];
            check(InitializeProcThreadAttributeList(
                storage.as_mut_ptr().cast(),
                count,
                0,
                &mut bytes,
            ))?;
            Ok(Self(storage))
        }
    }

    // Values must remain alive and stationary through the CreateProcess call.
    unsafe fn insert<T: ?Sized>(&mut self, key: u32, value: &T) -> io::Result<()> {
        check(unsafe {
            UpdateProcThreadAttribute(
                self.list(),
                0,
                key as usize,
                std::ptr::from_ref(value).cast(),
                size_of_val(value),
                null_mut(),
                null(),
            )
        })
    }
}
impl Drop for Attributes {
    fn drop(&mut self) {
        unsafe {
            DeleteProcThreadAttributeList(self.list());
        }
    }
}

// Clear inheritance even when process creation or handle validation fails.
struct Inherit<'a>(&'a [HANDLE]);
impl Drop for Inherit<'_> {
    fn drop(&mut self) {
        for &h in self.0 {
            if unsafe { SetHandleInformation(h, HANDLE_FLAG_INHERIT, 0) } == 0 {
                cleanup_warning("Windows could not reset a private pipe inheritance flag");
            }
        }
    }
}

/// Start a fresh zero-capability AppContainer with a verified executable.
/// All handles must point at the child ends of exclusively owned pipes.
/// The child observes their original handle values, including any extras.
/// Recheck the original activation after staging, just before resuming the
/// suspended child. A false result cancels this launch without running it.
pub fn spawn_checked(
    bytes: &[u8],
    vars: &[(String, String)],
    stdin: OwnedHandle,
    stdout: OwnedHandle,
    stderr: OwnedHandle,
    extra: &[OwnedHandle],
    ready: impl FnOnce() -> bool,
) -> io::Result<Child> {
    spawn_package_checked(bytes, None, vars, stdin, stdout, stderr, extra, ready)
}

/// The AppContainer receives only fixed-name, locked copies next to the
/// adapter executable. No host plugin directory, search path or command line
/// is made available to the worker.
#[allow(clippy::too_many_arguments)]
pub fn spawn_package_checked(
    bytes: &[u8],
    files: Option<&ClientFiles>,
    vars: &[(String, String)],
    stdin: OwnedHandle,
    stdout: OwnedHandle,
    stderr: OwnedHandle,
    extra: &[OwnedHandle],
    ready: impl FnOnce() -> bool,
) -> io::Result<Child> {
    prepare_container(bytes, vars, Package::Plugin(files))?
        .start(stdin, stdout, stderr, extra, ready)
}

/// Platform primitive for the higher-level sandbox's reviewed library set.
/// Bytes have no caller-selected paths. Never retry as a regular AppContainer
/// or native process if opting out of All Application Packages fails.
#[allow(clippy::too_many_arguments)]
pub fn spawn_broker_checked(
    bytes: &[u8],
    libraries: Option<&[Vec<u8>]>,
    vars: &[(String, String)],
    stdin: OwnedHandle,
    stdout: OwnedHandle,
    stderr: OwnedHandle,
    extra: &[OwnedHandle],
    ready: impl FnOnce() -> bool,
) -> io::Result<Child> {
    prepare_container(bytes, vars, Package::Broker(libraries))?
        .start(stdin, stdout, stderr, extra, ready)
}

/// Launch the offscreen Qt adapter with only the selected resource bundle
/// and its runtime dependencies. No host display or API handles are inherited.
/// The caller owns the verified adapter bytes and the reviewed file list.
pub fn spawn_scene_checked(
    bytes: &[u8],
    files: &[(std::path::PathBuf, Vec<u8>)],
    smoke: bool,
    stdin: OwnedHandle,
    stdout: OwnedHandle,
    stderr: OwnedHandle,
) -> io::Result<Child> {
    prepare_container(bytes, &[], Package::Scene { files, smoke })?.start(
        stdin,
        stdout,
        stderr,
        &[],
        || true,
    )
}

enum Package<'a> {
    Plugin(Option<&'a ClientFiles>),
    Broker(Option<&'a [Vec<u8>]>),
    Scene {
        files: &'a [(std::path::PathBuf, Vec<u8>)],
        smoke: bool,
    },
}

fn prepare_container(
    bytes: &[u8],
    vars: &[(String, String)],
    files: Package<'_>,
) -> io::Result<Launch> {
    let command = match files {
        Package::Scene { smoke: false, .. } => "worker.exe --isolated-scene",
        Package::Scene { smoke: true, .. } => "worker.exe --isolated-scene --smoke",
        Package::Plugin(Some(f)) if f.image == ClientImage::AudioOutput => {
            "worker.exe --isolated-audio-output"
        }
        Package::Plugin(Some(f)) if f.image == ClientImage::GpuEffect && f.stats => {
            "worker.exe --isolated-gpu-effect --stats"
        }
        Package::Plugin(Some(f)) if f.image == ClientImage::GpuEffect => {
            "worker.exe --isolated-gpu-effect"
        }
        Package::Plugin(Some(f)) if f.stats => "worker.exe --stats",
        Package::Plugin(_) | Package::Broker(_) => "worker.exe",
    };
    let private = matches!(files, Package::Broker(_));
    let local = image::local_folder().map_err(stage("local application data"))?;
    let mut env = environment(vars, Some(&local)).map_err(stage("worker environment"))?;
    let pack = matches!(&files, Package::Plugin(Some(f)) if f.shader_pack.is_some());
    let user = account().map_err(stage("user token"))?;
    let (profile, sid) = identity::Profile::create().map_err(stage("AppContainer profile"))?;
    let package = sid.text().map_err(stage("AppContainer SID"))?;
    let image = image::Image::new(bytes, &user, &package, &local, files)
        .map_err(stage("locked worker image"))?;
    if pack {
        // Supply only the fixed path inside this activation's locked image.
        env.pop();
        env.extend("STREAMING_SHADER_PACK=".encode_utf16());
        env.extend(image.shader_path().as_os_str().encode_wide());
        env.extend([0, 0]);
    }
    let limited = identity::limited_user().map_err(stage("limited user"))?;
    Ok(Launch {
        env,
        image,
        profile: Some(profile),
        command,
        identity: Identity::Container {
            user,
            sid,
            package,
            limited,
            private,
        },
    })
}

/// Launch only an independently approved, verified full-trust provider.
/// This entry point never requests elevation or adopts another account.
/// Its private job owns cleanup. Native code retains the host's OS authority.
pub fn spawn_native_checked(
    bytes: &[u8],
    vars: &[(String, String)],
    stdin: OwnedHandle,
    stdout: OwnedHandle,
    stderr: OwnedHandle,
    extra: &[OwnedHandle],
    ready: impl FnOnce() -> bool,
) -> io::Result<Child> {
    let host = identity::NativeIdentity::current().map_err(stage("native host identity"))?;
    let env = environment(vars, None).map_err(stage("native worker environment"))?;
    let image = image::Image::native(bytes).map_err(stage("protected native image"))?;
    Launch {
        env,
        image,
        identity: Identity::Native(host),
        profile: None,
        command: "worker.exe",
    }
    .start(stdin, stdout, stderr, extra, ready)
}

enum Identity {
    Container {
        user: String,
        sid: identity::Sid,
        package: String,
        limited: Option<OwnedHandle>,
        private: bool,
    },
    Native(identity::NativeIdentity),
}

struct Launch {
    env: Vec<u16>,
    image: image::Image,
    identity: Identity,
    profile: Option<identity::Profile>,
    command: &'static str,
}

impl Launch {
    fn start(
        self,
        stdin: OwnedHandle,
        stdout: OwnedHandle,
        stderr: OwnedHandle,
        extra: &[OwnedHandle],
        ready: impl FnOnce() -> bool,
    ) -> io::Result<Child> {
        let path = self.image.path();
        let mut system = [0u16; 260];
        let len = unsafe { GetSystemDirectoryW(system.as_mut_ptr(), system.len() as u32) } as usize;
        if len == 0 || len >= system.len() {
            return Err(io::Error::other("System directory unavailable"));
        }
        let job = job().map_err(stage("worker job"))?;
        let handles: Vec<_> = [&stdin, &stdout, &stderr]
            .into_iter()
            .chain(extra)
            .map(AsRawHandle::as_raw_handle)
            .collect();
        if handles
            .iter()
            .any(|&h| unsafe { GetFileType(h) } != FILE_TYPE_PIPE)
        {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let jobs = [job.as_raw_handle()];
        let (token, capabilities) = match &self.identity {
            Identity::Container { sid, limited, .. } => (
                limited
                    .as_ref()
                    .map_or(null_mut(), AsRawHandle::as_raw_handle),
                Some(SECURITY_CAPABILITIES {
                    AppContainerSid: sid.0,
                    ..Default::default()
                }),
            ),
            Identity::Native(_) => (null_mut(), None),
        };
        let private = matches!(self.identity, Identity::Container { private: true, .. });
        let opt_out = PROCESS_CREATION_ALL_APPLICATION_PACKAGES_OPT_OUT;
        let mut attrs = Attributes::new(2 + u32::from(capabilities.is_some()) + u32::from(private))
            .map_err(stage("process attributes"))?;
        // SAFETY: backing values are in scope through attr deletion. Assignment
        // at process creation also covers a host crash before token verification.
        unsafe {
            attrs
                .insert(PROC_THREAD_ATTRIBUTE_JOB_LIST, &jobs)
                .map_err(stage("job list"))?;
            attrs
                .insert(PROC_THREAD_ATTRIBUTE_HANDLE_LIST, handles.as_slice())
                .map_err(stage("handle list"))?;
            if let Some(capabilities) = &capabilities {
                attrs
                    .insert(PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES, capabilities)
                    .map_err(stage("security capabilities"))?;
            }
            if private {
                attrs
                    .insert(
                        PROC_THREAD_ATTRIBUTE_ALL_APPLICATION_PACKAGES_POLICY,
                        &opt_out,
                    )
                    .map_err(stage("private application package policy"))?;
            }
        }
        let startup = STARTUPINFOEXW {
            StartupInfo: STARTUPINFOW {
                cb: size_of::<STARTUPINFOEXW>() as u32,
                dwFlags: STARTF_USESTDHANDLES,
                hStdInput: handles[0],
                hStdOutput: handles[1],
                hStdError: handles[2],
                ..Default::default()
            },
            lpAttributeList: attrs.list(),
        };
        let mut info = PROCESS_INFORMATION::default();
        let mut command = wide(self.command);
        let (process, thread) = unsafe {
            // SAFETY: only the declared pipes are inherited. All strings are
            // NUL-terminated and env is a double-NUL terminated Unicode block.
            let _reset = Inherit(&handles);
            for &h in &handles {
                check(SetHandleInformation(
                    h,
                    HANDLE_FLAG_INHERIT,
                    HANDLE_FLAG_INHERIT,
                ))
                .map_err(stage("pipe inheritance"))?;
            }
            // An invisible console still requires desktop initialization in a
            // service session. The worker uses only its explicitly bound pipes.
            check(CreateProcessAsUserW(
                token,
                path.as_ptr(),
                command.as_mut_ptr(),
                null(),
                null(),
                1,
                DETACHED_PROCESS
                    | CREATE_SUSPENDED
                    | CREATE_UNICODE_ENVIRONMENT
                    | EXTENDED_STARTUPINFO_PRESENT,
                self.env.as_ptr().cast(),
                system.as_ptr(),
                &startup.StartupInfo,
                &mut info,
            ))
            .map_err(stage("CreateProcessAsUserW"))?;
            (
                OwnedHandle::from_raw_handle(info.hProcess),
                OwnedHandle::from_raw_handle(info.hThread),
            )
        };
        // Keep the complete identity alive through attribute-list cleanup.
        drop(attrs);
        let child = Child {
            process,
            job,
            _image: self.image,
            _profile: self.profile,
        };
        let mut inside = 0;
        // No worker instruction is permitted before both checks succeed.
        check(unsafe {
            IsProcessInJob(
                child.process.as_raw_handle(),
                child.job.as_raw_handle(),
                &mut inside,
            )
        })
        .map_err(stage("job membership"))?;
        if inside == 0 {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        match &self.identity {
            Identity::Container { user, package, .. } => {
                identity::verify(child.process.as_raw_handle(), user, package)
            }
            Identity::Native(host) => host.verify(child.process.as_raw_handle()),
        }
        .map_err(stage("suspended worker token"))?;
        if !ready() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "worker approval changed during startup",
            ));
        }
        if unsafe { ResumeThread(thread.as_raw_handle()) } != 1 {
            return Err(io::Error::other("worker could not be resumed"));
        }
        Ok(child)
    }
}

/// The reaper keeps this owner through confirmed process exit. Closing its
/// private job kills only this activation, even after a failed launch check.
pub struct Child {
    process: OwnedHandle,
    job: OwnedHandle,
    _image: image::Image,
    _profile: Option<identity::Profile>,
}

impl Child {
    /// Duplicate a dedicated DXGI texture into this exact job member.
    /// Never expose the process handle, a name or an inheritable handle.
    pub fn duplicate_draw_texture(
        &self,
        source: std::os::windows::io::BorrowedHandle<'_>,
    ) -> std::io::Result<usize> {
        self.duplicate_media_surface(source)
    }

    /// Duplicate only host-created media surfaces into this worker. The
    /// caller reduces a filter input to FILE_MAP_READ before transfer.
    pub fn duplicate_media_surface(
        &self,
        source: std::os::windows::io::BorrowedHandle<'_>,
    ) -> io::Result<usize> {
        use windows_sys::Win32::{
            Foundation::{DUPLICATE_SAME_ACCESS, DuplicateHandle},
            System::Threading::GetCurrentProcess,
        };
        let mut out = null_mut();
        // SAFETY: the caller owns the source through this synchronous call.
        // The child process object is pinned by self, including during exit.
        check(unsafe {
            DuplicateHandle(
                GetCurrentProcess(),
                source.as_raw_handle(),
                self.process.as_raw_handle(),
                &mut out,
                0,
                0,
                DUPLICATE_SAME_ACCESS,
            )
        })?;
        Ok(out as usize)
    }

    fn poll(&self, wait_ms: u32) -> io::Result<Option<ExitStatus>> {
        let process = self.process.as_raw_handle();
        // SAFETY: the process handle is pinned for both calls. An exit code
        // alone cannot distinguish a running worker from exit code 259.
        match unsafe { WaitForSingleObject(process, wait_ms) } {
            WAIT_OBJECT_0 => {
                let mut code = 0;
                check(unsafe { GetExitCodeProcess(process, &mut code) })?;
                Ok(Some(ExitStatus::from_raw(code)))
            }
            WAIT_TIMEOUT => Ok(None),
            _ => Err(io::Error::last_os_error()),
        }
    }

    pub fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        self.poll(0)
    }
    /// Call only on the detached reaper. Timeout is not proof of exit.
    pub fn wait(&mut self) -> io::Result<ExitStatus> {
        self.poll(10_000)?
            .ok_or_else(|| io::ErrorKind::TimedOut.into())
    }
    pub fn kill(&mut self) -> io::Result<()> {
        check(unsafe { TerminateJobObject(self.job.as_raw_handle(), 1) })
    }
}
impl Drop for Child {
    fn drop(&mut self) {
        if !matches!(self.poll(0), Ok(Some(_))) {
            // Also stop a suspended process on a rejected platform where
            // IsProcessInJob could not confirm membership.
            unsafe {
                TerminateProcess(self.process.as_raw_handle(), 1);
            }
            if !matches!(self.poll(250), Ok(Some(_))) {
                cleanup_warning("Windows did not confirm worker termination");
            }
        }
    }
}

#[cfg(test)]
mod tests;
