//! Operator-selected signed workers and host-supplied interface providers.
//!
//! Use [`load_with_builtins`] to expose an existing implementation as a
//! [`Router`]. Signed layers and callers use the same interface as they
//! would for a signed provider. The host retains its streaming loop.
#![doc = include_str!("../owner-interfaces.md")]
//! Operator-supplied configuration for one session of signed workers.
mod graph;
use crate::interfaces::SessionScope;
use crate::permissions::{Deployment, Review, RootTrust};
use crate::{
    ConfiguredPackage as Package, Database, Error, PluginSettings, VerifiedModule, WorkerLaunch,
    interfaces::{
        DeferredDelegation, Delegation, Grant, HookConfig, ProcessingScope, SessionInterfaces,
        TopicConfig, WorkerAccess, WorkerAccount, WorkerMedia, display,
    },
};
pub(crate) use graph::Scope as GraphScope;
use serde::Deserialize;
use std::{
    collections::{BTreeMap, BTreeSet, btree_map::Entry},
    path::Path,
    sync::Arc,
};
use streaming_host_sdk::plugins::{Lock, Pin, Plan, Plugin};
use streaming_host_sdk::{
    interfaces::{Requirement, Services, worker::Router},
    lifecycle::ProviderContext,
    logging::Logger,
    stream::ProviderResult,
};

type Factory =
    dyn FnOnce(&ProviderContext, Arc<dyn Services>) -> ProviderResult<Router<'static>> + Send;
struct Builtin {
    interface: String,
    major: u16,
    grants: Vec<Grant>,
    init: Box<Factory>,
}

/// Host-approved, lazy provider factories for a single graph. Registration
/// alone does not start a provider. The operator chooses one source per route.
#[derive(Default)]
pub struct Builtins(BTreeMap<String, Builtin>);

impl Builtins {
    pub fn new() -> Self {
        Self::default()
    }

    /// Bind a unique name to its exact interface, major and outbound grants.
    /// Selected factories run on their own supervised provider threads, just
    /// like [`SessionInterfaces::register_builtin`]. Register resource cleanup
    /// through the supplied context. The configuration cannot add grants.
    pub fn register(
        &mut self,
        name: &str,
        interface: &str,
        major: u16,
        grants: &[Grant],
        init: impl FnOnce(&ProviderContext, Arc<dyn Services>) -> ProviderResult<Router<'static>>
        + Send
        + 'static,
    ) -> Result<(), Error> {
        crate::module::validate_id(name)?;
        Requirement::new(interface, major, 0).validate()?;
        let Entry::Vacant(slot) = self.0.entry(name.into()) else {
            return Err("duplicate built-in provider name".into());
        };
        slot.insert(Builtin {
            interface: interface.into(),
            major,
            grants: grants.to_vec(),
            init: Box::new(init),
        });
        Ok(())
    }

    // Reject missing or mismatched bindings before opening any providers.
    fn check(&self, session: &Session) -> Result<(), Error> {
        let mut selected = BTreeSet::new();
        for provider in &session.providers {
            let Registration::Builtin {
                builtin,
                interface,
                major,
                ..
            } = provider
            else {
                continue;
            };
            if !self
                .0
                .get(builtin)
                .is_some_and(|p| p.interface == *interface && p.major == *major)
            {
                return Err("no matching host-approved built-in provider".into());
            }
            if !selected.insert((interface, *major)) {
                return Err("duplicate built-in provider selection".into());
            }
        }
        // A missing signed dependency can leave its route unregistered. Don't
        // let a second entry silently substitute a built-in for that route.
        if session.providers.iter().any(|provider| {
            matches!(provider, Registration::Signed(p) if selected.contains(&(&p.interface, p.major)))
        }) {
            return Err("choose either a signed or a built-in provider per interface".into());
        }
        Ok(())
    }
}

use streaming_host_sdk::privileges::{Level, Operation};
use streaming_sandbox::files::{FileGrant, FileSet};

/// This selector belongs to the operator's deployment. A package declaration
/// alone cannot switch launchers, including on update or fallback.
#[derive(Clone, Copy, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum Execution {
    #[default]
    Sandbox,
    Portable,
    Root,
}

impl Execution {
    fn bind(self, module: &mut VerifiedModule, trust: &RootTrust) -> Result<(), Error> {
        if self == Self::Portable {
            module.select_portable()?;
        }
        if self == Self::Root {
            if module
                .privilege_request()
                .is_none_or(|r| r.level != Level::Root)
                || module.tracks_updates()
            {
                return Err("native execution requires a fixed, signed v2 Root package".into());
            }
            module.native_trust = Some(trust.clone());
        }
        Ok(())
    }

