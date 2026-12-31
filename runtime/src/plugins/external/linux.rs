#[cfg(target_os = "linux")]
use crate::control::Result;
#[cfg(target_os = "linux")]
pub(super) use crate::plugins::sandbox::worker::valid_render_id as valid_draw_device;
#[cfg(target_os = "macos")]
pub(super) fn valid_draw_device(device: &str) -> bool {
    device == "hardware"
}
#[cfg(target_os = "linux")]
use std::os::fd::OwnedFd;
use std::{
    fs::{File, OpenOptions},
    io::{self, Read, Write},
    os::unix::{fs::OpenOptionsExt, net::UnixStream},
    path::Path,
    time::{Duration, Instant},
};
#[cfg(target_os = "linux")]
use streaming_sandbox::{Local, Sandbox, WorkerProcess};

#[cfg(target_os = "macos")]
pub(super) const EXTENSION: &str = "media";
#[cfg(target_os = "macos")]
pub(super) const MAGIC: &[u8] = b"TSMEDIA1";
#[cfg(target_os = "linux")]
pub(super) const EXTENSION: &str = "so";
#[cfg(target_os = "linux")]
pub(super) const MAGIC: &[u8] = b"\x7fELF";

// The user selects each library, including its same-image overlay halves.
// A worker for a plan, controller, private hook or another suffix never
// inherits this permission, even if it loads the same bytes.
#[cfg(target_os = "linux")]
pub(super) fn draw_node(
    path: &Path,
    overlay: Option<&str>,
    selection: &str,
) -> Result<Option<std::path::PathBuf>> {
    let Some(pci) = super::draw_selection(path, overlay, selection) else {
        return Ok(None);
    };
    crate::plugins::sandbox::worker::render_node(pci)
}

pub(super) fn open(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
}

fn remaining(until: Instant) -> io::Result<Duration> {
    until
        .checked_duration_since(Instant::now())
        .filter(|t| !t.is_zero())
        .ok_or(io::ErrorKind::TimedOut.into())
}

// Ctrl+C can interrupt a blocking socket syscall during playback. Retry only
// that syscall, keeping both the existing frame offset and absolute deadline.
fn transfer(
    until: Instant,
    mut operation: impl FnMut(Duration) -> io::Result<usize>,
) -> io::Result<usize> {
    loop {
        match operation(remaining(until)?) {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            result => return result,
        }
    }
}

pub(super) struct Endpoint(UnixStream);

impl Endpoint {
    #[cfg(target_os = "macos")]
    pub(super) fn from_socket(socket: UnixStream) -> Self {
        Self(socket)
    }

