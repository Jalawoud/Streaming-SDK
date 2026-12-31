use super::*;
use std::{
    fs,
    io::{Read, Write},
    os::windows::ffi::OsStringExt,
    sync::mpsc,
    thread,
    time::Duration,
};
use windows_sys::Win32::System::Threading::GetCurrentProcess;

#[test]
fn launch_environment_is_explicit_and_unambiguous() {
    let var = ("STREAMING_EFFECTIVE_GRANTS".to_owned(), "{}".to_owned());
    let build =
        |vars: &[(String, String)]| environment(vars, Some(std::path::Path::new("C:/Local")));
    let block = build(std::slice::from_ref(&var)).unwrap();
    let text = String::from_utf16(&block).unwrap();
    assert!(text.starts_with("LOCALAPPDATA=C:/Local\0SystemRoot="));
    assert!(text.ends_with("\0STREAMING_EFFECTIVE_GRANTS={}\0\0"));
    assert_eq!(text.matches('\0').count(), 4);
    for pair in [
        ("PATH", "x"),
        ("STREAMING_X=Y", "x"),
        ("STREAMING_X", "x\0TEMP=y"),
    ] {
        assert!(build(&[(pair.0.into(), pair.1.into())]).is_err());
    }
    assert!(build(&[var.clone(), var]).is_err());
}

#[test]
fn process_needs_the_exact_container_identity() {
    let user = account().unwrap();
    assert!(user.starts_with("S-1-"));
    assert!(identity::verify(unsafe { GetCurrentProcess() }, &user, "S-1-15-2-0").is_err());
}

#[test]
fn native_launch_omits_local_profile_and_inherited_environment() {
    let block = environment(&[("STREAMING_TEST".into(), "1".into())], None).unwrap();
    let text = String::from_utf16(&block).unwrap();
    assert!(text.starts_with("SystemRoot="));
    assert!(text.ends_with("\0STREAMING_TEST=1\0\0"));
    assert_eq!(text.matches('\0').count(), 3);
    assert!(environment(&[("LOCALAPPDATA".into(), "x".into())], None).is_err());
    assert!(environment(&[("PATH".into(), "x".into())], None).is_err());
}

const CHILD: &str = "STREAMING_APPCONTAINER_TEST";
const NATIVE_CHILD: &str = "STREAMING_NATIVE_TEST";

#[test]
fn check_native_child_when_relaunched() {
    if std::env::var(NATIVE_CHILD).as_deref() != Ok("1") {
        return;
    }
    assert!(native_account().is_ok());
    let mut byte = [0u8];
    io::stdin().read_exact(&mut byte).unwrap();
    assert_eq!(byte, *b"Q");
    io::stdout().write_all(b"native pipe confirmed").unwrap();
}

#[test]
#[ignore = "requires a disposable Windows host already running as an elevated administrator or SYSTEM"]
fn full_trust_worker_rechecks_identity_approval_and_cleanup() -> io::Result<()> {
    native_account()?;
    let bytes = fs::read(std::env::current_exe()?)?;
    for approved in [false, true] {
        let (reader, mut input) = io::pipe()?;
        let (mut output, writer) = io::pipe()?;
        let (_errors, diagnostics) = io::pipe()?;
        let mut checked = false;
        let result = spawn_native_checked(
            &bytes,
            &[(NATIVE_CHILD.into(), "1".into())],
            reader.into(),
            writer.into(),
            diagnostics.into(),
            &[],
            || {
                checked = true;
                approved
            },
        );
        if !approved {
            let failure = result.err().expect("a revoked native worker started");
            if !checked {
                return Err(failure);
            }
            assert_eq!(failure.kind(), io::ErrorKind::PermissionDenied);
            assert_eq!(output.read(&mut [0u8])?, 0);
            continue;
        }
        let mut child = result?;
        assert!(checked);
        assert!(child._profile.is_none());
        let name = child._image.path();
        let path = std::path::PathBuf::from(std::ffi::OsString::from_wide(&name[..name.len() - 1]));
        assert!(fs::OpenOptions::new().write(true).open(&path).is_err());
        input.write_all(b"Q")?;
        drop(input);
        let status = child.wait()?;
        drop(child);
        let mut received = String::new();
        output.read_to_string(&mut received)?;
        assert!(
            status.success(),
            "native test failed with {status} and output {received}"
        );
        assert!(received.contains("native pipe confirmed"));
        assert!(!path.parent().unwrap().try_exists()?);
    }
    Ok(())
}

