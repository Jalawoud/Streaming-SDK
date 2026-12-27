//! Host audio provider and ordered packet hooks. See audio.md for the wire format.
use crate::common::*;
use host::{
    audio::{AudioHooks, AudioPacket, AudioProvider, AudioStream},
    lifecycle::{CleanupFailure, CleanupResult},
    outcome::{Completion, Decision},
};
use serde::Deserialize;
use std::{
    io,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

#[cfg(test)]
mod tests;

const IDLE: u8 = 0;
const DATA: u8 = 1;
const FAILED: u8 = 2;
const WAIT: u8 = 3;
const EXPLICIT: u8 = 0x80;

type Packet = io::Result<Option<AudioPacket>>;

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid audio callback reply")
}

fn invoke(callback: &Peer, method: &str, input: &[u8]) -> io::Result<Vec<u8>> {
    callback.invoke(method, input).map_err(|_| invalid())
}

// Decoding failures leave the decision unset, so even an apparently successful
// output cannot silently pass a malformed or contradictory explanation.
fn decode(reply: &[u8], decision: &mut Decision) -> Packet {
    let mut outcome = Decision::default();
    let result = decode_observed(reply, &mut outcome);
    outcome
        .check_result(result.is_ok())
        .map_err(|_| invalid())?;
    *decision = outcome;
    result
}

// CheckedAudioStream must see the actual result before it diagnoses a
// contradictory decision. Malformed frames are never forwarded as packets.
pub(crate) fn decode_observed(reply: &[u8], decision: &mut Decision) -> Packet {
    let (&tag, mut bytes) = reply.split_first().ok_or_else(invalid)?;
    let outcome = if tag & EXPLICIT != 0 {
        let (size, rest) = bytes.split_first_chunk::<4>().ok_or_else(invalid)?;
        let (encoded, tail) = rest
            .split_at_checked(u32::from_le_bytes(*size) as usize)
            .ok_or_else(invalid)?;
        bytes = tail;
        serde_json::from_slice(encoded).map_err(|_| invalid())?
    } else {
        Decision::fulfilled()
    };
    let result = match tag & !EXPLICIT {
        IDLE if bytes.is_empty() => Ok(None),
        DATA if bytes.len() > 8 => {
            let (seq, data) = bytes.split_first_chunk::<8>().ok_or_else(invalid)?;
            Ok(Some(AudioPacket {
                sequence: u64::from_le_bytes(*seq),
                data: data.to_vec(),
            }))
        }
        FAILED if bytes.is_empty() => Err(io::Error::other("audio operation failed")),
        _ => return Err(invalid()),
    };
    *decision = outcome;
    result
}

fn encode(packet: &Packet, decision: Option<&Decision>) -> Result<Vec<u8>> {
    if packet
        .as_ref()
        .is_err_and(|e| e.kind() == io::ErrorKind::InvalidData)
    {
        return Err(Error::failed("invalid audio callback reply"));
    }
    if let Some(d) = decision {
        d.check_result(packet.is_ok()).map_err(Error::failed)?;
    }
    encode_observed(packet, decision)
}

pub(crate) fn encode_observed(packet: &Packet, decision: Option<&Decision>) -> Result<Vec<u8>> {
    let mut bytes = vec![match packet {
        Ok(Some(_)) => DATA,
        Ok(None) => IDLE,
        Err(_) => FAILED,
    }];
    if let Some(d) = decision.filter(|d| packet.is_err() || **d != Decision::fulfilled()) {
        bytes[0] |= EXPLICIT;
        let encoded = json(d)?;
        bytes.extend_from_slice(
            &u32::try_from(encoded.len())
                .map_err(Error::failed)?
                .to_le_bytes(),
        );
        bytes.extend_from_slice(&encoded);
    }
    if let Ok(Some(p)) = packet {
        bytes.extend_from_slice(&p.sequence.to_le_bytes());
        bytes.extend_from_slice(&p.data);
    }
    Ok(bytes)
}

struct Provider(Peer);

impl AudioProvider for Provider {
    fn open(&self, decision: &mut Decision) -> io::Result<Box<dyn AudioStream>> {
        open_stream(&self.0, decision, decode)
    }
}

type Decoder = fn(&[u8], &mut Decision) -> Packet;

pub(crate) fn open_stream(
    peer: &Peer,
    decision: &mut Decision,
    decoder: Decoder,
) -> io::Result<Box<dyn AudioStream>> {
    let response = invoke(peer, "audio.open", &[])?;
    if decode(&response, decision)?.is_some() {
        *decision = Decision::default();
        return Err(invalid());
    }
    Ok(Box::new(Stream(peer.clone(), decoder)))
}

struct Stream(Peer, Decoder);

impl AudioStream for Stream {
    fn next_packet(&mut self, timeout: Duration, decision: &mut Decision) -> Packet {
        let wait = u64::try_from(timeout.as_nanos()).map_err(|_| invalid())?;
        let response = invoke(&self.0, "audio.next_packet", &wait.to_le_bytes())?;
        (self.1)(&response, decision)
    }

    fn cleanup(&mut self) -> CleanupResult {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Report {
            reason: String,
            audit_id: Option<u64>,
        }
        let reply = invoke(&self.0, "audio.cleanup", &[])
            .map_err(|_| CleanupFailure::new("Audio cleanup callback failed"))?;
        if reply.is_empty() {
            return Ok(());
        }
        let report: Report = serde_json::from_slice(&reply)
            .map_err(|_| CleanupFailure::new("Invalid audio cleanup report"))?;
        let mut failure = CleanupFailure::new(report.reason);
        if let Some(id) = report.audit_id {
            failure = failure.with_audit_id(id);
        }
        Err(failure)
    }
}

