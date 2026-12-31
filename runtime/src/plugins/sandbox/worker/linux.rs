//! Legacy Linux library admission and the Linux fixed-frame socket transport.
use super::super::LocalPermissions;
use super::{
    Config, Filter, FrameMeta, Image, Mode, Process, Profile, Result, metadata, receive, send,
};
use std::{
    ffi::{CString, c_char},
    fs::{self, File},
    io::{Read, Write},
    os::{
        fd::{AsRawFd, FromRawFd, OwnedFd},
        unix::{
            fs::{FileTypeExt, MetadataExt},
            net::UnixStream,
            process::CommandExt,
        },
    },
    process::{Command, Stdio},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use streaming_client_plugins::native::{KeyValue, with_settings};

unsafe extern "C" {
    fn streaming_worker_clock_origin(clock_us: unsafe extern "C" fn() -> u64) -> u64;
    fn streaming_worker_open(
        image: *const c_char,
        id: *const c_char,
        settings: *const KeyValue,
        mode: *const u32,
        node: *const c_char,
        origin: u64,
    ) -> i32;
    fn streaming_worker_filter(data: *mut u8, len: usize, meta: *const FrameMeta) -> i32;
    fn streaming_worker_close();
    fn streaming_worker_accepts_data() -> i32;
    fn streaming_worker_data(bytes: *const u8, len: usize) -> i32;
}

pub(crate) fn valid_render_id(pci: &str) -> bool {
    pci.len() == 12
        && pci.bytes().enumerate().all(|(i, b)| match i {
            4 | 7 => b == b':',
            10 => b == b'.',
            _ => b.is_ascii_hexdigit(),
        })
}

// Only PCI identities selected by the operator. A module never chooses a path.
pub(crate) fn render_node(pci: &str) -> Result<Option<std::path::PathBuf>> {
    if pci.is_empty() {
        return Ok(None);
    }
    if !valid_render_id(pci) {
        return Err("invalid GPU identity".into());
    }
    let node = fs::canonicalize(format!("/dev/dri/by-path/pci-{pci}-render"))?;
    let metadata = fs::symlink_metadata(&node)?;
    let minor = libc::minor(metadata.rdev());
    if !metadata.file_type().is_char_device()
        || libc::major(metadata.rdev()) != 226
        || !(128..192).contains(&minor)
        || node != std::path::Path::new(&format!("/dev/dri/renderD{minor}"))
        || fs::canonicalize(format!("/sys/class/drm/renderD{minor}/device"))?
            .file_name()
            .and_then(|s| s.to_str())
            != Some(pci)
    {
        return Err("selected GPU render node unavailable".into());
    }
    Ok(Some(node))
}

pub(super) fn frame_sockets(bytes: usize) -> std::io::Result<(UnixStream, UnixStream)> {
    let pair = UnixStream::pair()?;
    // Linux doubles SO_SNDBUF for bookkeeping. Allow roughly a third
    // of a frame to queue in each direction so a busy reader can keep
    // up without buffering an entire frame. The kernel may clamp this.
    let target = (bytes / 6).min(512 * 1024);
    for end in [&pair.0, &pair.1] {
        let socket = socket2::SockRef::from(end);
        if socket
            .send_buffer_size()
            .is_ok_and(|size| size < 2 * target)
        {
            let _ = socket.set_send_buffer_size(target);
        }
    }
    Ok(pair)
}

pub(super) fn open(
    image: Image,
    config: Config,
    mode: Mode,
    profile: Profile,
    permissions: &LocalPermissions,
    generation: u64,
) -> Result<Filter> {
    let bytes = profile.size(mode);
    let gpu = &permissions.gpu;
    render_node(gpu)?;
    let guest = permissions
        .guest
        .as_ref()
        .map(|result| {
            result
                .as_ref()
                .map(AsRawFd::as_raw_fd)
                .map_err(|_| "plugin guest administrator namespace unavailable")
        })
        .transpose()?;
    let options = serde_json::to_vec(&(
        image.id(),
        config,
        [
            mode.width,
            mode.height,
            mode.fps as u32,
            profile.0 as u32,
            u32::from(profile.1),
        ],
        gpu,
        // SAFETY: samples the process-lifetime player clock synchronously.
        unsafe { streaming_worker_clock_origin(crate::session::wire::ml_frame_clock) },
    ))?;
    let (socket, worker) = frame_sockets(bytes)?;
    let executable = std::env::current_exe()?;
    #[cfg(test)]
    let executable = std::env::var_os("STREAMING_TEST_LOCAL_PLAYER").map_or(executable, Into::into);
    let mut command = Command::new(executable);
    command
        .arg("--native-filter-worker")
        .env_clear()
        .current_dir("/")
        .stdin(OwnedFd::from(worker))
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let parent = std::process::id();
    // SAFETY: use only async-signal-safe syscalls in the child. A guest
    // receives UID 0 only inside its private user namespace.
    unsafe {
        command.pre_exec(move || {
            if let Some(fd) = guest
                && libc::setns(fd, libc::CLONE_NEWUSER) != 0
            {
                return Err(std::io::Error::last_os_error());
            }
            if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) != 0
                || libc::getppid() as u32 != parent
            {
                return Err(std::io::Error::from_raw_os_error(libc::ECHILD));
            }
            Ok(())
        });
    }
    let child = command.spawn()?;
    let mut filter = Filter {
        owner: image.id().into(),
        generation,
        feed: None,
        child: Process::Library(child),
        socket,
        output: vec![0; bytes],
        #[cfg(linux_pyrowave)]
        sample: None,
    };
    let until = Instant::now() + Duration::from_secs(4);
    for blob in [options.as_slice(), image.bytes()] {
        filter.active()?;
        send(
            &mut filter.socket,
            &(blob.len() as u32).to_ne_bytes(),
            blob,
            until,
        )?;
    }
    let mut status = [0];
    receive(&mut filter.socket, &mut status, until)?;
    filter.active()?;
    if status[0] == WITH_DATA {
        filter.feed = Some(Feed::start(image.id().to_owned(), generation)?);
        status[0] = 0;
    }
    match status[0] {
        0 => {
            #[cfg(linux_pyrowave)]
            {
                let mut offer = [0];
                receive(&mut filter.socket, &mut offer, until)?;
                filter.sample = super::overlay::Kind::parse(offer[0])?;
            }
            filter.active()?;
            Ok(filter)
        }
        1 => Err("could not establish native plugin restrictions".into()),
        2 => Err("native plugin or dependency could not be loaded in the sandbox".into()),
        3 => Err("incompatible native filter ABI or identity".into()),
        5 => Err("native filter rejected core API binding".into()),
        _ => Err("native filter rejected the session".into()),
    }
}

