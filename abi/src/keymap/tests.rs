use super::*;
use serde_json::Value;

fn request(ep: &mut dyn Endpoint, method: &str, arg: Value) -> Value {
    let out = ep.call(method, &json(arg).unwrap()).unwrap();
    parse(&out).unwrap()
}

#[test]
fn sdl_types_and_packets() {
    let ep = &mut *open(b"{}", None).unwrap();
    for (args, expected) in [
        (json!({"sdl":2,"kind":7}), "dualsense"),
        (json!({"sdl":3,"kind":7}), "switch_pro"),
        (
            json!({"sdl":2,"kind":2,"vid":0x045e,"pid":0x0b13}),
            "xbox_series",
        ),
        (json!({"sdl":3,"kind":-1}), "unknown"),
    ] {
        let model = request(ep, "sdl.model", args);
        assert_eq!(model, expected);
        let decoded: Model = serde_json::from_value(model).unwrap();
        assert_eq!(json!(decoded), expected);
    }
    let sample = json!({"buttons":1 | 1<<5 | 1<<11 | 1<<15 | 1<<17 | 1<<20,
                        "axes":[16384,-32768,-32768,32767,16384,32767]});
    assert_eq!(
        request(ep, "sdl.moonlight", sample.clone()),
        json!({"buttons":0x321401, "triggers":[128,255], "sticks":[16384,32767,-32768,-32767]})
    );
    let body = |pad, active_mask| {
        json(json!({"sample": sample, "pad":pad, "active_mask":active_mask})).unwrap()
    };
    assert!(ep.call("sdl.moonlight_body", &body(16, 1)).is_err());
    assert_eq!(
        ep.call("sdl.moonlight_body", &body(15, 0x8001)).unwrap(),
        [
            26, 0, 15, 0, 1, 128, 20, 0, 1, 20, 128, 255, 0, 64, 255, 127, 0, 128, 1, 128, 156, 0,
            50, 0, 85, 0
        ]
    );
    assert_eq!(
        ep.call("sdl.moonlight_body", &body(15, 1)).unwrap(),
        [
            26, 0, 15, 0, 1, 0, 20, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 156, 0, 0, 0, 85, 0
        ]
    );
}

