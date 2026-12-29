use super::*;
fn call(e: &mut dyn Endpoint, method: &str, v: Value) -> Result<Value> {
    parse(&e.call(method, &json(v)?)?)
}

#[test]
fn signatures_and_receipts_checked_before_lineage() -> Result<()> {
    let mut ep = open(b"{}", None)?;
    let e = &mut *ep;
    let s = call(e, "source.official", Value::Null)?;
    assert!(
        call(e, "source.admits", object!([s, s]))?
            .as_bool()
            .unwrap()
    );
    let mut changed = s.clone();
    changed["catalog"]["name"] = object!("unexpected");
    assert!(call(e, "source.admits", object!([s, changed])).is_err());
    assert!(call(e, "source.validate", changed).is_err());
    assert_eq!(call(e, "source.validate", s)?, Value::Null);
    Ok(())
}

#[test]
fn real_signed_library_and_session() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let config = json(
        object!({"id":"test.repository","version":"1.0.0","private_data":dir.path(),"bundled_plugins":dir.path()}),
    )?;
    const FILTER: &str = "tsuki.shadow-lift";
    let mut ep = open(&config, None)?;
    let e = &mut *ep;
    assert!(call(e, "store.verify", object!(FILTER)).is_err());
    call(e, "install", object!([repository::OFFICIAL, FILTER]))?;
    call(e, "enable", object!([FILTER, true]))?;
    let artifact = object!([repository::OFFICIAL, FILTER, 0]);
    assert_eq!(call(e, "artifact", artifact.clone())?["id"], FILTER);
    assert_eq!(e.call("luma8", &[0, 42, 255])?, [0, 42, 255]);
    assert_eq!(e.call("luma10", &[255, 3])?, [255, 3]);
    assert!(e.call("luma10", &[255]).is_err());
    assert!(
        call(
            e,
            "artifact",
            object!([repository::OFFICIAL, "missing", null])
        )
        .is_err()
    );
    assert!(e.call("luma8", &[1, 2]).is_err());
    call(e, "artifact", artifact)?;
    assert_eq!(call(e, "table", object!(false))?[42], 42);
    drop(ep);

    let mut reopened = open(&config, None)?;
    let e = &mut *reopened;
    call(e, "store.verify", object!(FILTER))?;
    assert_eq!(
        call(e, "store.read", Value::Null)?["installed"][FILTER]["enabled"],
        true
    );
    call(e, "uninstall", object!(FILTER))?;
    assert!(call(e, "store.verify", object!(FILTER)).is_err());
    Ok(())
}

#[test]
fn typed_helpers() -> Result<()> {
    let mut ep = open(b"{}", None)?;
    let e = &mut *ep;
    assert_eq!(
        call(e, "manifest.valid_id", object!("example.filter"))?,
        true
    );
    assert_eq!(call(e, "manifest.valid_id", object!("core.filter"))?, false);
    assert_eq!(call(e, "paths.valid_id", object!("../bad"))?, false);
    assert_eq!(
        call(e, "slot.layout", object!("video-filter/1"))?["layout"][0],
        "video-filter"
    );
    assert_eq!(call(e, "face.apply", object!([[1, 0, 3, 2], 4097]))?, 8193);
    assert!(call(e, "face.apply", object!([[1, 1, 3, 2], 4097])).is_err());
    assert!(call(e, "paths.ensure", Value::Null).is_err());
    Ok(())
}

fn config(root: &std::path::Path) -> Result<Vec<u8>> {
    json(
        object!({"id":"test.repository","version":"1.0.0","private_data":root,"bundled_plugins":root}),
    )
}

#[test]
fn selections_validate_before_activation() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut ep = open(&config(dir.path())?, None)?;
    let e = &mut *ep;
    assert_eq!(
        call(e, "selection.accept", object!(["--grayscale", "--other"]))?,
        object!([true, false])
    );
    let selected = call(e, "selection.resolve", object!({"filter":"grayscale"}))?;
    assert_eq!(selected["filter"]["kind"], "grayscale");
    assert_eq!(
        call(e, "selection.resolve", object!({"flags":["--grayscale"]}))?,
        selected
    );
    assert!(
        call(
            e,
            "selection.resolve",
            object!({"filter":"grayscale","flags":["--grayscale"]})
        )
        .is_err()
    );
    assert!(call(e, "selection.resolve", object!({"flags":["--bad-option"]})).is_err());
    assert!(call(e, "slot.select", object!("video-draw/1")).is_err());
    assert_eq!(
        call(e, "selection.resolve", object!({}))?["filter"],
        Value::Null
    );
    Ok(())
}

#[test]
fn verify_current_signature_without_activation() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut ep = open(&config(dir.path())?, None)?;
    let e = &mut *ep;
    let source = call(e, "source.official", Value::Null)?;
    assert_eq!(e.call("source.public_key", &json(source)?)?.len(), 32);
    let id = "tsuki.shadow-lift";
    let raw = call(
        e,
        "artifact.bytes",
        object!([repository::OFFICIAL, id, null]),
    )?;
    let mut signature = raw["signature"].clone();
    let first = signature[0].as_u64().unwrap();
    signature[0] = object!(first ^ 1);
    assert!(
        call(
            e,
            "verify.bytes",
            object!([repository::OFFICIAL, raw["bytes"], signature])
        )
        .is_err()
    );
    let verified = call(
        e,
        "verify.bytes",
        object!([repository::OFFICIAL, raw["bytes"], raw["signature"]]),
    )?;
    assert_eq!(verified["id"], id);
    assert!(e.call("luma8", &[0]).is_err());
    Ok(())
}