fn read(socket: &mut UnixStream, limit: usize) -> Result<Vec<u8>> {
    let mut len = [0; 4];
    socket.read_exact(&mut len)?;
    let size = u32::from_ne_bytes(len) as usize;
    if size > limit {
        return Err("bad worker payload".into());
    }
    let mut data = vec![0; size];
    socket.read_exact(&mut data)?;
    Ok(data)
}

pub(crate) fn serve() -> Result<()> {
    // SAFETY: fresh single-use process. Reserve only standard descriptors.
    // stdin is the private full-duplex socket supplied by the parent.
    if unsafe { libc::close_range(3, u32::MAX, 0) } != 0 {
        return Err("cannot close inherited handles".into());
    }
    let mut domain = 0i32;
    let mut length = size_of::<i32>() as libc::socklen_t;
    // SAFETY: verify that fd 0 is a live Unix socket before taking ownership.
    if unsafe {
        libc::getsockopt(
            0,
            libc::SOL_SOCKET,
            libc::SO_DOMAIN,
            std::ptr::from_mut(&mut domain).cast(),
            &mut length,
        )
    } != 0
        || domain != libc::AF_UNIX
    {
        return Err("missing plugin worker transport".into());
    }
    let mut socket = unsafe { UnixStream::from_raw_fd(0) };
    let (id, config, params, pci, origin): (String, Config, [u32; 5], String, u64) =
        serde_json::from_slice(&read(&mut socket, 64 * 1024)?)?;
    let [width, height, fps, format, hdr] = params;
    let mode = Mode::parse(&format!("{width}x{height}x{fps}"))?;
    let mut frame = vec![0; Profile(format as i32, hdr != 0).size(mode)];
    let node = render_node(&pci)?
        .map(|p| CString::new(p.as_os_str().as_encoded_bytes()))
        .transpose()?;
    let id = CString::new(id)?;
    // SAFETY: no user-derived path is passed to the dynamic linker.
    let raw = unsafe {
        libc::memfd_create(
            c"streaming-native".as_ptr(),
            libc::MFD_CLOEXEC | libc::MFD_ALLOW_SEALING,
        )
    };
    if raw < 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    let mut file = unsafe { File::from_raw_fd(raw) };
    file.write_all(&read(&mut socket, super::super::local::MAX_IMAGE)?)?;
    let seals = libc::F_SEAL_WRITE | libc::F_SEAL_GROW | libc::F_SEAL_SHRINK | libc::F_SEAL_SEAL;
    if unsafe { libc::fcntl(file.as_raw_fd(), libc::F_ADD_SEALS, seals) } != 0 {
        return Err("failed to seal native image".into());
    }
    let path = CString::new(format!("/proc/self/fd/{raw}"))?;
    // SAFETY: the worker applies the chosen policy before loading the library.
    // All open arguments are borrowed only for this call.
    let status = with_settings(&config, |settings| unsafe {
        streaming_worker_open(
            path.as_ptr(),
            id.as_ptr(),
            settings,
            params.as_ptr(),
            node.as_ref().map_or(std::ptr::null(), |n| n.as_ptr()),
            origin,
        )
    })?;
    // SAFETY: only query a successfully opened library in this child.
    let enabled = status == 0 && unsafe { streaming_worker_accepts_data() != 0 };
    socket.write_all(&[if enabled {
        WITH_DATA
    } else {
        status.unsigned_abs() as u8
    }])?;
    if status != 0 {
        return Err("worker startup failed".into());
    }
    #[cfg(linux_pyrowave)]
    if super::overlay::serve(&mut socket, &mut frame, mode, enabled)? {
        // SAFETY: the sampled loop has finished with this instance.
        unsafe { streaming_worker_close() };
        return Ok(());
    }
    let mut meta = FrameMeta::default();
    while receive_data(&mut socket, enabled).is_ok()
        && socket.read_exact(metadata(&mut meta)).is_ok()
        && socket.read_exact(&mut frame).is_ok()
    {
        // SAFETY: the child owns the whole frame and live ABI instance.
        if unsafe { streaming_worker_filter(frame.as_mut_ptr(), frame.len(), &meta) } != 0
            || socket.write_all(&frame).is_err()
        {
            break;
        }
    }
    unsafe { streaming_worker_close() };
    Ok(())
}

