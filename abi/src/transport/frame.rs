//! The descriptor is constructed from a bounded binary packet. No serialized
//! address enters FrameView, and no borrowed address survives the callback.
use super::{Frame, Packet, Peer, Result, View, json, object, parse, prefix};
use crate::common::Error;
use serde::Deserialize;
use serde_json::Value;
use streaming_compat::FrameView;

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Descriptor {
    sequence: u32,
    rtp: u32,
    flags: u32,
    critical: u32,
    source_us: u64,
    receive_us: u64,
    reassembled_us: u64,
    capture_host_us: u64,
    packets: Vec<(u32, u32)>,
}

pub(super) fn copy(input: &[u8]) -> Result<Vec<u8>> {
    let (size, body) = prefix(input)?;
    let (metadata, bytes) = body
        .split_at_checked(u32::from_le_bytes(*size) as usize)
        .ok_or_else(|| Error::invalid("truncated frame descriptor"))?;
    let d: Descriptor = parse(metadata)?;
    let packets: Vec<_> = d
        .packets
        .into_iter()
        .map(|(size, flags)| Packet { size, flags })
        .collect();
    let view = FrameView {
        version: 1,
        size: size_of::<FrameView>() as u32,
        sequence: d.sequence,
        rtp: d.rtp,
        flags: d.flags,
        critical: d.critical,
        source_us: d.source_us,
        receive_us: d.receive_us,
        reassembled_us: d.reassembled_us,
        capture_host_us: d.capture_host_us,
        data: bytes.as_ptr(),
        bytes: bytes.len(),
        packets: packets.as_ptr(),
        count: packets.len(),
    };
    // SAFETY: bytes is borrowed from this call and packets is an aligned
    // owned array. Both remain immutable and live until the copy returns.
    let frame = unsafe { view.copy() }.ok_or_else(|| Error::invalid("invalid frame view"))?;
    pack(vec![metadata_for(&frame, 0)], frame.data)
}

// Keep one 90 kHz RTP clock per receiver, just like vs_receiver_push.
// Convert the total to avoid rounding away fractional ticks on each frame.
#[derive(Default)]
pub(super) struct Timeline {
    last: Option<u32>,
    ticks: u64,
}

impl Timeline {
    pub(super) fn emitted(&mut self, frame: &Frame, offset: usize) -> Value {
        if let Some(last) = self.last.replace(frame.rtp) {
            self.ticks = self
                .ticks
                .saturating_add(u64::from(frame.rtp.wrapping_sub(last)));
        }
        let mut metadata = metadata_for(frame, offset);
        metadata["source_us"] = Value::from(self.ticks.saturating_mul(100) / 9);
        metadata
    }
}

fn metadata_for(frame: &Frame, offset: usize) -> Value {
    let packets: Vec<_> = frame.packets.iter().map(|p| [p.size, p.flags]).collect();
    object!({
        "sequence":frame.sequence,"rtp":frame.rtp,"receive_us":frame.receive_us,
        "reassembled_us":frame.reassembled_us,"capture_host_us":frame.capture_host_us,
        "processing":frame.processing,"independent":frame.independent,"critical":frame.critical,
        "packets":packets,"offset":offset,"length":frame.data.len()
    })
}

pub(super) fn pack(events: Vec<Value>, bytes: Vec<u8>) -> Result<Vec<u8>> {
    let metadata = json(events)?;
    let mut out = Vec::with_capacity(4 + metadata.len() + bytes.len());
    out.extend((metadata.len() as u32).to_le_bytes());
    out.extend(metadata);
    out.extend(bytes);
    Ok(out)
}

pub(super) fn deliver(peer: &Peer, method: &str, event: Value, data: Option<&[u8]>) -> Result<()> {
    let views = data.map(|bytes| View::bytes("frame", bytes));
    let reply = peer.invoke_borrowed(method, &json(event)?, views.as_slice())?;
    if !reply.is_empty() {
        return Err(Error::invalid("expected empty transport acknowledgement"));
    }
    Ok(())
}
