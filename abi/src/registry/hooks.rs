//! Encoder wrappers run on the video worker. Only borrowed frames may escape
//! in callbacks. No continuation or resource pointer crosses a serialized field.
use super::*;
use host::{
    encoder::{EncoderFrame, EncoderHooks},
    lifecycle::{CleanupFailure, ProviderContext},
    logging::{FailureAction, Warning},
    outcome::Decision as Outcome,
};

pub(super) type Pins = std::collections::BTreeMap<String, Resource>;

type Output = Option<Vec<AccessUnit>>;

fn unpack(mut input: &[u8]) -> Result<Output> {
    let mut units = Vec::new();
    while !input.is_empty() {
        if units.len() >= 256 {
            return Err(Error::invalid("too many encoder units"));
        }
        let (size, body) = input
            .split_first_chunk::<8>()
            .ok_or_else(|| Error::invalid("missing unit size"))?;
        let size = usize::try_from(u64::from_le_bytes(*size)).map_err(Error::invalid)?;
        let (data, tail) = body
            .split_at_checked(size)
            .ok_or_else(|| Error::invalid("short access unit"))?;
        let Ok(DrainResult::Output(unit)) = media::decode_output(data) else {
            return Err(Error::invalid("expected an access unit"));
        };
        if unit.bytes.is_empty() {
            return Err(Error::invalid("empty access unit"));
        }
        units.push(unit);
        input = tail;
    }
    Ok((!units.is_empty()).then_some(units))
}

fn explain(logger: &Logger, d: &mut Outcome, warning: Warning, success: bool) -> Result<()> {
    let validated = Outcome::with_explanation(warning.clone());
    validated.check_result(success).map_err(Error::invalid)?;
    *d = Outcome::explained(logger, warning);
    Ok(())
}

// Explicit replacement, fallback or failure carries the decision alongside
// the media. A pending or malformed decision never counts as a new result.
fn changed(input: &[u8], logger: &Logger, d: &mut Outcome) -> Result<ProviderResult<Output>> {
    let Some(n) = input.iter().take(8193).position(|b| *b == b'\n') else {
        return Err(Error::invalid("missing decision"));
    };
    let decision: Outcome = parse(&input[..n])?;
    let bytes = &input[n + 1..];
    decision.validate().map_err(Error::invalid)?;
    match decision.explanation() {
        Some(w) if w.action == FailureAction::FailOperation => {
            if !bytes.is_empty() {
                return Err(Error::invalid("failed hook returned data"));
            }
            explain(logger, d, w.clone(), false)?;
            Ok(Err("encoder hook failed".into()))
        }
        _ => {
            let output = unpack(bytes)?;
            if let Some(w) = decision.explanation() {
                explain(logger, d, w.clone(), true)?;
            } else {
                *d = decision;
            }
            Ok(Ok(output))
        }
    }
}

fn failure(logger: &Logger, decision: &mut Outcome) -> ProviderResult<Output> {
    *decision = Outcome::explained(
        logger,
        Warning::new(
            "Encoder hook unavailable",
            "The peer failed or returned an invalid response",
            "The host does not use the output of this operation.",
        )
        .for_operation("encoder.hook", FailureAction::FailOperation),
    );
    Err("invalid encoder hook reply".into())
}

fn replacement(frame: &EncoderFrame, packet: &[u8], pins: &Pins) -> Result<EncoderFrame> {
    let replacement = media::decode_frame_with(packet, |slot, kind| {
        pins.get(slot)
            .filter(|r| r.kind() == kind)
            .cloned()
            .ok_or_else(|| Error::invalid("unapproved hook resource"))
    })?;
    if frame.kind() != replacement.kind()
        || frame.dimensions() != replacement.dimensions()
        || frame.sequence() != replacement.sequence()
        || frame.timestamp_ns() != replacement.timestamp_ns()
    {
        return Err(Error::invalid("hook replacement changed frame identity"));
    }
    Ok(replacement)
}

pub(super) fn prepare(
    peer: Peer,
    context: &ProviderContext,
    config: &EncoderConfig,
    pins: Pins,
) -> ProviderResult<EncoderHooks> {
    let pins = Arc::new(pins);
    let cleanup = peer.clone();
    context.defer_cleanup(move || {
        cleanup
            .invoke("registry.hooks.close", b"")
            .and_then(|b| parse::<()>(&b))
            .map_err(|_| CleanupFailure::new("Encoder hook cleanup was not acknowledged"))
    });
    let names: Vec<String> = parse(&crate::state::context::run_named(
        &peer,
        "registry.hooks.open",
        &json(config)?,
        context,
    )?)?;
    if names.len() > 32 {
        return Err("too many encoder hooks".into());
    }
    let mut hooks = EncoderHooks::default();
    for (index, name) in names.iter().enumerate() {
        if !valid_backend_id(name) || names[..index].contains(name) {
            return Err("invalid or repeated encoder hook".into());
        }
        let logger = context.logger().clone();
        let peer = peer.clone();
        let pins = pins.clone();
        let before = format!("registry.hook.{name}.before");
        let after = format!("registry.hook.{name}.after");
        hooks.push_named(name, move |frame, next, d| {
            let reject = |d: &mut Outcome| failure(&logger, d);
            let Ok(reply) = media::invoke_frame(&peer, &before, &frame) else {
                return reject(d);
            };
            let frame = match reply.as_slice() {
                [] => frame,
                [1, bytes @ ..] => match replacement(&frame, bytes, &pins) {
                    Ok(f) => f,
                    Err(_) => return reject(d),
                },
                [2, bytes @ ..] => return changed(bytes, &logger, d).unwrap_or_else(|_| reject(d)),
                _ => return reject(d),
            };
            let (packet, downstream) = match next.call(frame) {
                Err(error) => (vec![1], Err(error)),
                Ok(value) => {
                    let mut packet = vec![0];
                    if let Some(value) = value {
                        // The wire header includes sequence, timestamp and coding metadata.
                        let Ok(body) = units(value) else {
                            return reject(d);
                        };
                        packet.extend_from_slice(&body);
                    }
                    (packet, Ok(()))
                }
            };
            let Ok(reply) = peer.invoke(&after, &packet) else {
                return reject(d);
            };
            match reply.as_slice() {
                [] => downstream.and_then(|()| unpack(&packet[1..]).map_err(Into::into)),
                [2, bytes @ ..] => changed(bytes, &logger, d).unwrap_or_else(|_| reject(d)),
                _ => reject(d),
            }
        });
    }
    Ok(hooks)
}
