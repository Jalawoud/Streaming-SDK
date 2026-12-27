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
