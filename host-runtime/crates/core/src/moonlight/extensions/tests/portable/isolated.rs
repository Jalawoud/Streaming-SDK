//! Compare the unmodified portable C sample in-process and in two signed,
//! isolated session graph providers. All inputs and PLAYs are synthetic.
mod profiles;

use super::*;
use ed25519_dalek::{Signer, SigningKey, pkcs8::EncodePublicKey};
use serde_json::{Value, json};
use std::{fs, num::NonZeroUsize};
use streaming_host_module_state::{
    PluginSettings,
    interfaces::{Grant, SessionInterfaces},
    package_worker,
    permissions::{self, Action, Review, Status},
    session_config, signing_message,
};
use streaming_host_sdk::{
    interfaces::{InterfaceError, Requirement, Services},
    session::{EVENT, PREPARE},
};
use streaming_host_services::{MemoryAuditRecorder, NetworkHost, StderrEmergencyLog};

struct Folder(PathBuf);

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

const PRIMARY: &str = "example.session";
const PEER: &str = "example.preferences";

fn method(interface: &str, operation: &str) -> Grant {
    Grant {
        interface: interface.to_owned(),
        major: if interface == PEER { 2 } else { 1 },
        operation: operation.to_owned(),
    }
}

#[derive(Clone, Copy)]
struct Library {
    variable: &'static str,
    operation: &'static str,
}

fn install(folder: &Path, library: Library, import: Option<&str>) -> Value {
    let (id, major, key) = if import.is_some() {
        (PEER, 2, 39)
    } else {
        (PRIMARY, 1, 91)
    };
    let Library {
        variable: path,
        operation: service,
    } = library;
    let directory = folder.join(id);
    fs::create_dir(&directory).unwrap();
    let adapter = fs::read(plugin_path("VIBESHINE_TEST_PORTABLE_ADAPTER")).unwrap();
    let library = fs::read(plugin_path(path)).unwrap();
    let descriptor = serde_json::to_vec(&json!({
        "applications":[1],"descriptor":{"id":id,"major":major,"minor":0,
        "operations":["prepare","event",service]}
    }))
    .unwrap();
    let mut image = b"STREAMING-PORTABLE-SESSION-V1\0".to_vec();
    image.extend((descriptor.len() as u32).to_le_bytes());
    image.extend((adapter.len() as u32).to_le_bytes());
    image.extend(descriptor);
    image.extend(adapter);
    image.extend(library);
    let mut optional = vec![
        method("streaming.worker", "portable.prepare"),
        method("streaming.worker", "portable.event"),
        method("streaming.worker", "portable.invoke"),
    ];
    let imports = if let Some(operation) = import {
        let request = method(PRIMARY, operation);
        optional.push(request.clone());
        vec![request]
    } else {
        vec![]
    };
    let manifest =
        json!({"version":2,"drivers":[],"privileges":{"level":"user","optional":optional}});
    let package = package_worker(image, &serde_json::to_vec(&manifest).unwrap()).unwrap();
    let key = SigningKey::from_bytes(&[key; 32]);
    fs::write(
        directory.join("plugin.pem"),
        key.verifying_key()
            .to_public_key_pem(Default::default())
            .unwrap(),
    )
    .unwrap();
    fs::write(
        directory.join("plugin.sig"),
        key.sign(&signing_message(id, &package).unwrap()).to_bytes(),
    )
    .unwrap();
    fs::write(directory.join("worker"), package).unwrap();
    json!({
       "execution":"portable","interface":id,"major":major,"access":{"grants":imports},
       "package":{"id":id,"pinned_key":format!("{id}/plugin.pem"),
           "signature":format!("{id}/plugin.sig"),"executable":format!("{id}/worker")}
    })
}

fn extension(participants: &[Value], name: &str, op: &str) -> Value {
    let endpoints = participants.iter().map(|provider|json!({"interface":provider["interface"],"major":provider["major"],"operation":op})).collect::<Vec<_>>();
    json!({"name":name,"timeout_ms":50,"participants":endpoints})
}

fn decision(pairing: &Pairing, review: &Review, action: Action, names: &[&str]) -> Review {
    let optional = review
        .request
        .optional
        .iter()
        .filter(|g| names.contains(&g.operation.as_str()))
        .cloned()
        .collect::<Vec<_>>();
    assert_eq!(optional.len(), names.len());
    permissions::decide(
        &pairing.host.database,
        permissions::Decision {
            owner: review.owner.clone(),
            revision: review.revision,
            artifact: review.artifact.clone(),
            scope: review.scope.clone(),
            action,
            optional,
            confirm_combinations: Vec::new(),
        },
    )
    .unwrap()
}

