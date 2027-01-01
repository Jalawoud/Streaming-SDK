//! Real paired HTTPS and signed worker IPC. Successful desktop activation
//! uses the existing no-device fixture. Withdrawal uses encrypted RTSP.
use super::*;
use ed25519_dalek::{Signer, SigningKey, pkcs8::EncodePublicKey};
use std::fs;
use streaming_host_module_state::{
    VerifiedModule,
    interfaces::assigned::Config,
    package_worker,
    permissions::{self, Action, Review, Status},
    signing_message,
};

#[allow(dead_code)]
mod studio {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../../examples/render/host.rs"
    ));
}

const FEATURE: &str =
    r#"<Feature provider="studio" id="review" client="core.review" version="2" capability="mix"/>"#;
const ARGS: &str = "appid=1&mode=1280x720x60&rikey=88888888888888888888888888888888&rikeyid=5";

struct Package(PathBuf);
impl Drop for Package {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn decide(p: &Pairing, r: &Review, action: Action) -> Review {
    permissions::decide(
        p.plugin_settings().database(),
        permissions::Decision {
            owner: r.owner.clone(),
            scope: r.scope.clone(),
            artifact: r.artifact.clone(),
            revision: r.revision,
            action,
            optional: vec![],
            confirm_combinations: vec![],
        },
    )
    .unwrap()
}

fn exercise(signed: bool) {
    let db = Database::new();
    let root = db.0.with_extension("studio");
    fs::create_dir(&root).unwrap();
    let _package = Package(root.clone());
    let mut approval = None;
    #[cfg(target_os = "linux")]
    let playback = std::env::var("STREAMING_TEST_STUDIO_PLAY").as_deref() == Ok("1");
    #[cfg(not(target_os = "linux"))]
    let playback = false;
    let configure = |p: Pairing| {
        if !signed {
            return p
                .with_stream_hooks(studio::Review)
                .with_launch_target(studio::TARGET)
                .unwrap();
        }
        let worker = PathBuf::from(std::env::var_os("STREAMING_TEST_LAUNCH_TARGET").unwrap());
        let key = SigningKey::from_bytes(&[52; 32]);
        let bytes = package_worker(
            VerifiedModule::read_artifact(&worker).unwrap(),
            include_bytes!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../../host/examples/launch_target.manifest.json"
            )),
        )
        .unwrap();
        fs::write(
            root.join("plugin.pem"),
            key.verifying_key()
                .to_public_key_pem(Default::default())
                .unwrap(),
        )
        .unwrap();
        fs::write(
            root.join("plugin.sig"),
            key.sign(&signing_message("example.studio", &bytes).unwrap())
                .to_bytes(),
        )
        .unwrap();
        fs::write(root.join("worker"), bytes).unwrap();
        let path = root.join("target.json");
        fs::write(
            &path,
            include_bytes!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../../host/examples/launch_target.json"
            )),
        )
        .unwrap();
        let (mut config, module) = Config::load(&path).unwrap();
        let db = p.plugin_settings().database();
        let pending = config.review(&module, db).unwrap();
        assert_eq!(pending.status, Status::Pending);
        assert!(config.open(&module, db).is_err());
        let denied = decide(&p, &pending, Action::Deny);
        assert!(config.open(&module, db).is_err());
        approval = Some(decide(&p, &denied, Action::Approve));
        config.target.as_mut().unwrap().namespace = "changed".into();
        assert!(config.open(&module, db).is_err());
        p.with_signed_launch_target(&path).unwrap()
    };
    let service = if playback {
        #[cfg(target_os = "linux")]
        {
            let mut configure = configure;
            let service = super::remote_sessions::configure_receiver(&db, false, |p| {
                configure(p.with_synthetic_desktop())
            });
            service.pairing.config.save(
                &serde_json::json!({"encoder":"software","sw_preset":"ultrafast","stream_audio":false,"pyrowave":false}),
                false, None).unwrap();
            service
        }
        #[cfg(not(target_os = "linux"))]
        unreachable!()
    } else {
        let mut service = Service::configure(&db, configure);
        service.enable_streaming();
        service
    };
    let device = Device::new();
    let (pin, proof, matched) = transcript(&service, &device, PIN);
    assert!(matched);
    pair_command(&service.server, "clientpairingsecret", &proof);
    assert_eq!(
        field(
            &https(&service.server, &pin, Some(&device), CONFIRM),
            "paired"
        ),
        "1"
    );
    assert!(!http(&service.server, "/serverinfo").contains(FEATURE));
    let sessions = service.server.handler.sessions.as_ref().unwrap().clone();
    let server = service.server.start().unwrap();
    let call = |query: &str| exchange_tls(server.https_addr(), &pin, Some(&device), query);
    // Optional local integration driver. Only the short-lived loopback
    // pairing created by this test is written to the private fixture.
    #[cfg(target_os = "linux")]
    let client = if signed && let Some(program) = std::env::var_os("STREAMING_TEST_STUDIO_CLIENT") {
        use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
        let profiles = root.join("config/example-client");
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&profiles)
            .unwrap();
        let port = server.http_addr().port();
        let mut file = fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(profiles.join(format!("127.0.0.1_{port}.pair")))
            .unwrap();
        writeln!(
            file,
            "streaming-profile-v1\n{}\n{}\n{port:016x}\n{}\n{}\n{}",
            service.pairing.host.id,
            server.https_addr().port(),
            HEXLOWER.encode(&device.cert),
            HEXLOWER.encode(device.key.secret_pkcs8_der()),
            HEXLOWER.encode(&pin)
        )
        .unwrap();
        let root = root.clone();
        Some(move |phase: &str| {
            let status = std::process::Command::new(&program)
                .arg(&root)
                .arg(port.to_string())
                .arg(phase)
                .status()
                .unwrap();
            assert!(status.success(), "client phase {phase} failed");
        })
    } else {
        None
    };
    #[cfg(not(target_os = "linux"))]
    let client: Option<fn(&str)> = None;
    let advert = call("/serverinfo");
    assert!(advert.contains(FEATURE), "{advert}");
    assert!(call("/review-v2/mix/serverinfo").contains(FEATURE));
    assert!(!call("/review-v2/other/serverinfo").contains(FEATURE));
    let launch = format!("/review-v2/mix/launch?{ARGS}");
    let resume = format!("/review-v2/mix/resume?pairedSessionApp=1&{ARGS}");
    for bad in [launch.replace("mix", "wrong"), launch.replace("v2", "v1")] {
        assert!(!call(&bad).contains("<sessionUrl0>"));
    }
    let play = |phase: &str, query: &str, field_name: &str| {
        let url = if let Some(client) = &client {
            client(phase);
            if playback {
                let path = root.join("reservation.url");
                let receipt = fs::read_to_string(&path).unwrap();
                fs::remove_file(path).unwrap();
                receipt.trim().to_owned()
            } else {
                String::new()
            }
        } else {
            let reply = call(query);
            assert_eq!(field(&reply, field_name), "1", "{reply}");
            field(&reply, "sessionUrl0").to_string()
        };
        assert!(sessions.has_pending_target());
        if client.is_none() || playback {
            assert!(!url.is_empty(), "missing paired session URL");
        }
        if playback {
            #[cfg(target_os = "linux")]
            {
                receive(&root, &url, phase);
                let start = std::time::Instant::now();
                while !sessions.has_paused_target() {
                    assert!(
                        start.elapsed() < Duration::from_secs(5),
                        "target failed to pause"
                    );
                    thread::sleep(Duration::from_millis(20));
                }
                println!("PASS {phase} retained the paired target on authenticated disconnect");
            }
        } else {
            let live = sessions.connect_fixture();
            assert_eq!(live.reused_display, phase == "resume");
            live.pause();
        }
    };
    play("launch", &launch, "gamesession");
    assert!(!call(&resume.replace("/review-v2/mix", "")).contains("<sessionUrl0>"));
    assert!(!call(&resume.replace("mix", "wrong")).contains("<sessionUrl0>"));
    play("resume", &resume, "resume");
    if let Some(approval) = approval {
        let pending = call(&resume);
        assert_eq!(field(&pending, "resume"), "1", "{pending}");
        let revoked = decide(&service.pairing, &approval, Action::Revoke);
        assert_eq!(revoked.status, Status::Revoked);
        assert!(!call("/serverinfo").contains(FEATURE));
        assert!(!call("/review-v2/mix/serverinfo").contains(FEATURE));
        let rtsp = encrypted_h264_exchange(&pending, &[0x88; 16], "1280", "720");
        assert!(rtsp.starts_with("RTSP/1.0 403"), "{rtsp}");
        assert!(rtsp.contains("X-Vibeshine-Reason: AUTHORIZATION_DENIED"));
        let audit: u64 = rtsp
            .lines()
            .find_map(|line| line.strip_prefix("X-Vibeshine-Audit-ID: "))
            .unwrap()
            .parse()
            .unwrap();
        let records = service.audit.snapshot().unwrap();
        let entry = records.iter().find(|e| e.id.get() == audit).unwrap();
        assert_eq!(entry.condition.reason, ReasonCode::AuthorizationDenied);
        assert_eq!(entry.decision, Decision::Reject);
        if let Some(client) = &client {
            client("withdrawn");
        }
        assert!(!sessions.has_pending_reservation());
        for path in [resume.clone(), resume.replace("/review-v2/mix", ""), launch] {
            assert!(!call(&path).contains("<sessionUrl0>"));
        }
    }
}