// Only an opted-in library gets length-prefixed snapshots. Keep file I/O off
// the presentation path and bound pending work to a single update.
const WITH_DATA: u8 = 0x80;
// Presenters can stop requesting frames while hidden. Replace the pending
// snapshot instead of delivering an old one on the first frame after resume.
#[derive(Default)]
struct PendingData(Mutex<Option<Vec<u8>>>);

impl PendingData {
    fn replace(&self, data: &[u8]) {
        // Only the polling thread allocates and copies the new snapshot.
        let next = (!data.is_empty()).then(|| data.to_vec());
        if let Ok(mut slot) = self.0.lock() {
            *slot = next;
        }
    }

    fn take(&self) -> Vec<u8> {
        // Never wait for the polling thread. A contended update can wait
        // until the next frame. Zero length preserves the last accepted data.
        self.0
            .try_lock()
            .ok()
            .and_then(|mut slot| slot.take())
            .unwrap_or_default()
    }
}

pub(super) struct Feed {
    updates: Arc<PendingData>,
    _stop: std::sync::mpsc::Sender<()>,
}

impl Feed {
    fn start(id: String, generation: u64) -> Result<Self> {
        use std::sync::mpsc::{RecvTimeoutError, channel};
        let updates = Arc::new(PendingData::default());
        let pending = updates.clone();
        let (stop, stopped) = channel();
        let read = move || {
            super::super::local::filter_data(crate::application::manager(), &id).unwrap_or_default()
        };
        let mut last = read();
        pending.replace(&last);
        std::thread::Builder::new()
            .name("filter-data".into())
            .spawn(move || {
                while let Err(RecvTimeoutError::Timeout) =
                    stopped.recv_timeout(Duration::from_secs(5))
                {
                    if generation != crate::plugins::authority::generation() {
                        break;
                    }
                    let next = read();
                    if next != last {
                        // Deletion or a rejected file cancels a pending update,
                        // without changing the worker's last good state.
                        pending.replace(&next);
                        last = next;
                    }
                }
            })?;
        Ok(Self {
            updates,
            _stop: stop,
        })
    }
}