#[test]
fn check_child_when_relaunched() {
    if std::env::var(CHILD).as_deref() != Ok("1") {
        return;
    }
    let directory = std::env::current_exe().unwrap();
    if std::env::var_os("STREAMING_TEST_USER32").is_some() {
        // SAFETY: exercise only ordinary DLL initialization from System32.
        // No windows, handles, desktop queries or changes are requested.
        let status = unsafe { SystemLibrary::load(windows_sys::core::w!("user32.dll")) };
        let code = status.err().map_or(0, |e| e.raw_os_error().unwrap_or(-1));
        writeln!(io::stdout(), "restricted USER32 status {code}").unwrap();
        return;
    }
    // A restricted receiving process is never a trusted capture sender.
    assert!(!eligible_user_session().unwrap());
    if let Some(scratch) = std::env::var_os("STREAMING_TEST_PRIVATE_SCRATCH") {
        check_broker_child(std::path::Path::new(&scratch)).unwrap();
    }
    if std::env::var_os("STREAMING_TEST_SIDECAR").is_some() {
        let plugins = directory.with_file_name("core-plugins");
        assert_eq!(
            fs::read(plugins.join("provider.dll")).unwrap(),
            b"selected isolated provider"
        );
        assert_eq!(
            fs::read(plugins.join("core.vrr.dll")).unwrap(),
            b"timing bridge"
        );
        assert!(
            fs::OpenOptions::new()
                .create_new(true)
                .write(true)
                .open(plugins.join("extra.dll"))
                .is_err()
        );
    }
    let sibling = directory.with_file_name("sibling.dll");
    assert!(
        fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(sibling)
            .is_err()
    );
    let mut byte = [0u8];
    io::stdin().read_exact(&mut byte).unwrap();
    assert_eq!(byte, *b"Q");
    io::stdout().write_all(b"owned pipe confirmed").unwrap();
}

#[test]
#[ignore = "requires native Windows 10 or later with AppContainer support"]
fn native_job_inherits_only_selected_pipes_and_cleans_up() -> io::Result<()> {
    let bytes = fs::read(std::env::current_exe()?)?;
    let (reader, mut input) = io::pipe()?;
    let (mut output, writer) = io::pipe()?;
    let (_errors, diagnostics) = io::pipe()?;
    let (mut withheld, other) = io::pipe()?;
    check(unsafe {
        SetHandleInformation(
            other.as_raw_handle(),
            HANDLE_FLAG_INHERIT,
            HANDLE_FLAG_INHERIT,
        )
    })?;
    let mut child = spawn_checked(
        &bytes,
        &[(CHILD.into(), "1".into())],
        reader.into(),
        writer.into(),
        diagnostics.into(),
        &[],
        || true,
    )?;
    drop(other);
    let (send, done) = mpsc::channel();
    thread::spawn(move || {
        let _ = send.send(withheld.read(&mut [0u8]));
    });
    // If another inheritable handle escaped, EOF waits on the child.
    assert_eq!(done.recv_timeout(Duration::from_secs(2)).unwrap()?, 0);
    if let Some(status) = child.try_wait()? {
        panic!("sandboxed test exited before the input handshake: {status}");
    }
    let name = child._image.path();
    let path = std::path::PathBuf::from(std::ffi::OsString::from_wide(&name[..name.len() - 1]));
    assert!(fs::OpenOptions::new().write(true).open(&path).is_err());
    input.write_all(b"Q")?;
    drop(input);
    let status = child.wait()?;
    drop(child);
    let mut received = String::new();
    output.read_to_string(&mut received)?;
    assert!(
        status.success(),
        "sandboxed test failed with {status} and output {received}"
    );
    assert!(received.contains("owned pipe confirmed"));
    assert!(!path.parent().unwrap().try_exists()?);
    Ok(())
}

