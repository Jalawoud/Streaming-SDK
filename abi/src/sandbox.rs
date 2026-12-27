//! Trusted host-side worker lifecycle. One immutable deployment, activation
//! and supervised process per C handle. The guest never sees this endpoint.
use crate::{common::*, security};
use ::sandbox::{Supervision, WorkerAccount, WorkerProcess};
use host::{interfaces::Requirement, state::worker::Access};
use security_sdk::{Operation, WORKER_INTERFACE, WORKER_MAJOR};
use serde::Deserialize;
use serde_json::{Value, json};
use std::time::{Duration, Instant};

#[cfg(target_os = "linux")]
mod media;
#[cfg(feature = "host-managers")]
mod native;
mod resources;
mod supervisor;
#[cfg(test)]
mod tests;
pub(crate) use supervisor::Supervisor;

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Config {
    policy: Option<Value>,
    refresh: bool,
    resources: resources::Resources,
    reuse: resources::Reuse,
    #[cfg(feature = "host-managers")]
    native: Option<native::Trust>,
}

struct Deployment {
    security: security::Security,
    supervisor: Option<Supervisor>,
    refresh: Option<Peer>,
    resources: resources::Resources,
    reuse: host::lifecycle::ResourceReuse,
    peer: Option<Peer>,
    log: resources::Log,
    #[cfg(target_os = "linux")]
    media: Option<media::Media>,
    #[cfg(feature = "host-managers")]
    native: Option<native::Trust>,
}

pub fn open(input: &[u8], peer: Option<Peer>) -> Result<Box<dyn Endpoint>> {
    let config: Config = parse(input)?;
    let policy = config.policy.unwrap_or_else(|| json!({}));
    let mut security = security::configured(&json(&policy)?, peer.clone())?;
    let settings = &policy["sandbox"];
    let scoped = settings["scoped"].is_object();
    #[cfg(target_os = "linux")]
    if !config.resources.network.is_empty()
        && settings["peers"].as_array().is_some_and(|p| !p.is_empty())
    {
        return Err(Error::invalid(
            "cannot mix named peers with a network binding",
        ));
    }
    config
        .resources
        .validate(scoped, security.worker.files().is_some())?;
    #[cfg(feature = "host-managers")]
    let native = if let Some(trust) = &config.native {
        trust.validate(&policy, &config.resources)?;
        if !matches!(config.reuse, resources::Reuse::Independent) {
            return Err(Error::invalid(
                "native reuse is selected by the signed manifest",
            ));
        }
        true
    } else {
        false
    };
    #[cfg(not(feature = "host-managers"))]
    let native = false;
    if scoped
        || !settings["account"].is_null()
        || ["services", "state", "settings"]
            .iter()
            .any(|name| settings[*name] == true)
        || !config.resources.operations().is_empty()
        || config.resources.file_check
        || !matches!(config.reuse, resources::Reuse::Independent)
    {
        security.worker.scope_extension(json!({
            "account":settings["account"], "scoped":settings["scoped"], "layer":settings["layer"],
            "services":settings["services"], "settings":settings["settings"], "state":settings["state"],
            "resources":config.resources, "reuse":config.reuse, "native":native
        }));
    }
    let refresh = if config.refresh || native {
        Some(
            peer.clone()
                .ok_or_else(|| Error::invalid("host refresh callback required"))?,
        )
    } else {
        None
    };
    Ok(Box::new(Deployment {
        security,
        supervisor: None,
        refresh,
        resources: config.resources,
        reuse: config.reuse.select()?,
        peer,
        log: resources::Log::default(),
        #[cfg(target_os = "linux")]
        media: None,
        #[cfg(feature = "host-managers")]
        native: config.native,
    }))
}

fn select_account(input: &[u8]) -> Result<Vec<u8>> {
    let selected = WorkerAccount::select(parse(input)?).map_err(Error::invalid)?;
    #[cfg(target_os = "linux")]
    return json(json!({"uid":selected.uid,"gid":selected.gid}));
    #[cfg(windows)]
    {
        let _ = selected;
        json(json!({"account": ::sandbox::windows::account()?}))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, tag = "kind", rename_all = "snake_case")]
enum Permission {
    Worker {
        operation: String,
    },
    Resolve {
        interface: Requirement,
    },
    Invoke {
        interface: Requirement,
        operation: String,
    },
}

fn permits(approval: &Supervisor, input: &[u8]) -> Result<Vec<u8>> {
    json(match parse(input)? {
        Permission::Worker { operation } => {
            Requirement::new(WORKER_INTERFACE, WORKER_MAJOR, 0)
                .validate_call(&operation, "")
                .map_err(Error::invalid)?;
            approval.permits(Access::Worker(&operation))
        }
        Permission::Resolve { interface } => {
            interface.validate().map_err(Error::invalid)?;
            approval.permits(Access::Resolve(&interface))
        }
        Permission::Invoke {
            interface,
            operation,
        } => {
            interface
                .validate_call(&operation, "")
                .map_err(Error::invalid)?;
            approval.permits(Access::Invoke(&interface, &operation))
        }
    })
}

