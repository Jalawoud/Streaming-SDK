//! Run this same fixture image in distinct OS sandboxes. Staged byte
//! markers test the launcher independently of the native library adapter.
#[cfg(any(target_os = "linux", windows))]
#[path = "support/cpu_media.rs"]
mod cpu_media;
#[cfg(any(target_os = "linux", windows))]
#[path = "support/diagnostics.rs"]
mod diagnostics;

#[cfg(any(target_os = "linux", windows))]
mod fixture {
    use std::{
        fs,
        io::{self, BufRead, BufReader, Read, Write},
        path::{Path, PathBuf},
        sync::{Arc, mpsc},
        thread,
        time::Duration,
    };
    use streaming_host_sdk::logging::Logger;
    use streaming_sandbox::{
        Error, Sandbox, WorkerProcess,
        files::{FileGrant, FileMode, FileSet},
        protocol::{
            FileAction,
            state::{StateError, StateResult, StateStore, worker},
        },
        unit::{Consent, Member, TrustUnit},
    };
    use streaming_security::{
        Access, Binding, EffectiveGrants, Mediator, Operation, Policy, Request,
    };

    fn library(index: usize) -> PathBuf {
        #[cfg(target_os = "linux")]
        {
            format!("/unit/{index}.so").into()
        }
        #[cfg(windows)]
        {
            std::env::current_exe()
                .unwrap()
                .with_file_name("unit")
                .join(format!("{index}.dll"))
        }
    }

    fn worker() -> Result<(), Error> {
        super::diagnostics::emit()?;
        if std::env::var_os("STREAMING_ENCODER_CHANNEL").is_some() {
            return super::cpu_media::serve();
        }
        #[cfg(windows)]
        {
            use streaming_host_sdk::encoder::worker::{MEDIA_READ_ENV, MEDIA_WRITE_ENV};
            assert!(std::env::var_os(MEDIA_READ_ENV).is_none());
            assert!(std::env::var_os(MEDIA_WRITE_ENV).is_none());
        }
        let mut input = io::stdin().lock().lines();
        let (host, path): (u32, PathBuf) = serde_json::from_str(&input.next().unwrap()?)?;
        // Deliberately disclose this disposable fixture's path. Neither the
        // reader nor the denied peer can use that information for direct I/O.
        assert!(fs::File::open(&path).is_err());
        assert!(fs::OpenOptions::new().write(true).open(path).is_err());
        assert!(std::env::var_os("PATH").is_none());
        #[cfg(target_os = "linux")]
        let _listener = {
            use rustix::process::{Pid, test_kill_process};
            use std::os::{
                linux::net::SocketAddrExt,
                unix::net::{SocketAddr, UnixListener},
            };
            assert!(!Path::new("/proc/self").exists());
            assert!(fs::File::create_new("/tmp/shared").is_err());
            assert!(fs::File::create_new("/shared").is_err());
            // Signal 0 checks visibility of our own live test supervisor
            // without sending a signal. A peer cannot see it in its PID space.
            if host > 2 {
                assert_eq!(
                    test_kill_process(Pid::from_raw(host as i32).unwrap()),
                    Err(rustix::io::Errno::SRCH)
                );
            }
            // Two concurrently live workers can bind the exact same abstract
            // socket name because their network namespaces are independent.
            UnixListener::bind_addr(&SocketAddr::from_abstract_name(format!("fixture-{host}"))?)?
        };
        #[cfg(windows)]
        let _ = host;
        let count = std::env::var("STREAMING_UNIT_COUNT")
            .map(|s| s.parse::<usize>().unwrap())
            .unwrap_or(0);
        let mut images = vec![];
        for i in 0..count {
            let path = library(i);
            let bytes = fs::read(&path)?;
            assert_eq!(bytes.len(), 1);
            assert!(fs::OpenOptions::new().write(true).open(path).is_err());
            images.push(bytes[0]);
        }
        assert!(fs::read(library(count)).is_err());
        assert!(fs::File::create_new(library(count)).is_err());
        for line in input {
            let line = line?;
            if line == "fail" {
                std::process::exit(37);
            }
            assert_eq!(line, "observe");
            let mut state = None;
            let mut file = None;
            if let Ok(broker) = worker::private() {
                state = broker.get("same-key")?;
                assert_eq!(broker.get("other-key")?, None);
                match broker.read_file("same-alias") {
                    Ok(value) => file = Some(value),
                    Err(StateError::Unavailable) => (),
                    Err(e) => return Err(e.into()),
                }
                assert_eq!(
                    broker.write_file("same-alias", b"change"),
                    Err(StateError::Unavailable)
                );
            }
            println!("{}", serde_json::to_string(&(&images, state, file))?);
            io::stdout().flush()?;
        }
        Ok(())
    }

