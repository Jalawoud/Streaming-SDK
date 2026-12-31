//! The embedded fallback shares one SDK User process. A signed replacement
//! gets its own zero-grant process and cannot join any other role's lane.
//! A bounded request ID table permits concurrent callers and out-of-order
//! responses. No client holds a global lock while waiting for a reply.
use super::{LIMIT, MAGIC, wire::*};
use crate::control::Result;
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicU32, Ordering},
    },
    time::{Duration, Instant},
};
use streaming_sandbox::{Local, Sandbox, WorkerProcess};

// The C loader calls back synchronously on this thread. Give just the next
// isolated timing open the negotiated video format, with no process-global
// environment or argument access. Restore the caller's scope even on failure.
#[cfg(target_os = "linux")]
thread_local! {
    static TIMING_VIDEO: std::cell::Cell<Option<crate::video::Profile>> = const { std::cell::Cell::new(None) };
}

#[cfg(target_os = "linux")]
pub(crate) fn with_pacing_profile<T>(
    profile: crate::video::Profile,
    load: impl FnOnce() -> T,
) -> T {
    struct Scope(Option<crate::video::Profile>);
    impl Drop for Scope {
        fn drop(&mut self) {
            TIMING_VIDEO.set(self.0);
        }
    }
    let _restore = Scope(TIMING_VIDEO.replace(Some(profile)));
    load()
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn timing_profile_is_per_open_and_per_thread() {
    use crate::video::Profile;
    let other = Profile::parse("av110-444-hdr").unwrap();
    assert!(TIMING_VIDEO.get().is_none());
    with_pacing_profile(Profile::H264, || {
        with_pacing_profile(other, || {
            std::thread::spawn(|| assert!(TIMING_VIDEO.get().is_none()))
                .join()
                .unwrap();
            assert_eq!(TIMING_VIDEO.take(), Some(other));
            assert!(TIMING_VIDEO.take().is_none());
        });
        assert_eq!(TIMING_VIDEO.get(), Some(Profile::H264));
    });
    assert!(TIMING_VIDEO.get().is_none());
}

#[cfg(test)]
#[path = "shared/media_tests.rs"]
mod media_tests;
#[path = "shared/transport.rs"]
mod transport;

struct Core {
    // Close the pipes or signal the mailboxes before SDK retirement.
    transport: transport::Transport,
    next: AtomicU32,
    process: Mutex<WorkerProcess<Local>>,
}
#[derive(Default)]
struct Pool {
    bundled: Option<Arc<Core>>,
    // None pins the bundled implementation until session shutdown.
    roles: std::collections::BTreeMap<&'static str, Option<(Arc<Core>, String)>>,
}
static POOL: Mutex<Pool> = Mutex::new(Pool {
    bundled: None,
    roles: std::collections::BTreeMap::new(),
});

pub(crate) fn shutdown() {
    drop(std::mem::take(&mut *POOL.lock().unwrap()));
}

impl Core {
    fn start() -> Result<Arc<Self>> {
        Self::spawn(Sandbox::new(
            "core.client",
            include_bytes!(env!("STREAMING_CORE_IMAGE")),
        ))
    }

    fn spawn(sandbox: Sandbox<'_>) -> Result<Arc<Self>> {
        Self::spawn_with_media(sandbox, true)
    }

    // On Windows the stock media worker can upgrade its duplex pipes to
    // mailboxes. A control-only worker stays on the primary pipe and is
    // never offered any mappings or synchronization handles.
    fn spawn_with_media(sandbox: Sandbox<'_>, _negotiate_media: bool) -> Result<Arc<Self>> {
        let (transport, requests, responses) = transport::Transport::pipes()?;
        #[cfg(target_os = "linux")]
        let (requests, responses) = (requests.into(), responses.into());
        #[cfg(windows)]
        let (mut transport, inherited, proof) = {
            use std::os::windows::io::{AsHandle, AsRawHandle};
            (
                transport,
                requests.as_raw_handle(),
                requests.as_handle().try_clone_to_owned()?,
            )
        };
        let process = sandbox
            .spawn(requests, responses)
            .map_err(|e| format!("cannot start SDK User core sandbox: {e}"))?;
        #[cfg(windows)]
        if _negotiate_media {
            transport.connect(inherited, proof)?;
        }
        Ok(Arc::new(Self {
            transport,
            next: AtomicU32::new(1),
            process: Mutex::new(process),
        }))
    }

    fn id(&self) -> Result<u32> {
        self.next
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |v| v.checked_add(1))
            .map_err(|_| "core worker request limit reached".into())
    }

    fn exchange(
        &self,
        id: u32,
        lane: u8,
        op: u8,
        max: usize,
        mut bytes: Vec<u8>,
        after_write: Option<&mut dyn FnMut()>,
    ) -> Result<Vec<u8>> {
        let len = bytes
            .len()
            .checked_sub(HEADER)
            .ok_or("short core request")?;
        if len > LIMIT || max > LIMIT {
            return Err("oversized core request".into());
        }
        let seq = self.id()?;
        bytes[..4].copy_from_slice(&seq.to_le_bytes());
        bytes[4..8].copy_from_slice(&id.to_le_bytes());
        bytes[8..12].copy_from_slice(&(len as u32).to_le_bytes());
        bytes[12..16].copy_from_slice(&(max as u32).to_le_bytes());
        bytes[16..HEADER].copy_from_slice(&[op, lane]);
        let budget = if op == OPEN {
            Duration::from_secs(5)
        } else {
            Duration::from_millis(500)
        };
        match self
            .transport
            .call(seq, lane, bytes, max, budget, after_write)
        {
            Ok(Some(data)) => Ok(data),
            Ok(None) => Err("core role refused request".into()),
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => Err("core worker busy".into()),
            Err(e) => {
                self.transport.close();
                self.process
                    .lock()
                    .unwrap()
                    .retire_by(false, Instant::now() + Duration::from_millis(75));
                Err(format!("SDK core worker exchange failed: {e}").into())
            }
        }
    }
}

