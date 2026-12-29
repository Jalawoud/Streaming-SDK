//! Matched synthetic video records through the C callback and embedded ABI.
use super::{Endpoint, Result, Value, json, parse};
use std::sync::{Arc, Mutex};
use streaming_sdk::view_bytes;

unsafe extern "C" {
    fn fixture_receive(packets: *const u8, stride: usize) -> u32;
    fn fixture_controller();
}

// RTP uses network byte order. Three shards, a two-packet critical prefix
// and twelve bytes in the last packet follow in little-endian NV framing.
fn shard(sequence: u32, rtp: u32, index: u32) -> Vec<u8> {
    let mut packet = vec![0u8; 32];
    packet[0] = 0x90;
    packet[2..4].copy_from_slice(&((3 * sequence + index) as u16).to_be_bytes());
    packet[4..8].copy_from_slice(&rtp.to_be_bytes());
    packet[20..24].copy_from_slice(&sequence.to_le_bytes());
    packet[24] = [5, 1, 3][index as usize];
    packet[25] = 0x80;
    packet[28..].copy_from_slice(&((3 << 22) | (index << 12)).to_le_bytes());
    if index == 0 {
        packet.extend([1, 0, 0, 2, 12, 0, 2, 0]);
    }
    packet.resize(272, 160 + index as u8);
    packet
}

fn deliver(api: &mut Endpoint, now: u64, data: &[u8]) -> Result<()> {
    let mut packet = now.to_le_bytes().to_vec();
    packet.extend((now + 1).to_le_bytes());
    packet.extend(data);
    assert!(api.call("video.push_borrowed", &packet)?.is_empty());
    Ok(())
}

pub(super) fn run() -> Result<Value> {
    let packets: Vec<_> = (0..3).flat_map(|i| shard(7, 90000, i)).collect();
    assert_eq!(packets.len(), 3 * 272);
    // SAFETY: C consumes three contiguous complete records during this
    // synchronous call. No input or callback points outside the worker.
    unsafe {
        fixture_controller();
        assert_eq!(fixture_receive(packets.as_ptr(), 272), 1);
    }
    let observed = Arc::new(Mutex::new(Vec::new()));
    let events = observed.clone();
    let mut api = Endpoint::open_with(
        "transport",
        br#"{"framing":1,"packet_size":256}"#,
        move |event, payload| {
            let meta = parse(payload);
            match event {
                "transport.start" => assert!(view_bytes("frame").is_err()),
                "transport.frame" => {
                    let frame = view_bytes("frame")?;
                    assert_eq!(frame.len(), 484);
                    assert_eq!(&frame[..232], &[160; 232]);
                    assert_eq!(&frame[232..472], &[161; 240]);
                    if meta["sequence"] == 7 {
                        assert_eq!(&frame[472..], &[162; 12]);
                    }
                }
                _ => panic!("unexpected transport event {event}"),
            }
            events.lock().unwrap().push(meta);
            Ok(Vec::new())
        },
    )?;
    for part in packets.chunks_exact(272) {
        deliver(&mut api, 100, part)?;
    }
    assert!(view_bytes("frame").is_err());
    for index in 0..2 {
        deliver(&mut api, 200, &shard(8, 90090, index))?;
    }
    api.call("video.expire_borrowed", &1399u64.to_le_bytes())?;
    assert_eq!(parse(&api.call("video.first", b"")?), json!([8, 90090]));
    assert_eq!(observed.lock().unwrap().len(), 3);
    api.call("video.expire_borrowed", &1400u64.to_le_bytes())?;
    assert_eq!(parse(&api.call("video.first", b"")?), Value::Null);
    assert!(view_bytes("frame").is_err());
    Ok(json!(*observed.lock().unwrap()))
}