struct Fixture {
    first: Library,
    second: Library,
    pairing: Pairing,
    graph: Arc<SessionInterfaces>,
    reviews: Vec<Review>,
    _dir: Folder,
    _db: crate::tests::Database,
}

fn fixture(primary: Option<&[&str]>, peer: Option<&[&str]>) -> Fixture {
    fixture_with(
        primary,
        peer,
        Library {
            variable: "VIBESHINE_TEST_SESSION_C",
            operation: "phase",
        },
        Library {
            variable: "VIBESHINE_TEST_SESSION_PEER",
            operation: "status",
        },
    )
}

fn fixture_with(
    primary: Option<&[&str]>,
    peer: Option<&[&str]>,
    first: Library,
    second: Library,
) -> Fixture {
    let (db, pairing) = crate::tests::moonlight_pairing_fixture();
    let mut pairing = Arc::into_inner(pairing).unwrap();
    let dir = Folder(db.0.with_extension("portable"));
    fs::create_dir(&dir.0).unwrap();
    let mut providers = Vec::new();
    if primary.is_some() {
        providers.push(install(&dir.0, first, None));
    }
    if peer.is_some() {
        providers.push(install(&dir.0, second, Some(first.operation)));
    }
    let path = dir.0.join("graph.json");
    let hooks = [
        extension(&providers, PREPARE.name(), "prepare"),
        extension(&providers, EVENT.name(), "event"),
    ];
    let config = json!({"providers":providers,"hooks":hooks});
    fs::write(&path, serde_json::to_vec(&config).unwrap()).unwrap();
    let store = &pairing.host.database;
    let pending = session_config::review(store, &path).unwrap();
    assert_eq!(pending.len(), providers.len());
    let mut reviews = Vec::new();
    for request in pending {
        assert_eq!(request.status, Status::Pending);
        assert!(
            request
                .scope
                .contains("portable v1 isolated adapter and one library · apps [1]")
        );
        let grants = if request.owner.ends_with(PRIMARY) {
            primary
        } else {
            peer
        }
        .unwrap();
        let approved = decision(&pairing, &request, Action::Approve, grants);
        assert_eq!(approved.status, Status::Approved);
        reviews.push(approved);
    }
    let net = NetworkHost::new(
        Arc::new(MemoryAuditRecorder::new(NonZeroUsize::new(32).unwrap())),
        Arc::new(StderrEmergencyLog),
    );
    let mut graph = session_config::load(&path, PluginSettings::new(store.clone()), net).unwrap();
    pairing.register_client_monitor(&mut graph).unwrap();
    let graph = Arc::new(graph);
    pairing.attach_graph(graph.clone()).unwrap();
    for review in permissions::list(&pairing.host.database).unwrap() {
        if !reviews.iter().any(|r| r.owner == review.owner) {
            continue;
        }
        let live = review.isolation.unwrap();
        assert_eq!(live.active, 1);
        assert_eq!(
            live.backend,
            if cfg!(windows) {
                "appcontainer"
            } else {
                "bubblewrap"
            }
        );
    }
    Fixture {
        first,
        second,
        pairing,
        graph,
        reviews,
        _dir: dir,
        _db: db,
    }
}

fn call(f: &Fixture, method: Grant, grant: bool) -> Result<Vec<u8>, InterfaceError> {
    let grants = if grant { vec![method.clone()] } else { vec![] };
    let client = f.graph.builtin("check", &grants).unwrap();
    let output = client.invoke(
        &Requirement::new(&method.interface, method.major, 0),
        &method.operation,
        "[]",
    )?;
    Ok(serde_json::from_str(&output).unwrap())
}

fn expect(f: &Fixture, id: &str, expected: &[u8]) {
    let library = if id == PRIMARY { f.first } else { f.second };
    let method = method(id, library.operation);
    let until = Instant::now() + Duration::from_secs(2);
    loop {
        std::thread::sleep(Duration::from_millis(10));
        let actual = call(f, method.clone(), true);
        if actual.as_deref() == Ok(expected) {
            return;
        }
        assert!(
            Instant::now() < until,
            "missing {id} status {expected:?}, last {actual:?}"
        );
    }
}

const ALL: &[&str] = &["portable.prepare", "portable.event", "portable.invoke"];

