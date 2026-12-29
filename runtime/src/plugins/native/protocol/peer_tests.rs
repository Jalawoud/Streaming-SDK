//! A trusted application provisions separate already-connected sockets.
//! No provider receives a socket, address selection or permission to dial.
use super::*;
use std::{collections::VecDeque, fs, net::TcpListener, path::Path, process::Command};

fn build(root: &Path) -> Result<[u8; 32]> {
    let host = "core.host-provider.connected";
    let image = root.join(format!(
        "{host}.{}",
        if cfg!(windows) { "dll" } else { "so" }
    ));
    let mut build = Command::new(
        std::env::var_os("CC").unwrap_or_else(|| if cfg!(windows) { "gcc" } else { "cc" }.into()),
    );
    build.current_dir(env!("CARGO_MANIFEST_DIR")).args([
        "-std=c11",
        "-Wall",
        "-Wextra",
        "-Werror",
        "-shared",
        "-I../client/include",
    ]);
    build.arg(if cfg!(windows) {
        "-static-libgcc"
    } else {
        "-fPIC"
    });
    assert!(
        build
            .arg("native/tests/connected_provider.c")
            .arg("-o")
            .arg(&image)
            .status()?
            .success()
    );
    for role in ["host-provider", "session-provider"] {
        let mut binding = json!({
            "id":format!("core.{role}.connected"), "contract":format!("{role}/1"),
            "name":"Connected transport", "version":"1.2.0",
        });
        if role == "session-provider" {
            binding["library"] = host.into();
        }
        fs::write(
            root.join(format!("{role}.json")),
            serde_json::to_vec(&binding)?,
        )?;
    }
    Ok(openssl::sha::sha256(&fs::read(image)?))
}

fn open<T>(root: &Path, slot: Slot, sandbox: bool) -> Result<Instance<T>> {
    let authorize: abi::Authorize = if sandbox { isolated } else { dispatch };
    // SAFETY: the only native library used here was just built from this test fixture.
    let factory =
        unsafe { abi::Factory::prepare_with(slot, slot.fixture(root)?, Some(authorize))? };
    assert_eq!(external::image_digest(factory.module()).is_some(), sandbox);
    Factory(factory, PhantomData).open(Open::default())
}

fn socket_pair() -> Result<(TcpStream, TcpStream, SocketAddr)> {
    let server = TcpListener::bind(("127.0.0.1", 0))?;
    let endpoint = server.local_addr()?;
    let stream = TcpStream::connect(endpoint)?;
    let remote = server.accept()?.0;
    remote.set_read_timeout(Some(Duration::from_secs(3)))?;
    remote.set_write_timeout(Some(Duration::from_secs(3)))?;
    Ok((stream, remote, endpoint))
}

fn block() -> Vec<u8> {
    assert_eq!(MAX_CONNECTED_CHUNK, 65535);
    (0..MAX_CONNECTED_CHUNK).map(|i| (i * 7) as u8).collect()
}

