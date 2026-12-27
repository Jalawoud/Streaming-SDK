use super::*;
use std::ptr;

struct Provider;
impl vs::Plugin for Provider {
    fn prepare(&mut self, _: &vs::Stream, services: vs::Services<'_>) -> vs::Reply<vs::Plan> {
        let mut response = [0u8; 1];
        let result = services.invoke(vs::Request::new("host", 1, "get", &[]), &mut response)?;
        Ok(result.map(|_| vs::Plan {
            haptics_percent: Some(response[0]),
            ..Default::default()
        }))
    }

    fn close(&mut self) -> vs::Reply<()> {
        Err(vs::Error::new(vs::Status::Failed, "Device busy", "Continue cleanup").with_audit_id(62))
    }
}

unsafe extern "C" fn valid(abi: u32, size: usize, table: *mut ffi::vs_plugin) -> ffi::vs_status {
    // SAFETY: the trusted v1 caller supplies the negotiated output storage.
    unsafe { vs::export(abi, size, table, || Ok(Provider)) }
}

unsafe extern "C" fn rejected(abi: u32, size: usize, table: *mut ffi::vs_plugin) -> ffi::vs_status {
    // SAFETY: as above. A successful factory transfers its context even if
    // the host later rejects the advertised ABI and rolls it back.
    let result = unsafe { valid(abi, size, table) };
    if result == ffi::VS_OK {
        unsafe { (*table).abi_version += 1 };
    }
    result
}

fn factory<T>(entry: ffi::vs_entry_fn, owner: Arc<()>, call: impl FnOnce() -> T) -> T {
    let entry = Box::new(entry);
    let address = NonZeroUsize::new(ptr::from_ref(&*entry).expose_provenance()).unwrap();
    with_test_resource(
        "entry",
        "portable.factory",
        address,
        size_of::<ffi::vs_entry_fn>(),
        (owner, entry),
        call,
    )
}

#[test]
fn factory_owner_lives_through_close_and_startup_error_survives_rollback() {
    let peer = Peer::new(|method, input| {
        assert_eq!(method, "portable.service");
        let (call, bytes) = unpack(input);
        assert_eq!(call["operation"], "get");
        assert_eq!(call["capacity"], 1);
        assert!(bytes.is_empty());
        Ok(packet(json!({"action":"fulfilled","value":1}), &[20]))
    });
    let mut endpoint = open(
        br#"{"services":[{"interface":"host","major":1,"operation":"get"}]}"#,
        Some(peer),
    )
    .unwrap();
    let e = &mut *endpoint;
    let owner = Arc::new(());
    let name = br#""entry""#;
    assert_eq!(control(e, "abi_version", &[]), ffi::VS_ABI_VERSION);
    assert_eq!(
        e.call("status_message", b"3").unwrap(),
        b"Plugin unavailable"
    );
    assert!(e.call("create", name).is_err());
    factory(None, owner.clone(), || {
        assert!(e.call("create", name).is_err())
    });
    let failure = factory(Some(rejected), owner.clone(), || control(e, "create", name));
    assert_eq!(failure["result"]["status"], ffi::VS_INCOMPATIBLE);
    assert_eq!(failure["rollback"]["audit_id"], 62);
    assert_eq!(Arc::strong_count(&owner), 1);
    let startup = factory(Some(valid), owner.clone(), || control(e, "create", name));
    assert_eq!(startup["result"]["action"], "fulfilled");
    assert_eq!(Arc::strong_count(&owner), 2);
    let prepare = json(json!({"stream":info(),"services":true})).unwrap();
    assert_eq!(
        control(e, "prepare", &prepare)["value"]["haptics_percent"],
        20
    );
    assert_eq!(control(e, "close", &[])["diagnostic"]["audit_id"], 62);
    assert_eq!(Arc::strong_count(&owner), 1);
}

fn library<T>(bytes: &[u8], call: impl FnOnce() -> T) -> T {
    let path = bytes.to_vec();
    let address = NonZeroUsize::new(path.as_ptr().expose_provenance()).unwrap();
    with_test_resource(
        "module",
        "portable.library",
        address,
        path.len(),
        path,
        call,
    )
}

