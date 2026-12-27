//! A complete second host using just SDK crates. Re-execute this fixture as
//! the worker so this test also runs from an SDK-only checkout.
#[cfg(any(target_os = "linux", windows))]
mod example {
    use std::{
        io::{Read, Write},
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
            mpsc,
        },
        thread,
        time::Duration,
    };
    use vibeshine_sdk::{
        interfaces::{Descriptor, InterfaceError, Method, Requirement, Services},
        privileges::FileAction,
        state::{MAX_VALUE_BYTES, StateError, StateStore, worker},
    };
    use vibeshine_sdk_sandbox::{
        Error, Sandbox,
        files::{FileGrant, FileMode, FileSet},
    };
    use vibeshine_sdk_security::{
        Access, Binding, EffectiveGrants, Level, Operation, Policy, Request,
    };

    const READ: Method<(), u32> = Method::new("example.document", 1, 0, "read");
    const WRITE: Method<(), u32> = Method::new("example.document", 1, 0, "write");
    const OWNER: &str = "example.preview";

    struct Documents(AtomicUsize);
    impl Services for Documents {
        fn resolve(&self, _: &Requirement) -> Result<Descriptor, InterfaceError> {
            Ok(Descriptor {
                id: READ.interface.into(),
                major: 1,
                minor: 0,
                client_crate: None,
                operations: vec!["read".into(), "write".into()],
            })
        }
        fn invoke(
            &self,
            _: &Requirement,
            operation: &str,
            _: &str,
        ) -> Result<String, InterfaceError> {
            assert_eq!(operation, READ.operation);
            self.0.fetch_add(1, Ordering::Relaxed);
            Ok("42".into())
        }
    }

    fn plugin() -> Result<(), Error> {
        assert_eq!(thread::spawn(|| 17).join().unwrap(), 17);
        #[cfg(target_os = "linux")]
        {
            let child = std::process::Command::new("/worker")
                .arg("--child-check")
                .status();
            assert_eq!(
                child.unwrap_err().kind(),
                std::io::ErrorKind::PermissionDenied
            );
        }
        let services = worker::private()?;
        let descriptor = services.resolve(&READ.requirement())?;
        assert_eq!(descriptor.operations, ["read"]);
        assert_eq!(WRITE.call(services, &()), Err(InterfaceError::Denied));
        assert_eq!(services.get("private"), Err(StateError::Unavailable));
        assert_eq!(services.read_file("input")?, b"sample");
        assert_eq!(
            services.write_file("input", b"no"),
            Err(StateError::Unavailable)
        );
        assert_eq!(services.read_file("result"), Err(StateError::Unavailable));
        assert_eq!(services.read_file("../input"), Err(StateError::InvalidKey));
        assert_eq!(
            services.write_file("result", &vec![1; MAX_VALUE_BYTES + 1]),
            Err(StateError::LimitExceeded)
        );
        services.write_file("result", &[0, 255, 0])?;
        assert_eq!(READ.call(services, &())?, 42);
        std::io::stdout().write_all(b"ok")?;
        std::io::stdout().flush()?;
        // Wait for the host to retire this activation.
        let mut byte = [0; 1];
        let _ = std::io::stdin().read(&mut byte);
        Ok(())
    }

    pub fn run() -> Result<(), Error> {
        if EffectiveGrants::from_env()?.is_some() {
            return plugin();
        }
        let bytes = std::fs::read(std::env::current_exe()?)?;
        let read = Operation::method(READ);
        let write = Operation::method(WRITE);
        let mut policy = Policy::default();
        policy.register(read.clone(), Access::Ordinary)?;
        policy.register(write.clone(), Access::Admin)?;
        let dir = std::env::temp_dir().join(format!("document-test-{}", std::process::id()));
        std::fs::create_dir(&dir)?;
        let input = dir.join("input");
        let result = dir.join("result");
        std::fs::write(&input, b"sample")?;
        std::fs::write(&result, b"replace me")?;
        let files = FileSet::open(&[
            FileGrant {
                name: "input".into(),
                path: input.clone(),
                access: FileMode::ReadWrite,
            },
            FileGrant {
                name: "result".into(),
                path: result.clone(),
                access: FileMode::Write,
            },
        ])?;
        for op in files.operations() {
            policy.register(op.clone(), Access::Ordinary)?;
        }
        let binding = Binding {
            owner: OWNER.into(),
            scope: files.scope().into(),
            revision: 1,
        };
        let request = Request {
            level: Level::User,
            required: vec![
                read,
                FileAction::Read.operation("input")?,
                FileAction::Write.operation("result")?,
            ],
            optional: vec![write, FileAction::Write.operation("input")?],
        };
        let grant = policy.activate(binding, &request, request.required.clone())?;
        assert!(
            Sandbox::supervised("other", &bytes, grant.clone())
                .spawn_piped()
                .is_err()
        );
        let docs = Arc::new(Documents(AtomicUsize::new(0)));
        let mut launch = Sandbox::supervised(OWNER, &bytes, grant.clone());
        #[cfg(target_os = "linux")]
        if rustix::process::geteuid().is_root() {
            launch.account = Some(vibeshine_sdk_sandbox::WorkerAccount {
                uid: 65534,
                gid: 65534,
            });
        }
        launch.resources.services = Some(docs.clone());
        launch.resources.files = Some(files);
        let mut child = launch.spawn_piped()?;
        let (mut output, _input) = child.take_pipes().unwrap();
        let (sent, results) = mpsc::channel();
        let read = thread::spawn(move || {
            let mut reply = [0; 2];
            output.read_exact(&mut reply).unwrap();
            sent.send(reply).unwrap();
            assert_eq!(output.read(&mut reply).unwrap(), 0);
            sent.send(*b"ex").unwrap();
        });
        assert_eq!(results.recv_timeout(Duration::from_secs(5))?, *b"ok");
        assert_eq!(docs.0.load(Ordering::Relaxed), 1);
        assert_eq!(std::fs::read(&input)?, b"sample");
        assert_eq!(std::fs::read(&result)?, [0, 255, 0]);
        grant.revoke();
        assert!(!child.active());
        assert_eq!(results.recv_timeout(Duration::from_secs(5))?, *b"ex");
        read.join().unwrap();
        assert!(
            Sandbox::supervised(OWNER, &bytes, grant)
                .spawn_piped()
                .is_err()
        );
        child.retire(true);
        std::fs::remove_file(input)?;
        std::fs::remove_file(result)?;
        std::fs::remove_dir(dir)?;
        println!(
            "Independent host passed discovery, private file access, denial, dispatch, and live retirement"
        );
        Ok(())
    }
}

#[cfg(any(target_os = "linux", windows))]
fn main() -> Result<(), vibeshine_sdk_sandbox::Error> {
    if std::env::args().nth(1).as_deref() == Some("--child-check") {
        return Ok(());
    }
    example::run()
}
#[cfg(not(any(target_os = "linux", windows)))]
fn main() {}
