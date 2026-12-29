//! Dispatch a single validated session hook on the endpoint's owning thread.
//! The caller owns scheduling, protocol grants and delivery of proposals.
use super::*;
use streaming_client_plugins::{
    native::{
        Context,
        hooks::{Arrival, Clock, Counters, Decoded, Loaded, Presentation, Proposal},
    },
    routes::Call,
};

const MESSAGE_MAX: usize = 65_500;
// Match runtime/src/control/routes.rs, including hex and envelope space.
const PROPOSAL_MAX: usize = 2_200_000;

// Decode into the provider crate's checked C records. No pointer, padding or
// platform-dependent field sizes form part of the operation payload.
#[derive(Deserialize)]
#[serde(remote = "Arrival", deny_unknown_fields)]
struct ArrivalFields {
    frame: u32,
    rtp: u32,
    bytes: u32,
    idr: u32,
    rtt_ms: u32,
    variance_ms: u32,
    first_us: u64,
    assembled_us: u64,
}
#[derive(Deserialize)]
struct ArrivalArg(usize, #[serde(with = "ArrivalFields")] Arrival);

#[derive(Deserialize)]
#[serde(remote = "Decoded", deny_unknown_fields)]
struct DecodedFields {
    frame: u32,
    rtp: u32,
    submitted_us: u64,
    output_us: u64,
}
#[derive(Deserialize)]
struct DecodedArg(usize, #[serde(with = "DecodedFields")] Decoded);

#[derive(Deserialize)]
#[serde(remote = "Clock", deny_unknown_fields)]
struct ClockFields {
    position: u64,
    time_us: u64,
    rate: u32,
    discontinuity: u32,
}
#[derive(Deserialize)]
struct ClockArg(usize, #[serde(with = "ClockFields")] Clock);

#[derive(Deserialize)]
#[serde(remote = "Presentation", deny_unknown_fields)]
struct PresentationFields {
    #[serde(default)]
    id: u64,
    #[serde(default)]
    time_us: u64,
    #[serde(default)]
    observed_us: u64,
    kind: u32,
    #[serde(default)]
    frame: u32,
    #[serde(default)]
    rtp: u32,
    #[serde(default)]
    accepted: u32,
    #[serde(default)]
    present_refresh: u32,
    #[serde(default)]
    sync_refresh: u32,
}
#[derive(Deserialize)]
struct PresentationArg(usize, #[serde(with = "PresentationFields")] Presentation);

#[derive(Deserialize, Default)]
#[serde(remote = "Counters", default, deny_unknown_fields)]
struct CounterFields {
    outcomes: [[u64; 5]; 4],
    wire_bytes: u64,
    datagrams: u64,
    invalid: u64,
    late: u64,
    reordered: u64,
    duplicates: u64,
    idr_requests: u64,
    rfi_requests: u64,
    assembled: u64,
    decoded: u64,
    decode_us: u64,
    queue_depth: u64,
    queue_drops: u64,
    skipped: u64,
    decode_errors: u64,
    frames_complete: u64,
    frames_recovered: u64,
    frames_lost: u64,
}
#[derive(Deserialize)]
struct CounterArg(usize, #[serde(with = "CounterFields")] Counters);

fn split(input: &[u8]) -> Result<(&[u8], &[u8])> {
    let i = input
        .iter()
        .position(|&b| b == b'\n')
        .ok_or_else(|| Error::invalid("missing hook payload separator"))?;
    Ok((&input[..i], &input[i + 1..]))
}

// Keep bytes (including field order and whitespace) unchanged for the plugin.
fn document(data: &[u8]) -> Result<()> {
    if data.len() > PROPOSAL_MAX || !parse::<serde_json::Value>(data)?.is_object() {
        return Err(Error::invalid("expected JSON hook document"));
    }
    Ok(())
}

impl Media {
    fn hook(&self, index: usize) -> Result<(Loaded, Context)> {
        let (_, ctx) = self
            .session
            .get(index)
            .ok_or_else(|| Error::invalid("invalid or disabled session hook index"))?;
        let hooks = self
            .session
            .extensions(index)
            .and_then(|ext| ext.hooks)
            .ok_or_else(Error::unsupported)?;
        Ok((hooks, ctx))
    }

    pub(super) fn observations(
        &mut self,
        method: &str,
        input: &[u8],
        peer: Option<&Peer>,
    ) -> Result<Vec<u8>> {
        if self.slot != Slot::SessionHooks {
            return Err(Error::unsupported());
        }
        // SAFETY: hook() borrows the enabled session context with callbacks
        // validated for that same provider. Calls are synchronous, exclusively
        // on this thread. The endpoint stays busy through any nested peer call.
        match method {
            "media.hook.capabilities" => {
                let (h, _) = self.hook(parse(input)?)?;
                let cb = h.cb;
                return json(obj!({
                    "connected": cb.connected.is_some(), "block": cb.block.is_some(),
                    "arrival": cb.arrival.is_some(), "decoded": cb.decoded.is_some(),
                    "presentation": cb.presentation.is_some(), "clock": cb.clock.is_some(),
                    "message": cb.message.is_some(), "poll": cb.poll.is_some(),
                    "result": cb.result.is_some(), "gap": cb.gap.is_some(),
                    "extended": h.extended, "prepare": h.facts.prepare.is_some(),
                    "counters": h.facts.counters.is_some()
                }));
            }
            "media.hook.connected" | "media.hook.prepare" => {
                let (header, data) = split(input)?;
                let (h, ctx) = self.hook(parse(header)?)?;
                document(data)?;
                if method == "media.hook.prepare" {
                    let prepare = h.facts.prepare.ok_or_else(Error::unsupported)?;
                    return json(unsafe { prepare(ctx, data.as_ptr(), data.len()) });
                }
                let connected = h.cb.connected.ok_or_else(Error::unsupported)?;
                unsafe { connected(ctx, data.as_ptr(), data.len()) }
            }
            "media.hook.block" => {
                let (index, block): (usize, [u32; 8]) = parse(input)?;
                let (h, ctx) = self.hook(index)?;
                let cb = h.cb.block.ok_or_else(Error::unsupported)?;
                let [_, i, count, data, parity, got, fec, outcome] = block;
                if i >= count || got > data || fec > parity || outcome > 3 {
                    return Err(Error::invalid("invalid hook block"));
                }
                unsafe { cb(ctx, &block) }
            }
            "media.hook.arrival" => {
                let (header, data) = split(input)?;
                let ArrivalArg(index, v) = parse(header)?;
                let (h, ctx) = self.hook(index)?;
                let cb = h.cb.arrival.ok_or_else(Error::unsupported)?;
                if v.idr > 1 || (!data.is_empty() && data.len() != v.bytes as usize) {
                    return Err(Error::invalid("invalid arrival metadata or unit length"));
                }
                let unit = if data.is_empty() {
                    std::ptr::null()
                } else {
                    // Permission for samples alone does not include coded bytes.
                    let host = device::peer(peer)?;
                    if !parse::<bool>(&host.invoke("native.observe_units", header)?)? {
                        return Err(Error::failed("coded unit observation refused"));
                    }
                    data.as_ptr()
                };
                unsafe { cb(ctx, &v, unit) }
            }
            "media.hook.decoded" => {
                let DecodedArg(index, v) = parse(input)?;
                let (h, ctx) = self.hook(index)?;
                let cb = h.cb.decoded.ok_or_else(Error::unsupported)?;
                unsafe { cb(ctx, &v) }
            }
            "media.hook.presentation" => {
                let PresentationArg(index, v) = parse(input)?;
                let (h, ctx) = self.hook(index)?;
                let cb = h.cb.presentation.ok_or_else(Error::unsupported)?;
                if v.kind > 4 || v.accepted > 1 || v.kind != 0 && (v.frame != 0 || v.rtp != 0) {
                    return Err(Error::invalid("invalid presentation record"));
                }
                if v.kind >= 3 && !h.extended {
                    return Err(Error::unsupported());
                }
                unsafe { cb(ctx, &v) }
            }
            "media.hook.clock" => {
                let ClockArg(index, v) = parse(input)?;
                let (h, ctx) = self.hook(index)?;
                let cb = h.cb.clock.ok_or_else(Error::unsupported)?;
                unsafe { cb(ctx, &v) }
            }
            "media.hook.message" => {
                let (header, data) = split(input)?;
                let (index, id) = parse(header)?;
                let (h, ctx) = self.hook(index)?;
                let cb = h.cb.message.ok_or_else(Error::unsupported)?;
                if data.len() > MESSAGE_MAX {
                    return Err(Error::invalid("oversized hook message"));
                }
                unsafe { cb(ctx, id, data.as_ptr(), data.len()) }
            }
            "media.hook.poll" => {
                let (index, now_us, capacity) = parse(input)?;
                return self.poll_hook(index, now_us, capacity);
            }
            "media.hook.result" => {
                let (header, data) = split(input)?;
                let (index, tag, accepted): (usize, u32, bool) = parse(header)?;
                let (h, ctx) = self.hook(index)?;
                let cb = h.cb.result.ok_or_else(Error::unsupported)?;
                if !data.is_empty() {
                    document(data)?;
                }
                unsafe { cb(ctx, tag, accepted.into(), data.as_ptr(), data.len()) }
            }
            "media.hook.gap" => {
                let (index, drops) = parse(input)?;
                let (h, ctx) = self.hook(index)?;
                let cb = h.cb.gap.ok_or_else(Error::unsupported)?;
                if drops > 0 {
                    unsafe { cb(ctx, drops) }
                }
            }
            "media.hook.counters" => {
                let CounterArg(index, v) = parse(input)?;
                let (h, ctx) = self.hook(index)?;
                let cb = h.facts.counters.ok_or_else(Error::unsupported)?;
                unsafe { cb(ctx, &v) }
            }
            _ => return Err(Error::unsupported()),
        }
        json(())
    }

    fn poll_hook(&self, index: usize, now_us: u64, capacity: usize) -> Result<Vec<u8>> {
        if !(1..=PROPOSAL_MAX).contains(&capacity) {
            return Err(Error::invalid("invalid session proposal capacity"));
        }
        let (h, ctx) = self.hook(index)?;
        let poll = h.cb.poll.ok_or_else(Error::unsupported)?;
        let result = h.cb.result.ok_or_else(Error::unsupported)?;
        let mut buf = vec![0u8; capacity];
        let mut p = Proposal::default();
        // SAFETY: poll and result are validated as a pair. The writable
        // buffer is initialized and its capacity fits the ABI's u32.
        let kind = unsafe { poll(ctx, now_us, &mut p, buf.as_mut_ptr(), capacity as u32) };
        if kind == 0 {
            return json(());
        }
        let bytes = buf.get(..p.length as usize).filter(|data| match kind {
            1 => data.len() <= MESSAGE_MAX,
            3 => p.message == 0 && streaming_client_plugins::viewer::Proposal::parse(data).is_some(),
            2 => {
                serde_json::from_slice::<Call>(data).is_ok_and(|call| !call.operation().is_empty())
            }
            _ => false,
        });
        let Some(data) = bytes else {
            // Match the player. Never leave a provider waiting for a receipt
            // for a proposal that the application could not inspect.
            unsafe { result(ctx, p.tag, 0, buf.as_ptr(), 0) };
            return Err(Error::failed("invalid session hook proposal"));
        };
        let mut reply =
            json(obj!({"kind":kind,"tag":p.tag,"message":p.message,"length":p.length}))?;
        reply.push(b'\n');
        reply.extend_from_slice(data);
        Ok(reply)
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests;
