//! Synthetic 32×32 CPU capture and callback encoder, entirely within the
//! fixture image. Every input and emitted access unit carries a sequence.
use super::{Endpoint, Result, Value, bytes, json, parse};
use std::sync::{Arc, Mutex};

fn packet(header: Value, payload: &[u8]) -> Vec<u8> {
    let mut data = bytes(header);
    data.push(b'\n');
    data.extend_from_slice(payload);
    data
}

fn parts(data: &[u8]) -> (Value, &[u8]) {
    let pos = data.iter().position(|&b| b == b'\n').unwrap();
    (parse(&data[..pos]), &data[pos + 1..])
}

fn frame(seq: u8) -> Vec<u8> {
    let pixels = (0..4096)
        .map(|i| (i as u8).wrapping_add(seq))
        .collect::<Vec<_>>();
    packet(
        json!({"Cpu":{"width":32,"height":32,"sequence":seq,"timestamp_ns":1000+u64::from(seq),
        "format":"Rgba8","color":null,"planes":[{"offset":0,"stride":128}]}}),
        &pixels,
    )
}

fn check_frame(data: &[u8], seq: u8) {
    let expected = frame(seq);
    assert_eq!(parts(data), parts(&expected));
}

fn config() -> Value {
    json!({"width":32,"height":32,"frame_rate":{"numerator":60,"denominator":1},
        "bitrate_bps":2_000_000,"codec":"H264","bit_depth":"Eight","chroma":"Yuv420",
        "color":{"space":"Bt709","range":"Limited","hdr":null},"slices_per_frame":1,
        "max_reference_frames":0,"intra_refresh":false,"low_latency":true,
        "adapter":null,"input":{"Cpu":"Rgba8"},"pyrowave":null,"tuning":{}})
}

fn coded(seq: u8) -> Vec<u8> {
    packet(
        json!({"Output":{"sequence":seq,"timestamp_ns":1000+u64::from(seq),"keyframe":true,
        "after_reference_invalidation":false,"pyrowave":null}}),
        &[0, 0, 1, 0x65, seq],
    )
}

#[derive(Default)]
struct Fixture {
    captured: u8,
    enqueued: Vec<u8>,
    submitted: Vec<u8>,
    pending: Option<u8>,
    cleanup: u8,
}

impl Fixture {
    fn reply(&mut self, method: &str, data: &[u8]) -> Vec<u8> {
        match method {
            "desktop.capture" => {
                self.captured += 1;
                assert!(self.captured <= 2);
                frame(self.captured)
            }
            "desktop.enqueue" => {
                check_frame(data, 2);
                self.enqueued.push(2);
                vec![1]
            }
            "encoder.enumerate" => bytes(json!({"Ok":[{
                "id":"software","name":"Synthetic","hardware":false,"codecs":["H264"],
                "inputs":[{"Cpu":"Rgba8"}]}]})),
            "encoder.probe" | "encoder.open" => {
                assert_eq!(
                    parse(data),
                    json!({"candidate":"software","config":config()})
                );
                bytes(json!({"Ok":null}))
            }
            "encoder.submit" => {
                check_frame(data, self.captured);
                self.submitted.push(self.captured);
                assert!(self.pending.replace(self.captured).is_none());
                bytes(json!({"result":{"Ok":true},"decision":{"disposition":"Fulfilled"}}))
            }
            "encoder.poll" => self
                .pending
                .take()
                .map(coded)
                .unwrap_or_else(|| packet(json!("Pending"), &[])),
            "encoder.output_due" => bytes(json!({"Ok":false})),
            "encoder.cleanup" => {
                self.cleanup += 1;
                bytes(json!({"Ok":null}))
            }
            _ => panic!("unexpected desktop fixture callback {method}"),
        }
    }
}

pub(super) fn run() -> Result<Value> {
    let state = Arc::new(Mutex::new(Fixture::default()));
    let observer = state.clone();
    let mut desktop =
        Endpoint::open_with("desktop", br#"{"timeout_ms":3000}"#, move |method, data| {
            Ok(observer.lock().unwrap().reply(method, data))
        })?;
    desktop.call("capture.start", b"{}")?;
    assert_eq!(parse(&desktop.call("first", b"")?)["sequence"], 1);
    let route = bytes(json!({"provider":"callback","config":config()}));
    assert_eq!(
        parse(&desktop.call("encoder.start", &route)?),
        "callback/software"
    );
    let mut receipts = vec![];
    for (op, seq) in [("qualify", 1u8), ("qualify.with", 2)] {
        if seq == 2 {
            assert_eq!(parse(&desktop.call("capture", b"")?)["sequence"], seq);
        }
        let reply = desktop.call(op, b"")?;
        assert_eq!(
            u32::from_le_bytes(reply[..4].try_into().unwrap()) as usize,
            reply.len() - 4
        );
        let (header, payload) = parts(&reply[4..]);
        let expected = coded(seq);
        let (expected_header, expected_bytes) = parts(&expected);
        assert_eq!(header, expected_header);
        assert_eq!(payload, expected_bytes);
        receipts
            .push(json!({"operation":op,"sequence":header["Output"]["sequence"],"data":payload}));
    }
    desktop.call("capture.retire", b"")?;
    desktop.call("encoder.close", b"")?;
    desktop.close()?;
    assert_eq!(Arc::strong_count(&state), 1);
    let state = state.lock().unwrap();
    assert_eq!(state.captured, 2);
    assert_eq!(state.enqueued, [2]);
    assert_eq!(state.submitted, [1, 2]);
    assert!(state.pending.is_none());
    assert_eq!(state.cleanup, 2);
    Ok(json!({"units":receipts,"custom":state.enqueued,"cleanups":state.cleanup}))
}