#[test]
#[ignore = "requires native Windows 10 or later with AppContainer support"]
fn revocation_during_staging_never_resumes_the_child() -> io::Result<()> {
    let bytes = fs::read(std::env::current_exe()?)?;
    let (reader, _input) = io::pipe()?;
    let (mut output, writer) = io::pipe()?;
    let (_errors, diagnostics) = io::pipe()?;
    let mut checked = false;
    let result = spawn_checked(
        &bytes,
        &[(CHILD.into(), "1".into())],
        reader.into(),
        writer.into(),
        diagnostics.into(),
        &[],
        || {
            checked = true;
            false
        },
    );
    let failure = result.err().expect("a revoked worker started");
    if !checked {
        return Err(failure);
    }
    assert_eq!(failure.kind(), io::ErrorKind::PermissionDenied);
    assert_eq!(output.read(&mut [0u8])?, 0);
    Ok(())
}

#[test]
fn scene_names_are_relative_and_case_folded() {
    use std::path::Path;
    for rejected in [
        r"C:\stuff",
        r"C:relative",
        r"\root",
        r"\\share\folder",
        "private:stream",
        r".\here",
        "qml/../user",
        "qml//a",
        "plugins.",
        "qml /x",
        "x/AUX.ini",
        "com1.DLL",
        "NUL",
        "LPT9.xml",
        "x?",
        "x*",
        "",
    ] {
        assert!(
            image::scene_name(Path::new(rejected)).is_err(),
            "{rejected}"
        );
    }
    assert_eq!(
        image::scene_name(Path::new(r"qml\QtQuick\Controls\qmldir")).unwrap(),
        "qml/qtquick/controls/qmldir"
    );
    assert_eq!(
        image::scene_name(Path::new("Qt6Core.dll")).unwrap(),
        image::scene_name(Path::new("QT6CORE.DLL")).unwrap()
    );
}

#[test]
#[ignore = "requires native Windows 10 or later with AppContainer support"]
fn locked_package_dlls_survive_until_worker_exit() -> io::Result<()> {
    let bytes = fs::read(std::env::current_exe()?)?;
    let package = ClientFiles {
        provider: b"selected isolated provider".to_vec(),
        overlay_launcher: None,
        shader_pack: None,
        image: ClientImage::Provider,
        stock_vrr: Some(b"timing bridge".to_vec()),
        sdl: None,
        stats: false,
    };
    let (reader, mut input) = io::pipe()?;
    let (mut output, writer) = io::pipe()?;
    let (_errors, diagnostics) = io::pipe()?;
    let mut child = spawn_package_checked(
        &bytes,
        Some(&package),
        &[
            (CHILD.into(), "1".into()),
            ("STREAMING_TEST_SIDECAR".into(), "1".into()),
        ],
        reader.into(),
        writer.into(),
        diagnostics.into(),
        &[],
        || true,
    )?;
    let path = child._image.path();
    let exe = std::path::PathBuf::from(std::ffi::OsString::from_wide(&path[..path.len() - 1]));
    let plugins = exe.with_file_name("core-plugins");
    for file in ["provider.dll", "core.vrr.dll"] {
        assert!(
            fs::OpenOptions::new()
                .write(true)
                .open(plugins.join(file))
                .is_err()
        );
    }
    input.write_all(b"Q")?;
    drop(input);
    let status = child.wait()?;
    drop(child);
    let mut received = String::new();
    output.read_to_string(&mut received)?;
    assert!(
        status.success() && received.contains("owned pipe confirmed"),
        "{received}"
    );
    assert!(!exe.parent().unwrap().try_exists()?);
    Ok(())
}