    struct Private(u8);
    impl StateStore for Private {
        fn get(&self, key: &str) -> StateResult<Option<Vec<u8>>> {
            Ok((key == "same-key").then_some(vec![self.0]))
        }
        fn list(&self, _: &str) -> StateResult<Vec<String>> {
            Err(StateError::Unavailable)
        }
        fn apply(
            &self,
            _: &[streaming_host_sdk::state::Check],
            _: &[streaming_host_sdk::state::Change],
        ) -> StateResult<()> {
            Err(StateError::Unavailable)
        }
    }

    fn activate(owner: &str, operations: Vec<Operation>, scope: &str) -> Result<Mediator, Error> {
        let mut policy = Policy::default();
        for operation in &operations {
            policy.register(operation.clone(), Access::Ordinary)?;
        }
        Ok(policy.activate(
            Binding {
                owner: owner.into(),
                scope: scope.into(),
                revision: 1,
            },
            &Request {
                required: operations.clone(),
                ..Default::default()
            },
            operations,
        )?)
    }

    struct Running {
        child: WorkerProcess<Mediator>,
        sender: Box<dyn Write>,
        received: mpsc::Receiver<String>,
        diagnostics: mpsc::Receiver<()>,
    }
    const WAIT: Duration = Duration::from_secs(10);

    impl Running {
        fn start(mut launch: Sandbox<'_, Mediator>, path: &Path) -> Result<Self, Error> {
            #[cfg(target_os = "linux")]
            if rustix::process::geteuid().is_root() {
                launch.account = Some(streaming_sandbox::WorkerAccount {
                    uid: 65534,
                    gid: 65534,
                });
            }
            launch.broker_only()?;
            // Also cover ordinary log records, which the trace recorder
            // intentionally omits. Retain owner attribution for host notices.
            let (emitted, diagnostics) = mpsc::sync_channel(1);
            launch.logger = Logger::with_diagnostics(move |_| {
                let _ = emitted.try_send(());
                Ok(())
            })
            .with_owner(launch.logger.owner().unwrap());
            // Clear CLOEXEC on an unrelated, disposable descriptor. The
            // bootstrap must close it before reporting ready. A writer in
            // any worker or its launcher would prevent observation of EOF.
            #[cfg(target_os = "linux")]
            let (mut withheld, extra) = io::pipe()?;
            #[cfg(target_os = "linux")]
            rustix::io::fcntl_setfd(&extra, rustix::io::FdFlags::empty())?;
            let mut child = launch.spawn_piped()?;
            #[cfg(target_os = "linux")]
            {
                drop(extra);
                rustix::fs::fcntl_setfl(&withheld, rustix::fs::OFlags::NONBLOCK)?;
                assert_eq!(withheld.read(&mut [0])?, 0);
            }
            let (reader, mut sender) = child.take_pipes().unwrap();
            let (tx, received) = mpsc::channel();
            thread::spawn(move || {
                for line in BufReader::new(reader.take(4096)).lines() {
                    let Ok(line) = line else { break };
                    if tx.send(line).is_err() {
                        break;
                    }
                }
            });
            writeln!(
                sender,
                "{}",
                serde_json::to_string(&(std::process::id(), path))?
            )?;
            Ok(Self {
                child,
                sender: Box::new(sender),
                received,
                diagnostics,
            })
        }

        fn observe(
            &mut self,
            images: &[u8],
            state: Option<u8>,
            data: Option<u8>,
        ) -> Result<(), Error> {
            writeln!(self.sender, "observe")?;
            let reply = self.received.recv_timeout(WAIT)?;
            assert_eq!(
                reply,
                serde_json::to_string(&(images, state.map(|x| [x]), data.map(|x| [x])))?
            );
            assert_eq!(self.diagnostics.try_recv(), Err(mpsc::TryRecvError::Empty));
            self.child.confirm();
            Ok(())
        }

        fn expect_retired(mut self) {
            assert!(!self.child.active());
            assert_eq!(
                self.received.recv_timeout(WAIT),
                Err(mpsc::RecvTimeoutError::Disconnected)
            );
            self.child.retire(false);
        }
    }

