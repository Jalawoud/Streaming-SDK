//! Use the SDK's offline signed collection in an empty profile. No install,
//! download, update, activation or persistent state is performed.
use super::{Endpoint, Result, Value, bytes, call, json, parse};
use std::path::PathBuf;

const PROFILE: &str = "org.example.qualification";
const COLLECTION: &str = "streaming:collection";
const FILTER: &str = "tsuki.shadow-lift";
const PAD: &str = "tsuki.southpaw";

// An independent test signer for one data-only package. This key is
// pinned in the fixture and never installed in a repository.
fn signed_faces() -> Vec<u32> {
    use openssl::pkey::{Id, PKey};
    use streaming_client_plugins::{Operation, verify_bytes};

    let payload =
        b"streaming-module/1\ncontroller/face-map/1\nqualification.buttons\n\x02\x00\x03\x01";
    let key = PKey::public_key_from_raw_bytes(
        &[
            147, 106, 228, 107, 51, 73, 225, 99, 241, 107, 6, 159, 216, 246, 190, 241, 238, 67,
            117, 205, 183, 115, 33, 88, 237, 136, 226, 51, 2, 82, 203, 189,
        ],
        Id::ED25519,
    )
    .unwrap();
    let signature = [
        125, 110, 68, 162, 86, 67, 0, 236, 38, 22, 172, 57, 87, 226, 226, 229, 85, 208, 85, 107,
        54, 250, 179, 136, 241, 41, 228, 179, 50, 245, 108, 36, 163, 137, 143, 209, 32, 21, 154,
        237, 212, 157, 232, 74, 192, 86, 14, 106, 220, 255, 79, 200, 127, 222, 247, 135, 238, 75,
        89, 109, 232, 244, 217, 4,
    ];
    let mut altered = *payload;
    // Another valid permutation, still bound to the original signature.
    let end = altered.len();
    altered.swap(end - 1, end - 2);
    assert!(verify_bytes(&altered, &signature, &key).is_err());
    let mut damaged = signature;
    damaged[0] ^= 1;
    assert!(verify_bytes(payload, &damaged, &key).is_err());
    let verified = verify_bytes(payload, &signature, &key).unwrap();
    assert_eq!(verified.id, "qualification.buttons");
    assert_eq!(verified.operation.contract(), "controller/face-map/1");
    let Operation::Face(mapping) = verified.operation else {
        panic!("wrong signed operation")
    };
    let config = json!({
        "offline": {
            "id": "qualification.buttons",
            "contract": "controller/face-map/1",
            "publisher_key": key.raw_public_key().unwrap(),
            "sha256": openssl::sha::sha256(payload),
        },
        "artifact":{"bytes":payload.as_slice(),"signature":signature.as_slice()}
    });
    let mut corrupted = config.clone();
    corrupted["artifact"]["signature"] = json!(damaged.as_slice());
    assert!(Endpoint::open("repository", &bytes(corrupted)).is_err());
    let mut wrong = config.clone();
    wrong["artifact"]["bytes"] = json!(altered.as_slice());
    assert!(Endpoint::open("repository", &bytes(wrong)).is_err());
    let mut api = Endpoint::open("repository", &bytes(config)).unwrap();
    // No repository, metadata, arbitrary face transformation or activation.
    for method in [
        "store.read",
        "source.official",
        "install",
        "verify",
        "artifact",
        "face.apply",
    ] {
        assert!(api.call(method, b"null").is_err());
    }
    let masks = (0..16)
        .map(|nibble| {
            let input = 0x8000_0011 | nibble << 12;
            let output = call(&mut api, "map", json!(input)).unwrap();
            assert_eq!(output, mapping.apply(input));
            output.as_u64().unwrap() as u32
        })
        .collect();
    api.call("release", b"").unwrap();
    assert!(api.call("map", b"4096").is_err());
    masks
}

fn empty_root(isolated: bool) -> PathBuf {
    if !isolated {
        // run.py uses a private empty working directory for the direct control.
        return std::env::current_dir().unwrap();
    }
    // The isolated image has no home or operator profile. Only probe for
    // absent configuration inside its disposable, read-only installation.
    #[cfg(windows)]
    return std::env::current_exe()
        .unwrap()
        .parent()
        .unwrap()
        .to_owned();
    #[cfg(not(windows))]
    PathBuf::from("/")
}

