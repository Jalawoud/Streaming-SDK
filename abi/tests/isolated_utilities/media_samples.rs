//! Standalone observer using the SDK media-copy decoder and a linked C callback.
use std::io::{self, Read, Write};
use streaming_host_sdk::{
    client,
    privileges::{EffectiveGrants, Level},
    session::media_copy::{self, Layout, Receipt, Sample, Source},
};
use streaming_portable::{
    bindings::Codec,
    ffi::{self, vs_plugin, vs_status},
};
use streaming_portable_session::{
    bindings::{Host, Outcome},
    isolated,
};

unsafe extern "C" {
    fn sample_factory(abi: u32, size: usize, table: *mut vs_plugin) -> vs_status;
    fn sample_constant(index: usize) -> u32;
}

fn portable() {
    // SAFETY: sample_constant takes a scalar, bounds checks every index
    // and returns a value copied out of its own static array.
    let values = (0..=21)
        .map(|i| unsafe { sample_constant(i) })
        .collect::<Vec<_>>();
    assert_eq!(values[0], ffi::vs_abi_version());
    assert_eq!(values[1] as usize, ffi::VS_MAX_BYTES);
    assert_eq!(
        &values[12..17],
        &[
            ffi::VS_PENDING,
            ffi::VS_FULFILLED,
            ffi::VS_FALLBACK,
            ffi::VS_DEGRADED,
            ffi::VS_FAILURE,
        ]
    );
    let codecs = &values[17..21];
    assert_eq!(
        codecs
            .iter()
            .map(|&code| Codec::try_from(code).unwrap())
            .collect::<Vec<_>>(),
        [Codec::H264, Codec::Hevc, Codec::Av1, Codec::PyroWave]
    );
    assert_eq!(values[21], u32::MAX);
    assert!(Codec::try_from(values[21]).is_err());
    let messages = values[2..12]
        .iter()
        .chain(&values[21..])
        .map(|&code| {
            let text = ffi::vs_status_message(code as vs_status);
            assert!(!text.is_null());
            // SAFETY: the SDK returns a static NUL-terminated string for
            // every status code, including the out-of-range sentinel.
            unsafe { std::ffi::CStr::from_ptr(text) }.to_str().unwrap()
        })
        .collect::<Vec<_>>();
    send(serde_json::json!({"values": &values[..21], "messages": messages}));
}

fn send(value: serde_json::Value) {
    let bytes = serde_json::to_vec(&value).unwrap();
    let mut stdout = io::stdout().lock();
    stdout
        .write_all(&(bytes.len() as u32).to_be_bytes())
        .unwrap();
    stdout.write_all(&bytes).unwrap();
    stdout.flush().unwrap();
}

fn extension() {
    let route = client::Route {
        source: client::Source::Get("/samples/ready".into()),
        operation: "sample.status".into(),
        scope: client::Scope::Paired,
        max_body: 0,
        target: client::Target::Handler,
    };
    let manifest = client::Manifest {
        routes: vec![route],
        ..Default::default()
    };
    let provider = client::extend(manifest, |request, _, decision| {
        assert_eq!(request.operation, "sample.status");
        let result = if request.connected { "playing" } else { "idle" };
        decision.fulfill(client::Action::Reply(result.into()))
    });
    client::worker::router(provider).unwrap().publish().unwrap();
}

fn media(direct: bool) {
    for (source, operation, limit) in [
        (Source::RawVideo, "media.raw_video", 16 << 20),
        (Source::CodedVideo, "media.coded_video", 4 << 20),
        (Source::Opus, "media.opus", 64 << 10),
    ] {
        assert_eq!(source.operation(), operation);
        assert_eq!(source.limit(), limit);
    }
    let source = Source::RawVideo;
    let grants = EffectiveGrants::from_env().unwrap();
    if direct {
        assert!(grants.is_none());
    } else {
        let grants = grants.expect("User workers require an explicit grant snapshot");
        assert_eq!(grants.level(), Level::User);
        if !grants.allows("streaming.worker", 1, source.operation()) {
            send(serde_json::json!({"denied":source.operation()}));
            return;
        }
        assert_eq!(grants.operations().len(), 1);
    }
    // SAFETY: the sole linked C fixture creates one table whose static
    // context outlives these serial callbacks. It retains no borrowed data.
    let mut host = unsafe { Host::create(sample_factory).unwrap() };
    assert!(host.capabilities().observe());
    let mut count = 0;
    media_copy::serve(
        source,
        io::stdin().lock(),
        io::stdout().lock(),
        |info, sample, bytes| {
            count += 1;
            assert_eq!(sample.sequence, count);
            let (planes, len) = sample.planes().unwrap();
            assert_eq!(len, bytes.len());
            let mut offset = 0;
            for p in planes.iter().take_while(|p| p.rows > 0) {
                assert_eq!(p.offset, offset);
                offset += p.rows * p.stride;
            }
            assert_eq!(offset, len);
            let Layout::Cpu { format, .. } = sample.layout else {
                unreachable!()
            };
            for width in [0, 16_384] {
                let invalid = Sample {
                    layout: Layout::Cpu {
                        width,
                        height: 16_384,
                        format,
                    },
                    ..sample
                };
                assert!(invalid.planes().is_err());
            }
            let receipt = isolated::observe(&mut host, info, sample, bytes);
            let expected = match count {
                1..=11 => Receipt::Fulfilled,
                12 => Receipt::Fallback,
                13 => Receipt::Degraded,
                14 => Receipt::Failed,
                _ => unreachable!(),
            };
            assert_eq!(receipt, expected);
            receipt
        },
    )
    .unwrap();
    assert_eq!(count, 14);
    assert!(matches!(host.close().unwrap().outcome, Outcome::Fulfilled));
}

fn main() {
    let mut role = [0];
    io::stdin().read_exact(&mut role).unwrap();
    send(serde_json::json!({"role":role[0],"abi":1}));
    match role[0] {
        b'V' => portable(),
        b'M' => media(false),
        b'T' => media(true),
        b'X' => extension(),
        _ => unreachable!(),
    }
    assert_eq!(io::stdin().read(&mut [0]).unwrap(), 0);
}
