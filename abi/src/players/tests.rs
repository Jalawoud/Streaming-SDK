use super::*;
use serde_json::Value;

fn result(ep: &mut dyn Endpoint, method: &str, input: &[u8]) -> Value {
    parse(&ep.call(method, input).unwrap()).unwrap()
}

const CUSTOM: &[u8] =
    br#"{"contract":"stats-layout/1","scale_percent":90,"rows":["stream_stats"]}"#;
const SAMPLE: &[u8] = br#"{"width":1280,"height":720,"fps":60,"codec":"H.264","stats":{"received":60,"rendered":58,"live":1,"duration_us":1000000,"received_mbps":9.5},"policy":"keep","latency":"estimate"}"#;

#[test]
fn grants_and_default_deny() {
    assert!(open(br#"{"path":"foo"}"#, None).is_err());
    let mut ep = open(b"{}", None).unwrap();
    for (m, input) in [
        ("decoder.updated", b"{}".as_slice()),
        ("decoder.open", b"{}"),
        ("launcher.open", b"{}"),
        ("launcher.open", br#"{"bundled":123}"#),
        ("redirection.allows_paste", &[0xff]),
        ("hud.open", b"{}"),
        ("hud.format", SAMPLE),
    ] {
        assert!(ep.call(m, input).is_err(), "{m}");
    }
    let grants = ["client_hud", "client_launcher_input", "client_redirection"]
        .map(|name| ep.share(name).unwrap());
    drop(ep);
    let mut updates = with_shared(&grants, || crate::updates::open(b"{}", None)).unwrap();
    let inventory = result(&mut *updates, "inventory", &[]);
    assert_eq!(inventory[0]["id"], "client.video.hud");
    assert_eq!(inventory[1]["contract"], "launcher-input/1");
    assert_eq!(inventory[2]["target"], "any");
    assert!(
        updates
            .call("run", br#"{"app":"host","action":"status"}"#)
            .is_err()
    );
    let mut ep = open(b"{}", Some(Peer::new(|_, _| json(false)))).unwrap();
    assert_eq!(ep.call("decoder.updated", b"{}").unwrap_err().code, 2);
    assert_eq!(ep.call("launcher.open", b"{}").unwrap_err().code, 2);
}

#[test]
fn incomplete_authorization_never_starts_a_provider() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let attempts = AtomicUsize::new(0);
    let peer = Peer::new(move |_, _| match attempts.fetch_add(1, Ordering::Relaxed) {
        0 => Err(Error::failed("")),
        1 => Ok(Vec::new()),
        2 => Err(Error::failed("denied at console, audit 7")),
        _ => json(true),
    });
    let check = || {
        authorize(
            Some(&peer),
            &streaming_client_hud::MODULE,
            "hud.open",
            [100, 6, 10, 11, 0, 0],
        )
    };
    assert!(
        check()
            .unwrap_err()
            .message
            .contains("without an explanation")
    );
    assert!(check().unwrap_err().message.contains("expected"));
    assert_eq!(check().unwrap_err().message, "denied at console, audit 7");
    check().unwrap();
}

#[test]
fn custom_layout_uses_bundled_text_with_no_provider() {
    let mut ep = open(b"{}", None).unwrap();
    assert_eq!(
        result(&mut *ep, "hud.open", CUSTOM),
        object!({"source":"custom","layout":[90,6,0,0,0,0]})
    );
    assert!(ep.call("hud.open", CUSTOM).is_err());
    let value = result(&mut *ep, "hud.format", SAMPLE);
    assert_eq!(value["source"], "bundled");
    assert_eq!(value["rows"][1], "Received video: 9.5 Mbps");
    assert_eq!(value["policy"], "keep");
    let mut sample: Value = parse(SAMPLE).unwrap();
    for rows in [
        object!([""]),
        object!(["a\nb"]),
        object!(["a\0b"]),
        object!(["a".repeat(256)]),
        object!(vec!["a"; 17]),
    ] {
        sample["rows"] = rows;
        assert!(ep.call("hud.format", &json(&sample).unwrap()).is_err());
    }
    sample["rows"] = object!(["renderer text"]);
    assert_eq!(
        result(&mut *ep, "hud.format", &json(sample).unwrap())["rows"][0],
        "renderer text"
    );
    ep.call("hud.close", &[]).unwrap();
    assert!(ep.call("hud.format", SAMPLE).is_err());
}

#[cfg(target_os = "linux")]
mod signed {
    use super::*;
    use ed25519_dalek::{Signer, SigningKey};
    use sha2::{Digest, Sha256};
    use std::{fs, num::NonZeroUsize, path::Path, process::Command, sync::Arc};

    fn compile(dir: &Path, src: &str, flags: &[&str]) -> Vec<u8> {
        let file = dir.join("provider.so");
        let status = Command::new("cc")
            .current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap())
            .args(["-std=c11", "-fPIC", "-shared", src])
            .args(flags)
            .arg("-o")
            .arg(&file)
            .status()
            .unwrap();
        assert!(status.success());
        fs::read(file).unwrap()
    }

    fn install(dir: &Path, m: &streaming_updates::Module, bytes: &[u8], version: &str) {
        let digest = hex::encode(Sha256::digest(bytes));
        let manifest =
            object!({"id":m.id, "target":m.target, "contract":m.contract, "version":version,
            "sha256":digest, "size":bytes.len()})
            .to_string();
        let signature = hex::encode(key().sign(manifest.as_bytes()).to_bytes());
        fs::write(dir.join(&digest), bytes).unwrap();
        fs::write(
            dir.join("latest.json"),
            json(object!({"manifest":manifest,"signature":signature})).unwrap(),
        )
        .unwrap();
        streaming_updates::execute(m, "update").unwrap();
    }

    fn key() -> SigningKey {
        SigningKey::from_bytes(&[31; 32])
    }

    fn authorized() -> Box<dyn Endpoint> {
        open(
            b"{}",
            Some(Peer::new(|method, bytes| {
                assert_eq!(method, "players.authorize");
                let r: Value = parse(bytes)?;
                assert_eq!(r["target"], streaming_updates::TARGET);
                // Never approve a hardware or device request in this test.
                json(
                    r["request"]["system_hardware"] != true && r["request"]["vaapi_path"].is_null(),
                )
            })),
        )
        .unwrap()
    }

    #[test]
    fn installed_modules() {
        // Each child owns its clock, lazy paste policy and temporary local feed.
        const MODE: &str = "STREAMING_ABI_PLAYERS_CHILD";
        let Ok(mode) = std::env::var(MODE) else {
            for mode in ["signed", "invalid", "modular", "clock"] {
                let root = tempfile::tempdir().unwrap();
                let mut command = Command::new(std::env::current_exe().unwrap());
                command
                    .args(["--exact", "players::tests::signed::installed_modules"])
                    .env(MODE, mode)
                    .env("STREAMING_MODULES", root.path().join("pins.json"))
                    .env_remove("STREAMING_MODULAR_CLIENT");
                if mode == "modular" {
                    command.env("STREAMING_MODULAR_CLIENT", "1");
                }
                let result = command.output().unwrap();
                assert!(
                    result.status.success()
                        && String::from_utf8_lossy(&result.stdout).contains("1 passed"),
                    "{mode}: {} {}",
                    String::from_utf8_lossy(&result.stdout),
                    String::from_utf8_lossy(&result.stderr)
                );
            }
            return;
        };
        let pins_path = std::path::PathBuf::from(std::env::var_os("STREAMING_MODULES").unwrap());
        let dir = pins_path.parent().unwrap();
        let mut pins = object!({});
        for m in [
            streaming_client_hud::MODULE,
            streaming_client_decode::MODULE,
            launcher::MODULE,
            streaming_redirection::client::MODULE,
        ] {
            pins[m.id] = object!({"repository":dir, "key":hex::encode(key().verifying_key().to_bytes()),"native":true});
        }
        serde_json::to_writer(fs::File::create_new(&pins_path).unwrap(), &pins).unwrap();
        let mut ep = authorized();
        assert_eq!(ep.call("decoder.updated", b"{}").unwrap(), b"false");
        if mode == "modular" {
            assert!(ep.share("client_decode").is_err());
            assert!(!streaming_updates::configured(&streaming_client_decode::MODULE).unwrap());
            return;
        }
        let m = &streaming_redirection::client::MODULE;
        install(dir, m, br#"{"clipboard_max_bytes":2}"#, "2.0.0");
        if mode == "invalid" {
            let selection = streaming_updates::selected(m).unwrap().unwrap();
            fs::write(selection.path, b"broken").unwrap();
            assert_eq!(ep.call("redirection.allows_paste", b"a").unwrap(), b"false");
            let bad = b"\x7fELFbroken";
            for m in [
                streaming_client_hud::MODULE,
                streaming_client_decode::MODULE,
                launcher::MODULE,
            ] {
                install(dir, &m, bad, "2.0.0");
            }
            assert_eq!(result(&mut *ep, "hud.open", b"null")["source"], "bundled");
            assert!(ep.call("decoder.updated", b"{}").is_err());
            assert!(ep.call("launcher.open", b"{}").is_err());
            return;
        }
        for (text, accepted) in [("", false), ("é", true), ("éa", false), ("a\0", false)] {
            assert_eq!(
                result(&mut *ep, "redirection.allows_paste", text.as_bytes()),
                accepted
            );
        }
        let fixture = compile(dir, "abi/src/players/fixture.c", &[]);
        install(dir, &streaming_client_decode::MODULE, &fixture, "2.0.0");
        if mode == "clock" {
            unsafe extern "C" fn clock() -> u64 {
                1234
            }
            let owner = Arc::new(clock as unsafe extern "C" fn() -> u64);
            with_test_resource(
                "local",
                "decoder.clock",
                NonZeroUsize::new(Arc::as_ptr(&owner).expose_provenance()).unwrap(),
                size_of_val(owner.as_ref()),
                owner.clone(),
                || {
                    assert_eq!(
                        ep.call("decoder.updated", br#"{"clock":"local"}"#).unwrap(),
                        b"true"
                    );
                },
            );
            assert_eq!(ep.call("decoder.clock", &[]).unwrap(), b"1234");
            drop(ep);
            assert_eq!(Arc::strong_count(&owner), 2);
            assert!(authorized().call("decoder.updated", b"{}").is_err());
            return;
        }
        decoder(&mut *ep);
        hud(&mut *ep, dir, &fixture);
        launcher(&mut *ep, dir, &fixture);
    }

    fn decoder(ep: &mut dyn Endpoint) {
        let grant = ep.share("client_decode").unwrap();
        let mut inventory = with_shared(&[grant], || crate::updates::open(b"{}", None)).unwrap();
        assert_eq!(
            result(&mut *inventory, "inventory", &[])[0]["contract"],
            "ffmpeg-decoder/1"
        );
        // Use both the application Rust path and the ABI. The C fixture refuses
        // every open if initialization ran more than once.
        let rust = unsafe {
            streaming_client_decode::updated::<decode::Meta, decode::Packet>(decode::ml_frame_clock)
        }
        .unwrap()
        .unwrap();
        let context = unsafe { (rust.open)(std::ptr::null(), 0, 1, 3, 3) };
        assert!(!context.is_null());
        assert_eq!(ep.call("decoder.updated", b"{}").unwrap(), b"true");
        unsafe { (rust.close)(context) };
        let cfg = br#"{"width":3,"height":3,"format":1}"#;
        for bad in [
            br#"{"width":3,"height":3,"format":2}"#.as_slice(),
            br#"{"width":3,"height":3,"format":1,"system_hardware":true}"#,
            br#"{"width":3,"height":3,"format":1,"vaapi_path":"relative"}"#,
            br#"{"width":8192,"height":8192,"format":1}"#,
        ] {
            assert!(ep.call("decoder.open", bad).is_err());
        }
        assert_eq!(result(ep, "decoder.open", cfg)["frame_bytes"], 17);
        assert!(ep.call("decoder.open", cfg).is_err());
        assert!(ep.call("decoder.send", b"{}\n\0\0").is_err());
        assert!(ep.call("decoder.send", b"missing header").is_err());
        let before: u64 = parse(&ep.call("decoder.clock", &[]).unwrap()).unwrap();
        assert_eq!(
            ep.call(
                "decoder.send",
                b"{\"meta\":{\"tags\":[7,8,1,0],\"capture_host_us\":123}}\n\x07\0"
            )
            .unwrap(),
            b"0"
        );
        let frame = ep.call("decoder.receive", &[]).unwrap();
        let mut parts = frame.splitn(2, |b| *b == b'\n');
        let header: Value = parse(parts.next().unwrap()).unwrap();
        assert_eq!(header["meta"]["tags"][0], 7);
        assert_eq!(header["meta"]["capture_host_us"], 123);
        assert!(before > 0);
        assert!(header["meta"]["decode_submit_us"].as_u64().unwrap() >= before);
        assert_eq!(parts.next().unwrap(), &[7; 17]);
        assert_eq!(
            result(ep, "decoder.counts", &[]),
            object!({"acquired":1,"released":1})
        );
        assert!(ep.call("decoder.receive", &[]).unwrap().is_empty());
        ep.call("decoder.send", b"{}\n\x02\0").unwrap();
        assert!(ep.call("decoder.receive", &[]).is_err());
        assert_eq!(result(ep, "decoder.failure", &[]), "missingpacket");
        ep.call("decoder.reset", &[]).unwrap();
        assert!(result(ep, "decoder.failure", &[]).is_null());
        ep.call("decoder.send", b"{}\n\x03\0").unwrap();
        assert!(
            ep.call("decoder.receive", &[])
                .unwrap_err()
                .message
                .contains("no decoder details")
        );
        ep.call("decoder.close", &[]).unwrap();
        ep.call("decoder.open", br#"{"width":3,"height":3,"format":65536}"#)
            .unwrap();
        let packet = |size| {
            [
                json(object!({"packets":[{"size":size,"flags":2}],"critical_packets":1})).unwrap(),
                b"\n\x02\0".to_vec(),
            ]
            .concat()
        };
        assert!(ep.call("decoder.send", &packet(3)).is_err());
        ep.call("decoder.send", &packet(2)).unwrap();
        assert!(ep.call("decoder.send", &packet(2)).is_err());
        let reply = ep.call("decoder.receive", &[]).unwrap();
        assert_eq!(parse::<Value>(&reply).unwrap()["status"], "skipped");
        ep.call("decoder.close", &[]).unwrap();
    }

    fn hud(ep: &mut dyn Endpoint, dir: &Path, bad: &[u8]) {
        let m = &streaming_client_hud::MODULE;
        install(dir, m, &compile(dir, "modules/hud/compact.c", &[]), "2.0.0");
        let mut denied = open(b"{}", Some(Peer::new(|_, _| json(false)))).unwrap();
        assert!(denied.call("hud.open", b"null").is_err());
        assert_eq!(result(&mut *denied, "hud.open", CUSTOM)["source"], "custom");
        assert_eq!(
            result(ep, "hud.open", b"null")["layout"],
            object!([110, 8, 6, 10, 11, 0])
        );
        let text = result(ep, "hud.format", SAMPLE);
        assert_eq!(
            text["rows"][0],
            "1280x720 H.264 | In 60.00 FPS | Render 58.00 FPS"
        );
        assert_eq!(text["latency"], "estimate");
        install(dir, m, bad, "2.1.0");
        assert_eq!(result(ep, "hud.format", SAMPLE), text);
        ep.call("hud.close", &[]).unwrap();
        assert_eq!(result(ep, "hud.open", b"null")["layout"][0], 130);
        for _ in 0..2 {
            let value = result(ep, "hud.format", SAMPLE);
            assert_eq!(value["source"], "formatter_rejected");
            assert_eq!(value["policy"], "keep");
            assert_eq!(value["rows"][1], "Received video: 9.5 Mbps");
        }
        ep.call("hud.close", &[]).unwrap();
    }

    fn launcher(ep: &mut dyn Endpoint, dir: &Path, malformed: &[u8]) {
        const SOURCE: &str = "client/qt/tests/launcher_input_fixture.c";
        let bundled = compile(dir, SOURCE, &[]);
        install(dir, &launcher::MODULE, &bundled, "2.0.0");
        assert_eq!(result(ep, "launcher.open", b"{}")["source"], "selected");
        let poll = |ep: &mut dyn Endpoint| result(ep, "launcher.poll", &[])["samples"][0].clone();
        assert_eq!(poll(ep), object!({"id":42,"family":3,"buttons":0}));
        assert_eq!(poll(ep)["buttons"], 1);
        assert_eq!(
            result(ep, "launcher.action", br#"{"family":3,"pressed":1}"#)["action"],
            2
        );
        assert!(
            ep.call("launcher.action", br#"{"family":4,"pressed":1}"#)
                .is_err()
        );
        ep.call("launcher.suspend", b"true").unwrap();
        assert_eq!(poll(ep)["buttons"], 0);
        ep.call("launcher.close", &[]).unwrap();
        let path = dir.join("bundled.so");
        fs::write(&path, bundled).unwrap();
        // Retain an actual C table after removing its registration.
        let library = Arc::new(unsafe { libloading::Library::new(path) }.unwrap());
        let table = unsafe {
            library
                .get::<unsafe extern "C" fn() -> *const u32>(b"streaming_launcher_input_v1")
                .unwrap()()
        };
        let len = unsafe { *table.add(1) } as usize;
        let ptr = NonZeroUsize::new(table.expose_provenance()).unwrap();
        let request = br#"{"bundled":"builtin"}"#;
        with_test_resource("builtin", "launcher.input", ptr, 1, library.clone(), || {
            assert!(
                ep.call(
                    "launcher.open",
                    br#"{"selected":false,"bundled":"builtin"}"#
                )
                .is_err()
            );
        });
        for (version, flag) in [("2.1.0", "-DBAD_POLL"), ("2.2.0", "-DABI=2")] {
            install(
                dir,
                &launcher::MODULE,
                &compile(dir, SOURCE, &[flag]),
                version,
            );
            let start = with_test_resource(
                "builtin",
                "launcher.input",
                ptr,
                len,
                library.clone(),
                || result(ep, "launcher.open", request),
            );
            if flag == "-DBAD_POLL" {
                assert_eq!(start["source"], "selected");
                let tick = result(ep, "launcher.poll", &[]);
                assert_eq!(tick["samples"], object!([]));
                assert_eq!(tick["source"], "bundled");
                assert!(tick["reason"].is_string());
            } else {
                assert_eq!(start["source"], "bundled");
                assert!(start["reason"].is_string());
            }
            assert_eq!(Arc::strong_count(&library), 2);
            assert_eq!(poll(ep)["buttons"], 0);
            ep.call("launcher.close", &[]).unwrap();
            assert_eq!(Arc::strong_count(&library), 1);
        }
        install(dir, &launcher::MODULE, malformed, "2.3.0");
        ep.call("launcher.open", b"{}").unwrap();
        assert_eq!(
            result(ep, "launcher.action", br#"{"family":0,"pressed":6}"#),
            object!({"action":2,"fallback":true})
        );
        assert!(
            ep.call("launcher.poll", &[])
                .unwrap_err()
                .message
                .contains("invalid launcher input report")
        );
        assert!(
            ep.call("launcher.poll", &[])
                .unwrap_err()
                .message
                .contains("open launcher input first")
        );
    }
}