impl Deployment {
    fn approval(&self) -> Result<&Supervisor> {
        self.supervisor
            .as_ref()
            .ok_or_else(|| Error::invalid("activation required"))
    }

    fn native(&self) -> bool {
        #[cfg(feature = "host-managers")]
        {
            self.native.is_some()
        }
        #[cfg(not(feature = "host-managers"))]
        {
            false
        }
    }

    fn resources(&mut self) -> Result<Vec<u8>> {
        let mut metadata: Value = parse(&self.security.call("worker.resources", b"")?)?;
        metadata["paths"] = json!(self.security.worker.files().map(|f| f.paths()));
        let mut ops: Vec<Operation> = serde_json::from_value(metadata["operations"].take())?;
        for op in self.resources.operations() {
            if !ops.contains(&op) {
                ops.push(op);
            }
        }
        metadata["operations"] = json!(ops);
        json(metadata)
    }

    fn activate(&mut self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        let native = method == "activate_native";
        if native != self.native() {
            return Err(Error::invalid(
                "execution mode does not match the configured deployment",
            ));
        }
        #[derive(Deserialize)]
        struct Identity {
            owner: Option<String>,
            scope: String,
            #[cfg(feature = "host-managers")]
            request: security_sdk::Request,
        }
        let identity: Identity = parse(input)?;
        if identity.scope.trim().is_empty()
            || identity.scope.chars().any(char::is_control)
            || identity
                .owner
                .as_deref()
                .is_some_and(|s| s.trim().is_empty() || s.chars().any(char::is_control))
        {
            return Err(Error::invalid(
                "invalid worker identity or deployment scope",
            ));
        }
        if native && parse::<Value>(&self.resources()?)?["scope"] != identity.scope {
            return Err(Error::invalid("native approval does not cover this role"));
        }
        let result = self.security.call(method, input)?;
        let live = self
            .security
            .live
            .clone()
            .ok_or_else(|| Error::failed("missing activation"))?;
        #[cfg(feature = "host-managers")]
        if let Some(trust) = &mut self.native {
            trust.request = Some(identity.request);
        }
        let logger = self.log.logger(&live.binding().owner);
        self.supervisor = Some(Supervisor::new(live, self.refresh.clone(), logger));
        Ok(result)
    }

    fn activate_local(&mut self, input: &[u8]) -> Result<Vec<u8>> {
        use ::sandbox::{Local, Snapshot};
        use security_sdk::{EffectiveGrants, Level};
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Selection {
            owner: String,
            scope: String,
            grants: Option<EffectiveGrants>,
            #[serde(default)]
            confirmed: Vec<String>,
        }
        if self.native() || self.refresh.is_some() {
            return Err(Error::invalid(
                "local approval requires isolated in-memory supervision",
            ));
        }
        let selected: Selection = parse(input)?;
        // Match Sandbox::new for an absent snapshot. Keep the reviewed
        // mediator on all broker channels, including a local approval.
        let grants = match selected.grants {
            Some(grants) => grants,
            None => EffectiveGrants::new(Level::User, 1, vec![]).map_err(Error::invalid)?,
        };
        let local = Local::new(grants);
        let Snapshot::Isolated(snapshot) = local.snapshot() else {
            return Err(Error::invalid("expected isolated local approval"));
        };
        let activation = json(json!({
            "owner":selected.owner,"scope":selected.scope,"revision":snapshot.revision(),
            "request":{"level":snapshot.level(),"required":snapshot.operations()},
            "approved":snapshot.operations(),"confirmed":selected.confirmed
        }))?;
        let result = self.activate("activate", &activation)?;
        let live = self
            .security
            .live
            .clone()
            .ok_or_else(|| Error::failed("missing activation"))?;
        self.supervisor = Some(Supervisor::local(live, local));
        Ok(result)
    }

    fn worker(&mut self) -> Result<&mut WorkerProcess<Supervisor>> {
        #[cfg(target_os = "linux")]
        if let Some(media) = &mut self.media {
            return Ok(&mut media.worker);
        }
        self.security.worker.process()
    }

