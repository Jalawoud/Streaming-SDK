//! Same signed executable and deterministic SDR input through direct and
//! brokered paths. The Windows admission check reads session eligibility.
//! No desktop pixels are captured and no game or device is started.
use super::*;
use ed25519_dalek::{Signer, SigningKey, pkcs8::EncodePublicKey};
use serde_json::json;
use std::{
    fs,
    io::Write,
    num::NonZeroUsize,
    path::PathBuf,
    process::{Command, Stdio},
};
use streaming_host_module_state::{
    VerifiedModule, package_worker,
    permissions::{self, Action, Decision, Review, Status},
    signing_message,
};
use streaming_host_sdk::{
    encoder::{EncoderProvider, SubmitResult},
    lifecycle::ProviderScope,
    participation::Region,
};
use streaming_host_services::{MemoryAuditRecorder, StderrEmergencyLog};

#[cfg(target_os = "linux")]
mod cost;
mod handoff;

struct Temporary(PathBuf);
impl Drop for Temporary {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn sign(dir: &Path, executable: &Path) -> PathBuf {
    let id = "example.cpu";
    let image = package_worker(
        VerifiedModule::read_artifact(executable).unwrap(),
        include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../../host/examples/isolated-x264/manifest.json"
        )),
    )
    .unwrap();
    let key = SigningKey::from_bytes(&[73; 32]);
    let signature = key.sign(&signing_message(id, &image).unwrap());
    fs::write(
        dir.join("issuer.pem"),
        key.verifying_key()
            .to_public_key_pem(Default::default())
            .unwrap(),
    )
    .unwrap();
    fs::write(dir.join("signature"), signature.to_bytes()).unwrap();
    fs::write(dir.join("worker"), image).unwrap();
    let media = {
        #[cfg(target_os = "linux")]
        {
            let dynamic = Command::new("readelf")
                .env("LC_ALL", "C")
                .arg("-dW")
                .arg(executable)
                .output()
                .unwrap();
            assert!(dynamic.status.success());
            let text = String::from_utf8(dynamic.stdout).unwrap();
            let library = text
                .lines()
                .filter(|line| line.contains("(NEEDED)"))
                .find_map(|line| line.split_once("[libx264.so.")?.1.strip_suffix(']'))
                .unwrap();
            assert!(library.bytes().all(|b| b.is_ascii_digit()));
            json!({"encoder":{"libraries":[format!("libx264.so.{library}")]}})
        }
        #[cfg(windows)]
        {
            json!({})
        }
    };
    let path = dir.join("encoder.json");
    let package =
        json!({"id":id,"executable":"worker","pinned_key":"issuer.pem","signature":"signature"});
    fs::write(&path, json!({"package":package,"media":media}).to_string()).unwrap();
    path
}

fn verify_picture(label: &str, data: &[u8]) -> Vec<u8> {
    if let Some(export) = std::env::var_os("VIBESHINE_TEST_EXPORT_KEYFRAMES") {
        let path = PathBuf::from(export).join(format!("isolated-x264-{label}.h264"));
        fs::File::create_new(path).unwrap().write_all(data).unwrap();
        return Vec::new();
    }
    let mut decoder = Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-xerror",
            "-f",
            "h264",
            "-i",
            "-",
            "-frames:v",
            "1",
            "-pix_fmt",
            "gray",
            "-f",
            "rawvideo",
            "-",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    decoder.stdin.take().unwrap().write_all(data).unwrap();
    let output = decoder.wait_with_output().unwrap();
    assert!(output.status.success());
    assert_eq!(output.stdout.len(), 320 * 180);
    assert!(output.stdout[0] < 35 && output.stdout[320 * 180 - 1] > 210);
    output.stdout
}

