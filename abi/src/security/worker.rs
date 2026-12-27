use super::*;
mod named;
mod private;
mod scoped;
use host::interfaces::{Descriptor, InterfaceError, Requirement, Services};
use sandbox::peers::PeerGrant;
use sandbox::{
    Sandbox, WorkerAccount, WorkerProcess,
    files::{FileGrant, FileSet},
};
use std::io::{Read, Write};
use std::sync::mpsc::{Receiver, SyncSender, TryRecvError, sync_channel};
use std::thread;

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(super) struct Settings {
    scoped: Option<Requirement>,
    files: Vec<FileGrant>,
    account: Option<WorkerAccount>,
    services: bool,
    state: bool,
    settings: bool,
    peers: Vec<PeerGrant>,
}
pub(super) struct Manager {
    scoped: Option<Requirement>,
    connection: Option<scoped::Connection>,
    files: Option<FileSet>,
    account: Option<WorkerAccount>,
    services: bool,
    state: bool,
    settings: bool,
    peers: Vec<PeerGrant>,
    audit: Arc<services::MemoryAuditRecorder>,
    running: Option<Running>,
}

struct Running {
    tx: Option<SyncSender<Vec<u8>>>,
    rx: Receiver<std::io::Result<Vec<u8>>>,
    worker: WorkerProcess<Mediator>,
}
const CHUNK: usize = 65536;