// Resolve only a fresh profile owned by this fixture. Never borrow the
// desktop's TEMP directory or grant access to a shared application folder.
fn scratch_path(package: &str) -> io::Result<std::path::PathBuf> {
    use windows_sys::Win32::{
        Security::Isolation::GetAppContainerFolderPath, System::Com::CoTaskMemFree,
    };
    let mut raw = null_mut();
    // SAFETY: package is a system-issued SID and Windows owns the returned
    // NUL-terminated buffer until it is released with CoTaskMemFree.
    let root = unsafe {
        let status = GetAppContainerFolderPath(wide(package).as_ptr(), &mut raw);
        if status != 0 || raw.is_null() {
            CoTaskMemFree(raw.cast());
            return Err(io::Error::other("AppContainer profile folder unavailable"));
        }
        let mut len = 0;
        while *raw.add(len) != 0 {
            len += 1;
        }
        let path = std::ffi::OsString::from_wide(std::slice::from_raw_parts(raw, len));
        CoTaskMemFree(raw.cast());
        std::path::PathBuf::from(path)
    };
    let state = root.join("LocalState");
    Ok(if state.is_dir() { state } else { root }.join("test-private.bin"))
}

fn check_broker_child(scratch: &std::path::Path) -> io::Result<()> {
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_DUP_HANDLE, PROCESS_VM_READ};
    let exe = std::env::current_exe()?;
    assert_eq!(exe.file_name().unwrap(), "worker.exe");
    let staged = exe.with_file_name("unit").join("0.dll");
    let own = fs::read(&staged)?;
    assert!(fs::OpenOptions::new().write(true).open(&staged).is_err());
    if let Some(peer) = std::env::var_os("STREAMING_TEST_PEER_SCRATCH") {
        assert_eq!(own, b"observer");
        assert!(fs::File::open(&peer).is_err());
        assert!(fs::OpenOptions::new().write(true).open(peer).is_err());
        let staged = std::env::var_os("STREAMING_TEST_PEER_IMAGE").unwrap();
        assert!(fs::File::open(staged).is_err());
        let pid = std::env::var("STREAMING_TEST_PEER_PID")
            .unwrap()
            .parse::<u32>()
            .unwrap();
        for right in [PROCESS_DUP_HANDLE, PROCESS_VM_READ] {
            // SAFETY: the other child belongs to this exact two-worker test.
            // Check only the access decision and never use a returned handle.
            let handle = unsafe { OpenProcess(right, 0, pid) };
            if !handle.is_null() {
                drop(unsafe { OwnedHandle::from_raw_handle(handle) });
                panic!("peer access was not denied");
            }
            assert_eq!(
                io::Error::last_os_error().kind(),
                io::ErrorKind::PermissionDenied
            );
        }
    } else {
        assert_eq!(own, b"owner");
    }
    fs::File::create_new(scratch)?.write_all(&own)?;
    assert_eq!(fs::read(scratch)?, own);
    Ok(())
}

struct BrokerChild {
    process: Child,
    input: io::PipeWriter,
    output: io::PipeReader,
    scratch: std::path::PathBuf,
}