#[test]
fn failed_callback_transaction_is_atomic_and_retriable() -> Result<()> {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let dir = tempfile::tempdir()?;
    let count = AtomicUsize::new(0);
    let id = "tsuki.shadow-lift";
    let peer = Peer::new(move |method, input| {
        assert_eq!(method, "repository.change");
        let state: Value = parse(input)?;
        assert_eq!(state["installed"][id]["enabled"], false);
        match count.fetch_add(1, Ordering::SeqCst) {
            0 => Err(Error::failed("decision unavailable")),
            1 => json(
                object!([{"action":"enable","id":id,"enabled":true},{"action":"uninstall","id":"missing"}]),
            ),
            _ => json(
                object!([{"action":"configure","id":id,"config":{}},{"action":"enable","id":id,"enabled":true}]),
            ),
        }
    });
    let mut ep = open(&config(dir.path())?, Some(peer))?;
    let e = &mut *ep;
    call(e, "install", object!([repository::OFFICIAL, id]))?;
    assert_eq!(
        e.call("store.change", b"").unwrap_err().message,
        "decision unavailable"
    );
    assert!(e.call("store.change", b"").is_err());
    call(e, "store.change", Value::Null)?;
    let active = call(e, "selection.resolve", object!({"managed":true}))?;
    assert_eq!(active["filter"]["id"], id);
    assert_eq!(active["active"][0]["id"], id);
    assert!(active["active"][0]["revision"].is_string());
    Ok(())
}

#[test]
fn atomic_install_and_enable() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let id = "tsuki.shadow-lift";
    let peer = Peer::new(move |_, _| {
        json(object!([
            {"action":"install","address":repository::OFFICIAL,"id":id},
            {"action":"enable","id":id,"enabled":true}
        ]))
    });
    let mut ep = open(&config(dir.path())?, Some(peer))?;
    let e = &mut *ep;
    e.call("store.change", b"")?;
    assert_eq!(
        call(e, "store.read", Value::Null)?["installed"][id]["enabled"],
        true
    );
    assert!(e.call("store.change", b"").is_err());
    call(e, "store.verify", object!(id))?;
    Ok(())
}

#[test]
fn linked_configuration_uses_validated_settings() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut ep = open(&config(dir.path())?, None)?;
    let e = &mut *ep;
    let descriptor = object!({"id":"core.example","name":"Example","contract":"video-filter/1","version":"1.0.0"});
    let field = object!({"key":"enabled","label":"Enabled","kind":"boolean","default":true});
    call(e, "slot.begin", Value::Null)?;
    assert!(call(e, "slot.linked", object!([descriptor, [field, field]])).is_err());
    let reply = call(e, "slot.linked", object!([descriptor, [field]]))?;
    assert_eq!(reply, object!({"enabled":true}));
    call(e, "slot.end", Value::Null)?;
    Ok(())
}

#[test]
fn offline_table_only_accepts_the_reviewed_signed_bytes() -> Result<()> {
    use openssl::pkey::PKey;
    use openssl::sign::Signer;
    let publisher = PKey::generate_ed25519().unwrap();
    let bytes = b"streaming-module/1\ncontroller/face-map/1\nexample.swap\n\x01\x00\x02\x03";
    let signature = Signer::new_without_digest(&publisher)
        .unwrap()
        .sign_oneshot_to_vec(bytes)
        .unwrap();
    let snapshot = object!({
        "offline":{
            "publisher_key":publisher.raw_public_key().unwrap(),
            "sha256":openssl::sha::sha256(bytes),
            "id":"example.swap",
            "contract":"controller/face-map/1"
        },
        "artifact":{"bytes":bytes.as_slice(), "signature":signature}
    });
    let config = json(&snapshot)?;
    let mut table = open(&config, None)?;
    for method in [
        "source.preview",
        "store.read",
        "store.change",
        "slot.begin",
        "install",
        "paths.ensure",
        "artifact",
        "verify",
        "face.apply",
    ] {
        assert_eq!(table.call(method, b"null").unwrap_err().code, 3);
    }
    assert!(table.call("luma8", &[23]).is_err());
    assert_eq!(table.call("map", b"4096")?, b"8192");
    assert_eq!(table.call("release", b"")?, b"null");
    assert!(table.call("map", b"4096").is_err());
    assert!(
        open(
            &config,
            Some(Peer::new(|_, _| panic!("unexpected callback")))
        )
        .is_err()
    );
    for (path, value) in [
        ("/offline/id", object!("example.other")),
        ("/offline/contract", object!("post-process/luma-lut/1")),
        ("/offline/publisher_key", object!(vec![0u8; 32])),
        ("/offline/sha256", object!(vec![0u8; 32])),
        ("/artifact/signature", object!(vec![0u8; 64])),
        ("/artifact/signature", object!([])),
        ("/artifact/bytes", object!(vec![0u8; 2561])),
    ] {
        let mut changed = snapshot.clone();
        *changed.pointer_mut(path).unwrap() = value;
        assert!(open(&json(changed)?, None).is_err(), "{path}");
    }
    let mut mixed = snapshot.clone();
    mixed["private_data"] = object!("/tmp");
    assert!(open(&json(mixed)?, None).is_err());
    mixed = snapshot;
    mixed["artifact"]["publisher_key"] = mixed["offline"]["publisher_key"].clone();
    assert!(open(&json(mixed)?, None).is_err());
    let mut oversized = config;
    oversized.resize(16385, b' ');
    assert!(open(&oversized, None).is_err());
    Ok(())
}