pub(super) fn run(isolated: bool) -> Result<Value> {
    let root = empty_root(isolated);
    let profile = root.join(PROFILE);
    assert!(!profile.try_exists().unwrap());
    let mut api = Endpoint::open(
        "repository",
        &bytes(json!({"id":PROFILE,"version":"1.0.0","private_data":root})),
    )?;
    let layout = call(&mut api, "slot.layout", json!("video-filter/1"))?;
    let suffix = if cfg!(windows) { "dll" } else { "so" };
    assert_eq!(
        layout,
        json!({"layout":["video-filter","core.video-filter",suffix],"sharing":"exclusive","extra":true,"supports":true})
    );
    assert_eq!(parse(&api.call("face.supported", b"")?), true);
    let selected = call(&mut api, "selection.resolve", json!({"filter":"grayscale"}))?;
    assert_eq!(
        selected,
        json!({"active":[],"filter":{"kind":"grayscale"},"pad":null})
    );
    assert_eq!(
        call(&mut api, "selection.resolve", json!({"managed":true}))?,
        json!({"active":[],"filter":null,"pad":null})
    );
    let artifact = call(
        &mut api,
        "artifact.bytes",
        json!([COLLECTION, FILTER, null]),
    )?;
    let raw: Vec<u8> = serde_json::from_value(artifact["bytes"].clone()).unwrap();
    let table = raw.splitn(4, |&byte| byte == b'\n').nth(3).unwrap();
    assert_eq!(table.len(), 256 + 2048);
    let filter = call(&mut api, "artifact", json!([COLLECTION, FILTER, 100]))?;
    assert_eq!(filter["id"], FILTER);
    let eight = api.call("luma8", &(0..=255u8).collect::<Vec<_>>())?;
    let ten = api.call(
        "luma10",
        &(0..1024u16).flat_map(u16::to_le_bytes).collect::<Vec<_>>(),
    )?;
    assert_eq!(&eight, &table[..256]);
    assert_eq!(&ten, &table[256..]);
    let mut expanded = eight.clone();
    expanded.resize(1024, eight[255]);
    let wide: Vec<u16> = ten
        .chunks_exact(2)
        .map(|chunk| u16::from_le_bytes(chunk.try_into().unwrap()))
        .collect();
    assert_eq!(call(&mut api, "table", json!(false))?, json!(expanded));
    assert_eq!(call(&mut api, "table", json!(true))?, json!(wide));
    // Retain the approved artifact independently of the manager's active selection.
    let source = streaming_client_plugins::repository::official().unwrap();
    let pin = source.public_key().unwrap().raw_public_key().unwrap();
    let descriptor = source
        .catalog
        .plugins
        .iter()
        .find(|m| m.id == FILTER)
        .unwrap();
    let hash = openssl::sha::sha256(&raw);
    let digest: String = hash.iter().map(|byte| format!("{byte:02x}")).collect();
    assert_eq!(digest, descriptor.sha256);
    let mut local = Endpoint::open(
        "repository",
        &bytes(json!({
            "offline":{"publisher_key":pin,"id":descriptor.id,"contract":descriptor.contract,"sha256":hash},
            "artifact":artifact,
        })),
    )?;
    assert_eq!(
        local.call("luma8", &(0..=255u8).collect::<Vec<_>>())?,
        eight
    );
    assert_eq!(
        local.call(
            "luma10",
            &(0..1024u16).flat_map(u16::to_le_bytes).collect::<Vec<_>>()
        )?,
        ten
    );
    assert_eq!(call(&mut local, "table", json!(false))?, json!(expanded));
    assert_eq!(call(&mut local, "table", json!(true))?, json!(wide));
    assert!(local.call("luma10", b"\x01").is_err());
    assert!(local.call("map", b"8192").is_err());
    local.call("release", b"")?;
    assert!(local.call("table", b"true").is_err());
    assert!(api.call("luma10", b"\x01").is_err());
    api.call("release", b"")?;
    assert!(api.call("luma8", b"\x10").is_err());
    let mut damaged = artifact["signature"].clone();
    damaged[0] = json!(damaged[0].as_u64().unwrap() ^ 1);
    assert!(call(&mut api, "verify.bytes", json!([COLLECTION, raw, damaged])).is_err());
    assert!(api.call("luma8", b"\x10").is_err());
    assert_eq!(
        call(
            &mut api,
            "verify.bytes",
            json!([COLLECTION, raw, artifact["signature"]])
        )?,
        filter
    );
    // Southpaw's signed manifest restricts the managed package to Windows.
    // A local face-map transformation is independent of that selection.
    let admission = call(&mut api, "artifact", json!([COLLECTION, PAD, null]));
    let (pad, buttons) = if cfg!(windows) {
        let pad = admission?;
        assert_eq!(pad["id"], PAD);
        let buttons = call(&mut api, "map", json!(0x2001))?;
        assert_eq!(buttons, 0x4001);
        (pad, buttons)
    } else {
        assert!(
            admission
                .unwrap_err()
                .to_string()
                .contains("incompatible package")
        );
        assert!(call(&mut api, "map", json!(0x2001)).is_err());
        let buttons = call(&mut api, "face.apply", json!([[0, 2, 1, 3], 0x2001]))?;
        assert_eq!(buttons, 0x4001);
        (Value::Null, buttons)
    };
    api.call("release", b"")?;
    assert!(call(&mut api, "map", json!(0x2001)).is_err());
    assert!(!profile.try_exists().unwrap());
    Ok(
        json!({"layout":layout,"selected":selected,"filter":filter,"eight":eight,"ten":wide,
        "pad":pad,"buttons":buttons,"empty":true,"signed_faces":signed_faces()}),
    )
}