#[test]
#[ignore = "requires the separately built trusted example isolated-x264"]
fn signed_cpu_encoder_matches_same_executable_and_rechecks_approval() -> Result<(), Error> {
    let worker = PathBuf::from(std::env::var_os("VIBESHINE_TEST_X264_WORKER").unwrap());
    let file = crate::tests::Database::new();
    let database = Database::open(&file.0)?;
    let dir = Temporary(file.0.with_extension("x264"));
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new().mode(0o700).create(&dir.0)?;
    }
    #[cfg(windows)]
    fs::create_dir(&dir.0)?;
    let config = sign(&dir.0, &worker);
    let host = NetworkHost::new(
        Arc::new(MemoryAuditRecorder::new(NonZeroUsize::new(32).unwrap())),
        Arc::new(StderrEmergencyLog),
    );
    let settings = || PluginSettings::new(database.clone());
    let load = || {
        SignedEncoderProvider::from_config(settings(), Some(host.clone()), &config)
            .unwrap()
            .1
    };
    let decide = |review: Review, action| {
        permissions::decide(
            &database,
            Decision {
                owner: review.owner,
                artifact: review.artifact,
                scope: review.scope,
                revision: review.revision,
                action,
                confirm_combinations: vec![],
                optional: vec![],
            },
        )
        .unwrap()
    };
    let diagnostic = load();
    let approval = decide(diagnostic.review()?, Action::Approve);
    let mut module = EncoderModule::open(&database)?;
    module.configure_playback(settings(), &host, &config);
    let registration = module
        .playback
        .as_ref()
        .expect("verified CPU playback registration");
    let playback = registration.provider.clone();
    let pending = playback.review()?;
    assert_ne!(pending.scope, approval.scope);
    assert_eq!(pending.status, Status::Pending);
    assert!(playback.enumerate().is_err());
    #[cfg(windows)]
    {
        let lease = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let mut request = Settings::default();
        request
            .options
            .insert("encoder".into(), "example.cpu/x264".into());
        assert!(module.cpu_capture_registry(&request, None, lease).is_none());
    }
    let approved = decide(pending, Action::Approve);
    assert_eq!(approved.status, Status::Approved);
    let lookup = |with_regions: bool| -> Result<Vec<u8>, Error> {
        let mut registry = EncoderRegistry::default();
        registration.register(&mut registry);
        if with_regions {
            registry.set_region_source(|_| {
                vec![Region {
                    x: 0,
                    y: 0,
                    width: 160,
                    height: 90,
                    qp_delta: 10,
                }]
            });
        }
        let check = module.check_synthetic(&registry, &host, Codec::H264)?;
        assert_eq!(check.backend, "example.cpu/x264");
        let unit = &check.units[0];
        assert_eq!(
            (unit.sequence, unit.timestamp_ns, unit.keyframe),
            (1, 16_666_667, true)
        );
        let direct = Command::new(&worker)
            .arg(if with_regions {
                "--reference-regions"
            } else {
                "--reference"
            })
            .output()?;
        assert!(direct.status.success());
        assert!(
            unit.bytes == direct.stdout,
            "sandboxed and reference H.264 bytes differ"
        );
        Ok(unit.bytes.clone())
    };
    let plain = lookup(false)?;
    let changed = lookup(true)?;
    assert!(
        plain != changed,
        "the worker must see the negotiated region"
    );
    let baseline = verify_picture("plain", &plain);
    let approved_image = verify_picture("regions", &changed);
    if !baseline.is_empty() {
        let changed_samples = (0..90)
            .flat_map(|y| y * 320..y * 320 + 160)
            .filter(|&i| baseline[i] != approved_image[i])
            .count();
        assert!(changed_samples > 0);
        println!("Decoded signed x264 region changed {changed_samples} of 14400 luma samples");
    }
    let scope = ProviderScope::new(Logger::stderr("cpu-test"));
    let format = EncoderConfig::new(
        Codec::H264,
        320,
        180,
        FrameRate {
            numerator: 60,
            denominator: 1,
        },
        6_000_000,
        FrameKind::Cpu(PixelFormat::Rgba8),
    );
    let frame = || {
        EncoderFrame::Cpu(CpuFrame {
            width: 320,
            height: 180,
            format: PixelFormat::Rgba8,
            color: None,
            bytes: vec![0; 320 * 180 * 4],
            sequence: 9,
            timestamp_ns: 99,
            planes: vec![CpuPlane {
                offset: 0,
                stride: 320 * 4,
            }],
        })
    };
    #[cfg(windows)]
    {
        use std::sync::atomic::{AtomicBool, Ordering};
        let lease = Arc::new(AtomicBool::new(true));
        let mut request = Settings::default();
        request.options.insert("encoder".into(), "".into());
        for preference in [None, Some("x264"), Some("another.cpu/x264")] {
            assert!(
                module
                    .cpu_capture_registry(&request, preference, lease.clone())
                    .is_none()
            );
        }
        let qualified = Some("example.cpu/x264");
        let retired = Arc::new(AtomicBool::new(false));
        assert!(
            module
                .cpu_capture_registry(&request, qualified, retired)
                .is_none()
        );
        let eligible = streaming_host_module_state::media_observers::eligible_user_session()
            .unwrap_or(false)
            && crate::eligible_media_desktop();
        let permitted = module.cpu_capture_registry(&request, qualified, lease.clone());
        assert_eq!(permitted.is_some(), eligible);
        if eligible {
            let live = lease.clone();
            let gated = playback
                .playback_attempt_for_capture(move || {
                    live.load(Ordering::Acquire) && crate::eligible_media_desktop()
                })
                .expect("interactive Default desktop and a current synthetic source");
            let mut pending = gated.open("x264", &format, &scope.context())?;
            assert!(matches!(pending.submit(frame())?, SubmitResult::Accepted));
            lease.store(false, Ordering::Release);
            assert!(
                pending.poll().is_err(),
                "output survived retirement of the source"
            );
            assert!(pending.submit(frame()).is_err());
            assert!(gated.open("x264", &format, &scope.context()).is_err());
            assert!(
                module
                    .cpu_capture_registry(&request, qualified, lease)
                    .is_none()
            );
            println!(
                "Windows source lease accepted synthetic input on an eligible desktop and retired queued output."
            );
        } else {
            println!(
                "Windows source lease denied an ineligible session or desktop. Interactive positive case untested."
            );
        }
    }
    let mut active = playback.open("x264", &format, &scope.context())?;
    assert!(matches!(active.submit(frame())?, SubmitResult::Accepted));
    decide(approved, Action::Revoke);
    assert!(active.poll().is_err(), "queued output survived revocation");
    assert!(active.submit(frame()).is_err());
    assert!(playback.enumerate().is_err());
    decide(playback.review()?, Action::Approve);
    assert!(
        active.submit(frame()).is_err(),
        "old session revived on reapproval"
    );
    assert!(lookup(false)? == plain);
    println!(
        "Signed x264 CPU worker matched the same executable ({} plain bytes, {} with ROI), enforced separate reviews, revoked queued output and recovered",
        plain.len(),
        changed.len()
    );
    Ok(())
}
