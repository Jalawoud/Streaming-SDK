use super::*;
use std::{
    io::Write,
    sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering::SeqCst},
    },
    thread,
};
use streaming_usbip::Transfer;

const BUNDLE: &[u8] = b"/fixture/Receiver.app";
const IDS: &[u8] = br#"{"vendor":4617,"product":1}"#;

fn descriptor() -> Result<Vec<u8>> {
    json(
        object!({"path":"/device/1","bus_id":"source-1","bus":2,"number":7,
        "speed":2,"vendor":4617,"product":1,"revision":1,"class":[0,0,0],
        "configuration":1,"configurations":1,"interfaces":[[3,0,0]]}),
    )
}

// The fixture accepts only a local bundle chosen by the test. It makes no
// native calls. Hand the actual ABI Device to a worker just as the SDK does.
struct Fixture(bool);
struct Owner(Option<thread::JoinHandle<Export>>);

impl Receiver for Fixture {
    type Owner = Owner;

    fn select(bundle: Option<&str>) -> Self {
        Self(bundle.is_some_and(|s| s.as_bytes() == BUNDLE))
    }
    fn available(&self) -> bool {
        self.0
    }
    fn attach(&self, mut device: Export) -> io::Result<Owner> {
        Ok(Owner(Some(thread::spawn(move || {
            assert!(device.info().bus_id.starts_with("1-"));
            assert_eq!(device.info().bus_id.len(), 26);
            let t = Transfer {
                endpoint: 1,
                input: true,
                setup: [0; 8],
                interval: 0,
                length: 4,
                data: &[],
            };
            let mut data = [0u8; 4];
            match device.transfer(t, &mut data) {
                Ok(2) => assert_eq!(data, [0, 255, 0, 0]),
                Err(-5) => {}
                other => panic!("unexpected transfer {other:?}"),
            }
            device
        }))))
    }
    fn forward(&self, mut wire: Stream, ids: Ids, live: impl Fn() -> bool) -> io::Result<()> {
        assert_eq!((ids.vendor, ids.product), (4617, 1));
        if live() {
            wire.write_all(b"frame")?;
            wire.flush()?;
        }
        Ok(())
    }
}

impl Attachment for Owner {
    fn finished(&self) -> bool {
        self.0.as_ref().unwrap().is_finished()
    }
    fn close(&mut self) -> io::Result<()> {
        let mut device = self.0.take().unwrap().join().unwrap();
        device.begin_detach();
        device.begin_detach();
        Ok(())
    }
}

#[test]
fn host_only_bundle_and_explicit_grant_before_availability() {
    let mut session = Session::<Fixture>::new(Peer::new(|m, b| match m {
        "macos.bundle" => Ok(BUNDLE.to_vec()),
        "macos.authorize" => {
            let grant: Value = parse(b)?;
            assert_eq!(
                grant,
                object!({"method":"macos.available","target":null,"bundle":"/fixture/Receiver.app"})
            );
            json(true)
        }
        _ => panic!("unexpected {m}"),
    }));
    assert_eq!(session.call("macos.available", &[]).unwrap(), b"true");
    for method in ["macos.available", "macos.attach", "macos.forward"] {
        assert!(
            session
                .call(
                    method,
                    br#"{"bundle":"/tmp/Untrusted.app","vendor":4617,"product":1}"#
                )
                .is_err()
        );
    }
    for path in [
        "relative.app",
        "/tmp/x/../Receiver.app",
        "/bin/sh",
        "/bad\0.app",
    ] {
        let mut bad = Session::<Fixture>::new(Peer::new(move |m, _| {
            assert_eq!(m, "macos.bundle");
            Ok(path.as_bytes().to_vec())
        }));
        assert!(bad.call("macos.available", &[]).is_err());
    }
}

#[test]
fn forwarding_requires_specific_action_and_stream_approval() {
    for approved in [false, true] {
        let closes = Arc::new(AtomicUsize::new(0));
        let seen = closes.clone();
        let mut session = Session::<Fixture>::new(Peer::new(move |m, b| match m {
            "macos.bundle" => Ok(BUNDLE.to_vec()),
            "macos.authorize" => {
                let request: Value = parse(b)?;
                assert_eq!(request["method"], "macos.forward");
                assert_eq!(request["target"], object!({"vendor":4617,"product":1}));
                json(approved)
            }
            "wire.open" if approved => {
                let grant: Value = parse(b)?;
                assert_eq!(grant["method"], "macos.forward");
                assert_eq!(grant["selection"], object!({"vendor":4617,"product":1}));
                json(true)
            }
            "wire.live" => json(true),
            "wire.write" => {
                assert_eq!(b, b"frame");
                json(b.len())
            }
            "wire.flush" => Ok(vec![]),
            "wire.close" => {
                seen.fetch_add(1, SeqCst);
                Ok(vec![])
            }
            _ => panic!("unexpected {m}"),
        }));
        assert_eq!(session.call("macos.forward", IDS).is_ok(), approved);
        assert_eq!(closes.load(SeqCst), usize::from(approved));
    }
}

