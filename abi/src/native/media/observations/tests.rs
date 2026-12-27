use super::*;
use std::path::Path;

const SESSION: &[u8] = br#"{"contract":"session-hooks/1","width":640}"#;
const ARRIVAL: &[u8] = br#"[0,{"frame":7,"rtp":9,"bytes":3,"idr":1,"rtt_ms":21,"variance_ms":2,"first_us":180,"assembled_us":200}]"#;

fn provider(package: &Path, name: &str) {
    let id = format!("core.session-hooks.{name}");
    let manifest = obj!({"id":id, "name":name, "contract":"session-hooks/1","version":"1.0.0"});
    std::fs::write(
        package.join(format!("session-hooks.{name}.json")),
        json(manifest).unwrap(),
    )
    .unwrap();
    let mut cc = std::process::Command::new("cc");
    if name == "legacy" {
        cc.arg("-DLEGACY");
    }
    assert!(
        cc.current_dir(env!("CARGO_MANIFEST_DIR"))
            .args([
                "-std=c11",
                "-shared",
                "-fPIC",
                "-Wall",
                "-Wextra",
                "-Werror",
                "-I../client/include",
                "src/native/media/observations/fixture.c",
                "-o"
            ])
            .arg(package.join(format!("{id}.so")))
            .status()
            .unwrap()
            .success()
    );
}

fn endpoint(root: &Path, data: &Path, units: bool) -> Box<dyn Endpoint> {
    let config = obj!({"id":"org.example.hooks","version":"1.0.0","private_data":data,"bundled_plugins":root});
    let peer = Peer::new(move |method, input| match method {
        "native.authorize" => json(true),
        "native.observe_units" => {
            assert_eq!(input, ARRIVAL);
            json(units)
        }
        _ => Err(Error::unsupported()),
    });
    open(&json(config).unwrap(), Some(peer)).unwrap()
}

fn events(n: &mut dyn Endpoint, i: usize) -> Vec<u8> {
    let proposal = n
        .call("media.hook.poll", &json([i, 1, 16]).unwrap())
        .unwrap();
    let (header, value) = split(&proposal).unwrap();
    assert_eq!(
        parse::<serde_json::Value>(header).unwrap(),
        obj!({"kind":1,"tag":21,"message":65537,"length":16})
    );
    assert_eq!(value.len(), 16);
    value.to_vec()
}

