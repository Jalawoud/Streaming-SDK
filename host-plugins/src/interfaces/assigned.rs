//! Trusted host adapters for one isolated provider per assigned resource.
use super::{TimedStream, WorkerAccount};
use crate::{
    Database, Error, PluginSettings, VerifiedModule,
    module::backend,
    permissions::{Activation, Deployment, Review},
};
use std::{
    io,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use streaming_host_sdk::{
    isolated::{Client, Layout, MAX_ARTWORK, Picture, Reply, Request, Role},
    library::{Artwork, ArtworkWithProvenance, LibraryProvider, LibrarySnapshot},
    logging::{FailureAction, Logger, Warning},
    outcome::Decision,
    privileges::Level,
    stream::{CaptureProvider, ProviderResult},
};

/// Only trusted host code creates these assignments. Use a fresh source
/// identity whenever a seat, client, output or capture boundary changes.
#[derive(Clone, Copy, serde::Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Assignment {
    Source(Layout),
    Observe(Layout),
    AdminSource(Layout),
    AdminObserve(Layout),
    Process(Layout),
    Library,
    Target,
}
impl Assignment {
    fn spec(self) -> (Role, Option<Layout>, &'static str) {
        match self {
            Self::Source(l) => (Role::Source, Some(l), "capture"),
            Self::AdminSource(l) => (Role::Source, Some(l), "capture.admin"),
            Self::Observe(l) => (Role::Observe, Some(l), "capture.read"),
            Self::AdminObserve(l) => (Role::Observe, Some(l), "capture.read.admin"),
            Self::Process(l) => (Role::Process, Some(l), "process"),
            Self::Library => (Role::Library, None, "library"),
            Self::Target => (Role::Target, None, "launch.resolve"),
        }
    }
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub target: Option<Target>,
    pub assignment: Assignment,
    pub resource: String,
    pub account: Option<WorkerAccount>,
    pub gpu: Option<std::path::PathBuf>,
    #[serde(default)]
    pub peers: Vec<super::PeerGrant>,
}
/// This deployment contract is selected and reviewed by the operator.
/// The worker supplies only a current key, never a route or display name.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Target {
    pub provider: String,
    pub feature: String,
    pub client: String,
    pub namespace: String,
    pub version: u16,
}
impl Target {
    pub fn contract(&self) -> streaming_host_sdk::launch::ContractRef<'_> {
        streaming_host_sdk::launch::ContractRef {
            provider: &self.provider,
            feature: &self.feature,
            client: &self.client,
            namespace: &self.namespace,
            version: self.version,
        }
    }
}
impl Config {
    /// Read a trusted operator binding. The executable supplies no resource IDs.
    pub fn load(path: &std::path::Path) -> Result<(Self, VerifiedModule), Error> {
        #[derive(serde::Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Binding {
            package: crate::ConfiguredPackage,
            config: Config,
            #[serde(default)]
            files: Vec<streaming_sandbox::files::FileGrant>,
        }
        let b: Binding = serde_json::from_slice(&crate::read_regular_file(path, 256 * 1024)?)?;
        let module = b
            .package
            .verify(path.parent().unwrap_or(std::path::Path::new(".")))?
            .with_configured_drivers(b.package.drivers)?
            .with_files(&b.files)?;
        Ok((b.config, module))
    }
    fn media(&self) -> super::WorkerMedia {
        super::WorkerMedia {
            gpu: self.gpu.clone(),
            peers: self.peers.clone(),
            ..Default::default()
        }
    }
    fn deployment<'a>(
        &self,
        module: &VerifiedModule,
        account: WorkerAccount,
        media: &'a super::WorkerMedia,
    ) -> Result<Deployment<'a>, Error> {
        crate::module::validate_id(&self.resource)?;
        let (role, layout, op) = self.assignment.spec();
        layout.map(Layout::size).transpose()?;
        let level = module
            .privilege_request()
            .ok_or("signed worker declaration required")?
            .level;
        if level
            != if op.ends_with(".admin") {
                Level::Admin
            } else {
                Level::User
            }
        {
            return Err("incorrect isolated provider authority".into());
        }
        if (role == Role::Target) != self.target.is_some() {
            return Err("target contract must belong to a launch resolver".into());
        }
        if let Some(target) = &self.target {
            let request = module.privilege_request().ok_or("missing target request")?;
            if !target.contract().valid()
                || self.gpu.is_some()
                || !self.peers.is_empty()
                || !module.files.operations().is_empty()
                || module.private_defaults
                || module.has_driver_dependencies()
                || request.required.len() != 1
                || !request.optional.is_empty()
                || request.required[0].operation != op
                || request.required[0].interface != streaming_host_sdk::privileges::WORKER_INTERFACE
                || request.required[0].major != streaming_host_sdk::privileges::WORKER_MAJOR
            {
                return Err(
                    "expected an isolated User launch.resolve grant and a valid contract".into(),
                );
            }
            let scope = format!(
                "launch target v1 · {} · {}",
                self.resource,
                serde_json::to_string(target)?
            );
            return Ok(Deployment::new(scope, account).requiring_user(op));
        }
        let scope = format!(
            "isolated v1 {role:?} · {} · {}",
            self.resource,
            serde_json::to_string(&layout)?
        );
        Ok(Deployment::new(scope, account)
            .media(media)
            .channel("settings", true)
            .channel("state", true)
            .requiring(op))
    }
    pub fn review(&self, module: &VerifiedModule, db: &Database) -> Result<Review, Error> {
        self.deployment(module, WorkerAccount::select(self.account)?, &self.media())?
            .preview(module, db)?
            .ok_or_else(|| "missing review".into())
    }
    pub fn open(&self, module: &VerifiedModule, db: &Database) -> Result<Provider, Error> {
        self.open_with_network(module, db, None)
    }
    /// Use the embedding host's audited network authority for named peers.
    pub fn open_with_network(
        &self,
        module: &VerifiedModule,
        db: &Database,
        network: Option<&streaming_host_services::NetworkHost>,
    ) -> Result<Provider, Error> {
        let log = crate::diagnostic_logger(module.owner());
        self.start(module, db, log.clone(), network)
            .inspect_err(|_| {
                let _ = log.log_warning(
                    "Isolated provider unavailable",
                    "The assignment, approval or worker handshake failed",
                    "The host can select another provider.",
                );
            })
    }
    fn start(
        &self,
        module: &VerifiedModule,
        db: &Database,
        log: Logger,
        network: Option<&streaming_host_services::NetworkHost>,
    ) -> Result<Provider, Error> {
        let account = WorkerAccount::select(self.account)?;
        let media = self.media();
        let deployment = self.deployment(module, account, &media)?;
        let launch = module
            .prepare_launch(Some(db), &log)?
            .ok_or("required driver unavailable")?;
        let approval = deployment
            .authorize(launch.module(), Some(db))?
            .ok_or("missing approval")?;
        let (role, layout, op) = self.assignment.spec();
        if self.gpu.is_some() && !approval.allows_worker("gpu") {
            return Err("assigned adapter requires an effective GPU grant".into());
        }
        if !approval.allows_worker(op) || !approval.refresh() {
            return Err("missing current grant".into());
        }
        let resources = backend::Resources {
            activation: Some(approval.clone()),
            dedicated: Some(op),
            peers: if approval.has_peers() {
                Some((
                    network
                        .ok_or("approved network peer requires a host broker")?
                        .clone(),
                    &self.peers,
                ))
            } else {
                None
            },
            gpu: self.gpu.as_deref(),
            settings: if approval.allows_worker("settings") {
                Some(Arc::new(PluginSettings::for_worker(db, module)?))
            } else {
                None
            },
            state: approval.allows_worker("state").then(|| {
                Arc::new(db.worker_store(module)) as Arc<dyn streaming_host_sdk::state::StateStore>
            }),
            ..Default::default()
        };
        let deadline = Instant::now() + Duration::from_secs(3);
        #[cfg(target_os = "linux")]
        let (transport, input, output) = {
            use std::os::unix::net::UnixStream;
            let (socket, end) = UnixStream::pair()?;
            use std::os::fd::OwnedFd;
            (
                TimedStream::new(socket, deadline)?,
                OwnedFd::from(end.try_clone()?).into(),
                OwnedFd::from(end).into(),
            )
        };
        #[cfg(windows)]
        let (transport, input, output) = TimedStream::pair(deadline)?;
        let worker = backend::spawn(module, account, resources, input, output)?;
        let client = Client::open(transport, role, layout)?;
        if !approval.refresh() {
            return Err("provider revoked".into());
        }
        worker.confirm();
        Ok(Provider {
            role,
            connection: Mutex::new(Some(Connection {
                client,
                worker,
                approval,
            })),
            layout,
            log,
        })
    }
}

