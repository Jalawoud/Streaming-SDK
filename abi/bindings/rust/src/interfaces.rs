//! Typed calls, one-shot workers and raw providers over the C ABI.
//! The SDK owns registration, stdio framing, call scope and warning delivery.
use crate::{Endpoint, Error, Result, catalog as api, scoped};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::cell::RefCell;

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[non_exhaustive]
pub enum InterfaceError {
    Denied,
    MissingProvider,
    IncompatibleVersion,
    UnknownOperation,
    InvalidContract,
    InvalidPayload,
    LimitExceeded,
    Busy,
    Unavailable,
    ProviderFailed,
}

impl InterfaceError {
    /// The SDK supplies a log-safe reason. Never copy peer data into diagnostics.
    pub fn reason(self) -> String {
        Endpoint::open(api::DOMAIN_INTERFACES, b"")
            .and_then(|mut e| e.call_json(api::METHOD_INTERFACES_ERROR_REASON, &self))
            .unwrap_or_else(|_| "The interface diagnostic is unavailable".into())
    }
}

impl std::fmt::Display for InterfaceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "plugin interface: {self:?}")
    }
}
impl std::error::Error for InterfaceError {}

pub type Reply<T> = std::result::Result<T, InterfaceError>;
pub type ReportedCall<T> = Reply<Completion<Reply<T>>>;

#[derive(Debug, Serialize, Deserialize)]
pub struct Completion<T> {
    pub result: T,
    pub decision: Decision,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Decision(Value);

fn diagnostics() -> Result<Endpoint> {
    Endpoint::open(api::DOMAIN_DIAGNOSTICS, br#"{"sink":"worker"}"#)
}

impl Decision {
    pub fn fulfilled() -> Result<Self> {
        diagnostics()?.call_json_empty(api::METHOD_DIAGNOSTICS_OUTCOME_FULFILLED)
    }

    /// Validate against the independently observed operation result.
    pub fn check_result(&self, success: bool) -> Result<()> {
        diagnostics()?.call_json::<Self>(
            api::METHOD_DIAGNOSTICS_OUTCOME_CHECK,
            &json!({"decision":self, "success":success}),
        )?;
        Ok(())
    }

    /// Preserve the complete SDK explanation and any original audit ID.
    pub fn explanation(&self) -> Option<&Value> {
        self.0.get("explanation")
    }
}

#[derive(Serialize)]
pub enum FailureAction {
    FailOperation,
    UseFallback,
    Degrade,
}

#[derive(Serialize)]
pub struct Warning<'a> {
    pub operation: &'a str,
    pub warning: &'a str,
    pub reason: &'a str,
    pub outcome: &'a str,
    pub action: FailureAction,
    pub audit_id: Option<u64>,
}

impl Warning<'_> {
    /// Carry the warning in a callback completion. The SDK logs it once
    /// when accepting that completion, even if delivery subsequently fails.
    pub fn decision(&self) -> Result<Decision> {
        diagnostics()?.call_json(api::METHOD_DIAGNOSTICS_OUTCOME_CARRY, self)
    }

    /// Send a standalone diagnostic, e.g. a cleanup warning.
    pub fn record(&self) -> Result<()> {
        diagnostics()?.call_json(api::METHOD_DIAGNOSTICS_LOG, self)
    }
}

#[derive(Serialize)]
pub struct Requirement<'a> {
    pub id: &'a str,
    pub major: u16,
    pub min_minor: u16,
}

