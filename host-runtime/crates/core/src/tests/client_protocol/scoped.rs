//! Exercise signed v2 and v3 packages through the distribution's worker registration
//! methods and the HTTP and TLS listeners. No linked fallback providers.
mod stages;

use super::*;
use ed25519_dalek::{Signer, SigningKey, pkcs8::EncodePublicKey};
use std::{fs, path::Path};
use streaming_host_module_state::{
    VerifiedModule, package_worker,
    permissions::{self, Action, Review, Status},
    session_config, signing_message,
};

struct Packages(PathBuf);

impl Drop for Packages {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

impl Packages {
    fn sign(&self, name: &str, id: &str) -> PathBuf {
        let directory = self.0.join(name);
        fs::create_dir(&directory).unwrap();
        let worker = PathBuf::from(
            std::env::var_os("STREAMING_TEST_HOST_WORKERS")
                .expect("build the independent host SDK examples before running this test"),
        )
        .join(format!("client_{name}{}", std::env::consts::EXE_SUFFIX));
        let version = match name {
            "primary" | "menu" | "text" => 2,
            _ => 3,
        };
        let services = if name == "text" {
            use streaming_redirection::clipboard::{ID, WRITE};
            vec![json!({"interface":ID,"major":1,"operation":WRITE})]
        } else {
            vec![]
        };
        let signed = package_worker(
            VerifiedModule::read_artifact(&worker).unwrap(),
            json!({"version":version, "drivers":[], "privileges":{"level":"user", "required":services}})
                .to_string()
                .as_bytes(),
        )
        .unwrap();
        let key = SigningKey::from_bytes(&[37; 32]);
        fs::write(
            directory.join("plugin.pem"),
            key.verifying_key()
                .to_public_key_pem(Default::default())
                .unwrap(),
        )
        .unwrap();
        fs::write(
            directory.join("plugin.sig"),
            key.sign(&signing_message(id, &signed).unwrap()).to_bytes(),
        )
        .unwrap();
        fs::write(directory.join("worker"), signed).unwrap();
        let path = directory.join("graph.json");
        if name == "listener" {
            fs::write(
                &path,
                include_bytes!("../../../../../../host/examples/client_listener.json"),
            )
            .unwrap();
        } else {
            fs::write(&path, json!({"providers":[{
                "package":{"id":id,"pinned_key":"plugin.pem","signature":"plugin.sig","executable":"worker"},
                "interface":api::INTERFACE,"major":api::MAJOR,"access":{"grants":services}
            }]}).to_string()).unwrap();
        }
        path
    }
}

fn review(pairing: &Pairing, path: &Path) -> Review {
    let mut found = session_config::review(&pairing.host.database, path).unwrap();
    assert_eq!(found.len(), 1);
    found.remove(0)
}

fn decide(pairing: &Pairing, r: Review, action: Action) -> Review {
    permissions::decide(
        &pairing.host.database,
        permissions::Decision {
            owner: r.owner,
            scope: r.scope,
            artifact: r.artifact,
            revision: r.revision,
            action,
            confirm_combinations: vec![],
            optional: vec![],
        },
    )
    .unwrap()
}

#[cfg(moonlight_host)]
#[test]
#[ignore = "requires the independently built client_dialect worker and native OS isolation"]
fn signed_dialect_matches_capability_device_status_and_desktop() {
    let db = Database::new();
    let directory = db.0.with_extension("signed-workshop");
    fs::create_dir(&directory).unwrap();
    let packages = Packages(directory);
    let graph = packages.sign("dialect", "example.workshop");
    // Use the ordinary base protocol. Workshop itself is installed only via
    // the signed worker graph. Run the exact same paired TLS checks as native.
    dialect::exercise(|p| {
        let approved = review(&p, &graph);
        assert!(approved.private_defaults);
        assert_eq!(approved.status, Status::Approved);
        assert!(approved.approved.iter().all(|op| op.is_private_storage()));
        let host = NetworkHost::new(
            Arc::new(MemoryAuditRecorder::new(NonZeroUsize::new(32).unwrap())),
            Arc::new(StderrEmergencyLog),
        );
        let p = p.with_client_dialect_workers(&graph, host).unwrap();
        let live = permissions::list(&p.host.database)
            .unwrap()
            .into_iter()
            .find(|r| {
                r.owner == approved.owner
                    && r.scope == approved.scope
                    && r.artifact == approved.artifact
                    && r.revision == approved.revision
            })
            .and_then(|r| r.isolation)
            .unwrap();
        assert_eq!(live.active, 1);
        assert_eq!(
            live.backend,
            if cfg!(windows) {
                "appcontainer"
            } else {
                "bubblewrap"
            }
        );
        println!("Signed Workshop active in {}", live.backend);
        p
    });
    println!(
        "WorkshopTiming 0 -> 1 -> 0, second certificate 0. Approved desktop tile launched. PLAY streams owner 1, peer 0, paused 0."
    );
}

#[test]
#[ignore = "requires independently built signed SDK examples and a native worker sandbox"]
fn approved_client_roles_drive_discovery_permissions_and_session_menu() {
    let db = Database::new();
    let directory = db.0.with_extension("signed-clients");
    fs::create_dir(&directory).unwrap();
    let packages = Packages(directory);
    let primary = packages.sign("primary", "example.orchard");
    let workshop = packages.sign("dialect", "example.workshop");
    let menu = packages.sign("menu", "example.slate");
    let studio = packages.sign("extension", "example.studio");
    let listener = packages.sign("listener", "example.discovery");
    let mut service = Service::minimal(&db, |p| {
        let host = NetworkHost::new(
            Arc::new(MemoryAuditRecorder::new(NonZeroUsize::new(32).unwrap())),
            Arc::new(StderrEmergencyLog),
        );
        // Private v3 packages start with only their own state and settings.
        // Installation into any protocol role is still an operator decision.
        for path in [&workshop, &studio, &listener] {
            let r = review(&p, path);
            assert!(r.private_defaults);
            assert_eq!(r.status, Status::Approved);
            assert!(r.approved.iter().all(|op| op.is_private_storage()));
        }
        for path in [&primary, &menu] {
            let pending = review(&p, path);
            assert_eq!(pending.status, Status::Pending);
            assert!(!pending.private_defaults);
            if let Ok(graph) = p.load_worker_graph(path, host.clone()) {
                assert!(graph.provider_owner(api::INTERFACE, api::MAJOR).is_none());
                assert!(graph.provider_owner("example.discovery", 1).is_none());
            }
            assert_eq!(
                decide(&p, pending, Action::Approve).status,
                Status::Approved
            );
        }
        p.with_client_workers(&primary, host.clone())
            .unwrap()
            .with_client_dialect_workers(&workshop, host.clone())
            .unwrap()
            .with_session_menu_workers(&menu, host.clone())
            .unwrap()
            .with_client_extension_workers(&studio, host.clone())
            .unwrap()
            .with_session_workers(&listener, host)
    });
    service.enable_streaming();
    let d = Device::new();
    service.pairing.host.trust(&d.cert, None).unwrap();
    service.assert_denial(
        &http(&service.server, "/serverinfo"),
        ReasonCode::EncryptionRequired,
    );
    let discovery = get(&service, &d, "/serverinfo");
    for key in ["OrchardVersion", "WorkshopVersion", "SlateVersion"] {
        assert_eq!(field(&discovery, key), "1");
    }
    assert_raw_denial(
        &service,
        &get(&service, &d, STATUS),
        ReasonCode::AuthorizationDenied,
    );
    save(
        &service,
        &d,
        json!({"studio_checkin":true, "studio_desktop":true}),
    );
    assert!(get(&service, &d, STATUS).ends_with("\r\n\r\nready"));
    let list = get(&service, &d, "/applist");
    assert!(list.contains("Slate controller"), "{list}");
    let launch = START.replace(
        "appid=1",
        "appid=7014&slide=31dabab3-4004-4488-82da-3ef164802d23",
    );
    assert_eq!(field(&get(&service, &d, &launch), "gamesession"), "1");
    let sessions = service.server.handler.sessions.as_ref().unwrap();
    let connection = sessions.connect_fixture();
    assert!(sessions.connected(&d.cert).unwrap().input_only);
    assert!(get(&service, &d, "/applist").contains("Release controller"));
    let cancel = get(&service, &d, "/cancel");
    assert!(!cancel.contains("<cancel>1</cancel>"), "{cancel}");
    assert!(service.pairing.connected(&d.cert));
    let release = START.replace("appid=1", "slide=5890538d-44f2-42c7-aa55-cdf7384840e7");
    let stopped = get(&service, &d, &release);
    assert!(stopped.contains("status_code=\"410\""), "{stopped}");
    assert!(!service.pairing.connected(&d.cert));
    drop(connection);

    // The original graph remains installed. Revocation must still retire
    // worker effects without disabling the remaining independent packages.
    for path in [&studio, &listener] {
        assert_eq!(
            decide(
                &service.pairing,
                review(&service.pairing, path),
                Action::Revoke
            )
            .status,
            Status::Revoked
        );
    }
    assert!(!get(&service, &d, STATUS).ends_with("\r\n\r\nready"));
    let reply = http(&service.server, "/serverinfo");
    assert_eq!(field(&reply, "OrchardVersion"), "1");
    assert_eq!(field(&reply, "WorkshopVersion"), "1");
    println!(
        "PASS approved_client_roles_drive_discovery_permissions_and_session_menu signed discovery, menu join and release, encrypted access checks and live revocation"
    );
}

#[test]
#[ignore = "requires the independently built client_text worker and native OS isolation"]
fn signed_text_service_confines_desktop_operations() {
    let db = Database::new();
    let directory = db.0.with_extension("signed-text");
    fs::create_dir(&directory).unwrap();
    let packages = Packages(directory);
    let notes = packages.sign("text", "example.notes");
    // Only the signed route declaration crosses the process boundary.
    // Service::respond delegates to TextService::invoke on the host. This
    // synthetic clipboard never connects to a desktop or to another session.
    text::exercise(
        |pairing| {
            let request = review(&pairing, &notes);
            assert_eq!(request.status, Status::Pending);
            let approval = decide(&pairing, request, Action::Approve);
            assert_eq!(approval.status, Status::Approved);
            assert_eq!(approval.approved.len(), 1);
            assert_eq!(approval.approved[0].operation, "write");
            let host = NetworkHost::new(
                Arc::new(MemoryAuditRecorder::new(NonZeroUsize::new(32).unwrap())),
                Arc::new(StderrEmergencyLog),
            );
            let pairing = pairing.with_client_extension_workers(&notes, host).unwrap();
            (pairing, approval.owner)
        },
        text::Memory::default(),
    );
    println!(
        "PASS signed_text_service_confines_desktop_operations signed TLS route, local respond and invoke, UTF-8 text round trip, reads, revoked writes and paused session denied"
    );
}
