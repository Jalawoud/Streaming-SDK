//! One independent process per approved filter. No plugin pointers, callbacks, paths or sizes
//! are accepted by the viewer. Replies have fixed host-selected sizes.
use super::local::Image;
use crate::plugins::authority;
use crate::{
    control::Result,
    plugins::manifest::Config,
    video::{FrameMeta, Mode, Profile},
};
use std::time::{Duration, Instant};
#[cfg(target_os = "linux")]
mod linux;
#[cfg(linux_pyrowave)]
pub(crate) mod overlay;
#[cfg(target_os = "linux")]
use linux::frame_sockets;
#[cfg(target_os = "linux")]
pub(crate) use linux::{render_node, serve, valid_render_id};
#[cfg(unix)]
mod socket;
#[cfg(unix)]
use socket::{receive, send};
#[cfg(target_os = "macos")]
#[path = "../../../launch-sdk/src/private_apple.rs"]
mod private_apple;
#[cfg(target_os = "macos")]
use std::os::unix::net::UnixStream as Socket;
#[cfg(target_os = "linux")]
use std::os::{fd::OwnedFd, unix::net::UnixStream as Socket};

#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows::{Socket, receive, send};

enum Process {
    #[cfg(target_os = "linux")]
    Library(std::process::Child),
    #[cfg(target_os = "macos")]
    Apple(std::process::Child, tempfile::TempDir),
    #[cfg(not(target_os = "macos"))]
    Sdk(Box<streaming_sandbox::WorkerProcess<streaming_sandbox::Local>>),
}
pub(crate) struct Filter {
    pub(crate) owner: String,
    generation: u64,
    #[cfg(target_os = "linux")]
    feed: Option<linux::Feed>,
    child: Process,
    socket: Socket,
    output: Vec<u8>,
    #[cfg(linux_pyrowave)]
    sample: Option<overlay::Kind>,
}

// StreamingFrameMeta has no padding or pointers. The wire record is exactly 56 bytes.
fn metadata(meta: &mut FrameMeta) -> &mut [u8] {
    const {
        assert!(size_of::<FrameMeta>() == 56);
    }
    // SAFETY: the repr(C) record consists entirely of initialized integers,
    // which accept every bit pattern. A mutable borrow lasts one transfer.
    unsafe { std::slice::from_raw_parts_mut(std::ptr::from_mut(meta).cast(), 56) }
}

impl Filter {
    fn active(&self) -> Result<()> {
        if self.generation != authority::generation() {
            return Err("filter activation expired".into());
        }
        Ok(())
    }

