use super::super::*;
use crate::plugins::native::VideoDraw;
use std::{fs, process::Command};
use streaming_security::Mediator;

#[cfg(all(windows, target_env = "gnu"))]
mod migration;

fn compile(source: &str, flags: &[&str]) -> Result<tempfile::TempDir> {
    let dir = tempfile::tempdir()?;
    let mut cc = Command::new("cc");
    cc.current_dir(env!("CARGO_MANIFEST_DIR")).args([
        "-std=c11",
        "-O2",
        "-Wall",
        "-Wextra",
        "-Werror",
        "-shared",
        "-I../client/include",
    ]);
    #[cfg(target_os = "linux")]
    cc.arg("-fPIC");
    cc.args(flags);
    let path = dir.path().join(format!(
        "core.video-decode.policy.{}",
        std::env::consts::DLL_EXTENSION
    ));
    assert!(cc.arg(source).arg("-o").arg(&path).status()?.success());
    eprintln!(
        "decoder policy SHA-256 {}",
        hex::encode(openssl::sha::sha256(&fs::read(path)?))
    );
    Ok(dir)
}

fn configure(root: &Path, declared: bool, mode: &str) -> Result<()> {
    let file = "video-decode.policy.json";
    let mut binding: serde_json::Value = serde_json::from_slice(&fs::read(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../client/examples/decoder")
            .join(file),
    )?)?;
    binding["decoderPlan"] = declared.into();
    binding["settings"][0]["default"] = mode.into();
    fs::write(root.join(file), serde_json::to_vec(&binding)?)?;
    Ok(())
}

const MODE: Mode = Mode {
    width: 3840,
    height: 2160,
    fps: 60,
};

fn open(root: &Path, sandbox: bool, approve: bool) -> Result<(Decoder, Mediator)> {
    let (factory, grant) = Factory::<VideoDecoder>::policy_fixture(root, sandbox, approve)?;
    assert!(factory.policy_only() && !factory.hardware());
    let d = Decoder::selected(
        Some(factory),
        &DecodePreference::Explicit(Profile::H264),
        MODE,
        DecoderPolicy::Software,
    )?;
    Ok((d, grant))
}

fn decode_first(decoder: &mut Decoder) -> Result<Vec<u8>> {
    decode_first_with_counts(decoder, (0, 0))
}

fn decode_first_with_counts(decoder: &mut Decoder, counts: (u64, u64)) -> Result<Vec<u8>> {
    let mut input = DEMO;
    let unit = read_fixture_unit(&mut input, 0)?.unwrap();
    let mut frame = decoder.frame();
    let meta = decoder.metadata(&unit)?;
    decoder.send(&unit, meta)?;
    let output = decoder.receive(
        &mut frame,
        Some(&unit),
        #[cfg(windows)]
        None,
    )?;
    assert!(matches!(output, DecodeOutput::Frame));
    assert_eq!(decoder.surface_counts(), counts);
    Ok(frame.0)
}

fn check(modes: &[bool]) -> Result<()> {
    let fixture = "native/tests/decoder_policy.c";
    let short = compile(fixture, &["-DSHORT_TABLE"])?;
    let mixed = compile(fixture, &["-DMIXED_TABLE"])?;
    let invalid = compile(fixture, &[])?;
    let example = compile("../client/examples/decoder/policy.c", &[])?;
    let mut original = Decoder::selected(
        None,
        &DecodePreference::Explicit(Profile::H264),
        MODE,
        DecoderPolicy::Software,
    )?;
    let reference = decode_first(&mut original)?;
    assert!(reference.iter().any(|&p| p > 128));
    drop(original);
    let traffic = Factories::<VideoDraw>::take_draw_traffic;
    for &sandbox in modes {
        for bad in [&short, &mixed] {
            configure(bad.path(), true, "Adaptive")?;
            assert!(Factory::<VideoDecoder>::policy_fixture(bad.path(), sandbox, true).is_err());
        }
        for mode in ["Adaptive", "Software only", "Follow viewer"] {
            configure(invalid.path(), true, mode)?;
            let Err(error) = open(invalid.path(), sandbox, true) else {
                panic!("accepted invalid decoder policy {mode}")
            };
            assert!(
                error.to_string().contains("declined or exceeded"),
                "{error}"
            );
        }
        let root = example.path();
        configure(root, false, "Adaptive")?;
        assert!(open(root, sandbox, true).is_err());
        configure(root, true, "Adaptive")?;
        assert!(open(root, sandbox, false).is_err());
        traffic();
        let (mut decoder, grant) = open(root, sandbox, true)?;
        let setup = traffic();
        assert_eq!(setup.0 > 0, sandbox);
        assert!(!decoder.hardware && !decoder.software_retry);
        assert!(decode_first(&mut decoder)? == reference);
        let mut input = DEMO;
        read_fixture_unit(&mut input, 0)?.unwrap();
        let unit = read_fixture_unit(&mut input, 1)?.unwrap();
        let mut frame = decoder.frame();
        let meta = decoder.metadata(&unit)?;
        decoder.send(&unit, meta)?;
        grant.revoke();
        assert!(
            decoder
                .receive(
                    &mut frame,
                    Some(&unit),
                    #[cfg(windows)]
                    None,
                )
                .is_err()
        );
        let meta = decoder.metadata(&unit)?;
        assert!(decoder.send(&unit, meta).is_err());
        assert_eq!(traffic(), (0, 0, 0));
        eprintln!(
            "sandbox={sandbox}, decoder setup {setup:?}, identical first 4K frame, no policy IPC during decoding, revoked queued and subsequent packets denied"
        );
        let (mut replacement, _) = open(root, sandbox, true)?;
        assert!(decode_first(&mut replacement)? == reference);
        assert!(decode_first(&mut decoder).is_err());
        if sandbox {
            crate::plugins::authority::rotate();
            assert!(decode_first(&mut replacement).is_err());
            let (mut next, _) = open(root, true, true)?;
            assert!(decode_first(&mut next)? == reference);
            assert!(decode_first(&mut replacement).is_err());
        }
    }
    Ok(())
}

