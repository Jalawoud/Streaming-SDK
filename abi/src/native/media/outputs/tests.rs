use super::*;

const AUDIO: &[u8] = br#"{"contract":"audio-output/1","channels":2,"rate":48000}"#;
const DATA: &[u8] = br#"{"contract":"data-output/1"}"#;

fn fixture(mode: u8, test: impl FnOnce(&mut dyn Endpoint, &[u8])) {
    let root = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let (slot, config) = if matches!(mode, 4 | 7) {
        ("data-output", DATA)
    } else {
        ("audio-output", AUDIO)
    };
    let id = format!("core.{slot}.test");
    let manifest =
        obj!({"id":id,"name":"Output probe","version":"1.0.0","contract":format!("{slot}/1")});
    std::fs::write(
        root.path().join(format!("{slot}.test.json")),
        json(manifest).unwrap(),
    )
    .unwrap();
    assert!(
        std::process::Command::new("cc")
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .args([
                "-std=c11",
                "-shared",
                "-fPIC",
                "-Wall",
                "-Wextra",
                "-Werror",
                "-I../client/include"
            ])
            .arg(format!("-DMODE={mode}"))
            .args(["src/native/media/outputs/fixture.c", "-o"])
            .arg(root.path().join(format!("{id}.so")))
            .status()
            .unwrap()
            .success()
    );
    let cfg = obj!({"id":"org.example.abi", "version":"1.0.0", "private_data":data.path(), "bundled_plugins":root.path()});
    let mut n = open(
        &json(cfg).unwrap(),
        Some(Peer::new(|method, _| {
            assert_eq!(method, "native.authorize");
            json(true)
        })),
    )
    .unwrap();
    test(n.as_mut(), config);
}

#[test]
fn buffer_metrics_are_size_checked_and_reflect_the_selected_output() {
    fixture(8, |n, config| {
        n.call("media.open", config).unwrap();
        assert_eq!(n.call("media.audio.metrics", &[]).unwrap(), b"null");
        n.call("media.audio", &[254, 255, 52, 18]).unwrap();
        let sample: serde_json::Value = parse(&n.call("media.audio.metrics", &[]).unwrap()).unwrap();
        assert_eq!(sample, obj!({"sequence":1,"buffered_us":18000,"target_us":25000,
            "interval_us":9900,"request_us":10000,"underruns":1,"refused":2}));
        n.call("media.reset", &[]).unwrap();
        assert_eq!(n.call("media.audio.metrics", &[]).unwrap(), b"null");
    });
    for mode in [9, 10] {
        fixture(mode, |n, config| assert!(n.call("media.open", config).is_err()));
    }
}

#[test]
fn legacy_and_view_pcm_clock_and_drops() {
    for mode in 0..=3 {
        fixture(mode, |n, config| {
            assert_eq!(n.call("media.open", config).unwrap(), b"1");
            let capabilities = n.call("media.audio.capabilities", &[]).unwrap();
            assert_eq!(
                parse::<serde_json::Value>(&capabilities).unwrap(),
                obj!({"index":0, "legacy_audio":mode < 2, "clock":matches!(mode, 1|2),
                    "submit":mode >= 2, "feedback":false})
            );
            assert_eq!(n.call("media.audio", &[254, 255, 52, 18]).unwrap(), b"true");
            assert_eq!(n.call("media.audio", &[0, 0, 52, 18]).unwrap(), b"false");
            assert_eq!(n.call("media.audio", &[1, 0, 52, 18]).unwrap_err().code, 2);
            for bad in [&[][..], &[0], &[0, 1]] {
                assert_eq!(n.call("media.audio", bad).unwrap_err().code, 1);
            }
            if matches!(mode, 1 | 2) {
                let sample = n.call("media.audio.clock", b"42").unwrap();
                assert_eq!(
                    parse::<serde_json::Value>(&sample).unwrap(),
                    obj!({"position":1,"time_us":42,"rate":48000,"discontinuity":7})
                );
                n.call("media.reset", &[]).unwrap();
                let sample = n.call("media.audio.clock", b"43").unwrap();
                assert_eq!(parse::<serde_json::Value>(&sample).unwrap()["position"], 0);
            } else {
                assert_eq!(n.call("media.audio.clock", b"42").unwrap(), b"null");
            }
            for now in [b"1", b"2", b"3"] {
                assert_eq!(n.call("media.audio.clock", now).unwrap(), b"null");
            }
            if mode == 0 {
                assert_eq!(
                    n.call(
                        "media.audio.submit",
                        b"{\"encoding\":\"pcm_s16be\"}\n\xff\xfe\x12\x34"
                    )
                    .unwrap(),
                    b"true"
                );
                assert_eq!(
                    n.call(
                        "media.audio.submit",
                        b"{\"encoding\":\"pcm_s16le\",\"record_bytes\":8}\n1234"
                    )
                    .unwrap_err()
                    .code,
                    3
                );
            }
            n.call("media.disable", b"0").unwrap();
            assert!(n.call("media.audio.capabilities", &[]).is_err());
            assert!(n.call("media.audio", &[254, 255, 52, 18]).is_err());
            assert!(n.call("media.audio.clock", b"44").is_err());
            n.call("media.close", &[]).unwrap();
        });
    }
}