    pub(crate) fn open(image: Image, config: Config, mode: Mode, profile: Profile) -> Result<Self> {
        let generation = authority::generation();
        if !authority::active()?.permits(crate::plugins::packaged::Slot::VideoFilter) {
            return Err("filter permission requires an active video operation".into());
        }
        let _permissions = super::LOCAL
            .lock()
            .unwrap()
            .clone()
            .ok_or("local filters not enabled for this command")?;
        let bytes = profile.size(mode);
        // The identity and sealed executable come from the same rechecked
        // installation. Never apply the legacy loader's guest or GPU options.
        if let Some(owner) = image.sdk_owner() {
            #[cfg(not(target_os = "macos"))]
            let sandbox = streaming_sandbox::Sandbox::new(owner, image.bytes());
            #[cfg(target_os = "linux")]
            let (socket, worker) = frame_sockets(bytes)?;
            #[cfg(target_os = "linux")]
            let process = sandbox.spawn(
                OwnedFd::from(worker.try_clone()?).into(),
                OwnedFd::from(worker).into(),
            )?;
            #[cfg(windows)]
            let (socket, process) = windows::spawn(sandbox)?;
            #[cfg(target_os = "macos")]
            let (socket, process) = {
                // App Sandbox resolves the signed executable during startup.
                // Keep its private directory until the process is reaped.
                let directory = tempfile::tempdir()?;
                let (socket, child) = private_apple::start(
                    &format!("local.streaming.filter.{owner}"),
                    image.bytes(),
                    directory.path(),
                )?;
                (socket, Process::Apple(child, directory))
            };
            let mut filter = Self {
                owner: owner.into(),
                generation,
                #[cfg(target_os = "linux")]
                feed: None,
                #[cfg(not(target_os = "macos"))]
                child: Process::Sdk(Box::new(process)),
                #[cfg(target_os = "macos")]
                child: process,
                socket,
                output: vec![0; bytes],
                #[cfg(linux_pyrowave)]
                sample: None,
            };
            filter.active()?;
            let options = serde_json::to_vec(&serde_json::json!({
                "contract": "video-filter-worker/1", "id": owner, "settings": config,
                "width": mode.width, "height": mode.height, "fps": mode.fps,
                "format": profile.0 as u32, "hdr": profile.1, "bytes": filter.output.len()
            }))?;
            let until = Instant::now() + Duration::from_secs(4);
            send(
                &mut filter.socket,
                &(options.len() as u32).to_le_bytes(),
                &options,
                until,
            )?;
            let mut hello = [0; 8];
            receive(&mut filter.socket, &mut hello, until)?;
            filter.active()?;
            if &hello != b"STFILT01" {
                return Err("incompatible SDK filter worker".into());
            }
            #[cfg(not(target_os = "macos"))]
            match &filter.child {
                Process::Sdk(process) => process.confirm(),
                #[cfg(target_os = "linux")]
                Process::Library(_) => unreachable!(),
            }
            #[cfg(target_os = "macos")]
            eprintln!("[plugins] {owner}: App Sandbox full-frame worker, no additional grants");
            #[cfg(not(target_os = "macos"))]
            eprintln!("[plugins] {owner}: independent SDK User worker, no additional grants");
            return Ok(filter);
        }
        #[cfg(target_os = "linux")]
        return linux::open(image, config, mode, profile, &_permissions, generation);
        #[cfg(any(windows, target_os = "macos"))]
        Err("only isolated filter executables are supported on this platform".into())
    }

    pub(crate) fn apply(&mut self, data: &mut Vec<u8>, meta: FrameMeta) -> Result<()> {
        self.exchange(data, meta)?;
        self.publish(data)
    }

    fn exchange(&mut self, data: &[u8], mut meta: FrameMeta) -> Result<()> {
        if self.output.len() != data.len() {
            return Err("invalid native filter frame size".into());
        }
        self.active()?;
        let until = Instant::now() + Duration::from_millis(250);
        #[cfg(target_os = "linux")]
        self.send_data(until)?;
        self.active()?;
        send(&mut self.socket, metadata(&mut meta), data, until)?;
        receive(&mut self.socket, &mut self.output, until)?;
        if Instant::now() >= until {
            return Err("plugin timeout".into());
        }
        Ok(())
    }

    fn publish(&mut self, data: &mut Vec<u8>) -> Result<()> {
        self.active()?;
        std::mem::swap(data, &mut self.output);
        Ok(())
    }
}

impl Drop for Filter {
    fn drop(&mut self) {
        #[cfg(unix)]
        let _ = self.socket.shutdown(std::net::Shutdown::Both);
        #[cfg(windows)]
        drop(self.socket.take());
        let until = Instant::now() + Duration::from_millis(50);
        match &mut self.child {
            #[cfg(not(target_os = "macos"))]
            Process::Sdk(process) => {
                process.retire_by(false, until);
            }
            #[cfg(target_os = "macos")]
            Process::Apple(child, _stage) => retire(child, until),
            #[cfg(target_os = "linux")]
            Process::Library(child) => retire(child, until),
        }
    }
}