#[cfg(target_os = "linux")]
fn receive(root: &std::path::Path, url: &str, phase: &str) {
    use std::process::Command;
    let port: u16 = url
        .strip_prefix("rtspenc://127.0.0.1:")
        .unwrap()
        .parse()
        .unwrap();
    assert_ne!(port, 0);
    let path = root.join(format!("{phase}.h264"));
    let status = Command::new(std::env::var_os("VIBESHINE_TEST_MOONLIGHT_CODEC_ORACLE").unwrap())
        .args([url, "1280x720x60", "88", "vibeshine-input", "sdr", "1", "2"])
        .arg(&path)
        .status()
        .unwrap();
    assert!(status.success());
    let result = Command::new("ffmpeg")
        .args(["-v", "error", "-xerror", "-f", "h264", "-i"])
        .arg(path)
        .args([
            "-vf",
            "scale=16:16",
            "-f",
            "rawvideo",
            "-pix_fmt",
            "rgb24",
            "pipe:1",
        ])
        .output()
        .unwrap();
    assert!(result.status.success());
    let frames = result.stdout.len() / (16 * 16 * 3);
    assert_eq!(result.stdout.len(), frames * 16 * 16 * 3);
    assert!((10..=150).contains(&frames));
    assert!(result.stdout.iter().all(|v| *v <= 3));
    println!("PASS {phase} encrypted PLAY decoded {frames} synthetic black pictures");
}

#[test]
fn linked_review_target() {
    exercise(false);
}

#[test]
#[ignore = "set STREAMING_TEST_LAUNCH_TARGET to the SDK launch_target example"]
fn signed_review_target() {
    exercise(true);
}