struct Connection {
    client: Client<TimedStream>,
    worker: backend::WorkerProcess,
    approval: Activation,
}
impl Drop for Connection {
    fn drop(&mut self) {
        let end = Instant::now() + Duration::from_millis(250);
        self.client.stream.deadline = end;
        if self.worker.active() {
            let _ = self.client.close();
        }
        let _ = self.worker.retire_by(false, end);
    }
}
pub struct Provider {
    role: Role,
    connection: Mutex<Option<Connection>>,
    layout: Option<Layout>,
    log: Logger,
}
impl Provider {
    fn fail(&self, d: &mut Decision) -> crate::sdk::stream::ProviderError {
        *d = Decision::explained(
            &self.log,
            Warning::new(
                "Isolated provider call failed",
                "The assigned frame, reply, deadline or approval was invalid",
                "The host will discard the result and can use another route.",
            )
            .for_operation("isolated.call", FailureAction::FailOperation),
        );
        "isolated provider unavailable".into()
    }
    fn call(
        &self,
        req: Request,
        pixels: &[u8],
        d: &mut Decision,
    ) -> ProviderResult<(Reply, Vec<u8>)> {
        let mut slot = self.connection.try_lock().map_err(|_| self.fail(d))?;
        let c = slot.as_mut().ok_or_else(|| self.fail(d))?;
        c.client.stream.deadline = Instant::now()
            + if self.role == Role::Target {
                Duration::from_millis(100)
            } else {
                Duration::from_secs(2)
            };
        let result = if c.approval.refresh() {
            c.client.exchange(req, pixels)
        } else {
            Err(io::ErrorKind::PermissionDenied.into())
        };
        match result {
            Ok((decision, reply, bytes)) if c.approval.refresh() => {
                *d = decision;
                if let Some(w) = d.explanation() {
                    let _ = self.log.record_warning(w.clone());
                }
                if matches!(reply, Reply::Failed) {
                    return Err("worker reported failure".into());
                }
                Ok((reply, bytes))
            }
            _ => {
                slot.take();
                Err(self.fail(d))
            }
        }
    }
    /// Revalidate the same worker activation before dispatch and delivery.
    /// None, malformed data, timeout and revocation all withdraw the offer.
    pub fn resolve_target(&self) -> Option<String> {
        if self.role != Role::Target {
            return None;
        }
        let mut decision = Decision::default();
        let (Reply::Target(key), _) = self.call(Request::Resolve, &[], &mut decision).ok()? else {
            return None;
        };
        (decision.disposition() == streaming_host_sdk::outcome::Disposition::Fulfilled)
            .then_some(key)
            .flatten()
    }

