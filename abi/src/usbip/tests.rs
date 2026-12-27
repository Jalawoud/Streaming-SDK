use super::*;
use serde_json::Value;
use std::{
    collections::VecDeque,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

const TIMEOUT: Duration = Duration::from_secs(4);
const BUS: &[u8] = br#"{"bus_id":"2-7"}"#;
const SELECTION: &[u8] = br#"{"bus_id":"2-7","vendor":4617,"product":1}"#;
const IN: &[u8] = br#"{"endpoint":1,"input":true,"length":4}"#;

// Two ordinary application byte streams, intentionally fragmenting both
// reads and writes. The only way to reach the other endpoint is through a peer.
struct Pipe {
    tx: mpsc::Sender<Vec<u8>>,
    rx: mpsc::Receiver<Vec<u8>>,
    queued: VecDeque<u8>,
}

fn pair() -> (Pipe, Pipe) {
    let (tx1, rx1) = mpsc::channel();
    let (tx2, rx2) = mpsc::channel();
    let pipe = |tx, rx| Pipe {
        tx,
        rx,
        queued: VecDeque::new(),
    };
    (pipe(tx1, rx2), pipe(tx2, rx1))
}

impl Pipe {
    fn io(&mut self, method: &str, data: &[u8]) -> Result<Vec<u8>> {
        match method {
            "write" => {
                let n = data.len().min(13);
                self.tx.send(data[..n].to_vec()).map_err(Error::failed)?;
                json(n)
            }
            "read" | "try_read" => {
                let poll = method == "try_read";
                let mut out = if poll { vec![1] } else { vec![] };
                if self.queued.is_empty() {
                    let incoming = if poll {
                        match self.rx.try_recv() {
                            Ok(bytes) => bytes,
                            Err(mpsc::TryRecvError::Empty) => return Ok(vec![0]),
                            Err(mpsc::TryRecvError::Disconnected) => return Ok(out),
                        }
                    } else {
                        match self.rx.recv_timeout(TIMEOUT) {
                            Ok(bytes) => bytes,
                            Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(out),
                            Err(e) => return Err(Error::failed(e)),
                        }
                    };
                    self.queued.extend(incoming);
                }
                let n = parse::<usize>(data)?.min(7).min(self.queued.len());
                out.extend(self.queued.drain(..n));
                Ok(out)
            }
            "flush" => Ok(vec![]),
            _ => Err(Error::unsupported()),
        }
    }
}

fn peer(wire: Pipe, local: Vec<Pipe>) -> Peer {
    let wire = Mutex::new(VecDeque::from([wire]));
    let local = Mutex::new(VecDeque::from(local));
    let start = Instant::now();
    Peer::new(move |method, data| {
        match method {
            "wire.live" => return json(start.elapsed() < TIMEOUT),
            "device.info" => {
                return json(object!({
                    "path":"/private/physical","bus_id":"2-7","bus":2,"number":7,
                    "speed":2,"vendor":4617,"product":1,"revision":3,"class":[0,0,0],
                    "configuration":1,"configurations":1,"interfaces":[[3,0,0]]
                }));
            }
            "device.transfer" => {
                let t: Value = parse(data)?;
                assert_eq!(t["endpoint"], 1);
                if t["input"] == false {
                    assert_eq!(t["data"], object!([3, 0, 255]));
                    assert_eq!(t["setup"], object!([1, 2, 3, 4, 5, 6, 7, 8]));
                    return json(object!({"status":0,"actual":3,"data":[]}));
                }
                if t["length"] == 3 {
                    return json(object!({"status":-32,"actual":0,"data":[]}));
                }
                return json(object!({"status":0,"actual":2,"data":[11,12]}));
            }
            "local.is_loopback" => return json(true),
            _ => {}
        }
        let (role, method) = method.split_once('.').unwrap();
        let mut pipes = match role {
            "wire" => wire.lock().unwrap(),
            "local" => local.lock().unwrap(),
            _ => return Err(Error::unsupported()),
        };
        match method {
            "open" => json(!pipes.is_empty()),
            "close" => {
                pipes.pop_front().unwrap();
                Ok(vec![])
            }
            _ => pipes.front_mut().unwrap().io(method, data),
        }
    })
}

fn endpoint(peer: Peer) -> Box<dyn Endpoint> {
    open(b"{}", Some(peer)).unwrap()
}

fn serve(peer: Peer, advertise: bool) -> thread::JoinHandle<Result<Vec<u8>>> {
    thread::spawn(move || endpoint(peer).call("serve", &json(object!({"advertise":advertise}))?))
}

#[test]
fn listing_privacy_and_management_lifetimes() {
    for advertise in [true, false] {
        let (wire, device) = pair();
        let server = serve(peer(device, vec![]), advertise);
        let mut client = endpoint(peer(wire, vec![]));
        let items: Vec<Value> = parse(&client.call("list", &[]).unwrap()).unwrap();
        assert_eq!(items.len(), usize::from(advertise));
        if advertise {
            assert_eq!(items[0]["interfaces"], object!([[3, 0, 0]]));
        }
        assert_eq!(server.join().unwrap().unwrap(), br#""list""#);
        assert!(
            client
                .call("list", &[])
                .unwrap_err()
                .message
                .contains("denied")
        );
    }
}

#[test]
fn import_out_short_in_and_mixed_iso_statuses() {
    let (wire, device) = pair();
    let server = serve(peer(device, vec![]), false);
    let mut client = endpoint(peer(wire, vec![]));
    let info = client.call("import", BUS).unwrap();
    assert_eq!(info, client.call("device", &[]).unwrap());
    assert_eq!(parse::<Value>(&info).unwrap()["interfaces"], object!([]));
    assert!(client.call("list", &[]).is_err());
    for bad in [
        br#"{"endpoint":16,"input":true,"length":4}"#.as_slice(),
        br#"{"endpoint":1,"input":false,"length":1}"#,
        br#"{"endpoint":1,"input":true,"length":65537}"#,
    ] {
        assert!(client.call("submit", bad).is_err());
    }
    let out =
        br#"{"endpoint":1,"input":false,"length":3,"data":[3,0,255],"setup":[1,2,3,4,5,6,7,8]}"#;
    assert_eq!(
        client.call("submit", out).unwrap(),
        br#"{"status":0,"actual":3,"data":[]}"#
    );
    assert_eq!(
        client.call("submit", IN).unwrap(),
        br#"{"status":0,"actual":2,"data":[11,12]}"#
    );
    let iso = br#"{"transfer":{"endpoint":1,"input":true,"length":11,"interval":1},"start_frame":99,"lengths":[4,3,4]}"#;
    let result: Value = parse(&client.call("submit_iso", iso).unwrap()).unwrap();
    assert_eq!(
        result,
        object!({"actual":4,"data":[11,12,11,12],"status":0,"packets":[[2,0],[0,-32],[2,0]]})
    );
    client.call("disconnect", &[]).unwrap();
    assert!(client.call("submit", IN).is_err());
    assert_eq!(server.join().unwrap().unwrap(), br#""import""#);
}

#[test]
fn detach_once_shuts_down_transfers_unless_isolated() {
    for isolated in [false, true] {
        let (wire, device) = pair();
        let device = peer(device, vec![]);
        let starts = Arc::new(AtomicUsize::new(0));
        let count = starts.clone();
        let callbacks = Peer::new(move |m, b| match m {
            "wire.live" => json(false),
            "device.begin_detach" => {
                count.fetch_add(1, SeqCst);
                json(isolated)
            }
            "device.transfer" if !isolated => panic!("device no longer authorized"),
            _ => device.invoke(m, b),
        });
        let server = serve(callbacks, false);
        let mut client = endpoint(peer(wire, vec![]));
        client.call("import", BUS).unwrap();
        for _ in 0..2 {
            let reply: Value = parse(&client.call("submit", IN).unwrap()).unwrap();
            assert_eq!(reply["status"], if isolated { 0 } else { -108 });
        }
        drop(client);
        server.join().unwrap().unwrap();
        assert_eq!(starts.load(SeqCst), 1);
    }
}

#[test]
fn malformed_device_reply_discards_wire_and_reports_reason() {
    let (wire, device) = pair();
    let device = peer(device, vec![]);
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    let server = serve(
        Peer::new(move |m, b| match m {
            "device.transfer" => {
                count.fetch_add(1, SeqCst);
                json(object!({"status":0,"actual":9,"data":[0]}))
            }
            _ => device.invoke(m, b),
        }),
        false,
    );
    let mut client = endpoint(peer(wire, vec![]));
    client.call("import", BUS).unwrap();
    let iso =
        br#"{"transfer":{"endpoint":1,"input":true,"length":8},"start_frame":0,"lengths":[4,4]}"#;
    assert!(client.call("submit_iso", iso).is_err());
    assert_eq!(calls.load(SeqCst), 1);
    assert!(client.call("device", &[]).is_err());
    assert!(
        server
            .join()
            .unwrap()
            .unwrap_err()
            .message
            .contains("device.transfer")
    );
}

#[test]
fn forwarding_runs_both_bridges_on_caller_streams_and_retires_after_import() {
    forward_roundtrip(false);
}

#[test]
fn revocation_stops_an_idle_bridge_without_waiting_for_another_transfer() {
    forward_roundtrip(true);
}

fn forward_roundtrip(revoke: bool) {
    let (wire, host) = pair();
    let (list, daemon_list) = pair();
    let (import, daemon_import) = pair();
    let (receiver_list, driver_list) = pair();
    let (receiver_import, driver_import) = pair();
    let listed = serve(peer(daemon_list, vec![]), true);
    let exported = serve(peer(daemon_import, vec![]), false);
    let sender = thread::spawn(move || {
        let mut endpoint = endpoint(peer(wire, vec![list, import]));
        endpoint.call("forward.export", SELECTION).unwrap();
    });
    let receiver = thread::spawn(move || {
        let host = peer(host, vec![receiver_list, receiver_import]);
        let relaying = Arc::new(AtomicBool::new(false));
        let active = relaying.clone();
        let idle = Arc::new(AtomicBool::new(false));
        let polled = idle.clone();
        let mut endpoint = endpoint(Peer::new(move |m, b| {
            if m == "wire.live" && polled.load(SeqCst) {
                return json(false);
            }
            let bytes = host.invoke(m, b)?;
            // Revoke on receipt of a complete idle frame. This isolates
            // liveness handling from transport loss during a concurrent write.
            if revoke && active.load(SeqCst) && m == "wire.read" && bytes == [0; 4] {
                polled.store(true, SeqCst);
            }
            Ok(bytes)
        }));
        endpoint
            .call(
                "forward.accept",
                br#"{"bus_id":"99-1","vendor":4617,"product":1}"#,
            )
            .unwrap();
        assert_eq!(endpoint.call("forward.serve", &[]).unwrap(), br#""list""#);
        relaying.store(true, SeqCst);
        assert_eq!(endpoint.call("forward.serve", &[]).unwrap(), br#""import""#);
        assert_eq!(idle.load(SeqCst), revoke);
        assert!(endpoint.call("forward.serve", &[]).is_err());
    });
    assert_eq!(
        endpoint(peer(driver_list, vec![]))
            .call("list", &[])
            .unwrap(),
        b"[]"
    );
    let mut client = endpoint(peer(driver_import, vec![]));
    let descriptor: Value =
        parse(&client.call("import", br#"{"bus_id":"99-1"}"#).unwrap()).unwrap();
    assert_eq!(descriptor["path"], "/usb/1-1");
    assert_eq!(descriptor["bus_id"], "99-1");
    if !revoke {
        assert_eq!(
            client.call("submit", IN).unwrap(),
            br#"{"status":0,"actual":2,"data":[11,12]}"#
        );
        drop(client);
    }
    receiver.join().unwrap();
    sender.join().unwrap();
    listed.join().unwrap().unwrap();
    exported.join().unwrap().unwrap();
}

#[test]
fn wrong_product_on_import_never_reaches_forward_peer() {
    let (wire, host) = pair();
    let (list, daemon_list) = pair();
    let (import, daemon_import) = pair();
    let listed = serve(peer(daemon_list, vec![]), true);
    let daemon = peer(daemon_import, vec![]);
    let imported = serve(
        Peer::new(move |m, b| {
            let bytes = daemon.invoke(m, b)?;
            if m != "device.info" {
                return Ok(bytes);
            }
            let mut descriptor: Value = parse(&bytes)?;
            descriptor["product"] = object!(2);
            json(descriptor)
        }),
        false,
    );
    let error = endpoint(peer(wire, vec![list, import]))
        .call("forward.export", SELECTION)
        .unwrap_err();
    assert!(error.message.contains("permission denied"));
    assert!(matches!(
        host.rx.try_recv(),
        Err(mpsc::TryRecvError::Disconnected)
    ));
    listed.join().unwrap().unwrap();
    imported.join().unwrap().unwrap();
}

#[test]
fn denied_nonlocal_forward_never_reads_or_writes() {
    let mut e = endpoint(Peer::new(|m, b| match m {
        "wire.open" => {
            let grant: Value = parse(b)?;
            assert_eq!(grant["method"], "forward.export");
            assert_eq!(grant["selection"]["bus_id"], "2-7");
            json(true)
        }
        "local.open" => {
            assert_eq!(b, br#""list""#);
            json(true)
        }
        "wire.live" => json(true),
        "local.is_loopback" => json(false),
        "wire.close" | "local.close" => Ok(vec![]),
        _ => panic!("unexpected call {m}"),
    }));
    assert!(e.call("forward.export", SELECTION).is_err());
}

#[test]
fn failed_or_invalid_callbacks_close_once_and_allow_a_fresh_wire() {
    assert!(open(b"{}", None).is_err());
    let closes = Arc::new(AtomicUsize::new(0));
    let count = closes.clone();
    let mut e = endpoint(Peer::new(move |m, b| {
        let round = count.load(SeqCst);
        match m {
            "wire.open" => json(true),
            "wire.write" if round == 0 => Err(Error {
                code: 47,
                message: String::new(),
            }),
            "wire.write" if round == 1 => json(b.len() + 1),
            "wire.write" => json(b.len()),
            "wire.read" if round == 2 => Ok(vec![0; parse::<usize>(b)? + 1]),
            "wire.read" if b == b"8" => Ok(vec![1, 17, 0, 5, 0, 0, 0, 0]),
            "wire.read" => Ok(vec![0; 4]),
            "wire.flush" => Ok(vec![]),
            "wire.close" => {
                count.fetch_add(1, SeqCst);
                if matches!(round, 2 | 3) {
                    Err(Error::failed("cleanup failed"))
                } else {
                    Ok(vec![])
                }
            }
            _ => panic!("unexpected call {m}"),
        }
    }));
    let failure = e.call("list", &[]).unwrap_err();
    assert_eq!(failure.code, 47);
    assert_eq!(failure.message, "USB/IP wire.write: callback failed");
    assert!(
        e.call("list", &[])
            .unwrap_err()
            .message
            .contains("write count")
    );
    let error = e.call("list", &[]).unwrap_err();
    for message in ["read exceeds", "cleanup failed"] {
        assert!(error.message.contains(message));
    }
    assert!(
        e.call("list", &[])
            .unwrap_err()
            .message
            .contains("cleanup failed")
    );
    assert_eq!(e.call("list", &[]).unwrap(), b"[]");
    assert_eq!(closes.load(SeqCst), 5);
}

#[test]
fn transport_cancelled_during_a_write_reports_error_and_retires_import() {
    let (wire, device) = pair();
    let server = serve(peer(device, vec![]), false);
    let callbacks = peer(wire, vec![]);
    let transferring = AtomicBool::new(false);
    let mut client = endpoint(Peer::new(move |m, b| {
        if m == "wire.live" {
            transferring.store(true, SeqCst);
        }
        if m == "wire.write" && transferring.load(SeqCst) {
            return Err(Error {
                code: 42,
                message: "transport cancelled".into(),
            });
        }
        callbacks.invoke(m, b)
    }));
    client.call("import", BUS).unwrap();
    let error = client.call("submit", IN).unwrap_err();
    assert_eq!(error.code, 42);
    assert!(error.message.contains("wire.write: transport cancelled"));
    assert!(client.call("device", &[]).is_err());
    assert_eq!(server.join().unwrap().unwrap(), br#""import""#);
}