#[test]
fn owner_rechecks_same_target_and_joins_worker_on_close_or_drop() {
    for explicit in [false, true] {
        let thread_id = thread::current().id();
        let calls = Arc::new(Mutex::new(Vec::new()));
        let log = calls.clone();
        let grant = Mutex::new(None);
        let mut session = Session::<Fixture>::new(Peer::new(move |m, b| match m {
            "macos.bundle" => Ok(BUNDLE.to_vec()),
            "device.info" => descriptor(),
            "macos.authorize" => {
                let request: Value = parse(b)?;
                let method = request["method"].as_str().unwrap();
                let target = request["target"].clone();
                assert_eq!(target["device"]["bus_id"], "source-1");
                assert_ne!(target["private_bus_id"], "source-1");
                assert_eq!(*grant.lock().unwrap().get_or_insert(target.clone()), target);
                log.lock().unwrap().push(method.to_owned());
                json(method != "macos.close" || explicit)
            }
            "macos.live" => json(true),
            "device.transfer" => {
                assert_ne!(thread_id, thread::current().id());
                json(object!({"status":0,"actual":2,"data":[0,255]}))
            }
            "device.begin_detach" => {
                log.lock().unwrap().push(m.to_owned());
                json(false)
            }
            _ => panic!("unexpected {m}"),
        }));
        session.call("macos.attach", &[]).unwrap();
        assert!(session.call("macos.attach", &[]).is_err());
        let _: bool = parse(&session.call("macos.finished", &[]).unwrap()).unwrap();
        assert_eq!(session.call("macos.close", &[]).is_ok(), explicit);
        drop(session);
        assert_eq!(
            *calls.lock().unwrap(),
            [
                "macos.attach",
                "macos.finished",
                "macos.close",
                "device.begin_detach"
            ]
        );
    }
}

#[test]
fn callback_failure_reaches_caller_after_join() {
    let mut session = Session::<Fixture>::new(Peer::new(|m, _| match m {
        "macos.bundle" => Ok(BUNDLE.to_vec()),
        "macos.authorize" | "macos.live" => json(true),
        "device.info" => descriptor(),
        "device.transfer" => Err(Error {
            code: 42,
            message: "controller revoked".into(),
        }),
        "device.begin_detach" => json(false),
        _ => panic!("unexpected {m}"),
    }));
    session.call("macos.attach", &[]).unwrap();
    let e = session.call("macos.close", &[]).unwrap_err();
    assert_eq!(e.code, 42);
    assert!(e.message.contains("device.transfer: controller revoked"));
    assert!(session.active.is_none());
}

#[cfg(target_os = "macos")]
#[test]
fn native_missing_bundle_never_starts_receiver_or_opens_stream() {
    let peer = Peer::new(|m, _| match m {
        "macos.bundle" => Ok(b"/dev/null/Missing.app".to_vec()),
        "macos.authorize" => json(true),
        _ => panic!("unexpected {m}"),
    });
    let mut session = super::super::open(br#"{"macos_receiver":true}"#, Some(peer)).unwrap();
    assert_eq!(session.call("macos.available", &[]).unwrap(), b"false");
    assert!(
        session
            .call("macos.forward", IDS)
            .unwrap_err()
            .message
            .contains("unavailable")
    );
}

#[test]
fn attachment_requires_both_local_consent_and_a_live_grant() {
    for consent in [false, true] {
        let mut session = Session::<Fixture>::new(Peer::new(move |m, _| match m {
            "macos.bundle" => Ok(BUNDLE.to_vec()),
            "device.info" => descriptor(),
            "macos.authorize" => json(consent),
            "macos.live" if consent => json(false),
            _ => panic!("unexpected callback {m}"),
        }));
        let error = session.call("macos.attach", &[]).unwrap_err();
        assert!(
            error
                .message
                .contains(if consent { "revoked" } else { "denied" })
        );
        assert!(session.active.is_none());
    }
}

#[cfg(not(target_os = "macos"))]
#[test]
fn receiver_mode_is_unavailable_off_macos() {
    let peer = Peer::new(|_, _| panic!("no native operation expected"));
    assert!(super::super::open(br#"{"macos_receiver":true}"#, Some(peer.clone())).is_err());
    let mut portable = super::super::open(b"{}", Some(peer)).unwrap();
    assert_eq!(portable.call("macos.available", &[]).unwrap_err().code, 3);
}