pub(super) struct Channel {
    core: Arc<Core>,
    id: u32,
    lane: u8,
    failed: bool,
    external_epoch: Option<u64>,
    frame: Vec<u8>,
}
impl Channel {
    // Distributor-selected image, never a path or command supplied by an ad.
    // A refusal must not select a bundled fallback for a saved action.
    pub(super) fn launch(owner: &str, image: &[u8]) -> Result<Self> {
        let generation = crate::plugins::authority::generation();
        let mut channel = Self::attach(
            Core::spawn_with_media(Sandbox::new(owner, image), false)?,
            owner,
            false,
        )?;
        channel.external_epoch = Some(generation);
        eprintln!("[plugins] {owner}: independent SDK User launch worker, no additional grants");
        Ok(channel)
    }

    pub(super) fn open(owner: &'static str) -> Result<Self> {
        let mut pool = POOL.lock().unwrap();
        if let Some(Some((core, _))) = pool.roles.get(owner) {
            let core = Arc::clone(core);
            drop(pool);
            return Self::attach(core, owner, false);
        }
        if !pool.roles.contains_key(owner) {
            // Resolve once. Only the first OPEN may fall back. Never replay
            // stateful requests after a process has accepted a channel.
            let start = || -> Result<Option<(Self, String)>> {
                let spec = crate::plugins::manager()
                    .workers()
                    .find(|w| w.owner == owner)
                    .ok_or("unknown stock worker role")?;
                let Some((version, image)) = spec.selected()? else {
                    return Ok(None);
                };
                let core = Core::spawn(Sandbox::new(owner, &image))?;
                Ok(Some((Self::attach(core, owner, false)?, version)))
            };
            match start() {
                Ok(Some((channel, version))) => {
                    eprintln!(
                        "[plugins] {owner} {version}: independent SDK User worker, no additional grants"
                    );
                    pool.roles
                        .insert(owner, Some((Arc::clone(&channel.core), version)));
                    return Ok(channel);
                }
                Err(e) => eprintln!("[plugins] {owner} rejected ({e}), using bundled worker"),
                Ok(None) => {}
            }
            pool.roles.insert(owner, None);
        }
        if pool.bundled.is_none() {
            pool.bundled = Some(Core::start()?);
        }
        let core = Arc::clone(pool.bundled.as_ref().unwrap());
        drop(pool);
        Self::attach(core, owner, true)
    }

