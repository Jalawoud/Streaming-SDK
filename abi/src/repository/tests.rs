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
    const FILTER: &str = "moonlight.shadow-lift";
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