#[test]
#[ignore = "requires reviewed C fixtures and the staged portable session adapter"]
fn signed_portable_session_libraries_match_native_and_recheck_each_operation() {
    let path = plugin_path("VIBESHINE_TEST_SESSION_C");
    let (_db, reference) = crate::tests::moonlight_pairing_fixture();
    let linked = Arc::into_inner(reference)
        .unwrap()
        .with_session_hook_factory(&Logger::stderr("portable-reference"), move |_| {
            Ok(Listener::load_trusted(trusted_fixture(&path))?)
        });
    let (trusted, _live) = bind(&linked.extensions, None);
    let baseline = observe(&trusted);
    assert_ne!(baseline, observe(&Bindings::default()));

    // Serving an ordinary method does not grant a client the lifecycle hooks.
    let f = fixture(Some(ALL), None);
    for operation in ["prepare", "event"] {
        assert_eq!(
            call(&f, method(PRIMARY, operation), true),
            Err(InterfaceError::Denied)
        );
    }
    assert_eq!(
        call(&f, method(PRIMARY, "phase"), false),
        Err(InterfaceError::Denied)
    );
    let (other, other_watch) = f.pairing.extensions.begin(
        config(),
        &settings(),
        42,
        None,
        Instant::now() + Duration::from_secs(2),
    );
    assert_eq!(observe(&other), observe(&Bindings::default()));
    drop(other_watch);
    expect(&f, PRIMARY, &[0]);
    let (bindings, mut watch) = bind(&f.pairing.extensions, None);
    assert_eq!(observe(&bindings), baseline);
    expect(&f, PRIMARY, &[1]);
    watch.activate();
    expect(&f, PRIMARY, &[2]);
    watch.connected();
    expect(&f, PRIMARY, &[3]);
    watch.pause();
    expect(&f, PRIMARY, &[4]);
    assert_eq!(observe(&bindings), observe(&Bindings::default()));
    let (again, mut resumed) = bind(&f.pairing.extensions, watch.session_id());
    watch.reattach();
    expect(&f, PRIMARY, &[1]);
    resumed.activate();
    resumed.connected();
    expect(&f, PRIMARY, &[3]);
    assert_ne!(
        bindings.bound.as_ref().unwrap().info.generation,
        again.bound.as_ref().unwrap().info.generation
    );
    drop(resumed);
    expect(&f, PRIMARY, &[6]);
    println!(
        "Portable C library matched trusted stick and rumble effects. Observed prepare, activate, connect, pause, reattach, resume and end."
    );
    drop(f);

    let f = fixture(Some(&["portable.event", "portable.invoke"]), None);
    let (active, mut watch) = bind(&f.pairing.extensions, None);
    assert_eq!(observe(&active), observe(&Bindings::default()));
    watch.activate();
    expect(&f, PRIMARY, &[2]);
    drop((watch, f));

    let f = fixture(Some(&["portable.prepare", "portable.invoke"]), None);
    let (active, watch) = bind(&f.pairing.extensions, None);
    assert_eq!(observe(&active), baseline);
    drop(watch);
    expect(&f, PRIMARY, &[0]);
    drop(f);

    let f = fixture(Some(&["portable.prepare", "portable.event"]), None);
    let (active, mut watch) = bind(&f.pairing.extensions, None);
    assert_eq!(observe(&active), baseline);
    watch.activate();
    assert_eq!(
        call(&f, method(PRIMARY, "phase"), true),
        Err(InterfaceError::Denied)
    );
}

#[test]
#[ignore = "requires reviewed C fixtures and the staged portable session adapter"]
fn signed_portable_session_libraries_versioned_peer_call_and_live_withdrawal() {
    let approved = &[
        "portable.prepare",
        "portable.event",
        "portable.invoke",
        "phase",
    ][..];
    for (primary, grants, expected) in [
        (None, ALL, false),
        (Some(ALL), ALL, false),
        (Some(ALL), approved, true),
    ] {
        let f = fixture(primary, Some(grants));
        let (active, mut watch) = bind(&f.pairing.extensions, None);
        assert_eq!(
            active.bound.as_ref().unwrap().plan.haptics_percent,
            Some(80)
        );
        assert_eq!(active.prefer_encoder(), expected.then_some("software"));
        watch.activate();
        watch.connected();
        expect(&f, PEER, &[3, if expected { 3 } else { 255 }]);
        if expected {
            let review = f
                .reviews
                .iter()
                .find(|r| r.owner.ends_with(PRIMARY))
                .unwrap();
            decision(&f.pairing, review, Action::Revoke, &[]);
            assert!(call(&f, method(PRIMARY, "phase"), true).is_err());
            assert_eq!(observe(&active), observe(&Bindings::default()));
            // The independently approved peer still owns its haptics limit.
            assert_eq!(active.prefer_encoder(), Some("software"));
            watch.pause();
            expect(&f, PEER, &[4, 255]);
            assert_eq!(active.prefer_encoder(), None);
            let (resumed, _other) = bind(&f.pairing.extensions, watch.session_id());
            watch.reattach();
            assert_eq!(resumed.prefer_encoder(), None);
            assert_eq!(
                resumed.bound.as_ref().unwrap().plan.haptics_percent,
                Some(80)
            );
            println!(
                "Versioned binary reply v1 → v2 changed encoder preference, withdrawn import withheld, independent haptics retained."
            );
        }
    }
}
