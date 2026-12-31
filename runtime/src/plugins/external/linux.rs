use crate::control::Result;
use std::{
    fs::{File, OpenOptions},
    io::{self, Read, Write},
    os::{
        fd::OwnedFd,
        unix::{fs::OpenOptionsExt, net::UnixStream},
    },
    path::Path,
    time::{Duration, Instant},
};
use streaming_sandbox::{Local, Sandbox, WorkerProcess};

pub(super) const EXTENSION: &str = "so";
pub(super) const MAGIC: &[u8] = b"\x7fELF";

// The user selects one library, including its same-image overlay halves.
// A worker for a plan, controller, private hook or another suffix never
// inherits this permission, even if it loads the same bytes.
pub(super) fn draw_node(
    path: &Path,
    overlay: Option<&str>,
    selection: &str,
) -> Result<Option<std::path::PathBuf>> {
    let (Some(suffix), Some((owner, pci))) = (overlay, selection.split_once('=')) else {
        return Ok(None);
    };
    if suffix.is_empty()
        || owner.strip_prefix("core.video-draw.") != Some(suffix)
        || path.file_stem().and_then(|s| s.to_str()) != Some(owner)
    {
        return Ok(None);
    }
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
    #[allow(unsafe_code)]
    pub(super) fn send_draw(&self, handles: [usize; 2], until: Instant) -> Result<()> {
        use rustix::net::{SendAncillaryBuffer, SendAncillaryMessage, SendFlags, sendmsg};
        use std::{io::IoSlice, mem::MaybeUninit, os::fd::BorrowedFd};
        let [input, output] = handles;
        let (input, output) = (i32::try_from(input)?, i32::try_from(output)?);
        // SAFETY: the synchronous presenter keeps both exported allocations
        // and their open descriptors alive through the worker acknowledgement.
        let fds = unsafe {
            [
                BorrowedFd::borrow_raw(input),
                BorrowedFd::borrow_raw(output),
            ]
        };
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
            return Err("draw descriptor transfer failed".into());
        }
        Ok(())
    }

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

#[cfg(test)]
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
