//! Keep the portable status independent of the transport status. Only a
//! confirmed success has a value, even for an explicitly empty output.
use super::*;
use serde::de::DeserializeOwned;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Cause {
    reason: String,
    effect: String,
    audit_id: Option<u64>,
}

impl From<vs::Diagnostic> for Cause {
    fn from(d: vs::Diagnostic) -> Self {
        Self {
            reason: d.reason,
            effect: d.effect,
            audit_id: d.audit_id,
        }
    }
}
impl From<Cause> for vs::Diagnostic {
    fn from(d: Cause) -> Self {
        let diagnostic = Self::new(d.reason, d.effect);
        if let Some(id) = d.audit_id {
            diagnostic.with_audit_id(id)
        } else {
            diagnostic
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Decision<T> {
    Fulfilled { value: T },
    Fallback { value: T, diagnostic: Cause },
    Degraded { value: T, diagnostic: Cause },
    Failure { status: i32, diagnostic: Cause },
}

impl<T> From<vs::Reply<T>> for Decision<T> {
    fn from(reply: vs::Reply<T>) -> Self {
        match reply {
            Ok(vs::Completion { value, outcome }) => match outcome {
                vs::Outcome::Fulfilled => Self::Fulfilled { value },
                vs::Outcome::Fallback(d) => Self::Fallback {
                    value,
                    diagnostic: d.into(),
                },
                vs::Outcome::Degraded(d) => Self::Degraded {
                    value,
                    diagnostic: d.into(),
                },
            },
            Err(error) => Self::Failure {
                status: error.status as i32,
                diagnostic: error.diagnostic.into(),
            },
        }
    }
}

pub(super) fn invalid(_: impl std::fmt::Display) -> vs::Error {
    vs::Error::new(
        vs::Status::Contract,
        "Invalid portable callback reply",
        "The host cannot rely on this result",
    )
}

fn violation(input: &[u8]) -> vs::Error {
    // Preserve only a parseable receipt when a missing explanation, bad
    // output length or unknown disposition invalidates the entire reply.
    #[derive(Deserialize)]
    struct Envelope {
        diagnostic: Receipt,
    }
    #[derive(Deserialize)]
    struct Receipt {
        audit_id: u64,
    }
    let error = invalid("outcome");
    match parse::<Envelope>(input) {
        Ok(envelope) => error.with_audit_id(envelope.diagnostic.audit_id),
        Err(_) => error,
    }
}

pub(super) fn decode<T: DeserializeOwned>(input: &[u8]) -> vs::Reply<T> {
    Ok(
        match parse::<Decision<T>>(input).map_err(|_| violation(input))? {
            Decision::Fulfilled { value } => vs::Completion::fulfilled(value),
            Decision::Fallback { value, diagnostic } => vs::Completion {
                value,
                outcome: vs::Outcome::Fallback(diagnostic.into()),
            },
            Decision::Degraded { value, diagnostic } => vs::Completion {
                value,
                outcome: vs::Outcome::Degraded(diagnostic.into()),
            },
            Decision::Failure { status, diagnostic } => {
                return Err(vs::Error {
                    status: status.try_into().map_err(|_| violation(input))?,
                    diagnostic: diagnostic.into(),
                });
            }
        },
    )
}

pub(super) fn warn(logger: &Logger, operation: &str, action: FailureAction, d: &vs::Diagnostic) {
    // Bound only the logger's combined legacy message. Preserve the complete
    // diagnostic and audit ID in the result even when logging fails.
    fn bounded(s: &str) -> &str {
        let s = s.trim();
        &s[..s.floor_char_boundary(210)]
    }
    let mut warning = Warning::new(
        "Portable plugin operation changed",
        bounded(&d.reason),
        bounded(&d.effect),
    )
    .for_operation(operation, action);
    warning.audit_id = d.audit_id;
    let _ = logger.record_warning(warning);
}

pub(crate) fn report<T>(logger: &Logger, operation: &str, reply: &vs::Reply<T>) {
    let (action, d) = match reply {
        Ok(completion) => match &completion.outcome {
            vs::Outcome::Fulfilled => return,
            vs::Outcome::Fallback(d) => (FailureAction::UseFallback, d),
            vs::Outcome::Degraded(d) => (FailureAction::Degrade, d),
        },
        Err(e) => (FailureAction::FailOperation, &e.diagnostic),
    };
    warn(logger, operation, action, d);
}

pub(super) fn split(input: &[u8]) -> Result<(&[u8], &[u8])> {
    let end = input
        .iter()
        .take(8193)
        .position(|&c| c == b'\n')
        .ok_or_else(|| Error::invalid("Expected a portable JSON line up to 8192 bytes"))?;
    Ok((&input[..end], &input[end + 1..]))
}

fn packet(header: impl Serialize, data: &[u8]) -> Result<Vec<u8>> {
    let mut output = json(header)?;
    output.reserve(1 + data.len());
    output.push(b'\n');
    output.extend_from_slice(data);
    Ok(output)
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Call {
    interface: String,
    major: u32,
    operation: String,
    capacity: usize,
}

/// Common framing for a plugin invocation and for a scoped host service.
pub(super) fn invoke(
    input: &[u8],
    dispatch: impl FnOnce(vs::Request<'_>, &mut [u8]) -> vs::Reply<usize>,
) -> Result<Vec<u8>> {
    let (header, data) = split(input)?;
    let call: Call = parse(header)?;
    let request = vs::Request::new(&call.interface, call.major, &call.operation, data);
    let mut out = Vec::new();
    let reply = if call.capacity > ffi::VS_MAX_BYTES || data.len() > ffi::VS_MAX_BYTES {
        Err(vs::Error::new(
            vs::Status::Limit,
            "Call buffers exceeded the ABI limit",
            "The operation was not dispatched",
        ))
    } else {
        out.resize(call.capacity, 0);
        dispatch(request, &mut out)
    };
    let written = reply.as_ref().map(|r| r.value).unwrap_or(0);
    let body = out
        .get(..written)
        .ok_or_else(|| Error::failed("Invalid portable reply length"))?;
    packet(Decision::from(reply), body)
}

pub(super) fn forward(
    peer: &Peer,
    method: &str,
    request: vs::Request<'_>,
    output: &mut [u8],
) -> vs::Reply<usize> {
    let call = Call {
        interface: request.interface_id.into(),
        major: request.major,
        operation: request.operation.into(),
        capacity: output.len(),
    };
    let input = packet(call, request.data).map_err(invalid)?;
    let reply = peer.invoke(method, &input).map_err(invalid)?;
    let (header, body) = split(&reply).map_err(invalid)?;
    let result = decode::<usize>(header)?;
    if body.len() != result.value || body.len() > output.len() {
        return Err(violation(header));
    }
    output[..body.len()].copy_from_slice(body);
    Ok(result)
}