    #[cfg(target_os = "linux")]
    #[allow(unsafe_code)]
    pub(super) fn send_surfaces(&self, handles: &[usize], until: Instant) -> Result<()> {
        use rustix::net::{SendAncillaryBuffer, SendAncillaryMessage, SendFlags, sendmsg};
        use std::{io::IoSlice, mem::MaybeUninit, os::fd::BorrowedFd};
        let mut fds = Vec::with_capacity(handles.len());
        for &handle in handles {
            let fd = i32::try_from(handle)?;
            // SAFETY: the host retains each exported allocation and
            // descriptor until the worker acknowledges the transfer.
            fds.push(unsafe { BorrowedFd::borrow_raw(fd) });
        }
        let sent = transfer(until, |timeout| {
            let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(2))];
            let mut control = SendAncillaryBuffer::new(&mut space);
            self.0.set_write_timeout(Some(timeout))?;
            if !control.push(SendAncillaryMessage::ScmRights(&fds)) {
                return Err(io::ErrorKind::InvalidInput.into());
            }
            Ok(sendmsg(
                &self.0,
                &[IoSlice::new(b"G")],
                &mut control,
                SendFlags::NOSIGNAL,
            )?)
        })?;
        if sent != 1 {
            return Err("surface descriptor transfer failed".into());
        }
        Ok(())
    }

    #[cfg(target_os = "linux")]
    pub(super) fn spawn(sandbox: Sandbox<'_>) -> Result<(Self, WorkerProcess<Local>)> {
        let (socket, child) = UnixStream::pair()?;
        // Reduce short transfers on full video frames. The kernel caps
        // these hints independently of the protocol's byte count limit.
        for end in [&socket, &child] {
            let _ = socket2::SockRef::from(end).set_send_buffer_size(512 * 1024);
        }
        let process = sandbox.spawn(
            OwnedFd::from(child.try_clone()?).into(),
            OwnedFd::from(child).into(),
        )?;
        Ok((Self(socket), process))
    }

    pub(super) fn write(&mut self, buf: &[u8], until: Instant) -> io::Result<usize> {
        transfer(until, |budget| {
            self.0.set_write_timeout(Some(budget))?;
            self.0.write(buf)
        })
    }
    pub(super) fn read(&mut self, buf: &mut [u8], until: Instant) -> io::Result<usize> {
        transfer(until, |budget| {
            self.0.set_read_timeout(Some(budget))?;
            self.0.read(buf)
        })
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::super::{exchange, snapshot};
    use super::*;
    #[test]
    fn gpu_option_applies_only_to_selected_overlay_library() {
        let path = Path::new("/test/core.video-draw.sample.so");
        let value = "core.video-draw.sample=invalid";
        assert!(draw_node(path, None, value).unwrap().is_none());
        assert!(draw_node(path, Some("other"), value).unwrap().is_none());
        assert!(
            draw_node(Path::new("/test/core.other.so"), Some("sample"), value)
                .unwrap()
                .is_none()
        );
        assert!(draw_node(path, Some("sample"), "").unwrap().is_none());
        assert!(draw_node(path, Some("sample"), value).is_err());
        assert!(draw_node(path, Some("sample"), "core.video-draw.sample=hardware").is_err());
    }
    #[test]
    fn early_layer_preserves_its_reply_across_sibling_calls() -> Result<()> {
        use super::super::{LAYER_REQUEST, PendingLayer, send};
        let until = Instant::now() + Duration::from_secs(1);
        let (host, worker) = UnixStream::pair()?;
        let (mut host, mut worker) = (Endpoint(host), Endpoint(worker));
        let mut request = [1u8; LAYER_REQUEST];
        request[4..8].copy_from_slice(&10u32.to_le_bytes());
        let pending = || PendingLayer {
            request,
            until,
            limit: 37,
            length: None,
        };
        let mut layer = pending();
        let mut saved = Vec::new();
        let mut sibling = request[..8].to_vec();
        sibling[0] += 1;
        send(&mut worker, &request[..8], &[2; 29], until)?;
        send(&mut worker, &sibling, &[3], until)?;
        layer.drain(&mut host, until, &mut saved)?;
        assert_eq!(layer.response(&sibling, &[], 9)?, None);
        // A second drain must leave the sibling's reply on the socket.
        layer.drain(&mut host, until, &mut saved)?;
        let mut reply = Vec::new();
        assert_eq!(exchange(&mut host, &sibling, &[], 9, until, &mut reply)?, 9);
        assert_eq!(&reply[..8], &sibling);
        assert_eq!(reply[8], 3);
        assert_eq!(layer.response(&request[..8], &request[8..], 37)?, Some(37));
        assert_eq!(&saved[8..], &[2; 29]);
        assert!(layer.response(&request[..8], &request[9..], 37).is_err());
        assert!(layer.response(&request[..8], &request[8..], 36).is_err());
        send(&mut worker, &sibling, &[4], until)?;
        assert!(pending().drain(&mut host, until, &mut saved).is_err());
        assert!(
            pending()
                .drain(&mut host, Instant::now(), &mut saved)
                .is_err()
        );
        Ok(())
    }

    #[test]
    fn interrupted_transfer_keeps_its_original_budget() {
        let mut calls = 0;
        let until = Instant::now() + Duration::from_secs(1);
        let bytes = transfer(until, |_| {
            calls += 1;
            if calls == 1 {
                Err(io::ErrorKind::Interrupted.into())
            } else {
                Ok(7)
            }
        });
        assert_eq!(bytes.unwrap(), 7);
        assert_eq!(calls, 2);
        let expired = transfer(Instant::now(), |_| panic!("ran after deadline"));
        assert_eq!(expired.unwrap_err().kind(), io::ErrorKind::TimedOut);
    }

    #[test]
    fn bounds_apply_before_loading_or_allocating() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let image = dir.path().join("core.test.so");
        std::fs::write(&image, b"\x7fELFfixture")?;
        let alias = dir.path().join("alias.so");
        std::os::unix::fs::symlink(&image, &alias)?;
        assert!(snapshot(&alias).is_err());
        let bytes = snapshot(&image)?;
        std::fs::write(&image, b"new bytes")?;
        assert!(snapshot(&image).is_err());
        assert_eq!(bytes, b"\x7fELFfixture");
        let (host, mut worker) = UnixStream::pair()?;
        worker.write_all(&u32::MAX.to_le_bytes())?;
        let error = exchange(
            &mut Endpoint(host),
            b"test",
            &[],
            12,
            Instant::now() + Duration::from_secs(1),
            &mut Vec::new(),
        )
        .unwrap_err();
        assert!(error.to_string().contains("oversized"));
        Ok(())
    }

    #[test]
    fn short_and_split_transfers_keep_the_same_framing() -> Result<()> {
        let (host, mut worker) = UnixStream::pair()?;
        let mut host = Endpoint(host);
        for (head, tail) in [(8, 0), (8, 248), (8, 249), (257, 1), (72, 4096)] {
            worker.write_all(&0u32.to_le_bytes())?;
            let n = exchange(
                &mut host,
                &vec![0xaa; head],
                &vec![0x55; tail],
                0,
                Instant::now() + Duration::from_secs(1),
                &mut Vec::new(),
            )?;
            assert_eq!(n, 0);
            let mut request = vec![0; 4 + head + tail];
            worker.read_exact(&mut request)?;
            assert_eq!(&request[..4], &((head + tail) as u32).to_le_bytes());
            assert!(request[4..4 + head].iter().all(|b| *b == 0xaa));
            assert!(request[4 + head..].iter().all(|b| *b == 0x55));
        }
        Ok(())
    }

    #[test]
    fn incomplete_replies_and_expired_deadlines_fail_closed() -> Result<()> {
        let (host, mut worker) = UnixStream::pair()?;
        let mut host = Endpoint(host);
        let expired =
            exchange(&mut host, b"test", &[], 8, Instant::now(), &mut Vec::new()).unwrap_err();
        assert_eq!(
            expired.downcast_ref::<io::Error>().map(io::Error::kind),
            Some(io::ErrorKind::TimedOut)
        );
        worker.write_all(&4u32.to_le_bytes())?;
        worker.write_all(b"xy")?;
        worker.shutdown(std::net::Shutdown::Write)?;
        let truncated = exchange(
            &mut host,
            b"test",
            &[],
            8,
            Instant::now() + Duration::from_secs(1),
            &mut Vec::new(),
        )
        .unwrap_err();
        assert!(truncated.to_string().contains("closed during reply"));
        Ok(())
    }
}
