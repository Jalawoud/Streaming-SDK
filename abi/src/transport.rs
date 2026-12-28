//! Stateful GameStream packet reconstruction for one authenticated launch.
//! No network access. The caller supplies decrypted, authenticated datagrams.
use crate::common::*;
use serde::Deserialize;
use serde_json::json as object;
use std::cell::RefCell;
use streaming_compat::{
    Video,
    controller::{self, HapticsPcm},
    fec,
    offer::{self, Framing, Request},
    video::{self, Frame, Packet, Receiver},
};

mod frame;
#[cfg(test)]
mod tests;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    framing: Option<u32>,
    packet_size: Option<usize>,
    #[serde(default)]
    timing: bool,
    repair: Option<bool>,
    #[serde(default)]
    peer_repair: bool,
}

pub fn open(config: &[u8], peer: Option<Peer>) -> Result<Box<dyn Endpoint>> {
    let c: Config = parse(config)?;
    let framing = match c.framing.unwrap_or(5) {
        1 => Some(Framing::Records),
        2 => Some(Framing::LengthPrefixed),
        3 => Some(Framing::Complete),
        4 => Some(Framing::Foundation),
        5 => None,
        6 => Some(Framing::Helios),
        _ => return Err(Error::invalid("unknown stream framing")),
    };
    let size = c.packet_size.unwrap_or(1392);
    let repair = if c.peer_repair {
        if c.repair == Some(false) {
            return Err(Error::invalid("conflicting repair options"));
        }
        Some(
            peer.clone()
                .ok_or_else(|| Error::invalid("missing repair callback"))?,
        )
    } else {
        None
    };
    let receiver = if c.peer_repair {
        Receiver::new(framing, size, c.timing, Some(custom_repair)).map(Video::Nv)
    } else if c.repair == Some(false) {
        Receiver::new(framing, size, c.timing, None).map(Video::Nv)
    } else {
        Video::new(framing, size, c.timing)
    }
    .ok_or_else(|| Error::invalid("unsupported receiver configuration"))?;
    Ok(Box::new(Transport {
        timeline: frame::Timeline::default(),
        receiver,
        repair,
        peer,
    }))
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Offer {
    codecs: u32,
    ten: bool,
    full: bool,
    hdr: bool,
    legacy: bool,
    compression: bool,
    link: u32,
    pace: u32,
    sdp: String,
}
fn negotiate(method: &str, input: &[u8]) -> Result<Vec<u8>> {
    let Offer {
        codecs,
        ten,
        full,
        hdr,
        legacy,
        compression,
        link,
        pace,
        sdp,
    } = parse(input)?;
    let request = Request {
        codecs,
        ten,
        full,
        hdr,
        legacy,
        compression,
        link,
        pace,
    };
    let (answer, body) = match method {
        "offer.scm" => return json(request.scm()),
        "offer.select" => (request.select(&sdp).map_err(Error::invalid)?, None),
        "offer.announce" => {
            let (answer, body) = request.announce(&sdp).map_err(Error::invalid)?;
            (answer, Some(body))
        }
        _ => return Err(Error::unsupported()),
    };
    json(
        object!({"format":answer.format,"framing":answer.framing as u32,"compression":answer.compression,"full_range":answer.full_range,"body":body}),
    )
}

fn prefix<const N: usize>(input: &[u8]) -> Result<(&[u8; N], &[u8])> {
    input
        .split_first_chunk()
        .ok_or_else(|| Error::invalid("truncated packet header"))
}

fn packet(method: &str, input: &[u8]) -> Result<Vec<u8>> {
    let bytes = match method {
        "controller.slot" => return json(controller::slot(parse(input)?)),
        "controller.input" => {
            let (kind, body) = prefix(input)?;
            if body.len() > u32::MAX as usize - 4 {
                return Err(Error::invalid("controller input too long"));
            }
            Some(controller::input(u32::from_le_bytes(*kind), body))
        }
        "controller.status" => {
            let (id, flags) = parse(input)?;
            controller::status(id, flags)
        }
        "controller.binding" => {
            let (id, owner) = parse(input)?;
            controller::binding(id, owner)
        }
        "controller.attributes" => {
            let (id, descriptor) = prefix(input)?;
            controller::attributes(i32::from_le_bytes(*id), descriptor)
        }
        "controller.microphone" => {
            let (id, rest) = prefix(input)?;
            let (sequence, rest) = prefix(rest)?;
            let (samples, opus) = prefix(rest)?;
            controller::microphone(
                i32::from_le_bytes(*id),
                u32::from_le_bytes(*sequence),
                u16::from_le_bytes(*samples),
                opus,
            )
        }
        "controller.feedback" => {
            let (kind, p) = prefix(input)?;
            return json(controller::feedback(u16::from_le_bytes(*kind), p));
        }
        "controller.haptics" => {
            let pcm =
                HapticsPcm::decode(input).ok_or_else(|| Error::invalid("invalid PCM packet"))?;
            let mut out = pcm.controller.to_le_bytes().to_vec();
            out.extend(pcm.sequence.to_le_bytes());
            out.extend(pcm.samples);
            Some(out)
        }
        _ => return Err(Error::unsupported()),
    };
    bytes.ok_or_else(|| Error::invalid("invalid controller packet"))
}

// Matrix input is row-major, indexed by parity then data. The call never
// forwards a native code pointer or modifies the caller's storage.
fn repair(input: &[u8], custom: bool) -> Result<Vec<u8>> {
    let ([data, count], rest) = prefix(input)?;
    let (data, count) = (usize::from(*data), usize::from(*count));
    if data == 0 || count < data || rest.len() > video::MAX_BYTES {
        return Err(Error::invalid("invalid shard dimensions"));
    }
    let matrix_len = if custom { (count - data) * data } else { 0 };
    let (header, body) = rest
        .split_at_checked(count + matrix_len)
        .ok_or_else(|| Error::invalid("truncated shard metadata"))?;
    let (marks, matrix) = header.split_at(count);
    if body.is_empty() || !body.len().is_multiple_of(count) {
        return Err(Error::invalid("uneven shards"));
    }
    let mut shards: Vec<_> = body
        .chunks_exact(body.len() / count)
        .map(<[u8]>::to_vec)
        .collect();
    let ok = if custom {
        fec::recover(&mut shards, marks, data, |r, c| matrix[r * data + c])
    } else {
        fec::repair(&mut shards, marks, data)
    };
    if !ok {
        return Err(Error::failed("shards could not be recovered"));
    }
    Ok(shards.concat())
}

// The native receiver takes a bare synchronous function pointer. Scope its
// context to this push, restoring it even if a nested endpoint unwinds.
thread_local! {
    static ACTIVE: RefCell<Option<Peer>> = const {RefCell::new(None)};
}
struct Restore(Option<Peer>);
impl Drop for Restore {
    fn drop(&mut self) {
        ACTIVE.replace(self.0.take());
    }
}

fn custom_repair(shards: &mut [Vec<u8>], marks: &[u8], data: usize) -> bool {
    let Some(peer) = ACTIVE.with_borrow(Clone::clone) else {
        return false;
    };
    if shards.is_empty() || shards.len() > 255 || marks.len() != shards.len() || data > shards.len()
    {
        return false;
    }
    let width = shards[0].len();
    if width == 0 || shards.iter().any(|s| s.len() != width) {
        return false;
    }
    let mut input = Vec::with_capacity(2 + marks.len() + shards.len() * width);
    input.extend([data as u8, shards.len() as u8]);
    input.extend(marks);
    for shard in shards.iter() {
        input.extend(shard)
    }
    let Ok(reply) = peer.invoke("transport.repair", &input) else {
        return false;
    };
    if reply.len() != width * shards.len() {
        return false;
    }
    for (i, bytes) in reply.chunks_exact(width).enumerate() {
        if (i >= data || marks[i] == 0) && shards[i] != bytes {
            return false;
        }
    }
    for (i, bytes) in reply.chunks_exact(width).take(data).enumerate() {
        if marks[i] != 0 {
            shards[i].copy_from_slice(bytes)
        }
    }
    true
}

struct Transport {
    timeline: frame::Timeline,
    receiver: Video,
    repair: Option<Peer>,
    peer: Option<Peer>,
}
impl Transport {
    fn nv(&mut self) -> Result<&mut Receiver> {
        match &mut self.receiver {
            Video::Nv(rx) => Ok(rx),
            _ => Err(Error::unsupported()),
        }
    }

    fn push(&mut self, input: &[u8], expire: bool, borrowed: bool) -> Result<Vec<u8>> {
        let (now, rest) = prefix(input)?;
        let (deadline, datagram) = if expire {
            if !rest.is_empty() {
                return Err(Error::invalid("expected expiry timestamp"));
            }
            (None, rest)
        } else {
            let (deadline, p) = prefix(rest)?;
            let t = u64::from_le_bytes(*deadline);
            ((t != u64::MAX).then_some(t), p)
        };
        let _guard = Restore(ACTIVE.replace(self.repair.clone()));
        let now = u64::from_le_bytes(*now);
        if borrowed {
            let peer = self
                .peer
                .as_ref()
                .ok_or_else(|| Error::invalid("missing video peer"))?;
            // The SDK callbacks return unit, so latch the first failed delivery.
            // Never invoke another callback after failure in this push.
            let status = RefCell::new(Ok(()));
            let event = |method: &str, meta: serde_json::Value, data: Option<&[u8]>| {
                if status.borrow().is_ok() {
                    *status.borrow_mut() = frame::deliver(peer, method, meta, data);
                }
            };
            self.receiver.push(
                datagram,
                now,
                deadline,
                |id, rtp| event("transport.start", object!({"start":id,"rtp":rtp}), None),
                |f| {
                    event(
                        "transport.frame",
                        self.timeline.emitted(&f, 0),
                        Some(&f.data),
                    )
                },
            );
            status.into_inner()?;
            return Ok(Vec::new());
        }
        let events = RefCell::new(Vec::new());
        let mut bytes = Vec::new();
        self.receiver.push(
            datagram,
            now,
            deadline,
            |id, rtp| events.borrow_mut().push(object!({"start":id,"rtp":rtp})),
            |f| {
                events
                    .borrow_mut()
                    .push(self.timeline.emitted(&f, bytes.len()));
                bytes.extend(f.data);
            },
        );
        frame::pack(events.into_inner(), bytes)
    }
}
impl Endpoint for Transport {
    fn call(&mut self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        match method {
            "offer.attribute" => {
                let (sdp, key): (String, String) = parse(input)?;
                json(offer::attribute(&sdp, &key).map_err(Error::invalid)?)
            }
            "offer.scm" | "offer.select" | "offer.announce" => negotiate(method, input),
            "video.push" | "video.expire" => self.push(input, method == "video.expire", false),
            "video.push_borrowed" | "video.expire_borrowed" => {
                self.push(input, method == "video.expire_borrowed", true)
            }
            "video.copy" => frame::copy(input),
            "video.first" => json(self.nv()?.first()),
            "video.stats" => {
                let s = &self.nv()?.stats;
                json(object!({
                    "invalid":s.invalid, "late":s.late, "duplicates":s.duplicates,
                    "reordered":s.reordered, "dropped":s.dropped
                }))
            }
            "video.reports" => {
                let reports = self.nv()?.reports.drain(..).map(|r| {
                    object!({
                        "sequence":r.sequence,"index":r.index,"count":r.count,
                        "data":r.data,"parity":r.parity,"got_data":r.got_data,
                        "got_parity":r.got_parity,"result":r.result,"highest":r.highest,
                        "next":r.next,"gaps":r.gaps,"percent":r.percent
                    })
                });
                json(reports.collect::<Vec<_>>())
            }
            "video.valid_map" => {
                let (len, critical, entries): (usize, u32, Vec<(u32, u32)>) = parse(input)?;
                if len > video::MAX_BYTES || entries.len() > video::MAX_PACKETS {
                    return json(false);
                }
                let frame = Frame {
                    data: vec![0; len],
                    critical,
                    packets: entries
                        .into_iter()
                        .map(|(size, flags)| Packet { size, flags })
                        .collect(),
                    ..Default::default()
                };
                json(frame.valid_map())
            }
            "fec.repair" | "fec.recover" => repair(input, method == "fec.recover"),
            "constants" => json(object!({
                "revision":offer::REVISION,"hermes":offer::HERMES,"pyro_mask":offer::PYRO_MASK,
                "lost":video::LOST,"record_start":video::RECORD_START,
                "max_bytes":video::MAX_BYTES,"max_packets":video::MAX_PACKETS,
                "rate":HapticsPcm::RATE,"frame_bytes":HapticsPcm::FRAME_BYTES,
                "max_frames":HapticsPcm::MAX_FRAMES,
                "capability":HapticsPcm::CAPABILITY,"packet":HapticsPcm::PACKET
            })),
            _ => packet(method, input),
        }
    }
}
