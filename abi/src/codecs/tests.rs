use super::*;
use host::encoder::*;
use host::outcome::Completion;
use serde_json::{Value, json};
use std::time::{Duration, Instant};

fn codecs() -> Box<dyn Endpoint> {
    crate::open("codecs", b"{}", None).unwrap()
}

fn encoder(config: Value, peer: Option<Peer>) -> Result<Box<dyn Endpoint>> {
    crate::open("encoder", &json(config)?, peer)
}

fn candidates(ep: &mut dyn Endpoint) -> Vec<EncoderCandidate> {
    parse::<EncoderResult<Vec<EncoderCandidate>>>(&ep.call("enumerate", &[]).unwrap())
        .unwrap()
        .unwrap()
}

fn config(codec: Codec) -> EncoderConfig {
    EncoderConfig::new(
        codec,
        320,
        240,
        FrameRate {
            numerator: 60,
            denominator: 1,
        },
        4_000_000,
        FrameKind::Cpu(PixelFormat::Bgra8),
    )
}

fn route(
    ep: &mut dyn Endpoint,
    op: &str,
    candidate: &str,
    config: &EncoderConfig,
) -> EncoderResult<()> {
    let request = json(json!({"candidate": candidate, "config": config})).unwrap();
    parse(&ep.call(op, &request).unwrap()).unwrap()
}

#[test]
fn av1_framing_distinguishes_bad_transport_from_bad_obus() {
    let mut ep = codecs();
    let mut check = |data: &[u8]| ep.call("av1_access_unit_is_framed", data);
    assert!(check(&[]).is_err());
    assert!(check(&[2]).is_err());
    assert_eq!(check(&[1]).unwrap(), b"false");
    assert_eq!(check(&[1, 0x32, 1, 9]).unwrap(), b"false");
    assert_eq!(check(&[0, 0x32, 1, 9]).unwrap(), b"true");
    assert_eq!(check(&[1, 0x0a, 1, 4, 0x32, 2, 9]).unwrap(), b"false");
    assert_eq!(check(&[1, 0x0a, 1, 4, 0x32, 1, 9]).unwrap(), b"true");
}

#[cfg(target_os = "linux")]
#[test]
fn pyrowave_scaling_checks_exact_ratios() {
    let mut ep = codecs();
    let mut check = |output: [u32; 2]| {
        let request = json(json!({"capture":[3840,2160],"output":output})).unwrap();
        parse::<bool>(&ep.call("pyrowave.supports_dmabuf_size", &request).unwrap()).unwrap()
    };
    assert!(check([1920, 1080]));
    assert!(check([3840, 2160]));
    assert!(!check([7680, 4320]));
    assert!(!check([1920, 1079]));
    assert!(!check([0, 0]));

    let pyro = provider("pyrowave", None, None, false).unwrap();
    let mut target = config(Codec::PyroWave);
    assert!(!pyro.scales(&target, (640, 480)));
    target.input = FrameKind::DmaBuf;
    assert!(pyro.scales(&target, (640, 480)));
    assert!(!pyro.scales(&target, (640, 360)));
    assert!(!pyro.scales(&target, (160, 120)));
}

