//! Load immutable deployment evidence before asking the operator to approve.
//! Paths and effective authority are application inputs, never wire fields.
mod installation;
use super::*;
use installation::Installed;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::Read,
    path::{Component, Path, PathBuf},
};
use streaming_sandbox::{
    Snapshot,
    files::{FileGrant, FileMode, FileSet},
};

const MAX_REVIEW: usize = 256 * 1024;
const MAX_IMAGE: usize = 64 << 20;
const TOTAL_IMAGES: usize = 256 << 20;

pub(super) fn fingerprint(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

#[cfg(target_os = "linux")]
fn open(path: &Path) -> std::io::Result<File> {
    use rustix::fs::{CWD, Mode, OFlags, ResolveFlags, openat2};
    Ok(openat2(
        CWD,
        path,
        OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC | OFlags::NOCTTY,
        Mode::empty(),
        ResolveFlags::NO_SYMLINKS,
    )?
    .into())
}

#[cfg(windows)]
fn open(path: &Path) -> std::io::Result<File> {
    streaming_sandbox::windows::open_package_file(path)
}

fn validate_path(path: &Path) -> Result<(), Error> {
    if !path.is_absolute() || path.components().any(|v| v == Component::ParentDir) {
        return Err("expected an absolute installed path".into());
    }
    Ok(())
}

fn load(path: &Path, max: usize) -> Result<Vec<u8>, Error> {
    validate_path(path)?;
    read(&open(path)?, max)
}

fn read(file: &File, max: usize) -> Result<Vec<u8>, Error> {
    let info = file.metadata()?;
    if !info.is_file() || info.len() == 0 || info.len() > max as u64 {
        return Err("expected a bounded installed file".into());
    }
    let mut bytes = Vec::with_capacity(info.len() as usize);
    file.take(max as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 != info.len() {
        return Err("file changed during inspection".into());
    }
    Ok(bytes)
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Artifact {
    path: PathBuf,
    sha256: String,
}

/// Deployment decisions come from the trusted application. The separate
/// package manifest can request authority, never approve its own requests.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Review {
    version: u16,
    name: String,
    installations: Vec<Installation>,
    #[serde(default)]
    adapter: Option<Artifact>,
    #[serde(default)]
    topics: Vec<Topic>,
    #[serde(default)]
    share_memory_data_and_failure: Vec<Vec<String>>,
    #[serde(default)]
    message_ports: Vec<broker::port::Grant>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Installation {
    id: String,
    revision: u64,
    manifest: Artifact,
    image: Artifact,
    #[serde(default)]
    approved: Vec<Operation>,
    #[serde(default)]
    deferred: Vec<DeferredRule>,
    #[serde(default)]
    entries: Vec<String>,
    #[serde(default)]
    files: Vec<FileGrant>,
    #[serde(default)]
    data: Data,
}

/// Explicit application authorization of an ordinary peer call after
/// successful completion of a specific direct worker entry.
#[derive(Clone, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(deny_unknown_fields)]
pub(super) struct DeferredRule {
    pub from: String,
    pub effect: Operation,
}

#[derive(Deserialize, Serialize, Clone, Copy, Default)]
#[serde(deny_unknown_fields)]
pub(super) struct Data {
    /// Deliberate permission to send arbitrary file-derived content over
    /// *otherwise approved* channels. This is not a file read permission.
    #[serde(default)]
    pub send_file_data: bool,
    #[serde(default)]
    pub receive_file_data: bool,
    #[serde(default)]
    pub private_memory: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    plugin: plugins::Plugin,
    descriptor: Descriptor,
    #[serde(default)]
    request: Request,
    kind: Kind,
}

#[derive(Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Kind {
    Worker,
    Library,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Topic {
    pub name: String,
    pub capacity: usize,
    pub schema: Schema,
    /// Only the broker can publish an activation event. No worker bytes
    /// enter this channel, even if its source has private information.
    #[serde(default)]
    pub active: Option<String>,
}

#[derive(Deserialize, Serialize, Clone, Copy)]
#[serde(rename_all = "snake_case")]
pub(super) enum Schema {
    Boolean,
    Integer,
    String,
    Json,
}

impl Schema {
    pub fn accepts(self, payload: &str) -> bool {
        if payload.len() > extensions::MAX_EVENT {
            return false;
        }
        let Ok(value) = serde_json::from_str::<serde_json::Value>(payload) else {
            return false;
        };
        match self {
            Self::Boolean => value.is_boolean(),
            Self::Integer => value.is_i64() || value.is_u64(),
            Self::String => value.is_string(),
            Self::Json => true,
        }
    }
}

struct ReviewGuard {
    files: Vec<Installed>,
    path: PathBuf,
    digest: String,
    live: AtomicBool,
}

impl ReviewGuard {
    fn current(&self) -> bool {
        if self.live.load(Ordering::Acquire) {
            if self.matches_installation() {
                return self.live.load(Ordering::Acquire);
            }
            self.live.store(false, Ordering::Release);
        }
        false
    }
}

#[derive(Clone)]
pub(super) struct Approval {
    review: Arc<ReviewGuard>,
    authority: String,
    pub mediator: Mediator,
}
impl Supervision for Approval {
    fn unit_scope(&self) -> Option<&str> {
        Some(&self.authority)
    }
    fn snapshot(&self) -> Snapshot<'_> {
        match self.mediator.grants() {
            Grants::Isolated(g) => Snapshot::Isolated(g),
            Grants::Native(_) => unreachable!("group approvals always use isolated User"),
        }
    }
    fn owner(&self) -> Option<&str> {
        Some(&self.mediator.binding().owner)
    }
    fn active(&self) -> bool {
        self.mediator.active() && self.review.live.load(Ordering::Acquire)
    }
    fn refresh(&self) -> bool {
        self.active() && self.review.current() && self.active()
    }
    fn stop(&self) {
        self.mediator.revoke();
    }
}

pub(super) struct Member {
    pub id: String,
    pub descriptor: Descriptor,
    pub entries: Vec<String>,
    pub image: Vec<u8>,
    pub approval: Approval,
    pub authority: String,
}

pub(super) struct Unit {
    pub expected: Descriptor,
    pub members: Vec<Member>,
    pub adapter: Option<Arc<[u8]>>,
    pub files: FileSet,
    pub data: Data,
    pub peer_interfaces: BTreeSet<(String, u16)>,
    pub deferred: BTreeSet<DeferredRule>,
}

/// A snapshot, never an authorization. The application displays the review
/// and compares the receipt to the approved local deployment at each launch.
pub struct Proposal {
    pub(super) units: Vec<Unit>,
    pub(super) topics: Vec<Topic>,
    pub(super) message_ports: Vec<broker::port::Grant>,
    receipt: String,
    summary: serde_json::Value,
}

impl Proposal {
    pub fn summary(&self) -> &serde_json::Value {
        &self.summary
    }

    pub fn receipt(&self) -> &str {
        &self.receipt
    }

    /// Only supply an operator-approved receipt. Never echo a value from a
    /// plugin, package, or unreviewed installation.
    pub fn launch(self, receipt: &str) -> Result<Group, Error> {
        if self.receipt != receipt {
            return Err("group approval does not match this account and deployment".into());
        }
        let review = &self.units[0].members[0].approval.review;
        if !review.current() || !review.files.iter().all(Installed::matches) {
            return Err("group installation changed after inspection".into());
        }
        Group::start(self)
    }
}

fn validate_request(
    installation: &Installation,
    manifest: &Manifest,
    topics: &[Topic],
) -> Result<(Policy, FileSet), Error> {
    let descriptor = &manifest.descriptor;
    descriptor.validate()?;
    let Some(version) = manifest.plugin.provides.get(&descriptor.id) else {
        return Err("missing published interface in installed manifest".into());
    };
    let version = semver::Version::parse(version)?;
    if version.major != descriptor.major as u64
        || version.minor != descriptor.minor as u64
        || matches!(
            descriptor.id.as_str(),
            WORKER_INTERFACE | extensions::EVENTS | extensions::HOOKS | unit_key::UNIT
        )
        || manifest.request.level != Level::User
        || installation.revision == 0
        || installation.entries.len() > descriptor.operations.len()
        || installation
            .entries
            .iter()
            .any(|name| !descriptor.operations.contains(name))
        || installation.entries.iter().collect::<BTreeSet<_>>().len() != installation.entries.len()
        || !installation
            .files
            .iter()
            .all(|f| matches!(f.access, FileMode::Read))
    {
        return Err("invalid group entry, version or resource request".into());
    }
    if installation.deferred.len() > 16
        || installation.deferred.iter().collect::<BTreeSet<_>>().len()
            != installation.deferred.len()
        || installation.deferred.iter().any(|rule| {
            manifest.kind != Kind::Worker
                || !installation.entries.contains(&rule.from)
                || !installation.approved.contains(&Operation {
                    interface: descriptor.id.clone(),
                    major: descriptor.major,
                    operation: rule.from.clone(),
                })
                || !installation.approved.contains(&rule.effect)
                || matches!(
                    rule.effect.interface.as_str(),
                    WORKER_INTERFACE | extensions::EVENTS | extensions::HOOKS | unit_key::UNIT
                )
                || rule.effect.interface == descriptor.id
        })
    {
        return Err("deferred calls need an approved direct worker entry and peer method".into());
    }
    let files = FileSet::open(&installation.files)?;
    let mut policy = Policy::default();
    let mut bound = 0;
    for grant in &installation.approved {
        if grant.interface == WORKER_INTERFACE && grant.operation != "state" {
            if !files.operations().contains(grant) {
                return Err("expected an explicitly bound, read-only file operation".into());
            }
            bound += 1;
        }
        if grant.interface == extensions::EVENTS {
            let (direction, name) = grant
                .operation
                .split_once('.')
                .ok_or("invalid event operation")?;
            let topic = topics
                .iter()
                .find(|t| t.name == name)
                .ok_or("unknown event topic")?;
            if grant.major != extensions::MAJOR
                || !matches!(direction, "publish" | "read")
                || (topic.active.is_some() && direction == "publish")
            {
                return Err("invalid topic grant".into());
            }
        }
        policy.register(grant.clone(), Access::UserOnly)?;
    }
    if bound != files.operations().len() {
        return Err("unapproved resource in file selector table".into());
    }
    manifest.request.validate()?;
    Ok((policy, files))
}

/// Inspect a trusted operator file. No worker is started and no data file
/// contents are read. Paths must refer to the installed, pinned snapshots.
pub fn inspect(application: &str, path: &Path) -> Result<Proposal, Error> {
    use serde_json::json;
    Requirement::new(application, 1, 0).validate()?;
    #[cfg(target_os = "linux")]
    let account = format!("uid-{}", rustix::process::geteuid().as_raw());
    #[cfg(windows)]
    let account = streaming_sandbox::windows::account()?;

    let bytes = load(path, MAX_REVIEW)?;
    let review: Review = serde_json::from_slice(&bytes)?;
    let mut artifacts = Vec::new();
    Requirement::new(&review.name, 1, 0).validate()?;
    if review.version != 1
        || !(1..=MAX_GROUP).contains(&review.installations.len())
        || review.topics.len() > 32
        || review.message_ports.len() > MAX_GROUP
    {
        return Err("expected a bounded version 1 group".into());
    }

    let mut topics = BTreeSet::new();
    for topic in &review.topics {
        Requirement::new(&topic.name, 1, 0).validate()?;
        Requirement::new(extensions::EVENTS, extensions::MAJOR, 0)
            .validate_call(&format!("publish.{}", topic.name), "")?;
        if !topics.insert(&topic.name)
            || !(1..=64).contains(&topic.capacity)
            || topic.active.as_ref().is_some_and(|id| {
                !matches!(topic.schema, Schema::Boolean)
                    || !review.installations.iter().any(|i| &i.id == id)
            })
        {
            return Err("invalid, duplicate or excessive group topic".into());
        }
    }
    let mut remaining = TOTAL_IMAGES;
    let mut installed = BTreeMap::new();
    let mut plugins = BTreeMap::new();
    let mut routes = BTreeMap::new();
    let mut selectors = BTreeMap::new();
    for item in review.installations {
        Requirement::new(&item.id, 1, 0).validate()?;
        if item.id == "application" || item.id.starts_with("trust-unit.") {
            return Err("reserved group identity".into());
        }
        let manifest: Manifest =
            serde_json::from_slice(&item.manifest.verified(64 * 1024, &mut artifacts)?)?;
        let (policy, files) = validate_request(&item, &manifest, &review.topics)?;
        let descriptor = &manifest.descriptor;
        let route = (descriptor.id.clone(), descriptor.major);
        if routes.insert(route, item.id.clone()).is_some()
            || plugins
                .insert(item.id.clone(), manifest.plugin.clone())
                .is_some()
        {
            return Err("ambiguous installed group member or API".into());
        }
        let image = item
            .image
            .verified(MAX_IMAGE.min(remaining), &mut artifacts)?;
        remaining -= image.len();
        selectors.insert(item.id.clone(), fingerprint(files.scope().as_bytes()));
        installed.insert(item.id.clone(), (item, manifest, image, policy, files));
    }

    let plan = plugins::Plan::resolve(&plugins)?;
    let adapter = review
        .adapter
        .as_ref()
        .map(|a| {
            a.verified(MAX_IMAGE.min(remaining), &mut artifacts)
                .map(Arc::<[u8]>::from)
        })
        .transpose()?;
    if adapter.is_some() != installed.values().any(|(_, m, ..)| m.kind == Kind::Library) {
        return Err("install exactly one pinned adapter for library groups".into());
    }
    let guard = Arc::new(ReviewGuard {
        files: artifacts,
        path: path.into(),
        digest: fingerprint(&bytes),
        live: AtomicBool::new(true),
    });
    let mut shared = BTreeMap::new();
    for names in review.share_memory_data_and_failure {
        if !(2..=8).contains(&names.len()) {
            return Err("an explicitly shared process must contain 2 to 8 libraries".into());
        }
        for name in &names {
            if shared.insert(name.clone(), names.clone()).is_some()
                || !installed
                    .get(name)
                    .is_some_and(|(_, m, ..)| m.kind == Kind::Library)
            {
                return Err("expected distinct approved libraries in one trust unit".into());
            }
        }
    }
    let receipt = fingerprint(&serde_json::to_vec(&(
        application,
        &account,
        path,
        &guard.digest,
        &selectors,
    ))?);
    let session = fingerprint(&nonce()?);
    let mut units = Vec::new();
    let mut summary = Vec::new();
    for id in &plan.order {
        if !installed.contains_key(id) {
            continue;
        }
        let members = shared.get(id).cloned().unwrap_or_else(|| vec![id.clone()]);
        let sharing = members.len() > 1;
        let apis = members
            .iter()
            .map(|member| {
                installed
                    .get(member)
                    .map(|(_, m, ..)| &m.descriptor)
                    .ok_or(Fault::InvalidContract)
            })
            .collect::<Answer<Vec<_>>>()?;
        let mut unit = Unit {
            expected: unit_key::descriptor(&apis)?,
            members: Vec::new(),
            files: FileSet::default(),
            adapter: None,
            data: Data::default(),
            peer_interfaces: BTreeSet::new(),
            deferred: BTreeSet::new(),
        };
        let mut display = Vec::new();
        for name in &members {
            let (item, manifest, image, policy, files) =
                installed.remove(name).ok_or("unknown installation")?;
            if sharing
                && (item.data.private_memory
                    || item.approved.iter().any(Operation::is_private_storage))
            {
                return Err(
                    "a private memory or storage requirement needs a separate process".into(),
                );
            }
            let peers = routes
                .iter()
                .filter(|((api, major), target)| {
                    item.approved
                        .iter()
                        .any(|op| op.interface == *api && op.major == *major)
                        // The API owner already has its own code. Every other
                        // installation needs an independently resolved import,
                        // including inside a shared process.
                        && (name == *target || plan.depends_on(name, target))
                })
                .map(|(key, _)| key.clone())
                .collect::<BTreeSet<_>>();
            let authority = fingerprint(&serde_json::to_vec(&(
                &account,
                &session,
                &receipt,
                &selectors[name],
                &peers,
                &item.deferred,
                item.data,
            ))?);
            let activation = fingerprint(&nonce()?);
            let binding = Binding {
                owner: name.clone(),
                scope: fingerprint(&serde_json::to_vec(&(
                    &authority,
                    &activation,
                    &item.image.sha256,
                    &item.manifest.sha256,
                    item.revision,
                ))?),
                revision: item.revision,
            };
            let mediator = policy.activate(binding, &manifest.request, item.approved)?;
            let approval = Approval {
                review: guard.clone(),
                authority: authority.clone(),
                mediator,
            };
            if let Some(first) = unit.members.first() {
                if first.authority != authority
                    || first.approval.mediator.grants().operations()
                        != approval.mediator.grants().operations()
                {
                    return Err(
                        "shared libraries differ in effective authority or data scope".into(),
                    );
                }
            } else {
                unit.adapter = (manifest.kind == Kind::Library).then(|| adapter.clone().unwrap());
                unit.files = files;
                unit.data = item.data;
                unit.peer_interfaces = peers;
            }
            display.push(json!({
                "id": name, "source": &manifest.plugin.source, "version": &manifest.plugin.version,
                "revision": item.revision, "sha256": item.image.sha256,
                "image": item.image, "manifest": item.manifest,
                "api": &manifest.descriptor, "entries": &item.entries,
                "permissions": approval.mediator.grants().operations(), "files": item.files,
                "data": item.data, "dependencies": plan.dependencies.get(name),
                "deferred": &item.deferred,
            }));
            unit.deferred.extend(item.deferred);
            unit.members.push(Member {
                id: name.clone(),
                image,
                entries: item.entries,
                descriptor: manifest.descriptor,
                authority,
                approval,
            });
        }
        summary.push(json!({"share_memory_data_and_failure":sharing, "members":display}));
        units.push(unit);
    }
    broker::port::validate(&review.message_ports, &units, &review.topics)?;
    let summary = json!({
        "message_ports":review.message_ports,
        "application":application, "account":account, "group":review.name,
        "processes":summary, "receipt":receipt, "review":path,
        "topics":review.topics, "adapter":review.adapter,
    });
    Ok(Proposal {
        units,
        topics: review.topics,
        message_ports: review.message_ports,
        receipt,
        summary,
    })
}