    /// Append to the host capture stack. The projection must copy only
    /// authorized active pixels, never backing storage or row padding.
    /// On failure keep the original frame and retire this optional hook.
    pub fn append<F: 'static>(
        self,
        hooks: &mut streaming_host_sdk::stream::CaptureHooks<F>,
        mut project: impl FnMut(&F) -> Option<Picture> + 'static,
        mut commit: impl FnMut(&mut F, Picture) + 'static,
    ) -> Result<(), Error> {
        if !matches!(self.role, Role::Observe | Role::Process) {
            return Err("expected a pixel observer or processor".into());
        }
        let mut enabled = true;
        hooks.push_named("assigned-capture", move |(), next, decision| {
            let mut output = next.call(())?;
            if enabled
                && let Some(frame) = output.as_mut()
                && let Some(mut picture) = project(frame)
            {
                let mut result = Decision::default();
                if self.frame(&mut picture, &mut result).is_ok() {
                    if self.role == Role::Process {
                        commit(frame, picture)
                    }
                    if result.explanation().is_some() {
                        *decision = result;
                    }
                } else {
                    enabled = false;
                    self.connection
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .take();
                    let mut warning = Warning::new(
                        "Capture hook retired",
                        "The assigned worker could not complete this frame",
                        "Capture continues with the original picture.",
                    )
                    .for_operation("capture.hook", FailureAction::Degrade);
                    warning.audit_id = result.explanation().and_then(|w| w.audit_id);
                    *decision = Decision::explained(&self.log, warning);
                }
            }
            Ok(output)
        });
        Ok(())
    }
    /// Observers cannot replace pixels. Processors commit only after validation.
    pub fn frame(&self, picture: &mut Picture, d: &mut Decision) -> ProviderResult<()> {
        if Some(picture.layout) != self.layout {
            return Err(self.fail(d));
        }
        let (reply, bytes) = self.call(Request::Frame(picture.stamp), &picture.pixels, d)?;
        if matches!(reply, Reply::Picture(_)) {
            picture.pixels = bytes
        }
        Ok(())
    }
}
impl CaptureProvider for Provider {
    type Frame = Picture;
    fn capture(&mut self, d: &mut Decision) -> ProviderResult<Option<Picture>> {
        let (reply, pixels) = self.call(Request::Capture, &[], d)?;
        match reply {
            Reply::Idle => Ok(None),
            Reply::Picture(stamp) => Ok(Some(Picture {
                stamp,
                layout: self.layout.ok_or_else(|| self.fail(d))?,
                pixels,
            })),
            _ => Err(self.fail(d)),
        }
    }
    fn cleanup(&mut self) -> streaming_host_sdk::lifecycle::CleanupResult {
        self.connection
            .get_mut()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        Ok(())
    }
}
impl LibraryProvider for Provider {
    fn discover(&self, _: &Logger, d: &mut Decision) -> ProviderResult<LibrarySnapshot> {
        let (reply, _) = self.call(Request::Discover, &[], d)?;
        let Reply::Snapshot(mut snapshot) = reply else {
            return Err(self.fail(d));
        };
        // An untrusted path must never become a host file or launch request.
        snapshot.source_location = None;
        for entry in &mut snapshot.entries {
            entry.install_dir = None
        }
        Ok(snapshot)
    }
    fn artwork(
        &self,
        id: &str,
        max: usize,
        log: &Logger,
        d: &mut Decision,
    ) -> ProviderResult<Option<Artwork>> {
        self.artwork_with_provenance(id, max, log, d)
            .map(|a| a.map(|a| a.artwork))
    }
    fn artwork_with_provenance(
        &self,
        id: &str,
        max: usize,
        _: &Logger,
        d: &mut Decision,
    ) -> ProviderResult<Option<ArtworkWithProvenance>> {
        let (reply, bytes) =
            self.call(Request::Artwork(id.into(), max.min(MAX_ARTWORK)), &[], d)?;
        match reply {
            Reply::Idle => Ok(None),
            Reply::Artwork(mime, _, _) => Ok(Some(ArtworkWithProvenance {
                artwork: Artwork { bytes, mime },
                provenance: crate::sdk::library::ArtworkProvenance::Provider,
            })),
            _ => Err(self.fail(d)),
        }
    }
}