#[test]
fn update_grant_retains_only_the_host_descriptor_and_validator() {
    let mut ep = codecs();
    assert!(ep.share("host.other").is_err());
    assert!(ep.call("update_module", b"{}").is_err());
    let mut descriptor: Value = parse(&ep.call("update_module", &[]).unwrap()).unwrap();
    let Some(module) = streaming_host_encode::update_module() else {
        assert!(descriptor.is_null());
        assert!(ep.share("host.video.encoder").is_err());
        return;
    };
    assert_eq!(descriptor["id"], "host.video.encoder");
    assert_eq!(descriptor["target"], streaming_updates::TARGET);
    assert_eq!(descriptor["contract"], module.contract);
    assert_eq!(descriptor["limit"], module.limit);
    assert_eq!(
        descriptor
            .as_object_mut()
            .unwrap()
            .remove("validate")
            .unwrap(),
        "library"
    );
    let grant = ep.share("host.video.encoder").unwrap();
    drop(ep);
    let mut updates = with_shared(&[grant], || crate::open("updates", b"{}", None)).unwrap();
    let inventory: Value = parse(&updates.call("inventory", &[]).unwrap()).unwrap();
    assert_eq!(inventory, json!([descriptor]));
    assert!(
        updates
            .call("selected_bytes", br#""host.video.encoder""#)
            .is_err()
    );
    assert!(
        updates
            .call("run", br#"{"app":"client","action":"status"}"#)
            .is_err()
    );
}

#[test]
fn allowed_ffmpeg_families_control_inventory_and_probes() {
    for invalid in [
        json!({"provider":"nvenc","backends":[]}),
        json!({"backends":["software"]}),
        json!({"provider":"ffmpeg","backends":["not-a-family"]}),
        json!({"provider":"ffmpeg","reuse":"Independent"}),
    ] {
        assert!(encoder(invalid, None).is_err());
    }
    let mut empty = encoder(json!({"provider":"ffmpeg","backends":[]}), None).unwrap();
    assert!(candidates(&mut *empty).is_empty());
    let err = route(&mut *empty, "probe", "software", &config(Codec::H264)).unwrap_err();
    assert!(matches!(
        err.kind(),
        EncoderErrorKind::Unsupported | EncoderErrorKind::Unavailable
    ));

    let mut filtered = encoder(
        json!({"provider":"ffmpeg","backends":["software","vaapi","software"]}),
        None,
    )
    .unwrap();
    let expected = FfmpegProvider::for_backends(&["vaapi", "software"])
        .enumerate()
        .unwrap();
    assert_eq!(candidates(&mut *filtered), expected);
    let mut all = encoder(json!({"provider":"ffmpeg"}), None).unwrap();
    assert_eq!(
        candidates(&mut *all),
        FfmpegProvider::default().enumerate().unwrap()
    );
}

#[test]
fn host_selection_rejects_invalid_and_duplicate_providers_without_fallback() {
    for registration in [
        json!({"codecs":[{"provider":"unknown"}]}),
        json!({"codecs":[{"provider":"callback"}]}),
        json!({"codecs":[{"provider":"nvenc","backends":[]}]}),
        json!({"codecs":[{"provider":"pyrowave_custom"}]}),
        json!({"ffmpeg":true,"codecs":[{"provider":"ffmpeg"}]}),
        json!({"codecs":[{"provider":"ffmpeg"}],"providers":["ffmpeg"]}),
    ] {
        assert!(crate::open("registry", &json(registration).unwrap(), None).is_err());
    }
    let config = config(Codec::H264);
    let mut empty = crate::open(
        "registry",
        br#"{"codecs":[{"provider":"ffmpeg","backends":[]}]}"#,
        None,
    )
    .unwrap();
    let request = json(json!({"config":config,"selection":{"Require":"ffmpeg/software"}})).unwrap();
    assert_eq!(empty.call("qualifies_offer", &request).unwrap(), b"false");
    assert_eq!(empty.call("enforcement", &[]).unwrap(), b"null");
    let mut desk = crate::open("desktop", b"{}", None).unwrap();
    for name in ["unknown", "callback", "pyrowave_custom", "nvenc"] {
        let request = json(json!({"provider":name,"config":config,"backends":[]})).unwrap();
        assert!(desk.call("encoder.start", &request).is_err());
    }
    let unknown = json(json!({"provider":"unknown","config":config})).unwrap();
    assert_eq!(desk.call("encoder.start", &unknown).unwrap_err().code, 3);
}

#[cfg(any(target_os = "linux", windows))]
#[test]
fn registry_and_desktop_preserve_startup_denial_before_admission() {
    let peer = Peer::new(|event, _| {
        assert_eq!(event, "encoder.authorize_pyrowave_library");
        json(json!({"deny":{"reason":"Startup policy disabled PyroWave","audit_id":904}}))
    });
    let error = crate::open(
        "registry",
        br#"{"codecs":[{"provider":"pyrowave_custom"}]}"#,
        Some(peer.clone()),
    )
    .err()
    .unwrap();
    assert!(error.message.contains("audit 904"));
    let mut desk = crate::open("desktop", b"{}", Some(peer)).unwrap();
    let request = json(json!({"provider":"pyrowave_custom","config":config(Codec::H264)})).unwrap();
    let refusal = desk.call("encoder.start", &request).unwrap_err();
    assert_eq!(refusal.message, error.message);
    assert_eq!(desk.call("audit", &[]).unwrap(), b"[]");
}

#[test]
#[ignore = "requires FFmpeg with libx264"]
fn registry_and_desktop_directly_select_the_filtered_software_provider() {
    let config = config(Codec::H264);
    let mut registry = crate::open(
        "registry",
        br#"{"codecs":[{"provider":"ffmpeg","backends":["software"]}]}"#,
        None,
    )
    .unwrap();
    let request = json(json!({"config":config,"selection":{"Require":"ffmpeg/software"}})).unwrap();
    registry.call("start", &request).unwrap();
    assert_eq!(
        registry.call("selected", &[]).unwrap(),
        br#""ffmpeg/software""#
    );
    drop(registry);
    let mut desk = crate::open("desktop", b"{}", None).unwrap();
    let request = json(
        json!({"provider":"ffmpeg","backends":["software"],"require":"software","config":config}),
    )
    .unwrap();
    assert_eq!(
        desk.call("encoder.start", &request).unwrap(),
        br#""ffmpeg/software""#
    );
    desk.call("encoder.close", &[]).unwrap();
}

#[cfg(all(target_pointer_width = "64", any(target_os = "linux", windows)))]
#[test]
fn native_nvenc_rejects_incompatible_cpu_input_before_driver_startup() {
    let mut nvenc = encoder(json!({"provider":"nvenc"}), None).unwrap();
    let inventory = candidates(&mut *nvenc);
    assert_eq!(inventory.len(), 1);
    assert_eq!(inventory[0].id, "nvenc");
    assert!(inventory[0].codecs.contains(&Codec::Av1));
    let refused = route(&mut *nvenc, "probe", "nvenc", &config(Codec::Av1)).unwrap_err();
    assert_eq!(refused.kind(), EncoderErrorKind::Unsupported);
    assert_eq!(candidates(&mut *nvenc), inventory);
    let native = provider("nvenc", None, None, false).unwrap();
    let mut target = config(Codec::Av1);
    target.input = FrameKind::Cpu(PixelFormat::Nv12);
    assert!(!native.scales(&target, (640, 480)));
    #[cfg(target_os = "linux")]
    {
        target.input = FrameKind::DmaBuf;
        assert!(native.scales(&target, (640, 480)));
    }
}

#[cfg(any(target_os = "linux", windows))]
#[test]
fn pyrowave_inventory_is_available_without_loading_a_library() {
    let mut ep = codecs();
    assert!(ep.call("pyrowave.installed_library", b"/library").is_err());
    let path = ep.call("pyrowave.installed_library", &[]).unwrap();
    assert_eq!(path, json(PyroWaveProvider::installed_library()).unwrap());
    let mut installed = encoder(json!({"provider":"pyrowave"}), None).unwrap();
    let inventory = candidates(&mut *installed);
    assert_eq!(inventory.len(), 1);
    assert_eq!(inventory[0].id, PyroWaveProvider::CANDIDATE);
    assert_eq!(inventory[0].codecs, [Codec::PyroWave]);
    assert!(route(&mut *installed, "probe", "other", &config(Codec::H264)).is_err());
    assert_eq!(candidates(&mut *installed), inventory);
}

#[cfg(any(target_os = "linux", windows))]
#[test]
fn pyrowave_requires_trusted_selection_and_preserves_probe_errors_if_diagnostics_drop() {
    let options = json!({"provider":"pyrowave_custom"});
    assert!(encoder(options.clone(), None).is_err());
    let denied = |reply: Value| {
        encoder(options.clone(), Some(Peer::new(move |_, _| json(&reply))))
            .err()
            .unwrap()
    };
    assert_eq!(denied(json!({"allow_load":"relative"})).code, 1);
    assert_eq!(denied(json!({"path":"/caller/path"})).code, 1);
    let refusal = denied(json!({"deny":{"reason":"\n","audit_id":821}}));
    assert!(refusal.message.contains("no log-safe reason"));
    assert!(refusal.message.contains("audit 821"));
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("private-missing-library");
    let (sender, receiver) = std::sync::mpsc::channel();
    let peer = Peer::new(move |event, payload| match event {
        "encoder.authorize_pyrowave_library" => {
            assert_eq!(parse::<Value>(payload)?["action"], "load_native_library");
            json(json!({"allow_load": missing}))
        }
        "encoder.diagnostic" => {
            sender
                .send(parse::<host::logging::Diagnostic>(payload)?)
                .unwrap();
            Err(Error::failed("test diagnostic sink dropped"))
        }
        _ => panic!("unexpected callback {event}"),
    });
    assert!(
        encoder(
            json!({"provider":"pyrowave_custom","path":"/caller/path"}),
            Some(peer.clone())
        )
        .is_err()
    );
    let mut ep = encoder(
        json!({"provider":"pyrowave_custom","diagnostics":true}),
        Some(peer),
    )
    .unwrap();
    let mut request = config(Codec::PyroWave);
    request.pyrowave = Some(PyroWaveConfig {
        wire_bitrate_bps: 50_000_000,
        packet_size: 1392,
        frame_header_bytes: 8,
        min_parity_shards: 2,
        critical_fec_percentage: 0,
        framing: PyroWaveFraming::LengthPrefixed,
        peer_link_bps: 0,
        peer_pace_bps: 0,
    });
    let err = route(&mut *ep, "probe", "pyrowave", &request).unwrap_err();
    assert_eq!(err.kind(), EncoderErrorKind::Unavailable);
    let host::logging::Diagnostic::Warning(warning) = receiver.try_recv().unwrap() else {
        panic!("expected probe warning")
    };
    assert_eq!(warning.operation, "pyrowave.probe");
    assert_eq!(warning.reason, err.reason());
    assert!(!warning.reason.contains("private-missing"));
    assert_eq!(candidates(&mut *ep)[0].id, "pyrowave");
}

#[cfg(windows)]
#[test]
fn windows_normalizes_explicit_luids_and_exposes_native_amf_without_device_access() {
    let mut amf = encoder(json!({"provider":"amf"}), None).unwrap();
    assert_eq!(candidates(&mut *amf)[0].id, streaming_host_encode::amf::ID);
    let resolve = |name: &'static str| {
        let peer = Peer::new(move |event, _| {
            assert_eq!(event, "codecs.windows_adapter.settings");
            json(json!({"name":name}))
        });
        let mut ep = crate::open("codecs", b"{}", Some(peer)).unwrap();
        parse::<Value>(&ep.call("windows_adapter.resolve", &[]).unwrap()).unwrap()
    };
    assert_eq!(resolve("dxgi:1:2")["Ok"], "dxgi:00000001:00000002");
    assert_eq!(resolve("luid:bad")["Err"]["evidence_incomplete"], false);
}

fn larger_picture() -> Vec<u8> {
    let frame = EncoderFrame::Cpu(CpuFrame {
        width: 640,
        height: 480,
        format: PixelFormat::Bgra8,
        sequence: 77,
        timestamp_ns: 1_000,
        color: None,
        bytes: vec![14; 640 * 480 * 4],
        planes: vec![CpuPlane {
            offset: 0,
            stride: 640 * 4,
        }],
    });
    crate::encoder::media::encode_frame(&frame).unwrap()
}

#[test]
fn callback_claiming_a_software_candidate_cannot_opt_into_the_builtin_scaler() {
    let peer = Peer::new(|op, _| match op {
        "encoder.open" | "encoder.cleanup" => json(EncoderResult::Ok(())),
        _ => panic!("unexpected {op}"),
    });
    let mut ep = encoder(json!({"provider":"callback"}), Some(peer)).unwrap();
    route(&mut *ep, "open", "software", &config(Codec::Av1)).unwrap();
    let packet = larger_picture();
    ep.call("validate_frame", &packet).unwrap();
    assert_eq!(ep.call("submit", &packet).unwrap_err().code, 1);
    ep.call("cleanup", &[]).unwrap();
}

#[test]
#[ignore = "requires FFmpeg with libsvtav1"]
fn software_av1_submission_drains_a_recoverable_keyframe() {
    let mut ep = encoder(json!({"provider":"ffmpeg","backends":["software"]}), None).unwrap();
    let inventory = candidates(&mut *ep);
    assert_eq!(inventory.len(), 1);
    assert_eq!(inventory[0].id, "software");
    assert!(inventory[0].codecs.contains(&Codec::Av1));
    let request = config(Codec::Av1);
    for op in ["probe", "open"] {
        route(&mut *ep, op, "software", &request).unwrap();
    }
    let control: Completion<EncoderResult<ControlResult>> =
        parse(&ep.call("control", br#""RequestKeyframe""#).unwrap()).unwrap();
    assert_eq!(control.result, Ok(ControlResult::Unsupported));
    assert!(control.decision.explanation().is_some());
    control.decision.check_result(true).unwrap();
    let packet = larger_picture();
    let completion: Completion<EncoderResult<bool>> =
        parse(&ep.call("submit", &packet).unwrap()).unwrap();
    assert_eq!(completion.result, Ok(true));
    completion.decision.check_result(true).unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut count = 0;
    loop {
        assert!(Instant::now() < deadline, "AV1 drain did not finish");
        match crate::encoder::media::decode_output(&ep.call("drain", &[]).unwrap()).unwrap() {
            DrainResult::Pending => std::thread::sleep(Duration::from_millis(1)),
            DrainResult::Complete => break,
            DrainResult::Output(unit) => {
                count += 1;
                assert_eq!(
                    (unit.sequence, unit.timestamp_ns, unit.keyframe),
                    (77, 1_000, true)
                );
                let mut body = vec![1];
                body.extend_from_slice(&unit.bytes);
                assert_eq!(
                    codecs().call("av1_access_unit_is_framed", &body).unwrap(),
                    b"true"
                );
            }
        }
    }
    assert_eq!(count, 1);
    ep.call("cleanup", &[]).unwrap();
    assert_eq!(candidates(&mut *ep), inventory);
}