    fn solo(
        exe: &[u8],
        owner: &str,
        marker: u8,
        input: &Path,
        grant: bool,
        stage: bool,
    ) -> Result<(Mediator, Running), Error> {
        let files = FileSet::open(&[FileGrant {
            name: "same-alias".into(),
            path: input.into(),
            access: FileMode::Read,
        }])?;
        let read = FileAction::Read.operation("same-alias")?;
        let mut ops = vec![Operation::private_storage()[1].clone()];
        if grant {
            ops.push(read.clone());
        }
        let approval = activate(owner, ops, files.scope())?;
        let mut launch = Sandbox::supervised(owner, exe, approval.clone());
        launch.resources.state = Some(Arc::new(Private(marker)));
        let scope = files.scope().to_owned();
        launch.resources.files = Some(files.with_authorizer(move |op| *op == read));
        let image = [marker];
        if stage {
            launch.stage_trust_unit(TrustUnit::review(
                vec![Member {
                    approval: approval.clone(),
                    authority: &scope,
                    image: &image,
                }],
                Consent::Alone,
            )?)?;
        }
        Ok((approval, Running::start(launch, input)?))
    }

    pub fn run() -> Result<(), Error> {
        if EffectiveGrants::from_env()?.is_some() {
            return worker();
        }
        let diagnostics = super::diagnostics::Capture::start();
        let exe = fs::read(std::env::current_exe()?)?;
        let encoder = Operation {
            interface: streaming_host_sdk::privileges::WORKER_INTERFACE.into(),
            major: streaming_host_sdk::privileges::WORKER_MAJOR,
            operation: "encoder".into(),
        };
        super::cpu_media::roundtrip(&exe, activate("encoder", vec![encoder], "cpu")?)?;
        let dir = std::env::temp_dir().join(format!("private-worker-{}", std::process::id()));
        fs::create_dir(&dir)?;
        let a = dir.join("a");
        let b = dir.join("b");
        fs::write(&a, [11])?;
        fs::write(&b, [22])?;
        {
            let (reader, mut first) = solo(&exe, "one", 1, &a, true, true)?;
            let (peer, mut second) = solo(&exe, "two", 2, &a, false, false)?;
            first.observe(&[1], Some(1), Some(11))?;
            second.observe(&[], Some(2), None)?;
            peer.revoke();
            second.expect_retired();
            let (restarted, mut second) = solo(&exe, "two", 3, &b, true, true)?;
            first.observe(&[1], Some(1), Some(11))?;
            second.observe(&[3], Some(3), Some(22))?;
            reader.revoke();
            first.expect_retired();
            second.observe(&[3], Some(3), Some(22))?;
            restarted.revoke();
            second.expect_retired();
        }
        {
            let approval = activate("unit", vec![], "shared")?;
            let one = activate("one", vec![], "shared")?;
            let two = activate("two", vec![], "shared")?;
            let mut launch = Sandbox::supervised("unit", &exe, approval);
            launch.stage_trust_unit(TrustUnit::review(
                vec![
                    Member {
                        approval: one,
                        authority: "shared",
                        image: &[4],
                    },
                    Member {
                        approval: two.clone(),
                        authority: "shared",
                        image: &[5],
                    },
                ],
                Consent::ShareMemoryDataAndFailure,
            )?)?;
            let mut shared = Running::start(launch, &a)?;
            shared.observe(&[4, 5], None, None)?;
            two.revoke();
            shared.expect_retired();
        }
        let (_lease, mut failed) = solo(&exe, "failing", 6, &a, true, false)?;
        failed.observe(&[], Some(6), Some(11))?;
        writeln!(failed.sender, "fail")?;
        failed.child.retire(true);
        diagnostics.check(WAIT)?;
        assert_eq!(fs::read(&a)?, [11]);
        assert_eq!(fs::read(&b)?, [22]);
        fs::remove_file(a)?;
        fs::remove_file(b)?;
        fs::remove_dir(dir)?;
        println!(
            "Independent OS workers, private state and grants, restart, read-only snapshots and shared retirement passed"
        );
        Ok(())
    }
}

#[cfg(any(target_os = "linux", windows))]
fn main() -> Result<(), streaming_sandbox::Error> {
    fixture::run()
}
#[cfg(not(any(target_os = "linux", windows)))]
fn main() {}