#[test]
#[cfg(target_os = "linux")]
fn trusted_decoder_policy() -> Result<()> {
    check(&[false])
}

#[test]
#[ignore = "run serially, rotates the SDK User activation and requires a C compiler"]
fn isolated_decoder_policy() -> Result<()> {
    check(&[false, true])
}

#[test]
#[cfg(target_os = "linux")]
#[ignore = "run serially with SDL_VIDEODRIVER=dummy, SDK User isolation and a VA-API device"]
fn isolated_decoder_vaapi_recovery() -> Result<()> {
    assert_eq!(std::env::var("SDL_VIDEODRIVER")?, "dummy");
    let node = std::env::var_os("MOONLIGHT_TEST_RENDER_NODE")
        .map(PathBuf::from)
        .ok_or("specify a VA-API render node")?
        .canonicalize()?;
    let count_fds = || -> Result<usize> {
        Ok(fs::read_dir("/proc/self/fd")?
            .flatten()
            .filter(|entry| entry.path().canonicalize().is_ok_and(|p| p == node))
            .count())
    };
    let initial_fds = count_fds()?;
    let preference = DecodePreference::vaapi(crate::VaapiDevice::Path(node.clone()), None)?;
    let example = compile("../client/examples/decoder/policy.c", &[])?;
    let root = example.path();
    let signal = Arc::new(AtomicBool::new(false));
    let traffic = Factories::<VideoDraw>::take_draw_traffic;
    for sandbox in [false, true] {
        for (setting, retry) in [("Hardware only", false), ("Adaptive", true)] {
            configure(root, true, setting)?;
            let (factory, grant) = Factory::<VideoDecoder>::policy_fixture(root, sandbox, true)?;
            let mut config = OutputConfig {
                mode: MODE,
                decoder: DecoderPolicy::Automatic,
                ..Default::default()
            };
            config.providers.decoder = Some(factory);
            let source = OutputSource::Fixture;
            with_output(source, &signal, &preference, config, |viewer| {
                assert!(viewer.decoder.hardware);
                assert_eq!(viewer.decoder.software_retry, retry);
                assert!(count_fds()? > initial_fds);
                traffic();
                let mut input = DEMO;
                for seq in 0..5 {
                    let unit = read_fixture_unit(&mut input, seq)?.unwrap();
                    assert_eq!(viewer.process(0, unit)?, DecodeProgress::Normal);
                }
                assert_eq!(viewer.decoder.surface_counts(), (5, 5));
                assert_eq!(viewer.stats.presented, 5);
                viewer.inject_vaapi_output_failure()?;
                let unit = read_fixture_unit(&mut input, 5)?.unwrap();
                let progress = viewer.process(0, unit);
                if retry {
                    assert_eq!(progress?, DecodeProgress::NeedIdr);
                    assert!(!viewer.decoder.hardware && viewer.recovering());
                    assert_eq!(count_fds()?, initial_fds);
                    let mut replay = DEMO;
                    let keyframe = read_fixture_unit(&mut replay, 6)?.unwrap();
                    assert!(keyframe.idr);
                    assert_eq!(viewer.process(1, keyframe)?, DecodeProgress::Normal);
                    assert_eq!(viewer.stats.presented, 6);
                    assert!(!viewer.recovering());
                    assert_eq!(viewer.decoder.surface_counts(), (0, 0));
                    grant.revoke();
                    let next = read_fixture_unit(&mut replay, 7)?.unwrap();
                    let error = viewer.process(1, next).unwrap_err();
                    assert!(error.to_string().contains("activation expired"), "{error}");
                    assert_eq!(viewer.stats.presented, 6);
                } else {
                    let error = progress.unwrap_err();
                    assert!(
                        error
                            .to_string()
                            .contains("injected decoder-output failure")
                    );
                    assert!(viewer.decoder.hardware && !viewer.recovering());
                    assert_eq!(viewer.stats.presented, 5);
                }
                assert_eq!(traffic(), (0, 0, 0));
                eprintln!(
                    "sandbox={sandbox} policy={setting}: five VA-API outputs, matched releases, recovery allowed={retry}, zero per-frame policy requests"
                );
                Ok(())
            })?;
            assert_eq!(count_fds()?, initial_fds);
        }
    }
    Ok(())
}