    fn spawn(&mut self, native: bool) -> Result<Vec<u8>> {
        if self.worker().is_ok() {
            return Err(Error::invalid("worker already started"));
        }
        let authority = self.approval()?.clone();
        if native != self.native() || native != (authority.level() == security_sdk::Level::Root) {
            return Err(Error::invalid(
                "execution mode does not match the approved deployment",
            ));
        }
        let peer = self
            .peer
            .as_ref()
            .ok_or_else(|| Error::invalid("trusted image callback required"))?;
        let live = self
            .security
            .live
            .as_ref()
            .ok_or_else(|| Error::invalid("activation required"))?;
        if !authority.refresh() {
            return Err(Error::failed("worker approval withdrawn"));
        }
        self.resources.check(&authority)?;
        let logger = self.log.logger(&live.binding().owner);
        let (bytes, reuse) = if native {
            #[cfg(feature = "host-managers")]
            {
                self.native
                    .as_ref()
                    .ok_or_else(Error::unsupported)?
                    .verify(peer, &authority, &logger)?
            }
            #[cfg(not(feature = "host-managers"))]
            return Err(Error::unsupported());
        } else {
            (
                peer.invoke("sandbox.image", &json(authority.status())?)?,
                self.reuse.clone(),
            )
        };
        if bytes.is_empty() {
            return Err(Error::invalid("empty verified worker image"));
        }
        let mut launch =
            self.security
                .worker
                .prepare(&bytes, live, Some(peer), authority.clone())?;
        self.resources.configure(&mut launch, peer, &authority)?;
        #[cfg(target_os = "linux")]
        if !self.resources.network.is_empty() {
            launch.resources.network = Some(self.security.worker.pinned_network(live)?);
        }
        launch.logger = logger;
        launch.reuse = reuse;
        #[cfg(target_os = "linux")]
        if self.resources.processor.is_some() || self.resources.encoder_channel.is_some() {
            self.media = Some(media::Media::spawn(launch, &self.resources, authority)?);
            return json(true);
        }
        let process = if native {
            launch.spawn_native_piped()
        } else {
            launch.spawn_piped()
        }
        .map_err(Error::failed)?;
        self.security.worker.started(live, process)
    }

    fn retire(&mut self, input: &[u8]) -> Result<Vec<u8>> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Retirement {
            report_exit: bool,
            timeout_ms: Option<u32>,
        }
        let request = if input.is_empty() {
            Retirement {
                report_exit: true,
                timeout_ms: None,
            }
        } else {
            parse(input)?
        };
        let deadline = request
            .timeout_ms
            .map(|ms| Instant::now() + Duration::from_millis(ms.into()));
        #[cfg(target_os = "linux")]
        if let Some(media) = self.media.take() {
            return media.retire(request.report_exit, deadline);
        }
        self.security.worker.retire(request.report_exit, deadline)
    }
}

impl Endpoint for Deployment {
    fn call(&mut self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        if !input.is_empty()
            && matches!(
                method,
                "resources"
                    | "spawn"
                    | "spawn_native"
                    | "refresh"
                    | "revoke"
                    | "activation"
                    | "confirm"
                    | "read"
                    | "close_input"
                    | "status"
                    | "active"
                    | "audit"
                    | "network_audit"
                    | "diagnostics"
                    | "native_account"
            )
        {
            return Err(Error::invalid("expected empty payload"));
        }
        match method {
            "select_account" => select_account(input),
            #[cfg(windows)]
            "native_account" => json(::sandbox::windows::native_account()?),
            "available" | "combinations.review" | "audit" | "check" => {
                self.security.call(method, input)
            }
            "resources" => self.resources(),
            "activate_local" => self.activate_local(input),
            "activate" | "activate_native" => self.activate(method, input),
            "spawn" | "spawn_native" => self.spawn(method == "spawn_native"),
            "diagnostics" => self.log.drain(),
            "activation" => json(self.worker()?.activation().map(|a| a.status())),
            "active" => json(self.worker()?.active()),
            "confirm" | "close_input" | "read" | "write" | "exchange" | "network_audit" => {
                self.security.call(&format!("worker.{method}"), input)
            }
            "retire" => self.retire(input),
            #[cfg(target_os = "linux")]
            m if m.starts_with("encoder.") || m == "processor.process" => self
                .media
                .as_mut()
                .ok_or_else(|| Error::invalid("media worker not started"))?
                .exchange(m, input),
            "status" => json(self.approval()?.status()),
            "permits" => permits(self.approval()?, input),
            "allows" => {
                let op: Operation = parse(input)?;
                Requirement::new(&op.interface, op.major, 0)
                    .validate_call(&op.operation, "")
                    .map_err(Error::invalid)?;
                json(
                    self.approval()?
                        .allows(&op.interface, op.major, &op.operation),
                )
            }
            "refresh" => json(self.approval()?.refresh()),
            "revoke" => {
                self.approval()?.stop();
                json(true)
            }
            _ => Err(Error::unsupported()),
        }
    }
}