struct Hook {
    name: String,
    enabled: Arc<AtomicBool>,
}

impl Hook {
    fn install(&self, stack: &mut AudioHooks, callback: Peer) {
        let mut group = AudioHooks::default();
        let gate = self.enabled.clone();
        let before = format!("audio.{}.before", self.name);
        let after = format!("audio.{}.after", self.name);
        group.push_named(&self.name, move |timeout, next, decision| {
            let nanos = u64::try_from(timeout.as_nanos()).map_err(|_| invalid())?;
            let request = invoke(&callback, &before, &nanos.to_le_bytes())?;
            let wait = match request.as_slice() {
                [] => timeout,
                [WAIT, bytes @ ..] => Duration::from_nanos(u64::from_le_bytes(
                    bytes.try_into().map_err(|_| invalid())?,
                ))
                .min(timeout),
                _ => return decode(&request, decision),
            };
            let result = next.call(wait);
            let observed = encode(&result, None).map_err(|_| invalid())?;
            let response = invoke(&callback, &after, &observed)?;
            if response.is_empty() {
                return result;
            }
            let replacement = decode(&response, decision);
            if let (Ok(Some(a)), Ok(Some(b))) = (&result, &replacement)
                && (a.sequence != b.sequence || a.data.len() != b.data.len())
            {
                *decision = Decision::default();
                return Err(invalid());
            }
            // A bare in-place edit declares no new outcome. Let the SDK
            // inherit the inner decision, including a degradation or fallback.
            // A changed result (e.g. idle to packet) still needs an explanation.
            if response[0] & EXPLICIT == 0 && replacement.is_ok() {
                *decision = Decision::default();
            }
            replacement
        });
        group.guard(move || gate.load(Ordering::Relaxed));
        stack.append(group);
    }
}

struct Audio {
    provider: Provider,
    hooks: Vec<Hook>,
    stream: Option<Box<dyn AudioStream>>,
}

impl Drop for Audio {
    fn drop(&mut self) {
        if let Some(mut stream) = self.stream.take() {
            let _ = stream.cleanup();
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    #[serde(default)]
    hooks: Vec<String>,
}

pub fn open(config: &[u8], peer: Option<Peer>) -> Result<Box<dyn Endpoint>> {
    let peer = peer.ok_or_else(|| Error::invalid("audio provider callback required"))?;

    let config: Config = parse(config)?;
    // The SDK dispatches nested continuations recursively.
    if config.hooks.len() > 32 {
        return Err(Error::invalid("too many audio hooks"));
    }
    let mut hooks: Vec<Hook> = Vec::new();
    for name in config.hooks {
        if name.is_empty()
            || name.len() > 64
            || !name
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
            || hooks.iter().any(|hook| hook.name == name)
        {
            return Err(Error::invalid("invalid or duplicate audio hook name"));
        }
        hooks.push(Hook {
            name,
            enabled: Arc::new(AtomicBool::new(true)),
        });
    }
    Ok(Box::new(Audio {
        provider: Provider(peer),
        hooks,
        stream: None,
    }))
}

impl Endpoint for Audio {
    fn call(&mut self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        match method {
            "open" => {
                if !input.is_empty() || self.stream.is_some() {
                    return Err(Error::invalid(
                        "audio.open expects no input and a closed stream",
                    ));
                }
                let Completion { result, decision } = Completion::run(|d| self.provider.open(d));
                let status = result.map(|stream| {
                    let mut stack = AudioHooks::default();
                    for hook in &self.hooks {
                        hook.install(&mut stack, self.provider.0.clone());
                    }
                    self.stream = Some(Box::new(stack.wrap(stream)));
                    None
                });
                encode(&status, Some(&decision))
            }
            "next_packet" => {
                let nanos = u64::from_le_bytes(
                    input
                        .try_into()
                        .map_err(|_| Error::invalid("expected u64 timeout in ns"))?,
                );
                let stream = self
                    .stream
                    .as_mut()
                    .ok_or_else(|| Error::invalid("audio stream is closed"))?;
                let reply = Completion::run(|d| stream.next_packet(Duration::from_nanos(nanos), d));
                encode(&reply.result, Some(&reply.decision))
            }
            "set_enabled" => {
                #[derive(Deserialize)]
                #[serde(deny_unknown_fields)]
                struct Update {
                    name: String,
                    enabled: bool,
                }
                let update: Update = parse(input)?;
                let hook = self
                    .hooks
                    .iter()
                    .find(|h| h.name == update.name)
                    .ok_or_else(|| Error::invalid("unknown audio hook"))?;
                hook.enabled.store(update.enabled, Ordering::Relaxed);
                Ok(vec![])
            }
            "cleanup" => {
                if !input.is_empty() {
                    return Err(Error::invalid("cleanup takes no input"));
                }
                let mut stream = self
                    .stream
                    .take()
                    .ok_or_else(|| Error::invalid("audio stream is closed"))?;
                match stream.cleanup() {
                    Ok(()) => Ok(vec![]),
                    Err(f) => {
                        json(serde_json::json!({"reason":f.reason(), "audit_id":f.audit_id()}))
                    }
                }
            }
            _ => Err(Error::unsupported()),
        }
    }
}