impl<'a> Requirement<'a> {
    pub fn new(id: &'a str, major: u16, min_minor: u16) -> Self {
        Self {
            id,
            major,
            min_minor,
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Descriptor {
    pub id: String,
    pub major: u16,
    pub minor: u16,
    pub client_crate: Option<String>,
    pub operations: Vec<String>,
}

/// One-shot worker. Only use stdio when the host reserved it for broker RPC.
pub struct Worker(RefCell<Endpoint>);

impl Worker {
    pub fn stdio() -> Result<Self> {
        Endpoint::open(api::DOMAIN_INTERFACES, br#"{"channel":"stdio"}"#)
            .map(|endpoint| Self(RefCell::new(endpoint)))
    }

    /// Run once. Check the returned result before choosing the process exit status.
    pub fn run(run: impl FnOnce(&Self) -> Result<Completion<bool>>) -> Result<Completion<bool>> {
        let mut run = Some(run);
        scoped::with_peer(
            |method, _| {
                if method != "worker.run" {
                    return Err(Error::invalid("unexpected worker callback"));
                }
                let run = run
                    .take()
                    .ok_or_else(|| Error::invalid("worker already ran"))?;
                serde_json::to_vec(&run(&Self::stdio()?)?)
                    .map_err(|_| Error::invalid("invalid worker completion"))
            },
            |peer| {
                Endpoint::open_with(api::DOMAIN_STATE, br#"{"channel":"worker"}"#, peer)?
                    .call_json_empty(api::METHOD_STATE_WORKER_RUN)
            },
        )
    }

    pub fn supports_reported_invocation(&self) -> Result<bool> {
        Endpoint::open(api::DOMAIN_STATE, br#"{"channel":"stdio"}"#)?
            .call_json_empty(api::METHOD_STATE_WORKER_SUPPORTS_REPORTED_INVOCATION)
    }

    pub fn resolve(&self, requirement: &Requirement) -> Reply<Descriptor> {
        self.request(api::METHOD_INTERFACES_RESOLVE, requirement)
    }

    fn request<T: DeserializeOwned>(&self, method: &str, input: &impl Serialize) -> Reply<T> {
        let mut endpoint = self.0.try_borrow_mut().map_err(|_| InterfaceError::Busy)?;
        endpoint
            .call_json(method, input)
            .map_err(|_| InterfaceError::Unavailable)?
    }
}

// Preserve the caller's exact JSON spelling on the worker channel. The C
// operations validate the route, serialized payload bound and host grants.
fn invocation(interface: &Requirement, operation: &str, input: &impl Serialize) -> Reply<Value> {
    let input = serde_json::to_string(input).map_err(|_| InterfaceError::InvalidPayload)?;
    Ok(json!({"interface": interface, "operation": operation, "input": input}))
}

fn decode<T: DeserializeOwned>(text: &str) -> Reply<T> {
    serde_json::from_str(text).map_err(|_| InterfaceError::InvalidPayload)
}

pub fn call<T: DeserializeOwned>(
    worker: &Worker,
    interface: &Requirement,
    operation: &str,
    input: &impl Serialize,
) -> Reply<T> {
    let payload: String = worker.request(
        api::METHOD_INTERFACES_INVOKE_RAW,
        &invocation(interface, operation, input)?,
    )?;
    decode(&payload)
}

pub fn call_reported<T: DeserializeOwned>(
    worker: &Worker,
    interface: &Requirement,
    operation: &str,
    input: &impl Serialize,
) -> ReportedCall<T> {
    let reply: Completion<Reply<String>> = worker.request(
        api::METHOD_INTERFACES_INVOKE_REPORTED_RAW,
        &invocation(interface, operation, input)?,
    )?;
    Ok(Completion {
        result: match reply.result {
            Ok(text) => Ok(decode(&text)?),
            Err(error) => Err(error),
        },
        decision: reply.decision,
    })
}

/// The host supplies the caller. Decode the exact payload against the
/// operation's own schema, including duplicate or unknown field checks.
#[derive(Deserialize)]
pub struct Invocation {
    pub caller: String,
    pub operation: String,
    #[serde(rename = "input")]
    pub payload: String,
}

impl Invocation {
    pub fn decode<T: DeserializeOwned>(&self) -> Reply<T> {
        let mut endpoint =
            Endpoint::open(api::DOMAIN_INTERFACES, b"").map_err(|_| InterfaceError::Unavailable)?;
        // The C SDK bounds and validates the invocation. Deserialize T from
        // the original text because a normalized object loses duplicate keys.
        endpoint
            .call_json::<Value>(
                api::METHOD_INTERFACES_WORKER_DECODE,
                &json!({"caller":self.caller, "operation":self.operation, "payload":self.payload}),
            )
            .map_err(|_| InterfaceError::InvalidPayload)?;
        decode(&self.payload)
    }
}

pub fn encode(value: &impl Serialize) -> Reply<String> {
    Endpoint::open(api::DOMAIN_INTERFACES, b"")
        .map_err(|_| InterfaceError::Unavailable)?
        .call_json(api::METHOD_INTERFACES_WORKER_ENCODE, value)
        .map_err(|_| InterfaceError::InvalidPayload)
}

#[derive(Debug, Serialize)]
pub struct ProviderReply {
    pub result: Reply<String>,
    pub decision: Decision,
    /// Set this when the typed operation can fail inside an encoded Ok reply.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub observed_success: Option<bool>,
}

/// Serve one descriptor on a dedicated worker's stdio until the host closes it.
pub fn publish(
    descriptor: Descriptor,
    mut handler: impl FnMut(Invocation) -> Result<ProviderReply>,
) -> Result<()> {
    scoped::with_peer(
        |method, data| {
            if method != "provider.call_raw" {
                return Err(Error::invalid("unexpected provider callback"));
            }
            let request = crate::decode_json(data)?;
            serde_json::to_vec(&handler(request)?)
                .map_err(|_| Error::invalid("invalid provider completion"))
        },
        |peer| {
            Endpoint::open_with(api::DOMAIN_INTERFACES, b"", peer)?
                .call_json(api::METHOD_INTERFACES_PROVIDER_SERVE_RAW, &descriptor)
        },
    )
}
