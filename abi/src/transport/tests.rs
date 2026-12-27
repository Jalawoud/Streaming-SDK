use super::*;
use serde_json::Value;

#[test]
fn negotiate_current_profile_only() {
    let mut e = open(b"{}", None).unwrap();
    let sdp = "a=rtpmap:99 PYROWAVE/90000\r\n";
    for method in ["offer.select", "offer.announce"] {
        let invoke = |sdp: &str| json(object!({"codecs":8388608,"sdp":sdp})).unwrap();
        assert_eq!(e.call(method, &invoke(&sdp.repeat(2))).unwrap_err().code, 1);
        let value: Value = parse(&e.call(method, &invoke(sdp)).unwrap()).unwrap();
        assert_eq!(value["framing"], 1);
        assert_eq!(value["format"], 3);
        if method == "offer.announce" {
            assert!(
                value["body"]
                    .as_str()
                    .unwrap()
                    .contains("pyrowaveFeatures:1 ")
            )
        }
    }
    assert_eq!(
        e.call("offer.attribute", &json([sdp, "rtpmap"]).unwrap())
            .unwrap(),
        br#""99 PYROWAVE/90000""#
    );
}

#[test]
fn controller_preserves_sample_data_and_rejects_invalid_slots() {
    let mut e = open(b"{}", None).unwrap();
    assert_eq!(e.call("controller.status", b"[16,1]").unwrap_err().code, 1);
    assert_eq!(
        e.call("controller.status", b"[1,3]").unwrap(),
        [0, 0, 0, 8, 10, 0, 0, 85, 1, 3, 0, 0]
    );
    let payload = [1, 1, 3, 0, 42, 0, 0, 0, 1, 0, 0, 0, 0, 255, 23, 33];
    assert_eq!(
        e.call("controller.haptics", &payload).unwrap(),
        [3, 0, 42, 0, 0, 0, 0, 255, 23, 33]
    );
    assert!(e.call("controller.haptics", &payload[..15]).is_err());
    assert_eq!(
        e.call("controller.feedback", &[&[1, 86][..], &payload].concat())
            .unwrap(),
        b"3"
    );
}

#[test]
fn repair_and_recover() {
    let mut e = open(b"{}", None).unwrap();
    assert_eq!(
        e.call("fec.repair", &[1, 2, 1, 0, 0, 0, 255, 14]).unwrap(),
        [255, 14, 255, 14]
    );
    assert_eq!(
        e.call("fec.recover", &[2, 3, 0, 1, 0, 1, 1, 9, 0, 14])
            .unwrap(),
        [9, 7, 14]
    );
    assert_eq!(
        e.call("fec.repair", &[1, 2, 1, 1, 0, 1]).unwrap_err().code,
        2
    );
    assert_eq!(
        e.call("fec.recover", &[2, 3, 0, 1, 0, 1]).unwrap_err().code,
        1
    );
}