    fn validate(self, package: &Package, media: &WorkerMedia) -> Result<(), Error> {
        if matches!(self, Self::Root | Self::Portable)
            && (package.updates.is_some()
                || media.encoder.is_some()
                || media.gpu.is_some()
                || !media.peers.is_empty()
                || !media.udp_peers.is_empty()
                || !media.tcp_peers.is_empty())
        {
            return Err(
                "native and portable providers require a fixed package without sandbox media channels".into(),
            );
        }
        Ok(())
    }
}

fn session_scope<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<SessionScope>, D::Error> {
    SessionScope::deserialize(d).map(Some)
}

// Keep the existing package schema intact. A built-in cannot also carry a
// package, worker media, private storage or operator-supplied outbound grants.
#[derive(Deserialize)]
#[serde(untagged, deny_unknown_fields)]
enum Registration {
    Signed(Box<Signed>),
    Builtin {
        builtin: String,
        interface: String,
        major: u16,
        #[serde(default)]
        layers: Vec<Layer>,
    },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Signed {
    #[serde(default, deserialize_with = "session_scope")]
    session_scope: Option<SessionScope>,
    #[serde(default)]
    execution: Execution,
    #[serde(default)]
    access: WorkerAccess,
    #[serde(default)]
    media: WorkerMedia,
    package: Package,
    interface: String,
    major: u16,
    #[serde(default)]
    layers: Vec<Layer>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Layer {
    #[serde(default, deserialize_with = "session_scope")]
    session_scope: Option<SessionScope>,
    #[serde(default)]
    execution: Execution,
    #[serde(default)]
    access: WorkerAccess,
    package: Package,
    operations: Vec<String>,
    #[serde(default)]
    media: WorkerMedia,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Consumer {
    #[serde(default)]
    media: WorkerMedia,
    package: Package,
    grants: Vec<Grant>,
}
/// An explicit replacement, including an empty list, never extends the
/// deployment-wide table. A package ID must identify exactly one installation.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PackageFiles {
    package: String,
    files: Vec<FileGrant>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Session {
    #[serde(default)]
    lock: Option<Lock>,
    #[serde(default)]
    permission_combinations: Vec<streaming_security::Combination>,
    #[serde(default)]
    admin_operations: Vec<Operation>,
    #[serde(default)]
    delegations: Vec<Delegation>,
    #[serde(default)]
    deferred_delegations: Vec<DeferredDelegation>,
    #[serde(default)]
    files: Vec<FileGrant>,
    #[serde(default)]
    files_by_package: Vec<PackageFiles>,
    #[serde(skip)]
    binding: Binding,
    worker_account: Option<WorkerAccount>,
    display: Option<display::Target>,
    #[serde(default)]
    processing: ProcessingScope,
    providers: Vec<Registration>,
    #[serde(default)]
    hooks: Vec<HookConfig>,
    #[serde(default)]
    topics: Vec<TopicConfig>,
    #[serde(default)]
    consumers: Vec<Consumer>,
}

// An alias alone is not authority. Every hop must have the same pinned
// resource. Each worker still has its own separate approval and connection.
#[derive(Clone, Default)]
struct Binding {
    graph: graph::Graph,
    combinations: Vec<streaming_security::Combination>,
    files: FileSet,
    files_by_package: BTreeMap<String, FileSet>,
}

impl Session {
    fn open_files(&mut self) -> Result<(), Error> {
        let count = self
            .files_by_package
            .iter()
            .try_fold(self.files.len(), |count, set| {
                count.checked_add(set.files.len()).filter(|n| *n <= 256)
            });
        if count.is_none() || self.files_by_package.len() > 128 {
            return Err("too many package file bindings".into());
        }
        self.binding.files = FileSet::open(&self.files)?;
        for set in &self.files_by_package {
            let mut owners = self
                .providers
                .iter()
                .flat_map(|registration| {
                    let (owner, layers) = match registration {
                        Registration::Signed(p) => (Some((&p.package.id, p.execution)), &p.layers),
                        Registration::Builtin { layers, .. } => (None, layers),
                    };
                    owner.into_iter().chain(
                        layers
                            .iter()
                            .map(|layer| (&layer.package.id, layer.execution)),
                    )
                })
                .chain(
                    self.consumers
                        .iter()
                        .map(|c| (&c.package.id, Execution::Sandbox)),
                )
                .filter(|(id, _)| **id == set.package);
            if !matches!(owners.next(), Some((_, Execution::Sandbox)))
                || owners.next().is_some()
                || self.binding.files_by_package.contains_key(&set.package)
            {
                return Err("package file bindings require one unique sandbox installation".into());
            }
            let files = FileSet::open(&set.files)?;
            if files.overlaps(&self.binding.files)
                || self
                    .binding
                    .files_by_package
                    .values()
                    .any(|other| files.overlaps(other))
            {
                return Err("use one common table for each shared file".into());
            }
            self.binding
                .files_by_package
                .insert(set.package.clone(), files);
        }
        Ok(())
    }

    fn account(&self) -> Result<WorkerAccount, Error> {
        // The native-only route does not need an unused sandbox account.
        // Its identity is internal. User input cannot select UID 0 for a
        // sandbox and the sandbox launcher revalidates independently.
        #[cfg(target_os = "linux")]
        if self.worker_account.is_none()
            && self.consumers.is_empty()
            && !self.providers.is_empty()
            && self.providers.iter().all(|p| {
                matches!(p, Registration::Signed(p) if p.execution == Execution::Root && p.layers.iter().all(|l| l.execution == Execution::Root))
            })
        {
            return Ok(WorkerAccount { uid: 0, gid: 0 });
        }
        WorkerAccount::select(self.worker_account)
    }
}

fn verify(
    directory: &Path,
    logger: &Logger,
    package: &Package,
    role: &str,
    outcome: &str,
) -> Result<Option<VerifiedModule>, Error> {
    let module = package.verify(directory).inspect_err(|_| {
        let _ = logger.log_warning(
            &format!("Could not load a configured {role}"),
            "The host could not read or verify its signed package",
            outcome,
        );
    })?;
    match module.with_configured_drivers(package.drivers.clone()) {
        Ok(module) => Ok(Some(module)),
        Err(error) => {
            let _ = crate::diagnostic_logger(&package.id).log_warning(
                "Could not combine the plugin driver declarations",
                &error.to_string(),
                "The host will skip the plugin.",
            );
            Ok(None)
        }
    }
}

fn prepare<'a>(
    db: &Database,
    package: &Package,
    module: Option<&'a VerifiedModule>,
) -> Option<WorkerLaunch<'a>> {
    module?
        .prepare_launch(Some(db), &crate::diagnostic_logger(&package.id))
        .ok()
        .flatten()
}

fn register(
    logger: &Logger,
    package: &Package,
    role: &str,
    outcome: &str,
    result: Result<(), Error>,
) -> Result<(), Error> {
    result.inspect_err(|error| {
        // Framing errors can carry the worker's raw response.
        let reason = match error.downcast_ref::<std::io::Error>() {
            Some(error) => format!(
                "Interface startup or registration I/O failed ({})",
                error.kind()
            ),
            None => error.to_string(),
        };
        let _ = logger.log_warning(
            &format!("Could not register {role} {}", package.id),
            &reason,
            outcome,
        );
    })
}

fn read(config: &Path) -> Result<Session, Error> {
    let mut session = parse(config)?;
    session.open_files().inspect_err(|_| {
        let _ = crate::diagnostic_logger("interface host").log_warning(
            "Could not prepare the configured plugin files",
            "A named file or its package binding is invalid, missing, duplicated or inaccessible",
            "The host will leave this interface configuration inactive. Check its file bindings.",
        );
    })?;
    Ok(session)
}

// Portable libraries may call only explicitly declared, equally isolated
// custom services. A linked provider or layer could have ambient authority.
fn validate_portable(session: &mut Session) -> Result<(), Error> {
    use crate::module::portable::custom;
    if !session
        .providers
        .iter()
        .any(|p| matches!(p, Registration::Signed(p) if p.execution == Execution::Portable))
    {
        return Ok(());
    }
    let mut registered = BTreeMap::new();
    for provider in &session.providers {
        let (id, major, pure) = match provider {
            Registration::Signed(p) => (&p.interface, p.major, p.execution == Execution::Portable),
            Registration::Builtin {
                interface, major, ..
            } => (interface, *major, false),
        };
        if registered.insert((id.clone(), major), pure).is_some() {
            return Err("duplicate interface in portable session graph".into());
        }
    }
    for candidate in &mut session.providers {
        let Registration::Signed(p) = candidate else {
            continue;
        };
        if p.execution != Execution::Portable {
            continue;
        }
        if p.session_scope.is_some()
            || !p.layers.is_empty()
            || p.access.private_state
            || p.access.grants.iter().any(|g| {
                !custom(&g.interface, &g.operation)
                    || session.admin_operations.contains(g)
                    || (p.interface == g.interface && p.major == g.major)
                    || registered.get(&(g.interface.clone(), g.major)) == Some(&false)
            })
        {
            return Err("portable library imports require a distinct isolated service without layers or privileged operations".into());
        }
        // Keep an absent optional dependency absent from the granted route
        // table even if a host-owned service registers later. A mandatory
        // import must still pass the regular required-operation check.
        p.access
            .grants
            .retain(|g| registered.contains_key(&(g.interface.clone(), g.major)));
    }
    Ok(())
}

fn parse(config: &Path) -> Result<Session, Error> {
    let data = crate::read_regular_file(config, 1024 * 1024)?;
    let mut session: Session = serde_json::from_slice(&data)?;
    crate::permissions::combinations::validate(&session.permission_combinations)?;
    session.binding.combinations = std::mem::take(&mut session.permission_combinations);
    if let Some(display) = &session.display {
        display.validate()?;
    }
    let mut peers = crate::interfaces::PeerBindings::default();
    validate_portable(&mut session)?;
    for hook in &session.hooks {
        session.processing.check_exclusive(hook)?;
    }
    for provider in &session.providers {
        let (interface, major, layers) = match provider {
            Registration::Signed(provider) => {
                peers.bind(&provider.media)?;
                if let Some(scope) = &provider.session_scope {
                    HookConfig::validate_scope(
                        scope,
                        &session.hooks,
                        &provider.interface,
                        provider.major,
                        None,
                    )?;
                }
                provider
                    .execution
                    .validate(&provider.package, &provider.media)?;
                (&provider.interface, provider.major, &provider.layers)
            }
            Registration::Builtin {
                interface,
                major,
                layers,
                ..
            } => (interface, *major, layers),
        };
        for layer in layers {
            peers.bind(&layer.media)?;
            if let Some(scope) = &layer.session_scope {
                HookConfig::validate_scope(
                    scope,
                    &session.hooks,
                    interface,
                    major,
                    Some(&layer.operations),
                )?;
            }
            if layer.execution == Execution::Portable {
                return Err("portable libraries cannot be registered as layers".into());
            }
            layer.execution.validate(&layer.package, &layer.media)?;
        }
    }
    for consumer in &session.consumers {
        peers.bind(&consumer.media)?;
    }
    for op in &session.admin_operations {
        streaming_host_sdk::interfaces::Requirement::new(&op.interface, op.major, 0)
            .validate_call(&op.operation, "")?;
        if op.interface == streaming_host_sdk::privileges::WORKER_INTERFACE {
            return Err("reserved worker capability in service policy".into());
        }
    }
    for rule in &session.delegations {
        rule.validate(&session.admin_operations)?;
    }
    for grant in &session.deferred_delegations {
        grant.validate(&session.admin_operations)?;
    }
    session.binding.graph = graph::Graph::build(&session, &data)?;
    Ok(session)
}

// The package cannot grade its own access. An operation marked Admin by
// this deployment is unavailable on ordinary and legacy service channels.
fn bind(
    module: &mut VerifiedModule,
    package: &str,
    grants: &mut Vec<Grant>,
    binding: &Binding,
    elevated: &[Operation],
) {
    let root = module
        .privilege_request()
        .is_some_and(|r| r.level == Level::Root);
    module.graph = Some(binding.graph.scope(module.owner(), root));
    module.combinations.clone_from(&binding.combinations);
    if module
        .privilege_request()
        .is_some_and(|r| r.level != Level::Root)
    {
        module.files = binding
            .files_by_package
            .get(package)
            .unwrap_or(&binding.files)
            .clone();
    }
    module.admin_operations = elevated.to_vec();
    if module.privilege_request().is_none() {
        grants.retain(|g| {
            !elevated.iter().any(|op| {
                op.interface == g.interface && op.major == g.major && op.operation == g.operation
            })
        });
    }
}

/// Verify and enqueue a graph for review without publishing a provider or
/// running a consumer. Use the same resource descriptions as the real launcher.
pub fn review(db: &Database, config: &Path) -> Result<Vec<Review>, Error> {
    let session = read(config)?;
    let account = session.account()?;
    let directory = config.parent().unwrap_or(Path::new("."));
    let mut reviews = Vec::new();
    let mut inspect = |execution: Execution,
                       package: Package,
                       role: String,
                       mut grants: Vec<Grant>,
                       media: WorkerMedia,
                       state: bool,
                       plans: Vec<&'static str>,
                       session_scope: Option<SessionScope>|
     -> Result<(), Error> {
        let mut module = package
            .verify(directory)?
            .with_configured_drivers(package.drivers)?;
        bind(
            &mut module,
            &package.id,
            &mut grants,
            &session.binding,
            &session.admin_operations,
        );
        execution.bind(&mut module, &RootTrust::default())?;
        module.set_session_scope(session_scope)?;
        if let Some(review) = Deployment::new(role, account)
            .services(&grants)
            .display(session.display.as_ref())
            .media(&media)
            .channel("state", state)
            .channel("settings", true)
            .plans(plans, &session.processing)
            .preview(&module, db)?
        {
            reviews.push(review);
        }
        Ok(())
    };
    for provider in session.providers {
        let (id, major, layers) = match provider {
            Registration::Signed(provider) => {
                let id = provider.interface;
                let major = provider.major;
                inspect(
                    provider.execution,
                    provider.package,
                    format!("provider {id} v{major}"),
                    provider.access.grants,
                    provider.media,
                    provider.access.private_state,
                    HookConfig::plan_channels(&session.hooks, &id, major, None),
                    provider.session_scope,
                )?;
                (id, major, provider.layers)
            }
            Registration::Builtin {
                interface,
                major,
                layers,
                ..
            } => (interface, major, layers),
        };
        for layer in layers {
            inspect(
                layer.execution,
                layer.package,
                format!("layer {id} v{major} {:?}", layer.operations),
                layer.access.grants,
                layer.media,
                layer.access.private_state,
                HookConfig::plan_channels(&session.hooks, &id, major, Some(&layer.operations)),
                layer.session_scope,
            )?;
        }
    }
    for consumer in session.consumers {
        inspect(
            Execution::Sandbox,
            consumer.package,
            "interface consumer".into(),
            consumer.grants,
            consumer.media,
            true,
            vec![],
            None,
        )?;
    }
    Ok(reviews)
}

/// Discover the same packages as the live host without launching workers.
pub fn packages(config: &Path) -> Result<Vec<Package>, Error> {
    let session = parse(config)?;
    Ok(session
        .providers
        .into_iter()
        .flat_map(|registration| {
            let (package, layers) = match registration {
                Registration::Signed(p) => (Some(p.package), p.layers),
                Registration::Builtin { layers, .. } => (None, layers),
            };
            package
                .into_iter()
                .chain(layers.into_iter().map(|layer| layer.package))
        })
        .collect())
}

/// Load the operator's long-lived provider graph into an existing host.
/// A live graph never runs one-shot consumer executables.
pub fn load(
    config: &Path,
    settings: PluginSettings,
    network: streaming_host_services::NetworkHost,
) -> Result<SessionInterfaces, Error> {
    load_with_builtins(config, settings, network, Builtins::new())
}

/// Load a live graph with host-supplied services. Each provider entry selects
/// either `"builtin": "name"` or `"package": {...}`. Its `layers`, allowed
/// operations and caller checks work with either source. An unavailable
/// signed route never implicitly falls through to a built-in.
pub fn load_with_builtins(
    config: &Path,
    settings: PluginSettings,
    network: streaming_host_services::NetworkHost,
    builtins: Builtins,
) -> Result<SessionInterfaces, Error> {
    load_with_policy(config, settings, network, builtins, &RootTrust::default())
}

/// Load a graph for a host with independent, local Root launch pins.
pub fn load_with_trust(
    config: &Path,
    settings: PluginSettings,
    network: streaming_host_services::NetworkHost,
    trust: &RootTrust,
) -> Result<SessionInterfaces, Error> {
    load_with_policy(config, settings, network, Builtins::new(), trust)
}

pub fn load_with_policy(
    config: &Path,
    settings: PluginSettings,
    network: streaming_host_services::NetworkHost,
    builtins: Builtins,
    trust: &RootTrust,
) -> Result<SessionInterfaces, Error> {
    let session = read(config)?;
    builtins.check(&session)?;
    if !session.consumers.is_empty() {
        return Err("Live interface sessions cannot contain one-shot consumers".into());
    }
    let interfaces = SessionInterfaces::from_selected_account(session.account()?, Some(network));
    compose(
        config,
        settings,
        interfaces,
        session,
        builtins,
        trust,
        "The host will not activate this interface configuration.",
    )
    .map(|(interfaces, _)| interfaces)
}

/// Pin the signed providers and layers, without launching a session.
pub fn release_lock(config: &Path) -> Result<Lock, Error> {
    let mut graph = Graph::default();
    let directory = config.parent().unwrap_or(Path::new("."));
    for package in packages(config)? {
        let module = package.verify(directory)?;
        graph.add(&package.id, Some(&module))?;
    }
    if graph.plugins.len() != graph.pins.len() {
        return Err("every versioned worker needs a full source commit to generate a lock".into());
    }
    graph.resolve(None)?;
    Ok(graph.pins)
}

#[derive(Default)]
struct Graph {
    ids: std::collections::BTreeSet<String>,
    plugins: BTreeMap<String, Plugin>,
    interfaces: BTreeMap<(String, u16), String>,
    pins: Lock,
}

impl Graph {
    fn add(&mut self, id: &str, module: Option<&VerifiedModule>) -> Result<(), Error> {
        let Some(module) = module else { return Ok(()) };
        let repeated = !self.ids.insert(id.into());
        if repeated && (module.plugin.is_some() || self.plugins.contains_key(id)) {
            return Err(format!("duplicate plugin identity {id}").into());
        }
        let Some(plugin) = &module.plugin else {
            return Ok(());
        };
        self.plugins.insert(id.into(), plugin.clone());
        if let Some(commit) = &plugin.commit {
            self.pins.insert(
                id.into(),
                Pin::new(
                    &plugin.source,
                    &plugin.version,
                    commit,
                    module.artifact_digest(),
                )?,
            );
        }
        Ok(())
    }
    // A dependency can only narrow an operator grant. Legacy and Core
    // interfaces keep their existing access checks.
    fn restrict(&self, plan: &Plan, id: &str, grants: &mut Vec<Grant>) {
        grants.retain(
            |g| match self.interfaces.get(&(g.interface.clone(), g.major)) {
                Some(owner) if self.plugins.contains_key(owner) => plan.depends_on(id, owner),
                _ => true,
            },
        );
    }
    fn resolve(&self, lock: Option<&Lock>) -> Result<Plan, Error> {
        if let Some(lock) = lock
            && (lock != &self.pins || self.pins.len() != self.plugins.len())
        {
            return Err("worker releases differ from the session dependency lock".into());
        }
        Ok(Plan::resolve(&self.plugins)?)
    }
}

fn compose(
    config: &Path,
    settings: PluginSettings,
    interfaces: SessionInterfaces,
    session: Session,
    mut builtins: Builtins,
    trust: &RootTrust,
    provider_outcome: &str,
) -> Result<(SessionInterfaces, Graph), Error> {
    let directory = config.parent().unwrap_or(Path::new("."));
    let db = settings.database().clone();
    let mut interfaces = interfaces.with_settings(settings);
    interfaces.set_processing_scope(session.processing)?;
    interfaces.set_admin_operations(&session.admin_operations)?;
    for rule in session.delegations {
        interfaces.delegate_service(rule)?;
    }
    for grant in session.deferred_delegations {
        interfaces.delegate_deferred(grant)?;
    }
    let logger = crate::diagnostic_logger("interface host");
    if let Some(target) = session.display {
        interfaces.register_display(target)?;
    }
    for topic in session.topics {
        interfaces.register_topic(topic)?;
    }
    for hook in session.hooks {
        interfaces.register_hook(hook)?;
    }
    let mut checked = Vec::new();
    for mut provider in session.providers {
        let (module, layers) = match &mut provider {
            Registration::Signed(provider) => {
                let mut module = verify(
                    directory,
                    &logger,
                    &provider.package,
                    "provider",
                    provider_outcome,
                )?;
                if let Some(module) = &mut module {
                    provider.execution.bind(module, trust)?;
                    module.set_session_scope(provider.session_scope.take())?;
                    bind(
                        module,
                        &provider.package.id,
                        &mut provider.access.grants,
                        &session.binding,
                        &session.admin_operations,
                    );
                }
                (module, &mut provider.layers)
            }
            Registration::Builtin { layers, .. } => (None, layers),
        };
        let mut modules = Vec::with_capacity(layers.len());
        for layer in layers.iter_mut() {
            let mut module = verify(
                directory,
                &logger,
                &layer.package,
                "layer",
                provider_outcome,
            )?;
            if let Some(module) = &mut module {
                layer.execution.bind(module, trust)?;
                module.set_session_scope(layer.session_scope.take())?;
                bind(
                    module,
                    &layer.package.id,
                    &mut layer.access.grants,
                    &session.binding,
                    &session.admin_operations,
                );
            }
            modules.push(module);
        }
        checked.push((provider, module, modules));
    }
    // Resolve dependencies and signed claims before starting any worker.
    // Keep the verified images alive across registration.
    let mut graph = Graph::default();
    let mut launches = Vec::new();
    for (provider, module, modules) in &mut checked {
        let layers = match &*provider {
            Registration::Signed(p) => &p.layers,
            Registration::Builtin { layers, .. } => layers,
        };
        let provider_launch = match &*provider {
            Registration::Signed(p) => prepare(&db, &p.package, module.as_ref()),
            Registration::Builtin { .. } => None,
        };
        let layer_launches: Vec<_> = layers
            .iter()
            .zip(modules.iter())
            .map(|(layer, module)| prepare(&db, &layer.package, module.as_ref()))
            .collect();

        let (id, interface) = match &*provider {
            Registration::Signed(provider) => {
                let id = &provider.package.id;
                graph.add(id, provider_launch.as_ref().map(WorkerLaunch::module))?;
                if let Some(plugin) = graph.plugins.get(id) {
                    if plugin.provides.len() != 1
                        || !plugin.provides.contains_key(&provider.interface)
                        || !plugin.yield_to.is_empty()
                    {
                        return Err("an interface owner must export its configured API and retain its base operations".into());
                    }
                    if graph
                        .interfaces
                        .insert((provider.interface.clone(), provider.major), id.clone())
                        .is_some()
                    {
                        return Err(format!(
                            "duplicate interface owner for {}",
                            provider.interface
                        )
                        .into());
                    }
                }
                (id, &provider.interface)
            }
            Registration::Builtin {
                builtin, interface, ..
            } => (builtin, interface),
        };
        for (layer, launch) in layers.iter().zip(&layer_launches) {
            let layer_id = &layer.package.id;
            graph.add(layer_id, launch.as_ref().map(WorkerLaunch::module))?;
            if graph.plugins.contains_key(id) || graph.plugins.contains_key(layer_id) {
                let owner = graph
                    .plugins
                    .get(id)
                    .ok_or("a signed layer needs an owner that opted in to stacking")?;
                let wrapper = graph
                    .plugins
                    .get(layer_id)
                    .ok_or("a signed owner requires explicit layer claims")?;
                if !wrapper.provides.is_empty() || wrapper.claims.len() != layer.operations.len() {
                    return Err("layer claims must match its configured operation list".into());
                }
                for op in &layer.operations {
                    let key = format!("{interface}.{op}");
                    if !wrapper.claims.contains_key(&key) || !owner.claims.contains_key(&key) {
                        return Err(format!("missing signed operation claim for {key}").into());
                    }
                }
            }
        }

        launches.push((provider, provider_launch, layer_launches));
    }
    let plan = graph.resolve(session.lock.as_ref())?;
    launches.sort_by_key(|(p, _, _)| match p {
        Registration::Signed(p) => plan.order.iter().position(|id| id == &p.package.id),
        Registration::Builtin { .. } => None,
    });
    for (provider, provider_launch, layer_launches) in launches {
        let (layers, interface) = match &mut *provider {
            Registration::Signed(p) => {
                graph.restrict(&plan, &p.package.id, &mut p.access.grants);
                (&mut p.layers, &p.interface)
            }
            Registration::Builtin {
                layers, interface, ..
            } => (layers, &*interface),
        };
        for layer in layers {
            graph.restrict(&plan, &layer.package.id, &mut layer.access.grants);
            if let Some(yielded) = plan.delegated.get(&layer.package.id) {
                layer
                    .operations
                    .retain(|op| !yielded.contains_key(&format!("{interface}.{op}")));
            }
        }
        let layers = match &*provider {
            Registration::Signed(p) => &p.layers,
            Registration::Builtin { layers, .. } => layers,
        };
        let (interface, major) = match &provider {
            Registration::Signed(p) => {
                let Some(launch) = provider_launch else {
                    let _ = logger.log_warning(
                        "Configured interface provider is unavailable",
                        "The provider could not prepare its driver dependencies",
                        "The host will leave this interface unregistered and continue with other providers.",
                    );
                    continue;
                };
                let result = interfaces.register_with_access(
                    launch,
                    &p.interface,
                    p.major,
                    &p.media,
                    &p.access,
                );
                if result.as_ref().is_err_and(crate::permissions::blocked) {
                    continue;
                }
                register(&logger, &p.package, "provider", provider_outcome, result)?;
                (&p.interface, p.major)
            }
            Registration::Builtin {
                builtin,
                interface,
                major,
                ..
            } => {
                let entry = builtins
                    .0
                    .remove(builtin)
                    .ok_or("duplicate built-in provider selection")?;
                interfaces
                    .register_builtin(builtin, interface, *major, &entry.grants, entry.init)
                    .inspect_err(|_| {
                        let _ = logger.log_warning(
                            "Could not register the built-in interface provider",
                            "The service could not start or did not match the approved interface",
                            provider_outcome,
                        );
                    })?;
                (interface, *major)
            }
        };
        for (layer, launch) in layers.iter().zip(layer_launches) {
            if layer.operations.is_empty() && plan.delegated.contains_key(&layer.package.id) {
                continue;
            }
            let result = match launch {
                Some(launch) => interfaces.register_layer_with_access(
                    launch,
                    interface,
                    major,
                    &layer.operations,
                    &layer.media,
                    &layer.access,
                ),
                None => interfaces.mark_layer_unavailable(interface, major, &layer.operations),
            };
            register(&logger, &layer.package, "layer", provider_outcome, result)?;
        }
    }
    Ok((interfaces, graph))
}

/// Run configured consumers in order against the same graph.
pub fn run(database: &Path, config: &Path) -> Result<(), Error> {
    run_with_trust(database, config, &RootTrust::default())
}

/// Run a CLI graph using pins from the operator's process arguments.
pub fn run_with_trust(database: &Path, config: &Path, trust: &RootTrust) -> Result<(), Error> {
    let mut session = read(config)?;
    let builtins = Builtins::new();
    builtins.check(&session)?;
    let interfaces = SessionInterfaces::from_selected_account(session.account()?, None);
    let consumers = std::mem::take(&mut session.consumers);
    let binding = session.binding.clone();
    let elevated = session.admin_operations.clone();
    let db = Database::open(database)?;
    let (interfaces, graph) = compose(
        config,
        PluginSettings::new(db.clone()),
        interfaces,
        session,
        builtins,
        trust,
        "The interface session will stop before any consumers run.",
    )?;
    let directory = config.parent().unwrap_or(Path::new("."));
    let logger = crate::diagnostic_logger("interface host");
    for mut consumer in consumers {
        let outcome =
            "The interface session will stop and any remaining consumers will be skipped.";
        let mut module = verify(directory, &logger, &consumer.package, "consumer", outcome)?;
        if let Some(module) = &mut module {
            bind(
                module,
                &consumer.package.id,
                &mut consumer.grants,
                &binding,
                &elevated,
            );
        }
        let Some(launch) = prepare(&db, &consumer.package, module.as_ref()) else {
            continue;
        };
        if graph.plugins.contains_key(&consumer.package.id) {
            return Err("consumer cannot reuse a provider identity".into());
        }
        let mut plugins = graph.plugins.clone();
        if let Some(plugin) = &launch.module().plugin
            && (!plugin.claims.is_empty()
                || !plugin.provides.is_empty()
                || plugins
                    .insert(consumer.package.id.clone(), plugin.clone())
                    .is_some())
        {
            return Err("invalid interface consumer claims or identity".into());
        }
        let plan = Plan::resolve(&plugins)?;
        graph.restrict(&plan, &consumer.package.id, &mut consumer.grants);
        interfaces
            .run_consumer_with_media(&db, launch, &consumer.grants, &consumer.media)
            .inspect_err(|error| {
                let reason = match error.downcast_ref::<std::io::Error>() {
                    Some(error) => format!("The consumer channel failed ({})", error.kind()),
                    None => error.to_string(),
                };
                let _ = logger.log_warning(
                    &format!("Could not complete consumer {}", consumer.package.id),
                    &reason,
                    outcome,
                );
            })?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn dependency_narrows_existing_grants_and_lock_rejects_drift() -> Result<(), Error> {
        let url = "https://github.com/example/pacing";
        let mut graph = Graph::default();
        graph
            .interfaces
            .insert(("timing".into(), 1), "pacing".into());
        graph.plugins.insert(
            "pacing".into(),
            serde_json::from_value(
                json!({"source":url,"version":"1.0.0","provides":{"timing":"1.0.0"}}),
            )?,
        );
        graph.plugins.insert("display".into(),serde_json::from_value(json!({"source":"https://github.com/example/display","version":"1.0.0","dependencies":{url:"^1"}}))?);
        let plan = graph.resolve(None)?;
        let grant = |i: &str| Grant {
            interface: i.into(),
            major: 1,
            operation: "time".into(),
        };
        let mut grants = vec![grant("timing"), grant("core")];
        graph.restrict(&plan, "display", &mut grants);
        assert_eq!(grants.len(), 2);
        graph.restrict(&plan, "unrelated", &mut grants);
        assert_eq!(grants.len(), 1);
        assert_eq!(grants[0].interface, "core");
        assert!(graph.resolve(Some(&Lock::new())).is_err());
        for (id, p) in &graph.plugins {
            graph.pins.insert(
                id.clone(),
                Pin::new(&p.source, &p.version, &"1".repeat(40), &"a".repeat(64))?,
            );
        }
        let locked = graph.pins.clone();
        graph.resolve(Some(&locked))?;
        graph.pins.get_mut("pacing").unwrap().sha256 = "b".repeat(64);
        assert!(graph.resolve(Some(&locked)).is_err());
        Ok(())
    }
}
