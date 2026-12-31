//! This signed executable also runs under Bubblewrap or AppContainer.
#[cfg(any(target_os = "linux", windows))]
#[path = "fixtures/assigned_encoder.rs"]
mod assigned_encoder;
#[cfg(any(target_os = "linux", windows))]
fn main() -> Result<(), streaming_host_module_state::Error> {
    use ed25519_dalek::{Signer, SigningKey, pkcs8::EncodePublicKey};
    use std::fs;
    use streaming_host_module_state::{
        Database, Error, VerifiedModule,
        interfaces::assigned::{Assignment, Config},
        package_worker,
        permissions::{self, Action, Status},
        signing_message,
    };
    use streaming_host_sdk::{
        isolated::*,
        library::*,
        logging::Logger,
        outcome::Decision,
        privileges::{EffectiveGrants, Level, Operation},
        stream::{CaptureProvider, ProviderResult},
    };
    let layout = Layout {
        width: 2,
        height: 1,
        format: Format::Bgra8,
    };
    let stamp = Stamp {
        sequence: 42,
        timestamp_ns: 37,
    };
    let picture = move || Picture {
        layout,
        stamp,
        pixels: vec![7; 8],
    };
    struct Source(Picture);
    impl CaptureProvider for Source {
        type Frame = Picture;
        fn capture(&mut self, d: &mut Decision) -> ProviderResult<Option<Picture>> {
            Ok(d.fulfill(Some(Picture {
                layout: self.0.layout,
                stamp: self.0.stamp,
                pixels: self.0.pixels.clone(),
            })))
        }
    }
    struct Games;
    impl LibraryProvider for Games {
        fn discover(&self, _: &Logger, d: &mut Decision) -> ProviderResult<LibrarySnapshot> {
            Ok(d.fulfill(LibrarySnapshot {
                coverage: LibraryCoverage::Complete,
                source_location: None,
                entries: vec![LibraryEntry {
                    id: "abc".into(),
                    name: "Example".into(),
                    kind: LibraryEntryKind::Game,
                    last_played: None,
                    install_dir: Some("untrusted".into()),
                }],
            }))
        }
        fn artwork(
            &self,
            id: &str,
            max: usize,
            _: &Logger,
            d: &mut Decision,
        ) -> ProviderResult<Option<Artwork>> {
            assert_eq!((id, max), ("abc", 3));
            Ok(d.fulfill(Some(Artwork {
                bytes: vec![1, 2, 3],
                mime: ArtworkMime::Png,
            })))
        }
    }
    if let Some(grants) = EffectiveGrants::from_env()? {
        let op = grants
            .operations()
            .iter()
            .find(|op| !op.is_private_storage() && !op.operation.starts_with("file."))
            .unwrap();
        assert_ne!(grants.level(), Level::Root);
        #[cfg(windows)]
        if grants.operations().iter().any(|op| op.operation == "gpu") {
            let (_device, _context) = streaming_host_sdk::gpu::d3d11()?;
        } else {
            assert_eq!(
                streaming_host_sdk::gpu::assigned().unwrap_err().kind(),
                std::io::ErrorKind::PermissionDenied
            );
        }
        match op.operation.as_str() {
            "capture" | "capture.admin" => publish_capture(Source(picture()))?,
            "capture.read" | "capture.read.admin" => publish_observer(|frame, d| {
                assert_eq!(frame.pixels, vec![7; 8]);
                d.fulfill(());
                Ok(())
            })?,
            "process" => publish_processor(|_, stamp, pixels, d| {
                // A terminated or late provider must not commit even one byte.
                if stamp.sequence == 97 {
                    std::process::exit(7);
                }
                if stamp.sequence == 98 {
                    std::thread::sleep(std::time::Duration::from_secs(8));
                }
                if stamp.sequence == 99 {
                    // Simulate a plugin that edits part of a picture and forgets to settle.
                    pixels[0] = 12;
                    return Ok(());
                }
                let files = streaming_host_sdk::state::worker::private()?;
                let value = files.read_file("palette")?;
                assert!(files.write_file("palette", b"denied").is_err());
                pixels.fill(value[0]);
                d.fulfill(());
                Ok(())
            })?,
            "encoder" => assigned_encoder::serve()?,
            "library" => publish_library(Games)?,
            _ => panic!("unexpected operation"),
        }
        return Ok(());
    }
    let operation = |name: &str| Operation {
        interface: "streaming.worker".into(),
        major: 1,
        operation: name.into(),
    };
    assert!(operation("capture.admin").validate(Level::User).is_err());
    assert!(
        operation("capture.read.admin")
            .validate(Level::User)
            .is_err()
    );
    for name in ["capture", "capture.read", "library"] {
        assert!(operation(name).validate(Level::Admin).is_err());
        assert!(operation(name).validate(Level::Root).is_err());
    }
    let mut nonce = [0; 16];
    getrandom::fill(&mut nonce)?;
    let root = std::env::temp_dir().join(data_encoding::HEXLOWER.encode(&nonce));
    fs::create_dir(&root)?;
    struct Cleanup(std::path::PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    let _cleanup = Cleanup(root.clone());
    let db = Database::open(&root.join("test.sqlite"))?;
    let key = SigningKey::from_bytes(&[47; 32]);
    let public = key.verifying_key().to_public_key_pem(Default::default())?;
    let image = fs::read(std::env::current_exe()?)?;
    let path = root.join("palette");
    fs::write(&path, [9])?;
    for (assignment, name, level) in [
        (Assignment::Source(layout), "capture", Level::User),
        (
            Assignment::AdminSource(layout),
            "capture.admin",
            Level::Admin,
        ),
        (Assignment::Observe(layout), "capture.read", Level::User),
        (
            Assignment::AdminObserve(layout),
            "capture.read.admin",
            Level::Admin,
        ),
        (Assignment::Process(layout), "process", Level::User),
        (Assignment::Library, "library", Level::User),
    ] {
        let id = format!("test.{name}");
        let mut required = vec![operation(name)];
        // Hardware qualification is opt-in. Keep the other roles GPU-free.
        #[cfg(windows)]
        let gpu = std::env::var_os("STREAMING_TEST_DXGI")
            .filter(|_| name == "capture")
            .map(std::path::PathBuf::from);
        #[cfg(not(windows))]
        let gpu: Option<std::path::PathBuf> = None;
        if gpu.is_some() {
            required.push(operation("gpu"));
        }
        if name == "process" {
            required.push(operation("file.read.palette"))
        }
        let manifest = serde_json::json!({"version":3,"drivers":[],"privileges":{"level":level,"required":required}});
        let bytes = package_worker(image.clone(), &serde_json::to_vec(&manifest)?)?;
        let sig = key.sign(&signing_message(&id, &bytes)?).to_bytes();
        let mut module = VerifiedModule::verify(&id, &public, bytes, &sig)?;
        if name == "process" {
            use streaming_sandbox::files::{FileGrant, FileMode};
            module = module.with_files(&[FileGrant {
                name: "palette".into(),
                path: path.clone(),
                access: FileMode::Read,
            }])?;
        }
        let mut config = Config {
            target: None,
            assignment,
            gpu,
            peers: vec![],
            resource: "seat.one".into(),
            account: streaming_sandbox::WorkerAccount::for_test().filter(|_| {
                #[cfg(target_os = "linux")]
                {
                    rustix::process::geteuid().is_root()
                }
                #[cfg(windows)]
                {
                    false
                }
            }),
        };
        let review = config.review(&module, &db)?;
        assert_eq!(review.status, Status::Pending);
        assert!(config.open(&module, &db).is_err());
        let decide = |revision, action| -> Result<_, Error> {
            permissions::decide_local(
                &db,
                permissions::Decision {
                    owner: review.owner.clone(),
                    artifact: review.artifact.clone(),
                    scope: review.scope.clone(),
                    revision,
                    action,
                    optional: vec![],
                    confirm_combinations: vec![],
                },
            )
        };
        if level == Level::Admin {
            assert!(
                permissions::decide(
                    &db,
                    permissions::Decision {
                        owner: review.owner.clone(),
                        artifact: review.artifact.clone(),
                        scope: review.scope.clone(),
                        revision: review.revision,
                        action: Action::Approve,
                        optional: vec![],
                        confirm_combinations: vec![]
                    }
                )
                .is_err()
            );
        }
        let denied = decide(review.revision, Action::Deny)?;
        assert_eq!(denied.status, Status::Denied);
        assert!(config.open(&module, &db).is_err());
        let approved = decide(denied.revision, Action::Approve)?;
        config.resource = "seat.two".into();
        assert!(config.open(&module, &db).is_err());
        config.resource = "seat.one".into();
        let mut p = config.open(&module, &db)?;
        let mut d = Decision::default();
        if name == "process" {
            for sequence in [97, 98] {
                let failed = config.open(&module, &db)?;
                let mut original = picture();
                original.stamp.sequence = sequence;
                let started = std::time::Instant::now();
                let mut result = Decision::default();
                assert!(failed.frame(&mut original, &mut result).is_err());
                result.check_result(false)?;
                assert!(started.elapsed() < std::time::Duration::from_secs(6));
                assert_eq!(original.pixels, [7; 8]);
                assert!(failed.frame(&mut picture(), &mut result).is_err());
                let replacement = config.open(&module, &db)?;
                let mut next = picture();
                replacement.frame(&mut next, &mut result)?;
                result.check_result(true)?;
                assert_eq!(next.pixels, [9; 8]);
            }
            let mut hooks = streaming_host_sdk::stream::CaptureHooks::default();
            config.open(&module, &db)?.append(
                &mut hooks,
                |p: &Picture| Some(p.clone()),
                |frame, updated| *frame = updated,
            )?;
            let mut input = picture();
            input.stamp.sequence = 99;
            let mut capture = hooks.wrap(Source(input));
            assert_eq!(capture.capture(&mut d)?.unwrap().pixels, [7; 8]);
            d.check_result(true)?;
            assert!(d.explanation().is_some());
            d = Decision::default();
            assert_eq!(capture.capture(&mut d)?.unwrap().pixels, [7; 8]);
            assert_eq!(d, Decision::fulfilled());
        }
        if matches!(
            assignment,
            Assignment::Process(_) | Assignment::Observe(_) | Assignment::AdminObserve(_)
        ) {
            use streaming_host_sdk::stream::CaptureHooks;
            let mut hooks = CaptureHooks::<Picture>::default();
            let second = config.open(&module, &db)?;
            second.append(
                &mut hooks,
                |p| Some(p.clone()),
                |frame, updated| *frame = updated,
            )?;
            let mut capture = hooks.wrap(Source(picture()));
            let output = capture.capture(&mut d)?.unwrap();
            assert_eq!(
                output.pixels,
                vec![if name == "process" { 9 } else { 7 }; 8]
            );
            d.check_result(true)?;
        }
        match assignment {
            Assignment::Source(_) | Assignment::AdminSource(_) => {
                let result = p.capture(&mut d)?.unwrap();
                assert_eq!(result.pixels, vec![7; 8]);
                assert_eq!(result.stamp, stamp);
            }
            Assignment::Library => {
                let log = Logger::stderr("test");
                let list = p.discover(&log, &mut d)?;
                assert_eq!(list.entries[0].id, "abc");
                assert!(list.entries[0].install_dir.is_none());
                assert_eq!(p.artwork("abc", 3, &log, &mut d)?.unwrap().bytes, [1, 2, 3]);
            }
            _ => {
                let mut frame = picture();
                p.frame(&mut frame, &mut d)?;
                assert_eq!(frame.pixels, vec![if name == "process" { 9 } else { 7 }; 8]);
            }
        }
        d.check_result(true)?;
        decide(approved.revision, Action::Revoke)?;
        assert!(match assignment {
            Assignment::Source(_) | Assignment::AdminSource(_) => p.capture(&mut d).is_err(),
            Assignment::Library => p.discover(&Logger::stderr("test"), &mut d).is_err(),
            _ => p.frame(&mut picture(), &mut d).is_err(),
        });
        d.check_result(false)?;
        assert!(config.open(&module, &db).is_err());
    }
    let id = "test.assigned.encoder";
    let manifest = serde_json::json!({"version":3,"drivers":[],"privileges":{"level":"user","required":[operation("encoder"),operation("file.read.palette")]}});
    let bytes = package_worker(image, &serde_json::to_vec(&manifest)?)?;
    let sig = key.sign(&signing_message(id, &bytes)?).to_bytes();
    use streaming_sandbox::files::{FileGrant, FileMode};
    let module = VerifiedModule::verify(id, &public, bytes, &sig)?.with_files(&[FileGrant {
        name: "palette".into(),
        path: path.clone(),
        access: FileMode::Read,
    }])?;
    assigned_encoder::exercise(module, &db, None)?;
    assert_eq!(fs::read(path)?, [9]);
    println!(
        "Verified six isolated provider roles, deployment scope, file directions, termination, timeout, restart and revocation."
    );
    Ok(())
}
#[cfg(not(any(target_os = "linux", windows)))]
fn main() {}