#[test]
fn receive_out_of_order_and_publish_once() {
    let mut e = open(br#"{"framing":1,"packet_size":256}"#, None).unwrap();
    let mut frames = 0;
    for i in [2u16, 2, 0, 1, 0] {
        let p = record(i);
        let bytes = e
            .call(
                "video.push",
                &[&100u64.to_le_bytes()[..], &u64::MAX.to_le_bytes(), &p].concat(),
            )
            .unwrap();
        let (size, body) = prefix(&bytes).unwrap();
        let (metadata, pixels) = body.split_at(u32::from_le_bytes(*size) as usize);
        let events: Vec<Value> = parse(metadata).unwrap();
        for event in events {
            if event["start"] == 7 {
                assert_eq!(e.call("video.first", b"").unwrap(), b"[7,90000]");
                continue;
            }
            frames += 1;
            assert_eq!(event["sequence"], 7);
            assert_eq!(event["length"], 484);
            assert_eq!(
                pixels,
                [vec![160; 232], vec![161; 240], vec![162; 12]].concat()
            );
            assert_eq!(
                e.call(
                    "video.valid_map",
                    &json([&event["length"], &event["critical"], &event["packets"]]).unwrap()
                )
                .unwrap(),
                b"true"
            );
        }
    }
    assert_eq!(frames, 1);
    assert_eq!(e.call("video.first", b"").unwrap(), b"null");
    let stats: Value = parse(&e.call("video.stats", b"").unwrap()).unwrap();
    assert_eq!(stats["duplicates"], 1);
    assert_eq!(stats["late"], 1);
    assert_ne!(e.call("video.reports", b"").unwrap(), b"[]");
    assert_eq!(e.call("video.reports", b"").unwrap(), b"[]");
}

#[test]
fn repair_callback_cannot_replace_received_bytes() {
    let peer = Peer::new(|method, input| {
        assert_eq!(method, "transport.repair");
        assert_eq!(input, [2, 3, 0, 1, 0, 9, 0, 14]);
        let _nested = Restore(ACTIVE.replace(Some(Peer::new(|_, _| Ok(vec![10, 7, 14])))));
        let mut nested = vec![vec![9], vec![0], vec![14]];
        assert!(!custom_repair(&mut nested, &[0, 1, 0], 2));
        assert_eq!(nested.concat(), [9, 0, 14]);
        Ok(vec![9, 7, 14])
    });
    assert!(open(br#"{"peer_repair":true}"#, None).is_err());
    assert!(open(br#"{"peer_repair":true}"#, Some(peer.clone())).is_ok());
    let guard = Restore(ACTIVE.replace(Some(peer)));
    let mut shards = vec![vec![9], vec![0], vec![14]];
    assert!(custom_repair(&mut shards, &[0, 1, 0], 2));
    assert_eq!(shards.concat(), [9, 7, 14]);
    drop(guard);
    assert!(!custom_repair(&mut shards, &[0, 1, 0], 2));
}

fn record(i: u16) -> Vec<u8> {
    let mut p = vec![0; 272];
    p[0] = 0x90;
    p[2..4].copy_from_slice(&i.wrapping_sub(1).to_be_bytes());
    p[4..8].copy_from_slice(&90000u32.to_be_bytes());
    p[20..24].copy_from_slice(&7u32.to_le_bytes());
    p[24] = [5, 1, 3][i as usize];
    p[25] = 0x80;
    p[28..32].copy_from_slice(&((3u32 << 22) | (u32::from(i) << 12)).to_le_bytes());
    p[32..].fill(0xa0 + i as u8);
    if i == 0 {
        p[32..40].copy_from_slice(&[1, 0, 0, 2, 12, 0, 2, 0]);
    }
    p
}

fn push_packet(p: &[u8]) -> Vec<u8> {
    [&100u64.to_le_bytes()[..], &101u64.to_le_bytes(), p].concat()
}

#[test]
fn copy_validates_packet_map_and_rejects_addresses() {
    let mut e = open(b"{}", None).unwrap();
    let copy = |metadata: Value| {
        let m = json(metadata).unwrap();
        [&(m.len() as u32).to_le_bytes()[..], &m, &[7, 8, 9]].concat()
    };
    for invalid in [
        object!({"data":1}),
        object!({"packets":[[2,0]]}),
        object!({"flags":4}),
    ] {
        assert_eq!(e.call("video.copy", &copy(invalid)).unwrap_err().code, 1);
    }
    let reply = e
        .call(
            "video.copy",
            &copy(object!({"sequence":45,"flags":1,"receive_us":100,"packets":[[3,0]]})),
        )
        .unwrap();
    let (size, body) = prefix(&reply).unwrap();
    let (events, data) = body.split_at(u32::from_le_bytes(*size) as usize);
    let events: Value = parse(events).unwrap();
    assert_eq!(events[0]["sequence"], 45);
    assert_eq!(events[0]["receive_us"], 100);
    assert_eq!(events[0]["independent"], true);
    assert_eq!(events[0]["packets"], object!([[3, 0]]));
    assert_eq!(data, [7, 8, 9]);
}

#[test]
fn borrowed_frame_is_scoped_to_delivery_even_on_expiry() {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    let peer = Peer::new(move |method, input| {
        let m: Value = parse(input)?;
        match count.fetch_add(1, Ordering::SeqCst) {
            0 => {
                assert_eq!(method, "transport.start");
                assert_eq!(m["start"], 7);
                assert!(view("frame", "bytes").is_err());
                return Err(Error::failed("consumer busy"));
            }
            1 => {
                assert_eq!(method, "transport.frame");
                assert_eq!(m["sequence"], 7);
                assert_eq!(m["packets"][2][1], video::LOST);
                let (ptr, len) = view("frame", "bytes")?;
                assert_eq!(m["length"], len);
                assert_eq!(len, 484);
                // SAFETY: the transport peer borrows exactly len readable
                // bytes during this synchronous invocation.
                let data = unsafe {
                    std::slice::from_raw_parts(
                        std::ptr::with_exposed_provenance::<u8>(ptr.get()),
                        len,
                    )
                };
                assert!(data[..232].iter().all(|&x| x == 160));
            }
            _ => panic!("unexpected event"),
        }
        Ok(vec![])
    });
    let mut e = open(br#"{"framing":1,"packet_size":256}"#, Some(peer)).unwrap();
    let err = e
        .call("video.push_borrowed", &push_packet(&record(0)))
        .unwrap_err();
    assert_eq!(err.message, "consumer busy");
    e.call("video.push_borrowed", &push_packet(&record(1)))
        .unwrap();
    e.call("video.expire_borrowed", &1299u64.to_le_bytes())
        .unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    e.call("video.expire_borrowed", &1300u64.to_le_bytes())
        .unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    assert!(view("frame", "bytes").is_err());
    let idle = e.call("video.expire", &1500u64.to_le_bytes()).unwrap();
    assert_eq!(&idle[4..], b"[]");
}

#[test]
fn foundation_reassembles_one_picture() {
    let mut e = open(br#"{"framing":4}"#, None).unwrap();
    assert_eq!(e.call("video.stats", b"").unwrap_err().code, 3);
    for i in 0..2u16 {
        let mut packet = [0u8; 100];
        packet[0] = 0x90;
        let p = &mut packet[32..];
        p[..5].copy_from_slice(b"PYRF\x02");
        p[5] = 1;
        p[6] = 16 | (1 << i);
        for (offset, val) in [
            (8, 64u16),
            (10, 5),
            (28, 1),
            (32, 2),
            (34, 1),
            (36, 4),
            (40, i),
            (42, 3),
            (50, 4),
        ] {
            p[offset..offset + 2].copy_from_slice(&val.to_be_bytes());
        }
        for (offset, val) in [(12, 7u32), (16, 90000), (20, 7), (24, 8)] {
            p[offset..offset + 4].copy_from_slice(&val.to_be_bytes());
        }
        p[30] = 1;
        p[46..49].copy_from_slice(&[2, 1, i as u8]);
        p[64..].copy_from_slice(&if i == 0 { [0, 1, 2, 3] } else { [4, 5, 6, 7] });
        let result = e.call("video.push", &push_packet(&packet)).unwrap();
        let (size, payload) = prefix(&result).unwrap();
        let (meta, data) = payload.split_at(u32::from_le_bytes(*size) as usize);
        let events: Value = parse(meta).unwrap();
        if i == 0 {
            assert_eq!(events[0]["start"], 7)
        } else {
            assert_eq!(events[0]["sequence"], 7);
            assert_eq!(data, [1, 2, 3, 4, 5, 6, 7]);
        }
    }
}

#[test]
fn remaining_controller_and_profile_calls() {
    let mut e = open(b"{}", None).unwrap();
    assert_eq!(e.call("offer.scm", b"{}").unwrap(), b"8388608");
    let constants: Value = parse(&e.call("constants", b"").unwrap()).unwrap();
    assert_eq!(constants["rate"], 48000);
    assert_eq!(e.call("controller.slot", b"-1").unwrap(), b"null");
    assert_eq!(e.call("controller.slot", b"15").unwrap(), b"15");
    assert_eq!(
        e.call("controller.input", &[1, 2, 3, 4, 5]).unwrap(),
        [0, 0, 0, 5, 1, 2, 3, 4, 5]
    );
    let binding = e.call("controller.binding", b"[4,23]").unwrap();
    assert_eq!(&binding[8..13], &[4, 0, 1, 0, 23]);
    let mut desc = [0; 80];
    desc[0] = 3;
    desc[4] = 1;
    let attr = e.call("controller.attributes", &desc).unwrap();
    assert_eq!(&attr[8..10], &[3, 1]);
    let microphone = e
        .call(
            "controller.microphone",
            &[2, 0, 0, 0, 21, 0, 0, 0, 3, 0, 200, 255],
        )
        .unwrap();
    assert_eq!(microphone, [1, 1, 2, 0, 21, 0, 0, 0, 3, 0, 2, 0, 200, 255]);
}

#[test]
fn wrapping_source_clock_is_shared_by_copy_borrow_and_expiry() {
    use std::sync::{Arc, Mutex};
    let borrowed = Arc::new(Mutex::new(Vec::new()));
    let seen = borrowed.clone();
    let peer = Peer::new(move |method, input| {
        let event: Value = parse(input)?;
        if method == "transport.frame" {
            seen.lock()
                .unwrap()
                .push(event["source_us"].as_u64().unwrap());
        } else {
            assert_eq!(method, "transport.start");
            assert!(event.get("source_us").is_none());
        }
        Ok(vec![])
    });
    let mut endpoint = open(br#"{"framing":1,"packet_size":256}"#, Some(peer)).unwrap();
    let events = |out: Vec<u8>| -> Vec<Value> {
        let (len, body) = prefix(&out).unwrap();
        parse(&body[..u32::from_le_bytes(*len) as usize]).unwrap()
    };
    // Same one-packet frame and RTP wrap as runtime/streaming/tests/public_api.c.
    let packet = |id: u8, rtp: u32| {
        let mut p = vec![0u8; 272];
        p[0] = 0x90;
        p[3] = id;
        p[4..8].copy_from_slice(&rtp.to_be_bytes());
        p[20] = id;
        p[24] = 7;
        p[25] = 0x80;
        p[30] = 0x40;
        p[32..43].copy_from_slice(&[1, 0, 0, 2, 11, 0, 1, 0, b'a', b'b', b'c']);
        push_packet(&p)
    };
    let first = events(endpoint.call("video.push", &packet(1, 0xfffffff0)).unwrap());
    assert_eq!(first.last().unwrap()["source_us"], 0);
    // A late packet with unrelated timestamp must not reset or advance the clock.
    assert!(events(endpoint.call("video.push", &packet(1, 500)).unwrap()).is_empty());
    endpoint
        .call("video.push_borrowed", &packet(2, 74))
        .unwrap();
    assert_eq!(*borrowed.lock().unwrap(), [1000]);
    for (id, method) in [(3, "video.expire"), (4, "video.expire_borrowed")] {
        for i in [0, 1] {
            let mut p = record(i);
            p[20] = id;
            p[4..8].copy_from_slice(&(74u32 + u32::from(id - 2) * 5).to_be_bytes());
            endpoint.call("video.push", &push_packet(&p)).unwrap();
        }
        let out = endpoint.call(method, &1300u64.to_le_bytes()).unwrap();
        if id == 3 {
            assert_eq!(events(out)[0]["source_us"], 1055);
        }
    }
    assert_eq!(*borrowed.lock().unwrap(), [1000, 1111]);
    let last = events(endpoint.call("video.push", &packet(5, 164)).unwrap());
    assert_eq!(last.last().unwrap()["source_us"], 2000);
}