    #[cfg(windows)]
    pub(super) fn shares_process(&self, peer: &Self) -> bool {
        Arc::ptr_eq(&self.core, &peer.core)
    }

    pub(super) fn check() -> Result<()> {
        if !super::authority::isolated() {
            return Err("worker checks require SDK isolation".into());
        }
        for worker in crate::plugins::manager().workers() {
            let mut channel = Self::open(worker.owner)?;
            super::probe::check(worker.owner, &mut channel)
                .map_err(|e| format!("{} probe failed: {e}", worker.owner))?;
            let pool = POOL.lock().unwrap();
            let version = pool.roles[worker.owner]
                .as_ref()
                .map_or("bundled", |(_, version)| version.as_str());
            println!("{}\t{version}", worker.module.id);
        }
        Ok(())
    }

    // This private process is never placed in the stock pool. The package cannot see
    // any other role's data, even when it faults or exits during inspection.
    pub(super) fn external_pacing(path: &std::path::Path) -> Result<Self> {
        let epoch = super::authority::generation();
        let id = path
            .file_stem()
            .and_then(|s| s.to_str())
            .filter(|s| {
                s.starts_with("core.vrr.")
                    && s.len() <= 64
                    && s.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b".-_".contains(&b))
            })
            .ok_or("invalid external pacing library")?;
        let library = crate::plugins::external::snapshot(path)?;
        #[cfg(target_os = "linux")]
        let profile = TIMING_VIDEO
            .take()
            .and_then(crate::video::Profile::pacing_name);
        let mut sandbox = Sandbox::new(id, include_bytes!(env!("STREAMING_CORE_IMAGE")));
        #[cfg(target_os = "linux")]
        {
            sandbox.resources.pacing_profile = profile.as_deref();
        }
        sandbox.resources.client_plugin = Some(streaming_sandbox::ClientPlugin {
            library: &library,
            stock_vrr: Some(include_bytes!(env!("STREAMING_VRR_BRIDGE"))),
            media: false,
            gpu_effect: false,
            stats: false,
            #[cfg(windows)]
            sdl_proxy: None,
        });
        #[cfg(pacing_display_view)]
        {
            sandbox.resources.pacing_display = Some(include_bytes!(concat!(
                env!("OUT_DIR"),
                "/pacing-display.so"
            )));
        }
        let mut channel = Self::attach(Core::spawn(sandbox)?, "external.video-pacing", false)?;
        channel.external_epoch = Some(epoch);
        eprintln!("[plugins] {id}: independent SDK User pacing worker, no additional grants");
        Ok(channel)
    }

    fn attach(core: Arc<Core>, owner: &str, shared: bool) -> Result<Self> {
        let id = core.id()?;
        let lane = lane(owner);
        let mut frame = vec![0; HEADER];
        frame.extend_from_slice(owner.as_bytes());
        let frame = core.exchange(id, lane, OPEN, MAGIC.len(), frame, None)?;
        if frame != MAGIC {
            return Err("incompatible core worker".into());
        }
        if id == 1 {
            core.process.lock().unwrap().confirm();
            if shared {
                eprintln!("[plugins] core.client: shared SDK User worker, no additional grants");
            }
        }
        eprintln!("[plugins] {owner}: core channel {id}");
        Ok(Self {
            core,
            id,
            lane,
            failed: false,
            external_epoch: None,
            frame,
        })
    }

    pub(super) fn call(&mut self, data: &[u8], max: usize) -> Result<Vec<u8>> {
        self.call_ref(data, max)?;
        Ok(std::mem::take(&mut self.frame))
    }

    // A timing broker copies into its own fixed record before the next
    // call. Keep the transport buffer on this channel across frames.
    pub(super) fn call_ref(&mut self, data: &[u8], max: usize) -> Result<&[u8]> {
        self.call_during(data, max, None)
    }

    pub(super) fn call_during(
        &mut self,
        data: &[u8],
        max: usize,
        after_write: Option<&mut dyn FnMut()>,
    ) -> Result<&[u8]> {
        if data.len() > LIMIT || max > LIMIT {
            return Err("oversized core plugin exchange".into());
        }
        self.request(CALL, max, after_write, |bytes| {
            bytes.extend_from_slice(data);
            Ok(())
        })
    }

    // Encode variable-size requests directly after the transport header.
    // After sending the request, the reply can reuse its storage.
    pub(super) fn call_with(
        &mut self,
        max: usize,
        append: impl FnOnce(&mut Vec<u8>) -> Result<()>,
    ) -> Result<&[u8]> {
        self.request(CALL, max, None, append)
    }

    #[cfg(windows)]
    pub(super) fn plan_repair(&mut self, repair: &Self, data: &[u8], max: usize) -> Result<&[u8]> {
        if self.lane != VIDEO
            || repair.lane != VIDEO
            || repair.failed
            || !Arc::ptr_eq(&self.core, &repair.core)
            || self.id == repair.id
        {
            return Err("incompatible core timing channels".into());
        }
        self.request(PLAN_REPAIR, max, None, |bytes| {
            bytes.extend_from_slice(&repair.id.to_le_bytes());
            bytes.extend_from_slice(data);
            Ok(())
        })
    }

    fn request(
        &mut self,
        op: u8,
        max: usize,
        after_write: Option<&mut dyn FnMut()>,
        append: impl FnOnce(&mut Vec<u8>) -> Result<()>,
    ) -> Result<&[u8]> {
        if self.failed
            || self
                .external_epoch
                .is_some_and(|e| e != super::authority::generation())
        {
            self.failed = true;
            return Err("core role stopped".into());
        }
        self.frame.resize(HEADER, 0);
        append(&mut self.frame)?;
        let result = self.core.exchange(
            self.id,
            self.lane,
            op,
            max,
            std::mem::take(&mut self.frame),
            after_write,
        );
        if self
            .external_epoch
            .is_some_and(|e| e != super::authority::generation())
        {
            self.failed = true;
            return Err("worker activation changed".into());
        }
        self.failed = result.is_err();
        self.frame = result?;
        Ok(&self.frame)
    }
}
impl Drop for Channel {
    fn drop(&mut self) {
        self.frame.resize(HEADER, 0);
        let _ = self.core.exchange(
            self.id,
            self.lane,
            CLOSE,
            0,
            std::mem::take(&mut self.frame),
            None,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;

    #[test]
    #[ignore = "requires the SDK sandbox runtime"]
    fn shared_worker_matches_native() -> Result<()> {
        let mut control = Channel::open("core.launcher-ui")?;
        let mut video = Channel::open("core.grayscale")?;
        let mut audio = Channel::open("core.opus-sdl")?;
        let mut unconfigured = Channel::open("core.opus-sdl")?;
        for other in [&video, &audio, &unconfigured] {
            assert!(Arc::ptr_eq(&control.core, &other.core));
        }
        let format = [b'F', 0x80, 0xbb, 0, 0, 240, 0, 240, 0, 1, 1, 0, 1];
        assert_eq!(audio.call(&format, 1)?, [1]);
        assert!(unconfigured.call(b"P", 964).is_err());
        assert!(unconfigured.call(&format, 1).is_err());
        thread::scope(|scope| {
            scope.spawn(|| {
                for _ in 0..48 {
                    assert_eq!(audio.call(b"P", 964).unwrap().len(), 964);
                }
            });
            scope.spawn(|| {
                for shade in 0..48 {
                    assert_eq!(
                        video
                            .call(&[shade], super::super::grayscale::TABLE_BYTES)
                            .unwrap(),
                        super::super::grayscale::request(&[shade]).unwrap()
                    );
                }
            });
            for _ in 0..48 {
                assert_eq!(control.call(b"launcher-ui/1\n", 40).unwrap().len(), 40);
            }
        });
        Ok(())
    }
}
