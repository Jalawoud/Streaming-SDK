//! Linux software encoder with embedded client controls. All data originates
//! here. Both the control and the approved process have private loopback.
use serde_json::{Value, json};
use std::{
    io::{self, Read, Write},
    net::{Ipv4Addr, TcpListener},
    thread,
    time::{Duration, Instant},
};
use streaming_abi as _;
use streaming_host_sdk::privileges::{
    EffectiveGrants, Level, Operation, WORKER_INTERFACE, WORKER_MAJOR,
};
use streaming_sdk::Endpoint;

unsafe extern "C" {
    fn checked_video(width: i32, height: i32, fps: i32) -> u64;
    fn checked_audio() -> u64;
}

fn report(value: Value) {
    let body = serde_json::to_vec(&value).unwrap();
    assert!(body.len() <= 4096);
    let mut stdout = io::stdout().lock();
    stdout
        .write_all(&(body.len() as u32).to_be_bytes())
        .unwrap();
    stdout.write_all(&body).unwrap();
    stdout.flush().unwrap();
}

fn open(role: &str, config: Value) -> Endpoint {
    Endpoint::open(role, &serde_json::to_vec(&config).unwrap()).unwrap()
}

fn query(endpoint: &mut Endpoint, method: &str, payload: Value) -> Value {
    let input = serde_json::to_vec(&payload).unwrap();
    serde_json::from_slice(&endpoint.call(method, &input).unwrap()).unwrap()
}

fn version(endpoint: &mut Endpoint, method: &str) -> String {
    serde_json::from_slice(&endpoint.call(method, &[]).unwrap()).unwrap()
}

fn packet(receipt: u64) -> Value {
    assert_ne!(receipt >> 32, 0, "local codec round trip failed");
    json!({"bytes":receipt >> 32, "crc":receipt as u32})
}

fn encode(mode: &Value) -> Value {
    let field = |key: &str| i32::try_from(mode[key].as_i64().unwrap()).unwrap();
    // Only local scalars. C validates the exact dimensions and owns all
    // buffers through the final decoded sample comparison.
    let video = unsafe { checked_video(field("width"), field("height"), field("fps")) };
    let audio = unsafe { checked_audio() };
    json!({"ffv1":packet(video),"opus":packet(audio)})
}

fn advertise(listener: TcpListener) {
    let timeout = Duration::from_secs(4);
    let deadline = Instant::now() + timeout;
    listener.set_nonblocking(true).unwrap();
    let mut socket = loop {
        match listener.accept() {
            Ok((socket, peer)) => {
                assert!(peer.ip().is_loopback());
                break socket;
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock && Instant::now() < deadline => {
                thread::sleep(Duration::from_millis(2));
            }
            Err(e) => panic!("synthetic probe: {e}"),
        }
    };
    socket.set_read_timeout(Some(timeout)).unwrap();
    socket.set_write_timeout(Some(timeout)).unwrap();
    let mut data = [0; 8192];
    let mut n = 0;
    while !data[..n].windows(4).any(|s| s == b"\r\n\r\n") {
        assert!(n < data.len() && Instant::now() < deadline);
        let got = socket.read(&mut data[n..]).unwrap();
        assert!(got > 0);
        n += got;
    }
    assert!(data[..n].starts_with(b"GET /serverinfo?"));
    let response = concat!(
        "<root status_code=\"200\"><hostname>test</hostname>",
        "<uniqueid>a345c0c5-f9f2-4794-b5f2-16bfeaf80822</uniqueid>",
        "<state>TEST_SERVER_FREE</state><currentgame>0</currentgame>",
        "<appversion>7.1.0.0</appversion><PairStatus>0</PairStatus></root>"
    );
    write!(
        socket,
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response}",
        response.len()
    )
    .unwrap();
}

fn decision(client: &mut Endpoint) -> Value {
    assert!(client.call("session_action", b"[42,false]").is_err());
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let address = listener.local_addr().unwrap();
    let peer = thread::spawn(move || advertise(listener));
    let result = query(client, "probe", json!(address.to_string()));
    peer.join().unwrap();
    assert_eq!(result["server"]["activity"], "Idle");
    assert_eq!(
        result["server"]["id"],
        "a345c0c5-f9f2-4794-b5f2-16bfeaf80822"
    );
    assert_eq!(client.call("require_idle", &[]).unwrap(), b"null");
    let action = query(client, "session_action", json!([42, false]));
    assert_eq!(action, json!({"action":"Launch","resume":false}));
    assert!(client.call("session_action", b"[42,true]").is_err());
    action
}

fn main() {
    let mut role = [0];
    io::stdin().read_exact(&mut role).unwrap();
    assert_eq!(role, [b'M']);
    report(json!({"role":role[0],"abi":1}));
    io::stdin().read_exact(&mut role).unwrap();
    assert_eq!(role, [1]);
    let grants = EffectiveGrants::from_env().unwrap();
    if let Some(grants) = &grants {
        assert_eq!(grants.level(), Level::User);
        assert_eq!(grants.revision(), 1);
        assert_eq!(
            grants.operations(),
            &[Operation {
                interface: WORKER_INTERFACE.into(),
                major: WORKER_MAJOR,
                operation: "encoder".into()
            }]
        );
    }
    assert!(std::env::var_os("STREAMING_MODULES").is_none());
    assert_eq!(std::env::current_dir().unwrap(), std::path::Path::new("/"));
    assert!(std::path::Path::new("/worker").is_file());
    assert!(!std::path::Path::new("/dev/dri").exists());
    assert!(!std::path::Path::new("/dev/snd").exists());

    let mut viewer = open("viewer", json!({}));
    let viewer_version = version(&mut viewer, "runtime.version");
    viewer.close().unwrap();
    let mut client = open(
        "client",
        json!({
            "name":"Synthetic media check","id":"org.example.encoder","version":"1.0.0",
            "private_data":"/","bundled_plugins":"/"
        }),
    );
    let client_version = version(&mut client, "version");
    assert_eq!(viewer_version, client_version);
    let mode = query(&mut client, "mode", json!("320x256x60"));
    assert_eq!(
        mode,
        json!({"width":320,"height":256,"fps":60,"pixels":81920})
    );
    assert!(client.call("mode", br#""8192x8192x60""#).is_err());
    let policy = json!({"presentation":"windowed,1,1","vrr":true,"latency":"--ultra-low-latency"});
    let plan = query(&mut client, "presentation", policy.clone());
    let mut invalid = policy;
    invalid["latency"] = json!("--fixed-composition-control");
    assert!(
        client
            .call("presentation", &serde_json::to_vec(&invalid).unwrap())
            .is_err()
    );
    let packets = encode(&mode);
    let action = decision(&mut client);
    client.close().unwrap();
    report(
        json!({"granted":grants.is_some(),"version":client_version,"viewer":viewer_version,
        "mode":mode,"plan":plan,"action":action,"codecs":packets}),
    );
}
