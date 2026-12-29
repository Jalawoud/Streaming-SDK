//! A trusted application can bind a separately authenticated media callback
//! to one message-only method. It cannot lend its management channel. The
//! target is dedicated to this activation and has *no* broker capabilities.
use super::*;
use serde::{Deserialize, Serialize};
const MAX_MESSAGE: usize = 8192;

/// Construct only from the verified installation on a private launch channel.
/// The application must also pin its session and retire this port before
/// releasing that activation. Never deserialize this from a worker message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MessageIdentity {
    pub id: String,
    pub contract: String,
    pub release: Option<String>,
    pub image_sha256: [u8; 32],
    pub activation: u64,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Grant {
    id: String,
    contract: String,
    release: Option<String>,
    image_sha256: String,
    interface: String,
    major: u16,
    #[serde(default)]
    min_minor: u16,
    method: String,
}

impl Grant {
    fn api(&self) -> Requirement {
        Requirement::new(&self.interface, self.major, self.min_minor)
    }

    fn matches(&self, identity: &MessageIdentity) -> bool {
        identity.activation != 0
            && identity.id == self.id
            && identity.contract == self.contract
            && identity.release == self.release
            && self.image_sha256 == data_hex(&identity.image_sha256)
    }
}

fn data_hex(digest: &[u8; 32]) -> String {
    use std::fmt::Write;
    let mut hex = String::with_capacity(64);
    for value in digest {
        write!(&mut hex, "{value:02x}").unwrap();
    }
    hex
}

pub(crate) fn validate(
    ports: &[Grant],
    units: &[Unit],
    topics: &[review::Topic],
) -> Result<(), Error> {
    let mut sources = BTreeSet::new();
    let mut destinations = BTreeSet::new();
    for port in ports {
        let api = port.api();
        api.validate_call(&port.method, "")?;
        Requirement::new(&port.id, 1, 0).validate()?;
        let (contract, version) = port
            .contract
            .split_once('/')
            .ok_or(Fault::InvalidContract)?;
        Requirement::new(contract, version.parse()?, 0).validate()?;
        let target = units
            .iter()
            .find(|unit| {
                unit.members.len() == 1
                    && unit.expected.id == api.id
                    && unit.expected.major == api.major
                    && unit.expected.minor >= api.min_minor
            })
            .ok_or("a message port requires one dedicated, compatible target")?;
        let member = &target.members[0];
        let key = (api.id.clone(), api.major);
        if port.id == "application"
            || port.id.starts_with("trust-unit.")
            || port.image_sha256.len() != 64
            || !port
                .image_sha256
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            || port
                .release
                .as_ref()
                .is_some_and(|r| r.is_empty() || r.len() > 128 || r.chars().any(char::is_control))
            || !sources.insert(&port.id)
            || !destinations.insert(key.clone())
            || units.iter().any(|u| {
                u.members.iter().any(|m| m.id == port.id) || u.peer_interfaces.contains(&key)
            })
            || topics
                .iter()
                .any(|topic| topic.active.as_deref() == Some(member.id.as_str()))
            || !member.entries.contains(&port.method)
            || !member.approval.mediator.grants().operations().is_empty()
            || target.data.send_file_data
            || target.data.receive_file_data
            || !target.deferred.is_empty()
            || !target.files.operations().is_empty()
        {
            return Err("a message port needs an exclusive caller, selected method and a worker with no additional authority".into());
        }
    }
    Ok(())
}

pub(super) struct Port {
    grant: Grant,
    claimed: AtomicBool,
}

impl From<Grant> for Port {
    fn from(grant: Grant) -> Self {
        Self {
            grant,
            claimed: AtomicBool::new(false),
        }
    }
}

/// Private control messages for one authenticated external activation.
/// There is no target argument, caller argument or ambient resource access.
/// Dropping a port revokes the target even if the Group remains alive.
pub struct MessagePort {
    registry: Weak<Registry>,
    identity: MessageIdentity,
    lease: Lease,
    caller: Mediator,
    api: Requirement,
    minor: u16,
    method: String,
}

