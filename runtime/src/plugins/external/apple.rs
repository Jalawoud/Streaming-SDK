//! An approved .media is a sealed four-file App Sandbox bundle. Only the
//! broker chooses the layout. No archive paths, links or extra resources.
use super::{Endpoint, Result};
use std::{
    fs::{self, OpenOptions},
    io::Write,
    os::{
        fd::OwnedFd,
        unix::{fs::OpenOptionsExt, net::UnixStream},
    },
    path::Path,
    process::{Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};

#[path = "../../../launch-sdk/src/private_apple.rs"]
mod private_apple;

#[derive(Clone)]
pub(crate) struct Local(Arc<AtomicBool>);
impl Local {
    pub(crate) fn active(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}

pub(super) struct Process {
    live: Local,
    monitor: Option<thread::JoinHandle<()>>,
}

impl Process {
    pub(super) fn activation(&self) -> Option<Local> {
        self.live.active().then(|| self.live.clone())
    }
    pub(super) fn confirm(&self) {}
    pub(super) fn retire(&mut self, _: bool) {
        self.live.0.store(false, Ordering::Release);
        if let Some(task) = self.monitor.take() {
            let _ = task.join();
        }
    }
}
impl Drop for Process {
    fn drop(&mut self) {
        self.retire(false);
    }
}

fn stage(app: &Path, id: &str, image: &[u8]) -> Result<()> {
    let mut bytes = image
        .strip_prefix(b"TSMEDIA1")
        .ok_or("expected a sealed Apple media package")?;
    let contents = app.join("Contents");
    for (name, max) in [
        ("Info.plist", 16384),
        ("MacOS/worker", 64 << 20),
        ("Frameworks/provider.dylib", 64 << 20),
        ("_CodeSignature/CodeResources", 256 << 10),
    ] {
        let len =
            u32::from_le_bytes(bytes.get(..4).ok_or("short media header")?.try_into()?) as usize;
        if !(1..=max).contains(&len) || len > bytes.len() - 4 {
            return Err("invalid Apple media section".into());
        }
        let part = &bytes[4..4 + len];
        bytes = &bytes[4 + len..];
        if name == "MacOS/worker" || name.ends_with(".dylib") {
            // Only thin native images. Signature inspection and execution must
            // see the same architecture and the expected Mach-O file type.
            let cpu: u32 = if cfg!(target_arch = "aarch64") {
                0x0100000c
            } else {
                0x01000007
            };
            let kind: u32 = if name == "MacOS/worker" { 2 } else { 6 };
            if part.len() < 32
                || !part.starts_with(&0xfeedfacfu32.to_le_bytes())
                || part[4..8] != cpu.to_le_bytes()
                || part[12..16] != kind.to_le_bytes()
            {
                return Err("Apple media requires a native worker and library".into());
            }
        }
        let file = contents.join(name);
        fs::create_dir_all(file.parent().unwrap())?;
        OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(if name == "MacOS/worker" { 0o700 } else { 0o600 })
            .open(file)?
            .write_all(part)?;
    }
    if !bytes.is_empty() {
        return Err("unexpected trailing Apple media data".into());
    }
    let identity = format!("local.streaming.media.{id}");
    let info = Command::new("/usr/bin/plutil")
        .env_clear()
        .args(["-convert", "json", "-o", "-"])
        .arg(contents.join("Info.plist"))
        .output()?;
    if !info.status.success()
        || serde_json::from_slice::<serde_json::Value>(&info.stdout)?
            != serde_json::json!({"CFBundleIdentifier":identity, "CFBundleExecutable":"worker",
            "CFBundlePackageType":"APPL","CFBundleVersion":"1"})
    {
        return Err("Apple media bundle identity or metadata rejected".into());
    }
    private_apple::verify(&contents.join("MacOS/worker"), &identity)?;
    if !Command::new("/usr/bin/codesign")
        .env_clear()
        .args(["--verify", "--strict", "--deep"])
        .arg(app)
        .output()?
        .status
        .success()
    {
        return Err("Apple media package seal rejected".into());
    }
    Ok(())
}

// Reap even if creating the monitor thread fails after a successful spawn.
struct ChildGuard(std::process::Child);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

pub(super) fn spawn(id: &str, image: &[u8]) -> Result<(Endpoint, Process)> {
    let directory = tempfile::tempdir()?;
    let app = directory.path().join("Media.app");
    stage(&app, id, image)?;
    let (socket, remote) = UnixStream::pair()?;
    let mut child = ChildGuard(
        Command::new(app.join("Contents/MacOS/worker"))
            .env_clear()
            .current_dir("/")
            .stdin(Stdio::from(OwnedFd::from(remote.try_clone()?)))
            .stdout(Stdio::from(OwnedFd::from(remote)))
            .stderr(Stdio::null())
            .spawn()?,
    );
    let live = Local(Arc::new(AtomicBool::new(true)));
    let flag = live.clone();
    let epoch = crate::plugins::authority::generation();
    let monitor = thread::Builder::new()
        .name("media-supervisor".into())
        .spawn(move || {
            let _stage = directory;
            while flag.active() && epoch == crate::plugins::authority::generation() {
                if !matches!(child.0.try_wait(), Ok(None)) {
                    break;
                }
                thread::sleep(Duration::from_millis(10));
            }
            flag.0.store(false, Ordering::Release);
            drop(child);
        })?;
    eprintln!("[plugins] {id}: signed App Sandbox media package, brokered I/O only");
    Ok((
        Endpoint::from_socket(socket),
        Process {
            live,
            monitor: Some(monitor),
        },
    ))
}