#[test]
fn extended_table_carries_all_records_and_receipts_through_the_same_context() {
    let (package, data) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    provider(package.path(), "current");
    let mut n = endpoint(package.path(), data.path(), true);
    assert_eq!(n.call("media.open", SESSION).unwrap(), b"1");
    let caps: serde_json::Value = parse(&n.call("media.hook.capabilities", b"0").unwrap()).unwrap();
    assert!(caps.as_object().unwrap().values().all(|v| *v == true));
    for (input, status) in [("0\n{}", "1"), ("0\n{ }", "0"), ("0\n{  }", "-7")] {
        assert_eq!(
            n.call("media.hook.prepare", input.as_bytes()).unwrap(),
            status.as_bytes()
        );
    }
    n.call("media.hook.connected", b"0\n{\"n\": 12}").unwrap();
    n.call("media.hook.block", b"[0,[7,1,3,6,2,5,1,2]]")
        .unwrap();
    n.call("media.hook.arrival", &[ARRIVAL, b"\n"].concat())
        .unwrap();
    n.call("media.hook.arrival", &[ARRIVAL, b"\n\0\n\xff"].concat())
        .unwrap();
    n.call(
        "media.hook.decoded",
        br#"[0,{"frame":7,"rtp":9,"submitted_us":222,"output_us":254}]"#,
    )
    .unwrap();
    n.call(
        "media.hook.presentation",
        br#"[0,{"kind":0,"id":33,"accepted":1,"frame":7}]"#,
    )
    .unwrap();
    n.call(
        "media.hook.presentation",
        br#"[0,{"kind":3,"time_us":378}]"#,
    )
    .unwrap();
    n.call(
        "media.hook.clock",
        br#"[0,{"position":2305843009213693952,"time_us":23,"rate":48000,"discontinuity":7}]"#,
    )
    .unwrap();
    n.call("media.hook.message", b"[0,72]\n\0\n\xff").unwrap();
    n.call("media.hook.gap", b"[0,4611686018427387904]")
        .unwrap();
    n.call("media.hook.counters",br#"[0,{"outcomes":[[0,0,0,0,0],[0,0,0,0,0],[1,6,2,5,1],[0,0,0,0,0]],"frames_complete":17,"wire_bytes":2305843009213693952}]"#).unwrap();
    assert_eq!(n.call("media.hook.poll", b"[0,0,32]").unwrap(), b"null");
    let route = n.call("media.hook.poll", b"[0,2,32]").unwrap();
    let (header, body) = split(&route).unwrap();
    assert_eq!(parse::<serde_json::Value>(header).unwrap()["tag"], 22);
    assert_eq!(body, br#"{"operation":"read"}"#);
    n.call("media.hook.result", b"[0,22,true]\n{}").unwrap();
    let msg = n.call("media.hook.poll", b"[0,3,32]").unwrap();
    assert!(split(&msg).unwrap().1.is_empty());
    n.call("media.hook.result", b"[0,23,false]\n").unwrap();
    for request in ["[0,4,32]", "[0,5,32]", "[0,6,32]", "[0,7,65501]"] {
        assert_eq!(
            n.call("media.hook.poll", request.as_bytes())
                .unwrap_err()
                .code,
            2
        );
    }
    assert_eq!(
        events(n.as_mut(), 0),
        [1, 1, 1, 1, 1, 2, 1, 1, 1, 1, 1, 1, 1, 4, 0, 0]
    );
    n.call("media.close", b"").unwrap();
    assert!(n.call("media.hook.gap", b"[0,2]").is_err());
}

#[test]
fn reject_bad_records_and_gate_coded_unit_access_before_dispatch() {
    let (package, data) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    provider(package.path(), "current");
    let mut n = endpoint(package.path(), data.path(), false);
    n.call("media.open", SESSION).unwrap();
    for (method, request) in [
        ("connected", "0\n[]"),
        ("prepare", "0\n{"),
        ("gap", "[1,12]"),
        ("block", "[0,[7,3,3,6,2,5,1,2]]"),
        ("block", "[0,[7,1,3,6,2,5,1,4]]"),
        ("presentation", r#"[0,{"kind":5}]"#),
        ("presentation", r#"[0,{"kind":1,"frame":1}]"#),
        ("message", "[0,7]"),
        ("poll", "[0,7,0]"),
        ("poll", "[0,7,2200001]"),
        ("clock", "[0,{}]"),
        ("counters", r#"[0,{"outcomes":[]}]"#),
        ("result", "[0,23,0]\n"),
    ] {
        assert_eq!(
            n.call(&format!("media.hook.{method}"), request.as_bytes())
                .unwrap_err()
                .code,
            1,
            "{request}"
        );
    }
    assert_eq!(
        n.call("media.hook.arrival", &[ARRIVAL, b"\n\0\n"].concat())
            .unwrap_err()
            .code,
        1
    );
    assert_eq!(
        n.call("media.hook.arrival", &[ARRIVAL, b"\n\0\n\xff"].concat())
            .unwrap_err()
            .code,
        2
    );
    assert_eq!(events(n.as_mut(), 0), [0; 16]);
    n.call("media.hook.arrival", &[ARRIVAL, b"\n"].concat())
        .unwrap();
    assert_eq!(events(n.as_mut(), 0)[2], 1);
}

#[test]
fn indices_do_not_alias_older_tables_disabled_providers_or_other_roles() {
    let (package, data) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    provider(package.path(), "current");
    provider(package.path(), "legacy");
    let mut n = endpoint(package.path(), data.path(), false);
    assert_eq!(n.call("media.open", SESSION).unwrap(), b"2");
    let caps: serde_json::Value = parse(&n.call("media.hook.capabilities", b"0").unwrap()).unwrap();
    let legacy = usize::from(caps["extended"].as_bool().unwrap());
    let current = 1 - legacy;
    let arg = format!("{legacy}\n{{}}");
    assert_eq!(
        n.call("media.hook.prepare", arg.as_bytes())
            .unwrap_err()
            .code,
        3
    );
    let now = json((legacy, obj!({"kind":3,"time_us":378}))).unwrap();
    assert_eq!(n.call("media.hook.presentation", &now).unwrap_err().code, 3);
    let presentation = json((legacy, obj!({"kind":0,"accepted":1,"frame":7,"id":33}))).unwrap();
    n.call("media.hook.presentation", &presentation).unwrap();
    assert_eq!(events(n.as_mut(), legacy)[5], 1);
    assert_eq!(events(n.as_mut(), current), [0; 16]);
    n.call("media.disable", &json(legacy).unwrap()).unwrap();
    assert_eq!(
        n.call("media.hook.presentation", &presentation)
            .unwrap_err()
            .code,
        1
    );
    assert_eq!(events(n.as_mut(), current), [0; 16]);
    n.call("media.close", b"").unwrap();
    n.call("media.open", br#"{"contract":"controller-source/1"}"#)
        .unwrap();
    assert_eq!(n.call("media.hook.capabilities", b"0").unwrap_err().code, 3);
}