impl Group {
    /// Called by the owning application after matching verified bytes, role,
    /// version, session and source approval to this runtime activation.
    pub fn message_port(&self, identity: MessageIdentity) -> Answer<MessagePort> {
        let slot = self
            .0
            .ports
            .iter()
            .find(|p| p.grant.matches(&identity))
            .ok_or(Fault::Denied)?;
        let api = slot.grant.api();
        let route = self.0.route(&api)?;
        let lease = self.0.peers[route.index].endpoint.lease.clone();
        if lease.closing.load(Ordering::Acquire) || !lease.refresh() {
            return Err(Fault::Unavailable);
        }
        let grant = op(&api, &slot.grant.method);
        let mut policy = Policy::default();
        policy.register(grant.clone(), Access::UserOnly)?;
        let scope = review::fingerprint(
            &serde_json::to_vec(&(
                &identity,
                &slot.grant,
                &lease.actor.binding().scope,
                nonce()?,
            ))
            .map_err(|_| Fault::InvalidContract)?,
        );
        let caller = policy.activate(
            Binding {
                owner: identity.id.clone(),
                revision: identity.activation,
                scope,
            },
            &Request {
                required: vec![grant.clone()],
                ..Default::default()
            },
            vec![grant],
        )?;
        if slot.claimed.swap(true, Ordering::AcqRel) {
            return Err(Fault::Denied);
        }
        Ok(MessagePort {
            registry: Arc::downgrade(&self.0),
            identity,
            lease,
            caller,
            api,
            minor: route.descriptor.minor,
            method: slot.grant.method.clone(),
        })
    }
}

impl Registry {
    pub(super) fn dedicated(&self, api: &Requirement) -> bool {
        self.ports
            .iter()
            .any(|v| v.grant.interface == api.id && v.grant.major == api.major)
    }
}

impl MessagePort {
    pub fn identity(&self) -> &MessageIdentity {
        &self.identity
    }
    /// The target API, major, negotiated minor and only approved method.
    pub fn descriptor(&self) -> (&str, u16, u16, &str) {
        (&self.api.id, self.api.major, self.minor, &self.method)
    }
    pub fn active(&self) -> bool {
        !self.lease.closing.load(Ordering::Acquire) && self.caller.active() && self.lease.active()
    }

    /// Bounded submission. Never waits for a callback or a queue slot.
    pub fn submit(&self, payload: &str, timeout: Duration) -> Answer<Pending> {
        if !self.active() {
            return Err(Fault::Unavailable);
        }
        if payload.len() > MAX_MESSAGE {
            return Err(Fault::LimitExceeded);
        }
        if timeout.is_zero() || timeout > MAX_WAIT {
            return Err(Fault::InvalidContract);
        }
        serde_json::from_str::<serde_json::Value>(payload).map_err(|_| Fault::InvalidPayload)?;
        let registry = self.registry.upgrade().ok_or(Fault::Unavailable)?;
        let route = registry.route(&self.api)?;
        let operation = op(&self.api, &self.method);
        let origin = CallChain::start(Principal::reviewed(&self.caller));
        if origin.check(&self.caller.binding().scope, &operation, Access::UserOnly)
            != streaming_security::Decision::Granted
        {
            return Err(Fault::Denied);
        }
        let mut pending = registry.submit(
            route,
            operation,
            payload,
            Some(origin),
            Ticket {
                until: Instant::now() + timeout,
                cancelled: Arc::default(),
            },
        )?;
        pending.max_response = MAX_MESSAGE;
        Ok(pending)
    }
    pub fn revoke(&self) {
        self.caller.revoke();
        self.lease.stop();
    }
}

impl Drop for MessagePort {
    fn drop(&mut self) {
        self.revoke();
    }
}