impl Filter {
    pub(super) fn send_data(&mut self, until: Instant) -> Result<()> {
        self.active()?;
        if let Some(feed) = &self.feed {
            let data = feed.updates.take();
            send(
                &mut self.socket,
                &(data.len() as u32).to_ne_bytes(),
                &data,
                until,
            )?;
        }
        Ok(())
    }
}

pub(super) fn receive_data(socket: &mut UnixStream, enabled: bool) -> Result<()> {
    if enabled {
        let data = read(socket, super::super::local::MAX_DATA)?;
        if !data.is_empty() {
            // Rejection keeps the last good state and does not end playback.
            // SAFETY: the instance is open and the bytes live through this call.
            let _ = unsafe { streaming_worker_data(data.as_ptr(), data.len()) };
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "run alone with STREAMING_TEST_LOCAL_PLAYER and a C compiler, five real polls"]
    fn isolated_native_snapshot_resume_and_rotation() -> Result<()> {
        use crate::plugins::authority;
        use streaming_client_plugins::{FilterStages, Paths, storage};

        // The Rust test executable has no player dispatch entry point.
        assert!(std::env::var_os("STREAMING_TEST_LOCAL_PLAYER").is_some());
        let root = tempfile::tempdir()?;
        let base = root.path().canonicalize()?;
        let id = "org.example.snapshot";
        let _client = crate::Application::new("Snapshot", id).initialize_with_paths(Paths {
            private_data: Some(base.clone()),
            bundled_plugins: None,
        })?;
        let manager = crate::application::manager();
        let binding = base.join("snapshot.json");
        let library = base.join("snapshot.so");
        fs::write(&binding, br#"{"id":"core.video-filter.data","name":"Snapshot","version":"1.0.0","contract":"video-filter/1"}"#)?;
        assert!(
            crate::fixture_compiler()?
                .current_dir(env!("CARGO_MANIFEST_DIR"))
                .args([
                    "-std=c11",
                    "-Wall",
                    "-Wextra",
                    "-Werror",
                    "-shared",
                    "-fPIC",
                    "-I../client/include",
                    "native/tests/filtered_data.c",
                    "-o"
                ])
                .arg(&library)
                .status()?
                .success()
        );
        let reply: serde_json::Value = serde_json::from_slice(&manager.request(&[
            "install-native",
            binding.to_str().unwrap(),
            library.to_str().unwrap(),
        ])?)?;
        assert_eq!(reply["ok"], true, "{reply}");
        manager.set_enabled("local.video-filter.data", true)?;
        let folder = storage::ensure_plugin_root(manager.paths(), id)?;
        let path = folder.join("core.video-filter.data.data");
        fs::write(&path, [21])?;
        let _scope = authority::playback(false, true)?;
        let selected = FilterStages::from(manager.managed(false)?.0.filter.unwrap())
            .local
            .pop()
            .unwrap();
        let mut worker = Filter::open(
            selected.image,
            selected.config,
            Mode::parse("256x256x60")?,
            Profile(1, false),
        )?;
        let pending = worker.feed.as_ref().expect("opt-in worker").updates.clone();
        let update = |bytes: &[u8], expected: Option<u8>| -> Result<()> {
            let tmp = folder.join("next");
            fs::write(&tmp, bytes)?;
            fs::rename(tmp, &path)?;
            // Poll the broker slot without draining it. Never substitute a
            // simulated feed or guess when the filesystem thread has run.
            let until = Instant::now() + Duration::from_secs(12);
            loop {
                let observed = pending.0.lock().unwrap().as_ref().map(|v| v[0]);
                if observed == expected {
                    return Ok(());
                }
                assert!(
                    Instant::now() < until,
                    "snapshot {expected:?} still {observed:?}"
                );
                std::thread::sleep(Duration::from_millis(20));
            }
        };
        let picture = |worker: &mut Filter, value: u8, calls: u8| -> Result<()> {
            let mut bytes = vec![128; 98304];
            worker.apply(&mut bytes, FrameMeta::default())?;
            assert_eq!(&bytes[..2], &[value, calls]);
            assert!(bytes[2..].iter().all(|&x| x == 128));
            Ok(())
        };
        picture(&mut worker, 21, 1)?;
        picture(&mut worker, 21, 1)?;
        update(&[42], Some(42))?;
        update(&vec![63; super::super::super::local::MAX_DATA], Some(63))?;
        picture(&mut worker, 63, 2)?;
        update(&[77], Some(77))?;
        update(&vec![88; super::super::super::local::MAX_DATA + 1], None)?;
        picture(&mut worker, 63, 2)?;
        update(&[0], Some(0))?;
        picture(&mut worker, 63, 3)?;
        let mut bytes = vec![128; 98304];
        worker.exchange(&bytes, FrameMeta::default())?;
        authority::rotate();
        assert!(worker.publish(&mut bytes).is_err());
        assert!(bytes.iter().all(|&v| v == 128));
        eprintln!(
            "PASS real snapshot worker accepted latest 128 KiB, skipped stale and oversized data, preserved state on rejection, denied publication after rotation"
        );
        Ok(())
    }

    #[test]
    fn paused_filter_receives_only_the_newest_snapshot_without_waiting() {
        let pending = PendingData::default();
        pending.replace(b"earlier");
        pending.replace(b"newest");
        {
            let _writer = pending.0.lock().unwrap();
            assert!(pending.take().is_empty());
        }
        assert_eq!(pending.take(), b"newest");
        assert!(pending.take().is_empty());
        pending.replace(b"cancelled");
        pending.replace(&[]);
        assert!(pending.take().is_empty());
        pending.replace(b"renewed");
        assert_eq!(pending.take(), b"renewed");
    }

    #[test]
    fn optional_snapshot_framing_does_not_consume_unrelated_pixels() -> Result<()> {
        let (mut host, mut worker) = UnixStream::pair()?;
        let until = Instant::now() + Duration::from_secs(1);
        send(&mut host, &0u32.to_ne_bytes(), &[], until)?;
        host.write_all(&[42])?;
        receive_data(&mut worker, false)?;
        receive_data(&mut worker, true)?;
        let mut pixel = [0];
        worker.read_exact(&mut pixel)?;
        assert_eq!(pixel, [42]);
        host.write_all(&(super::super::super::local::MAX_DATA as u32 + 1).to_ne_bytes())?;
        assert!(receive_data(&mut worker, true).is_err());
        Ok(())
    }

    #[test]
    fn frame_transfer_preserves_prefix_and_partial_payloads() -> Result<()> {
        let (mut host, mut worker) = UnixStream::pair()?;
        let until = Instant::now() + Duration::from_secs(5);
        let input = vec![0x39; 2 * 1024 * 1024];
        let mut output = vec![0; input.len()];
        let handle = std::thread::spawn(move || -> Result<()> {
            let mut prefix = [0; 56];
            worker.read_exact(&mut prefix)?;
            assert_eq!(prefix, [0xa5; 56]);
            let mut frame = vec![0; 2 * 1024 * 1024];
            for part in frame.chunks_mut(8191) {
                worker.read_exact(part)?;
            }
            worker.write_all(&frame)?;
            Ok(())
        });
        send(&mut host, &[0xa5; 56], &input, until)?;
        receive(&mut host, &mut output, until)?;
        handle.join().unwrap()?;
        assert_eq!(input, output);
        Ok(())
    }

    #[test]
    fn frame_transfer_rejects_expired_deadlines_and_incomplete_replies() -> Result<()> {
        let (mut host, mut worker) = UnixStream::pair()?;
        let expired = Instant::now() - Duration::from_secs(1);
        assert!(send(&mut host, &[1], &[2], expired).is_err());
        assert!(receive(&mut host, &mut [0], expired).is_err());
        worker.write_all(&[3])?;
        drop(worker);
        let mut reply = [0; 2];
        assert!(
            receive(
                &mut host,
                &mut reply,
                Instant::now() + Duration::from_secs(1)
            )
            .is_err()
        );
        Ok(())
    }
}