#[test]
fn fragmented_records_keep_bytes_offsets_layout_and_descriptor() {
    for (mode, method, other) in [
        (2, "media.audio.submit", "media.data.submit"),
        (4, "media.data.submit", "media.audio.submit"),
    ] {
        fixture(mode, |n, config| {
            assert_eq!(n.call("media.open", config).unwrap(), b"1");
            assert_eq!(n.call(other, &[]).unwrap_err().code, 3);
            if mode == 4 {
                let caps = n.call("media.data.capabilities", &[]).unwrap();
                assert_eq!(
                    parse::<serde_json::Value>(&caps).unwrap(),
                    obj!({"index":0,"legacy_audio":false,"clock":false,"submit":true,"feedback":false})
                );
            }
            for (event, offset, payload) in [
                ("begin", 0, &[][..]),
                ("chunk", 0, &[0, 255]),
                ("chunk", 2, &[66, 128]),
                ("end", 0, &[]),
            ] {
                let mut header = obj!({"encoding":"test/fmt","event":event,
                    "speaker_mask": if mode == 2 {3} else {0}, "frame_bytes":4,
                    "offset":offset,"record_bytes": if event == "chunk" {4} else {0}});
                if event == "begin" {
                    header["descriptor"] = obj!(r#"{ "key" : 42 }"#);
                }
                let mut input = json(header).unwrap();
                input.push(b'\n');
                input.extend_from_slice(payload);
                assert_eq!(n.call(method, &input).unwrap(), b"true");
            }
        });
    }
}

#[test]
fn custom_layout_and_large_logical_record_do_not_allocate_the_record() {
    fixture(2, |n, _| {
        for (channels, rate) in [(0, 48000), (12, 0)] {
            let invalid =
                json(obj!({"contract":"audio-output/1","channels":channels,"rate":rate})).unwrap();
            assert_eq!(n.call("media.open", &invalid).unwrap_err().code, 1);
        }
        let open = br#"{"contract":"audio-output/1","channels":12,"rate":768000}"#;
        assert_eq!(n.call("media.open", open).unwrap(), b"1");
        let total = 1_u64 << 36;
        let mut last = json(obj!({
            "encoding":"test/multichannel", "speaker_mask":4095, "frame_bytes":64,
            "record_bytes":total, "offset":total - 5
        }))
        .unwrap();
        last.extend_from_slice(b"\nfinal");
        assert_eq!(n.call("media.audio.submit", &last).unwrap(), b"true");
    });
}

#[test]
fn rejects_ambiguous_or_invalid_layout_before_submission() {
    fixture(2, |n, config| {
        n.call("media.open", config).unwrap();
        for header in [
            obj!({"encoding":"pcm_s16le","channels":1}),
            obj!({"encoding":"pcm_s16le","rate":22050}),
            obj!({"encoding":"pcm_s16le","frame_bytes":1}),
            obj!({"encoding":"pcm_s16le","speaker_mask":7}),
            obj!({"encoding":"pcm_s16le","event":"end"}),
            obj!({"encoding":"pcm_s16le","event":"unknown"}),
            obj!({"encoding":"pcm_s16le","record_bytes":5}),
            obj!({"encoding":"pcm_s16le","offset":1}),
            obj!({"encoding":"pcm_s16le","offset":u64::MAX,"record_bytes":u64::MAX}),
            obj!({"encoding":"pcm_s16le","descriptor":"bad json"}),
            obj!({"encoding":"test/fmt"}),
            obj!({"encoding":"bad\0format","frame_bytes":4}),
            obj!({"address":12}),
        ] {
            let mut input = json(header).unwrap();
            input.extend_from_slice(b"\n1234");
            assert_eq!(n.call("media.audio.submit", &input).unwrap_err().code, 1);
        }
        assert_eq!(n.call("media.audio.submit", b"{}").unwrap_err().code, 1);
        let mut descriptor = json(obj!({
            "encoding":"pcm_s16le","descriptor":format!("{}[]", " ".repeat(MIB))
        }))
        .unwrap();
        descriptor.extend_from_slice(b"\n1234");
        assert_eq!(
            n.call("media.audio.submit", &descriptor).unwrap_err().code,
            1
        );
        let oversized = vec![0; 16 * MIB + 4];
        assert_eq!(n.call("media.audio", &oversized).unwrap_err().code, 1);
    });
}

#[test]
fn rejects_short_missing_and_unadvertised_extensions() {
    for mode in 5..=7 {
        fixture(mode, |n, config| {
            assert!(n.call("media.open", config).is_err());
        });
    }
}