impl Manager {
    pub(super) fn new(settings: Settings) -> Result<Self> {
        if let Some(expected) = &settings.scoped {
            expected.validate().map_err(Error::invalid)?;
            if expected.id == WORKER_INTERFACE
                || !settings.files.is_empty()
                || !settings.peers.is_empty()
                || settings.state
                || settings.settings
                || !settings.services
            {
                return Err(Error::invalid(
                    "scoped workers require services without direct resources",
                ));
            }
        }
        let files = if settings.files.is_empty() {
            None
        } else {
            Some(FileSet::open(&settings.files).map_err(Error::failed)?)
        };
        PeerGrant::operations(&settings.peers).map_err(Error::invalid)?;
        Ok(Self {
            peers: settings.peers,
            scoped: settings.scoped,
            connection: None,
            state: settings.state,
            settings: settings.settings,
            audit: named::audit_log(),
            files,
            account: settings.account,
            services: settings.services,
            running: None,
        })
    }
    fn scope(&self) -> Result<Option<String>> {
        let files = self.files.as_ref().map(|f| f.scope().to_owned());
        if self.peers.is_empty() {
            return Ok(files);
        }
        Ok(Some(serde_json::to_string(
            &json!({"files":files,"peers":self.peers}),
        )?))
    }
    pub(super) fn resources(&self) -> Result<Vec<u8>> {
        let mut ops = PeerGrant::operations(&self.peers).map_err(Error::invalid)?;
        if let Some(files) = &self.files {
            ops.extend_from_slice(files.operations());
        }
        ops.extend(Operation::private_storage().into_iter().filter(
            |o| match o.operation.as_str() {
                "settings" => self.settings,
                "state" => self.state,
                _ => false,
            },
        ));
        json(json!({"scope":self.scope()?,"operations":ops}))
    }
    pub(super) fn verify_scope(&self, scope: &str) -> Result<()> {
        if self.scope()?.is_some_and(|s| s != scope) {
            return Err(Error::invalid(
                "deployment scope does not match pinned resources",
            ));
        }
        Ok(())
    }
    pub(super) fn call(
        &mut self,
        method: &str,
        input: &[u8],
        live: &Mediator,
        peer: Option<&Peer>,
        policy: &Policy,
    ) -> Result<Vec<u8>> {
        if method == "worker.network_audit" {
            return named::audit(&self.audit);
        }
        if method == "worker.spawn" {
            if self.running.is_some() {
                return Err(Error::invalid("worker already started"));
            }
            let mut launch = Sandbox::supervised(&live.binding().owner, input, live.clone());
            launch.account = self.account;
            launch.resources.files = self.files.clone();
            if !self.peers.is_empty() {
                launch.resources.named_network = Some(named::provision(
                    self.peers.clone(),
                    live.clone(),
                    self.audit.clone(),
                ));
            }
            if self.services || self.state || self.settings {
                let peer = peer.ok_or_else(|| Error::invalid("host callback required"))?;
                self.connection = self
                    .scoped
                    .clone()
                    .map(|r| scoped::Connection::new(live, r));
                launch.resources.scoped_calls = self.connection.is_some();
                let broker = Arc::new(Broker(
                    peer.clone(),
                    live.clone(),
                    self.connection.as_ref().map(|c| c.slot.clone()),
                ));
                if self.services {
                    launch.resources.services = Some(broker.clone());
                }
                if self.settings {
                    launch.resources.settings = Some(broker.clone());
                }
                if self.state {
                    launch.resources.state = Some(broker);
                }
            }
            let mut worker = launch.spawn_piped().map_err(Error::failed)?;
            let (mut output, mut stdin) = worker
                .take_pipes()
                .ok_or_else(|| Error::failed("worker pipes unavailable"))?;
            // Never block the thread responsible for approval revocation on worker I/O.
            let (tx, requests) = sync_channel::<Vec<u8>>(4);
            let (results, rx) = sync_channel(4);
            let writing = live.clone();
            thread::Builder::new().spawn(move || {
                while let Ok(bytes) = requests.recv() {
                    if !writing.active()
                        || stdin.write_all(&bytes).and_then(|_| stdin.flush()).is_err()
                    {
                        break;
                    }
                }
            })?;
            thread::Builder::new().spawn(move || {
                loop {
                    let mut bytes = vec![0; CHUNK];
                    match output.read(&mut bytes) {
                        Ok(0) => break,
                        Ok(len) => {
                            bytes.truncate(len);
                            if results.send(Ok(bytes)).is_err() {
                                break;
                            }
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                        Err(e) => {
                            let _ = results.send(Err(e));
                            break;
                        }
                    }
                }
            })?;
            self.running = Some(Running {
                tx: Some(tx),
                rx,
                worker,
            });
            return json(true);
        }
        if method == "worker.retire" {
            let mut running = self
                .running
                .take()
                .ok_or_else(|| Error::invalid("worker not started"))?;
            running.tx.take();
            return json(
                running
                    .worker
                    .retire(true)
                    .map(|status| json!({"success":status.success(),"code":status.code()})),
            );
        }
        let running = self
            .running
            .as_mut()
            .ok_or_else(|| Error::invalid("worker not started"))?;
        if method == "worker.active" {
            return json(running.worker.active());
        }
        if !live.active() {
            return Err(Error::failed("activation revoked"));
        }
        if let Some(conn) = &mut self.connection {
            if method != "worker.exchange" {
                return Err(Error::invalid("raw I/O disabled on scoped workers"));
            }
            return conn.exchange(running, input, policy, live);
        }
        match method {
            "worker.confirm" => {
                running.worker.confirm();
                json(true)
            }
            "worker.close_input" => {
                running.tx.take();
                json(true)
            }
            "worker.write" => {
                if input.len() > CHUNK {
                    return Err(Error::invalid("write exceeds 65536 bytes"));
                }
                let tx = running
                    .tx
                    .as_ref()
                    .ok_or_else(|| Error::invalid("input closed"))?;
                tx.try_send(input.to_vec()).map_err(Error::failed)?;
                json(true)
            }
            "worker.read" => match running.rx.try_recv() {
                Ok(bytes) => Ok(bytes?),
                Err(TryRecvError::Empty) => Ok(vec![]),
                Err(TryRecvError::Disconnected) => Err(Error::failed("output closed")),
            },
            _ => Err(Error::unsupported()),
        }
    }
}

// Installed only on this worker's private sandbox connection. The sandbox filters
// discovery and calls against its supervision snapshot before reaching Services.
struct Broker(Peer, Mediator, Option<scoped::Slot>);
impl Services for Broker {
    fn resolve(&self, r: &Requirement) -> std::result::Result<Descriptor, InterfaceError> {
        r.validate()?;
        if !self.1.active()
            || r.id == WORKER_INTERFACE
            || !self
                .1
                .grants()
                .operations()
                .iter()
                .any(|o| o.interface == r.id && o.major == r.major)
        {
            return Err(InterfaceError::Denied);
        }
        let args = serde_json::to_vec(r).map_err(|_| InterfaceError::InvalidPayload)?;
        let result = self
            .0
            .invoke("security.resolve", &args)
            .map_err(|_| InterfaceError::ProviderFailed)?;
        let descriptor: Descriptor =
            serde_json::from_slice(&result).map_err(|_| InterfaceError::InvalidContract)?;
        descriptor.validate()?;
        if descriptor.id != r.id || descriptor.major != r.major || descriptor.minor < r.min_minor {
            return Err(InterfaceError::IncompatibleVersion);
        }
        if !self.1.active() {
            return Err(InterfaceError::Denied);
        }
        Ok(descriptor)
    }
    fn invoke(
        &self,
        r: &Requirement,
        operation: &str,
        payload: &str,
    ) -> std::result::Result<String, InterfaceError> {
        r.validate_call(operation, payload)?;
        if r.id == WORKER_INTERFACE {
            return Err(InterfaceError::Denied);
        }
        let b = self.1.binding();
        let args = serde_json::to_vec(
            &json!({"owner":b.owner,"scope":b.scope,"revision":b.revision,
            "interface":r,"operation":operation,"payload":payload}),
        )
        .map_err(|_| InterfaceError::InvalidPayload)?;
        if !self.1.allows(&r.id, r.major, operation) {
            return Err(InterfaceError::Denied);
        }
        let chain = self
            .2
            .as_ref()
            .map(|slot| scoped::authorize(slot, &b.scope, r, operation))
            .transpose()?;
        let result = self
            .0
            .invoke("security.invoke", &args)
            .map_err(|_| InterfaceError::ProviderFailed)?;
        if !self.1.active() || chain.is_some_and(|c| !c.active()) {
            return Err(InterfaceError::Denied);
        }
        let result = String::from_utf8(result).map_err(|_| InterfaceError::InvalidPayload)?;
        r.validate_call(operation, &result)?;
        Ok(result)
    }
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires bubblewrap, seccomp and Linux user namespaces"]
fn sandbox_echo() -> Result<()> {
    let mut e = open(b"{}", None)?;
    e.call(
        "activate",
        br#"{"owner":"example.echo","scope":"example","revision":1,"request":{},"approved":[]}"#,
    )?;
    e.call("worker.spawn", &std::fs::read("/usr/bin/cat")?)?;
    e.call("worker.write", b"demo")?;
    let mut result = Vec::new();
    for _ in 0..100 {
        result.extend(e.call("worker.read", b"")?);
        if result.len() >= 4 {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert_eq!(result, b"demo");
    e.call("revoke", b"")?;
    assert_eq!(e.call("worker.active", b"")?, b"false");
    e.call("worker.retire", b"")?;
    Ok(())
}