#[test]
fn invalid_requests_are_recoverable() {
    assert!(open(br#"{"library":"external"}"#, None).is_err());
    let mut ep = open(b"{}", None).unwrap();
    for (method, input) in [
        ("package.provider", br#""../path""#.as_slice()),
        ("keys", b"null"),
        ("vk", b"-1"),
        ("sdl.model", br#"{"sdl":4,"kind":0}"#),
        ("sdl.moonlight", br#"{"buttons":0,"axes":[1,2]}"#),
        ("policy.prepare", b"path"),
        (
            "policy.motors",
            br#"{"kind":1,"low":65536,"high":0,"duration_ms":0}"#,
        ),
        ("policy.waveform", &[0; 3]),
        ("policy.waveform", &[0; 5]),
        ("policy.waveform", &vec![0; 4 + 65536 * 4]),
    ] {
        if !crate::contract("keymap")
            .unwrap()
            .lines()
            .any(|row| row.split('\t').next() == Some(method))
        {
            assert_eq!(ep.call(method, input).unwrap_err().code, 3);
            continue;
        }
        let err = ep.call(method, input).unwrap_err();
        assert_eq!(err.code, 1, "{method}");
        assert!(!err.message.is_empty());
    }
    assert_eq!(ep.call("unknown", b"").unwrap_err().code, 3);
    assert_eq!(
        request(&mut *ep, "sdl.model", json!({"sdl":3,"kind":12})),
        "steam"
    );
}

#[test]
fn role_specific_calls_and_grants_match_the_catalog() {
    let mut ep = open(b"{}", None).unwrap();
    let client = cfg!(feature = "client-modules");
    let host = cfg!(feature = "host-modules");
    let names: Vec<_> = crate::contract("keymap")
        .unwrap()
        .lines()
        .map(|line| line.split('\t').next().unwrap())
        .collect();
    for (method, enabled) in [
        ("bundled_keys", cfg!(feature = "host-protocol-values")),
        ("keys", cfg!(feature = "host-protocol-values")),
        ("client", client),
        ("policy.prepare", client),
    ] {
        assert_eq!(names.contains(&method), enabled);
        let result = ep.call(method, b"");
        if enabled {
            result.unwrap();
        } else {
            assert_eq!(result.unwrap_err().code, 3);
        }
    }
    for (grant, enabled) in [
        ("host_input", host),
        ("client_input", client),
        ("client_input_policy", client),
        ("client_input_package", client),
    ] {
        assert_eq!(names.contains(&format!("@share.{grant}").as_str()), enabled);
        assert_eq!(ep.share(grant).is_ok(), enabled);
    }
}

#[cfg(all(feature = "client-modules", feature = "host-modules"))]
mod combined {
    use super::*;
    use std::{fs, path::Path, process::Command};
    use streaming_client_input::{self as client, package, policy};

    #[test]
    fn updater_grants_preserve_role_and_contract() {
        let ep = open(b"{}", None).unwrap();
        assert!(ep.share("untrusted").is_err());
        let host = ep.share("host_input").unwrap();
        let client = ep.share("client_input").unwrap();
        let package = ep.share("client_input_package").unwrap();
        let policy = ep.share("client_input_policy").unwrap();
        drop(ep);
        let updates = || crate::updates::open(b"{}", None);
        assert!(with_shared(&[host, client.clone()], updates).is_err());
        assert!(with_shared(&[client, package.clone()], updates).is_err());
        let mut updater = with_shared(&[package, policy], updates).unwrap();
        let inventory: Value = parse(&updater.call("inventory", b"").unwrap()).unwrap();
        assert_eq!(inventory[0]["contract"], "client-input/1");
        assert_eq!(inventory[1]["contract"], "client-input-policy/1");
    }

    // Install via the real signed updater against a private local test repository.
    fn install(
        dir: &Path,
        grant: &str,
        module: &streaming_updates::Module<'_>,
        bytes: &[u8],
    ) -> Result<()> {
        use ed25519_dalek::{Signer, SigningKey};
        use sha2::{Digest, Sha256};
        let key = SigningKey::from_bytes(&[17; 32]);
        let pins = dir.join("pins.json");
        let mut sources: Value = parse(&fs::read(&pins).unwrap()).unwrap();
        sources[module.id] = json!({"repository":dir,"native":module.target != "any",
                                "key":hex::encode(key.verifying_key().to_bytes())});
        fs::write(&pins, json(sources).unwrap()).unwrap();
        let digest = hex::encode(Sha256::digest(bytes));
        let manifest = json!({"id":module.id,"contract":module.contract,"target":module.target,
                          "version":"1.0.1","sha256":digest,"size":bytes.len()})
        .to_string();
        let signature = hex::encode(key.sign(manifest.as_bytes()).to_bytes());
        fs::write(dir.join(&digest), bytes).unwrap();
        fs::write(
            dir.join("latest.json"),
            json(json!({"manifest":manifest,"signature":signature})).unwrap(),
        )
        .unwrap();
        let owner = open(b"{}", None)?.share(grant)?;
        let mut updater = with_shared(&[owner], || crate::updates::open(b"{}", None))?;
        updater.call("execute", &json(json!({"id":module.id,"action":"update"}))?)?;
        Ok(())
    }

    fn check_policy(ep: &mut dyn Endpoint, custom: bool) {
        assert_eq!(ep.call("policy.prepare", b"").unwrap(), b"");
        assert_eq!(request(ep, "policy.disconnect", json!(0x330)), !custom);
        let frame = json!({"held_ns":800000000,"buttons":4096,"mapped":4096,"lx":7000,"ly":-7000,
                      "enabled":true,"mouse":false});
        let motion = request(ep, "policy.controller", frame.clone());
        let (x, y) = if custom { (7, -7) } else { (2, 2) };
        assert_eq!(
            motion,
            json!({"x":x,"y":y,"hold":false,"mouse":true,"left":!custom,
                            "right":false,"stats":false})
        );
        let mut released = frame;
        released["held_ns"] = Value::Null;
        assert_eq!(request(ep, "policy.controller", released)["mouse"], false);
        assert_eq!(
            request(ep, "policy.shortcut", json!(122)),
            if custom { 109 } else { 122 }
        );
        assert_eq!(request(ep, "policy.shortcut", json!(113)), Value::Null);
        assert_eq!(
            request(ep, "policy.button", json!({"which":1,"swap":true})),
            if custom { 4 } else { 3 }
        );
        assert_eq!(
            request(ep, "policy.button", json!({"which":0,"swap":false})),
            Value::Null
        );
        assert_eq!(
            request(ep, "policy.wheel", json!({"value":9,"reverse":false})),
            if custom { 8 } else { 9 }
        );

        for (low, high, duration_ms, capped) in [
            (20, 40, 200, 200),
            (0, 40, 700, 250),
            (10, 0, 700, 250),
            (0, 0, 0, 0),
        ] {
            let motors = request(
                ep,
                "policy.motors",
                json!({"kind":5,"low":low,"high":high,"duration_ms":duration_ms}),
            );
            let adjust = |v| if custom && v != 0 { v + 1 } else { v };
            assert_eq!(
                motors,
                json!({"low":adjust(low),"high":adjust(high),"duration_ms":capped})
            );
        }
        let input = [42, 0, 0, 0, 1, 0, 2, 0, 3, 0, 0, 0, 0, 0, 0, 0];
        let expected = [2, 0, 3, 0, 5, 0, 0, 0, 0, 0, 0, 0];
        assert_eq!(
            ep.call("policy.waveform", &input).unwrap(),
            if custom { &expected } else { &input[4..] }
        );
    }

    #[test]
    fn signed_and_bundled_selection() {
        // Each SDK map and policy is pinned for the process. Isolate the operator's
        // configuration and the SDK's lazy state from the test runner.
        const MODE: &str = "STREAMING_ABI_KEYMAP_FIXTURE";
        let Ok(mode) = std::env::var(MODE) else {
            for mode in [
                "bundled",
                "maps",
                #[cfg(target_os = "linux")]
                "native",
                #[cfg(target_os = "linux")]
                "short",
            ] {
                let tmp = tempfile::tempdir().unwrap();
                let result = Command::new(std::env::current_exe().unwrap())
                    .args([
                        "--exact",
                        "keymap::tests::combined::signed_and_bundled_selection",
                        "--nocapture",
                    ])
                    .env(MODE, mode)
                    .env("STREAMING_MODULES", tmp.path().join("pins.json"))
                    .output()
                    .unwrap();
                let stdout = String::from_utf8_lossy(&result.stdout);
                let stderr = String::from_utf8_lossy(&result.stderr);
                assert!(
                    result.status.success() && stdout.contains("1 passed"),
                    "{mode} {stdout} {stderr}"
                );
                if mode == "short" {
                    assert!(
                        stderr.contains("incompatible input policy header"),
                        "{stderr}"
                    );
                }
            }
            return;
        };
        let pins = std::path::PathBuf::from(std::env::var_os("STREAMING_MODULES").unwrap());
        let dir = pins.parent().unwrap();
        serde_json::to_writer(fs::File::create_new(&pins).unwrap(), &json!({})).unwrap();
        let managed = mode != "bundled";
        let packaged = matches!(mode.as_str(), "native" | "short");
        if managed {
            install(dir, "host_input", &host_input::HOST, b"[[66,5,48]]").unwrap();
        }
        if mode == "maps" {
            assert!(install(dir, "client_input", &client::CLIENT, b"[[4,65],[4,66]]").is_err());
            install(dir, "client_input", &client::CLIENT, b"[[4,66]]").unwrap();
        }
        if packaged {
            let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("../modules/client/input");
            let path = dir.join("policy.so");
            let mut cc = Command::new("cc");
            if mode == "short" {
                cc.arg("-DSHORT_TABLE");
            }
            assert!(
                cc.args(["-std=c11", "-shared", "-fPIC", "-I"])
                    .arg(&src)
                    .arg(src.join("tests/custom.c"))
                    .arg("-o")
                    .arg(&path)
                    .status()
                    .unwrap()
                    .success()
            );
            let library = fs::read(path).unwrap();
            install(dir, "client_input_policy", &policy::MODULE, &library).unwrap();
            // Only test byte and metadata extraction for this opaque library member.
            let mut package = b"INPUT01\n".to_vec();
            for field in [b"[[4,66]]".as_slice(), &library, b"", b""] {
                package.extend_from_slice(&(field.len() as u32).to_le_bytes());
                package.extend_from_slice(field);
            }
            install(dir, "client_input_package", &package::PACKAGE, &package).unwrap();
        }

        let mut owner = open(b"{}", None).unwrap();
        let ep = &mut *owner;
        let bundled_client = ep.call("bundled_client", b"").unwrap();
        let bundled_keys = ep.call("bundled_keys", b"").unwrap();
        assert!(
            parse::<Vec<(u32, u8)>>(&bundled_client)
                .unwrap()
                .contains(&(4, 65))
        );
        assert!(
            parse::<Vec<(u8, u16, u16)>>(&bundled_keys)
                .unwrap()
                .contains(&(65, 4, 30))
        );
        assert_eq!(
            ep.call("client", b"").unwrap(),
            if managed {
                b"[[4,66]]".as_slice()
            } else {
                &bundled_client
            }
        );
        assert_eq!(
            ep.call("keys", b"").unwrap(),
            if managed {
                b"[[66,5,48]]".as_slice()
            } else {
                &bundled_keys
            }
        );
        assert_eq!(request(ep, "vk", json!(4)), if managed { 66 } else { 65 });
        if managed {
            // An unmapped scancode cannot fall through to the compiled map.
            assert_eq!(request(ep, "vk", json!(5)), Value::Null);
        }
        assert_eq!(request(ep, "vk", json!(512)), Value::Null);
        let meta = request(ep, "package.provider", json!("core.sdl-desktop"));
        let bytes = ep
            .call("package.provider_bytes", br#""core.sdl-desktop""#)
            .unwrap();
        if packaged {
            assert_eq!(meta["version"], "1.0.1");
            assert_eq!(meta["size"], bytes.len());
            assert_eq!(fs::read(meta["path"].as_str().unwrap()).unwrap(), bytes);
            assert_eq!(bytes, fs::read(dir.join("policy.so")).unwrap());
            assert_eq!(
                request(ep, "package.provider", json!("core.sdl-gamepad")),
                Value::Null
            );
        } else {
            assert_eq!(meta, Value::Null);
            assert!(bytes.is_empty());
        }
        check_policy(ep, mode == "native");
        if mode == "maps" {
            let grant = ep.share("client_input").unwrap();
            drop(owner);
            let mut updater = with_shared(&[grant], || crate::updates::open(b"{}", None)).unwrap();
            updater
                .call(
                    "execute",
                    br#"{"id":"client.input.devices","action":"rollback"}"#,
                )
                .unwrap();
            // Reopening in the same process must keep the old release mapping.
            assert_eq!(open(b"{}", None).unwrap().call("vk", b"4").unwrap(), b"66");
        }
    }
}