impl BrokerChild {
    fn start(bytes: &[u8], peer: Option<&Self>) -> io::Result<Self> {
        use windows_sys::Win32::System::Threading::GetProcessId;
        let marker: &[u8] = if peer.is_some() {
            b"observer"
        } else {
            b"owner"
        };
        let mut launch = prepare_container(bytes, &[], Package::Broker(Some(&[marker.to_vec()])))?;
        let Identity::Container {
            package,
            private: true,
            ..
        } = &launch.identity
        else {
            unreachable!()
        };
        let scratch = scratch_path(package)?;
        let mut vars = vec![
            (CHILD.into(), "1".into()),
            (
                "STREAMING_TEST_PRIVATE_SCRATCH".into(),
                scratch.to_str().unwrap().into(),
            ),
        ];
        if let Some(peer) = peer {
            assert_ne!(scratch, peer.scratch);
            let path = peer.process._image.path();
            let peer_image =
                std::path::PathBuf::from(std::ffi::OsString::from_wide(&path[..path.len() - 1]))
                    .with_file_name("unit")
                    .join("0.dll");
            assert_eq!(fs::read(&peer_image)?, b"owner");
            // SAFETY: this handle remains owned by the first child.
            let pid = unsafe { GetProcessId(peer.process.process.as_raw_handle()) };
            assert_ne!(pid, 0);
            vars.extend([
                (
                    "STREAMING_TEST_PEER_SCRATCH".into(),
                    peer.scratch.to_str().unwrap().into(),
                ),
                (
                    "STREAMING_TEST_PEER_IMAGE".into(),
                    peer_image.to_str().unwrap().into(),
                ),
                ("STREAMING_TEST_PEER_PID".into(), pid.to_string()),
            ]);
        }
        launch.env = environment(&vars, Some(&image::local_folder()?))?;
        let (reader, input) = io::pipe()?;
        let (output, writer) = io::pipe()?;
        let (_errors, diagnostics) = io::pipe()?;
        let mut process = launch.start(
            reader.into(),
            writer.into(),
            diagnostics.into(),
            &[],
            || true,
        )?;
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while !fs::read(&scratch).is_ok_and(|value| value == marker) {
            if process.try_wait()?.is_some() || std::time::Instant::now() >= deadline {
                let mut log = String::new();
                if process.try_wait()?.is_some() {
                    output.take(4096).read_to_string(&mut log)?;
                }
                return Err(io::Error::other(format!(
                    "broker worker did not confirm private storage: {log}"
                )));
            }
            thread::sleep(Duration::from_millis(10));
        }
        Ok(Self {
            process,
            input,
            output,
            scratch,
        })
    }

    fn finish(mut self) -> io::Result<()> {
        self.input.write_all(b"Q")?;
        drop(self.input);
        let status = self.process.wait()?;
        drop(self.process);
        let mut output = String::new();
        self.output.read_to_string(&mut output)?;
        assert!(
            status.success() && output.contains("owned pipe confirmed"),
            "{output}"
        );
        assert!(!self.scratch.try_exists()?);
        Ok(())
    }
}

#[test]
#[ignore = "requires native Windows with least privileged AppContainer support"]
fn broker_workers_have_private_profiles_images_and_process_handles() -> io::Result<()> {
    let bytes = fs::read(std::env::current_exe()?)?;
    let mut first = BrokerChild::start(&bytes, None)?;
    let second = BrokerChild::start(&bytes, Some(&first))?;
    assert!(first.process.try_wait()?.is_none());
    second.finish()?;
    assert_eq!(fs::read(&first.scratch)?, b"owner");
    first.finish()
}

#[test]
#[ignore = "requires native Windows with USER32 available to AppContainer workers"]
fn restricted_user32_initialization() -> io::Result<()> {
    let bytes = fs::read(std::env::current_exe()?)?;
    let (reader, _input) = io::pipe()?;
    let (output, writer) = io::pipe()?;
    let (_errors, diagnostic) = io::pipe()?;
    let mut child = spawn_checked(
        &bytes,
        &[
            (CHILD.into(), "1".into()),
            ("STREAMING_TEST_USER32".into(), "1".into()),
        ],
        reader.into(),
        writer.into(),
        diagnostic.into(),
        &[],
        || true,
    )?;
    let status = child.wait()?;
    let mut report = String::new();
    output.take(4096).read_to_string(&mut report)?;
    assert!(
        status.success() && report.contains("restricted USER32 status 0"),
        "AppContainer USER32 initialization failed with {status}: {report}"
    );
    println!("AppContainer initialized USER32 under the current Windows session");
    Ok(())
}
