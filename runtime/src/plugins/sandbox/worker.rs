//! One independent process per approved filter. No plugin pointers, callbacks, paths or sizes
//! are accepted by the viewer. Replies have fixed host-selected sizes.
use super::local::Image;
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
    Apple(std::process::Child, u64, tempfile::TempDir),
    #[cfg(not(target_os = "macos"))]
    Sdk(Box<streaming_sandbox::WorkerProcess<streaming_sandbox::Local>>),
}
pub(crate) struct Filter {
    pub(crate) owner: String,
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
    pub(crate) fn open(image: Image, config: Config, mode: Mode, profile: Profile) -> Result<Self> {
        let _permissions = super::LOCAL
            .get()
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
                (
                    socket,
                    Process::Apple(child, crate::plugins::authority::generation(), directory),
                )
            };
            let mut filter = Self {
                owner: owner.into(),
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
        return linux::open(image, config, mode, profile, _permissions);
        #[cfg(any(windows, target_os = "macos"))]
        Err("only isolated filter executables are supported on this platform".into())
    }

    pub(crate) fn apply(&mut self, data: &mut Vec<u8>, mut meta: FrameMeta) -> Result<()> {
        if self.output.len() != data.len() {
            return Err("invalid native filter frame size".into());
        }
        #[cfg(target_os = "macos")]
        let active = || {
            let Process::Apple(_, epoch, _) = &self.child;
            if crate::plugins::authority::generation() != *epoch {
                return Err("filter activation expired");
            }
            Ok(())
        };
        #[cfg(target_os = "macos")]
        active()?;
        let until = Instant::now() + Duration::from_millis(250);
        #[cfg(target_os = "linux")]
        self.send_data(until)?;
        send(&mut self.socket, metadata(&mut meta), data, until)?;
        receive(&mut self.socket, &mut self.output, until)?;
        #[cfg(target_os = "macos")]
        active()?;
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
            Process::Apple(child, _, _stage) => retire(child, until),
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