#[test]
fn registration_requires_absolute_trusted_library_bytes() {
    let mut endpoint = open(b"{}", None).unwrap();
    assert!(endpoint.call("load", br#""/tmp/arbitrary.so""#).is_err());
    assert!(
        endpoint
            .call("load", br#"{"path":"/tmp/arbitrary.so"}"#)
            .is_err()
    );
    for path in [b"relative.so".as_slice(), b"/tmp/\0bad", b"/tmp/\xff"] {
        library(path, || {
            assert!(endpoint.call("load", br#""module""#).is_err())
        });
    }
}

#[cfg(target_os = "linux")]
#[test]
fn standalone_c_plugin_updates_the_instance_queried_over_portable_invoke() {
    let dir = tempfile::tempdir().unwrap();
    let plugin = dir.path().join("plugin.so");
    let portable = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../host/portable");
    let result = std::process::Command::new("cc")
        .args(["-std=c11", "-shared", "-fPIC", "-I"])
        .arg(portable.join("include"))
        .arg(portable.join("tests/session_plugin.c"))
        .arg("-o")
        .arg(&plugin)
        .status()
        .unwrap();
    assert!(result.success());
    let mut endpoint = open(
        br#"{"invoke":[{"interface":"example.session","major":1,"operation":"phase"}]}"#,
        None,
    )
    .unwrap();
    let endpoint = &mut *endpoint;
    let startup = library(plugin.to_str().unwrap().as_bytes(), || {
        control(endpoint, "load", br#""module""#)
    });
    assert_eq!(
        startup["result"]["value"],
        json!({"prepare":true,"event":true,"invoke":true,"observe":false})
    );
    let prepare = json(json!({"stream":info()})).unwrap();
    assert_eq!(
        control(endpoint, "prepare", &prepare)["value"]["stick_deadzone"],
        4096
    );
    let query = |capacity| {
        packet(
            json!({"interface":"example.session","major":1,"operation":"phase","capacity":capacity}),
            &[],
        )
    };
    assert_eq!(unpack(&endpoint.call("invoke", &query(1)).unwrap()).1, &[0]);
    let event = json(json!({"stream":info(),"phase":ffi::VS_CONNECTED})).unwrap();
    assert_eq!(control(endpoint, "event", &event)["action"], "fulfilled");
    assert_eq!(
        unpack(&endpoint.call("invoke", &query(0)).unwrap()).0["status"],
        ffi::VS_LIMIT
    );
    assert_eq!(
        unpack(&endpoint.call("invoke", &query(1)).unwrap()).1,
        &[ffi::VS_CONNECTED as u8]
    );
    assert_eq!(control(endpoint, "close", &[])["action"], "fulfilled");
}

#[test]
fn static_table_preserves_missing_callbacks_and_transfers_only_once() {
    use std::sync::atomic::AtomicPtr;
    struct StaticPlugin(Arc<AtomicUsize>);
    impl vs::Plugin for StaticPlugin {
        const OBSERVE_MEDIA: bool = true;
        fn close(&mut self) -> vs::Reply<()> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Ok(vs::Completion::fulfilled(()))
        }
    }

    let closed = Arc::new(AtomicUsize::new(0));
    let mut table = ffi::vs_plugin::default();
    // SAFETY: the table has the negotiated layout and lives through attach.
    assert_eq!(
        unsafe {
            vs::export(
                ffi::VS_ABI_VERSION,
                size_of::<ffi::vs_plugin>(),
                &mut table,
                || Ok(StaticPlugin(closed.clone())),
            )
        },
        ffi::VS_OK
    );
    // Exercise a session-prefix table with only invoke installed.
    table.prepare = None;
    table.event = None;
    table.struct_size = std::mem::offset_of!(ffi::vs_plugin, observe) as u32;
    table.abi_version += 1;
    let address = ptr::from_mut(&mut table);
    let slot = Arc::new(AtomicPtr::new(address));
    let claim = |endpoint: &mut dyn Endpoint| {
        with_test_resource(
            "table",
            "portable.table",
            NonZeroUsize::new(Arc::as_ptr(&slot).expose_provenance()).unwrap(),
            size_of::<AtomicPtr<ffi::vs_plugin>>(),
            slot.clone(),
            || endpoint.call("attach_table", br#""table""#),
        )
    };
    let mut first = open(b"{}", None).unwrap();
    let rejected: Value = parse(&claim(&mut *first).unwrap()).unwrap();
    assert_eq!(rejected["result"]["status"], ffi::VS_INCOMPATIBLE);
    assert_eq!(slot.load(Ordering::Acquire), address);
    assert_eq!(closed.load(Ordering::SeqCst), 0);
    table.abi_version = ffi::VS_ABI_VERSION;
    slot.store(ptr::from_mut(&mut table), Ordering::Release);
    let installed: Value = parse(&claim(&mut *first).unwrap()).unwrap();
    assert_eq!(
        installed["result"]["value"],
        json!({"prepare":false,"event":false,"invoke":true,"observe":false})
    );
    assert!(slot.load(Ordering::Acquire).is_null());
    assert_eq!(Arc::strong_count(&slot), 2);
    let mut second = open(b"{}", None).unwrap();
    assert!(claim(&mut *second).is_err());
    let input = json(json!({"stream":info()})).unwrap();
    assert_eq!(
        control(&mut *first, "prepare", &input)["status"],
        ffi::VS_UNSUPPORTED
    );
    drop(first);
    assert_eq!(closed.load(Ordering::SeqCst), 1);
    assert_eq!(Arc::strong_count(&slot), 1);
    assert!(claim(&mut *second).is_err());
}
