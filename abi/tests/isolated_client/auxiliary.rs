//! Fixed handshake and bounded reporting for value-only test workers.
use serde_json::{Value, json};
use std::io::{self, Read, Write};
use streaming_host_sdk::privileges::{EffectiveGrants, Level};

pub(super) fn activate(abi: u32) {
    assert_eq!(abi, 1);
    let mut step = [0];
    io::stdin().read_exact(&mut step).unwrap();
    assert_eq!(step, [b'H']);
    send(json!({"role":step[0],"abi":abi}));
    io::stdin().read_exact(&mut step).unwrap();
    assert_eq!(step, [1]);
    if let Some(grants) = EffectiveGrants::from_env().unwrap() {
        assert_eq!(grants.level(), Level::User);
        assert_eq!(grants.revision(), 1);
        assert!(grants.operations().is_empty());
    }
    assert!(std::env::var_os("STREAMING_MODULES").is_none());
}

pub(super) fn send(data: Value) {
    let payload = serde_json::to_vec(&data).unwrap();
    assert!(payload.len() <= 4096);
    let mut stdout = io::stdout().lock();
    stdout
        .write_all(&(payload.len() as u32).to_be_bytes())
        .unwrap();
    stdout.write_all(&payload).unwrap();
    stdout.flush().unwrap();
}