#[cfg(unix)]
fn retire(child: &mut std::process::Child, until: Instant) {
    while Instant::now() < until {
        if matches!(child.try_wait(), Ok(Some(_))) {
            return;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    let _ = child.kill();
    let _ = child.wait();
}

#[cfg(all(test, any(target_os = "linux", all(windows, target_env = "gnu"))))]
#[test]
#[ignore = "requires SDK User isolation and a fixture executable or compiler, run alone"]
fn isolated_local_filter_lifetime() -> Result<()> {
    use streaming_client_plugins::{FilterStages, Manager, Paths};
    let root = tempfile::tempdir()?;
    let dir = root.path().canonicalize()?;
    let binding = dir.join("highlight.json");
    let worker = dir.join("highlight.worker");
    let manager = Manager::new(
        "org.example.local",
        "1.0.0",
        Paths {
            private_data: Some(dir.clone()),
            bundled_plugins: Some(dir.clone()),
        },
    )?;
    std::fs::write(&binding, br#"{"id":"core.video-filter.highlight","name":"Highlight","version":"1.0.0","contract":"video-filter-worker/1","settings":[{"key":"highlight","label":"Highlight","kind":"boolean","default":true},{"key":"truncate","label":"Truncate","kind":"boolean","default":false}]}"#)?;
    if let Some(path) = std::env::var_os("STREAMING_TEST_LOCAL_WORKER") {
        std::fs::copy(path, &worker)?;
    } else {
        let mut cc = crate::fixture_compiler()?;
        cc.current_dir(env!("CARGO_MANIFEST_DIR")).args([
            "-std=c11",
            "-Wall",
            "-Wextra",
            "-Werror",
            "-I../client/include",
        ]);
        #[cfg(windows)]
        cc.args(["-static-libgcc", "-mconsole"]);
        assert!(
            cc.args(["native/tests/local_worker.c", "-o"])
                .arg(&worker)
                .status()?
                .success()
        );
    }
    let reply: serde_json::Value = serde_json::from_slice(&manager.request(&[
        "install-native",
        binding.to_str().unwrap(),
        worker.to_str().unwrap(),
    ])?)?;
    assert_eq!(reply["ok"], true);
    manager.set_enabled("local.video-filter.highlight", true)?;
    let open = || -> Result<Filter> {
        let first = manager.managed(false)?.0.filter.unwrap();
        let selected = FilterStages::from(first).local.pop().unwrap();
        Filter::open(
            selected.image,
            selected.config,
            Mode::parse("256x256x60")?,
            Profile(1, false),
        )
    };
    let input = || {
        let mut frame = vec![128; 98304];
        frame[..65536].fill(16);
        frame
    };
    let meta = FrameMeta {
        decode_submit_us: 10,
        ..FrameMeta::default()
    };
    let idle = authority::enter(&["plugins", "manage", "state"])?;
    assert!(authority::playback(false, true).is_err());
    assert!(open().is_err());
    drop(idle);
    let scope = authority::playback(false, true)?;
    let mut old = open()?;
    let mut frame = input();
    old.exchange(&frame, meta)?;
    assert_eq!(old.output[0], 16 ^ 127);
    authority::rotate();
    assert!(old.publish(&mut frame).is_err());
    assert_eq!(frame, input());
    assert!(old.apply(&mut frame, meta).is_err());
    assert_eq!(frame, input());
    let mut fresh = open()?;
    fresh.apply(&mut frame, meta)?;
    assert_eq!(frame[0], 16 ^ 127);
    drop(scope);
    assert!(fresh.apply(&mut frame, meta).is_err());
    let unprivileged = authority::playback(false, false)?;
    assert!(open().is_err());
    // A failed, overlapping start must not set managed permissions either.
    assert!(authority::playback(false, true).is_err());
    assert!(open().is_err());
    drop(unprivileged);
    let _next = authority::playback(false, true)?;
    let mut frame = input();
    open()?.apply(&mut frame, meta)?;
    assert_eq!(frame[0], 16 ^ 127);
    eprintln!(
        "PASS local worker replied before generation change, publication denied, unmanaged and overlapping opens denied, fresh scope active"
    );
    Ok(())
}