#[test]
#[ignore = "requires SDK User workers, local loopback sockets and a C compiler, run alone"]
fn isolated_connected_provider() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let digest = build(root)?;
    let clients = Arc::new(Mutex::new(VecDeque::new()));
    let accepted = Arc::clone(&clients);
    let retained = Mutex::new(None);
    install_protocol_peer_resolver(move |request| {
        if let Some(actual) = request.image_sha256 {
            assert_eq!(actual, digest);
        }
        assert_eq!(request.release.as_deref(), Some("1.2.0"));
        let session = request.operation == "negotiate";
        if session {
            assert_eq!(request.id, "core.session-provider.connected");
            assert_eq!(request.contract, "session-provider/1");
        } else {
            assert_eq!(request.operation, "authorize");
            assert_eq!(request.id, "core.host-provider.connected");
            assert_eq!(request.contract, "host-provider/1");
        }
        match request.address.as_deref() {
            Some("wrong-endpoint") => {
                let (socket, _peer, mut wrong) = socket_pair()?;
                wrong.set_port(1);
                return Ok(Some(request.approve(wrong, socket)?.0));
            }
            Some("save") => {
                let (socket, _peer, endpoint) = socket_pair()?;
                *retained.lock().unwrap() = Some(request.approve(endpoint, socket)?.0);
                return Ok(None);
            }
            Some("reuse") => return Ok(retained.lock().unwrap().take()),
            Some("reviewed-room") => (),
            _ => return Ok(None),
        }
        let (socket, mut remote, endpoint) = socket_pair()?;
        if session {
            remote.write_all(b"R")?;
        } else {
            remote.write_all(b"H")?;
        }
        let (peer, revoke) = request.approve(endpoint, socket)?;
        accepted.lock().unwrap().push_back((remote, revoke));
        Ok(Some(peer))
    })?;

    for sandbox in [false, true] {
        let host = Package {
            host: open(root, Slot::Host, sandbox)?,
            session: Slot::Session.fixture(root)?,
        };
        for (name, why) in [
            ("no-grant", "failed authorize"),
            ("wrong-endpoint", "does not match the approved peer"),
            ("save", "failed authorize"),
            ("reuse", "belongs to another request"),
        ] {
            let request = serde_json::to_vec(&json!({"address": name}))?;
            let mut handoff = Vec::new();
            let problem = host
                .call("authorize", &request, &mut handoff, 1024)
                .unwrap_err();
            assert!(problem.to_string().contains(why), "{name}: {problem}");
            assert!(handoff.is_empty());
        }
        let request = serde_json::to_vec(&json!({"address": "reviewed-room"}))?;
        let mut handoff = Vec::new();
        host.call("authorize", &request, &mut handoff, 1024)?;
        assert_eq!(handoff, [3, 0, 2, 0, 1]);
        let (mut remote, _) = clients.lock().unwrap().pop_front().unwrap();
        let mut packet = [0u8; 1];
        remote.read_exact(&mut packet)?;
        assert_eq!(&packet, b"A");

        for action in ["complete", "revoke", "new-session"] {
            let (tx, rx) = sync_channel(8);
            let mut session = Box::new(Native {
                session: open(root, Slot::Session, sandbox)?,
                request: request.clone(),
                handoff: handoff.clone(),
                events: Events {
                    tx,
                    failed: Arc::default(),
                },
                rx,
                contacts: false,
                peer: None,
            });
            let mut options = Options::default();
            let plan = session.negotiate(&mut options)?;
            assert!(plan.video.is_none());
            let (mut remote, revoke) = clients.lock().unwrap().pop_front().unwrap();
            remote.read_exact(&mut packet)?;
            assert_eq!(&packet, b"N");
            assert!(session.events.send(json!({"kind":"refresh"})));
            if action == "revoke" {
                revoke.revoke();
            }
            if action == "new-session" {
                authority::rotate();
            }
            let play = || {
                crate::session::provider::without_video(
                    session,
                    &plan,
                    &AtomicBool::new(false),
                    &options,
                )
            };
            if action == "complete" {
                // Read concurrently so the test also works with a loopback
                // send buffer smaller than a full provider operation.
                std::thread::scope(|scope| -> Result<()> {
                    let echo = scope.spawn(move || -> std::io::Result<bool> {
                        let payload = block();
                        remote.write_all(&payload)?;
                        let mut expected = vec![b'S', b'E'];
                        expected.extend(payload);
                        expected.push(b'T');
                        let mut bytes = vec![0; expected.len()];
                        remote.read_exact(&mut bytes)?;
                        Ok(bytes == expected)
                    });
                    let result = play();
                    let exact = echo.join().unwrap();
                    result?;
                    assert!(exact?);
                    Ok(())
                })?;
            } else {
                let result = play();
                assert!(result.is_err());
                match remote.read(&mut packet) {
                    Ok(0) => (),
                    Err(e)
                        if matches!(
                            e.kind(),
                            ErrorKind::ConnectionReset | ErrorKind::ConnectionAborted
                        ) => {}
                    other => panic!("unexpected post-revocation delivery: {other:?}"),
                }
            }
        }
        assert!(clients.lock().unwrap().is_empty());
        eprintln!(
            "connected sandbox={sandbox}: exact peer, private handoff, negotiation, start/event/pump/stop, 65535-byte TCP echo, zero and 65536-byte read/write rejected, wrong endpoint, missing grant, request replay, revocation and reconnect denial passed"
        );
    }
    Ok(())
}
