//! Standalone reference provider for the client.input-policy release.
#[path = "src/policy/abi.rs"]
mod abi;
#[path = "src/policy/bundled.rs"]
mod bundled;
use abi::{Frame, Motion, Motors, Table};

extern "C" fn waveform(_sequence: u32, _index: u16, frame: u32) -> u32 {
    frame
}

static TABLE: Table = Table {
    version: 1,
    size: std::mem::size_of::<Table>() as u32,
    disconnect: Some(bundled::disconnect),
    controller: Some(bundled::controller),
    shortcut: Some(bundled::shortcut),
    button: Some(bundled::button),
    wheel: Some(bundled::wheel),
    motors: Some(bundled::motors),
    waveform: Some(waveform),
};

#[unsafe(no_mangle)]
pub extern "C" fn streaming_input_policy_v1() -> *const Table {
    &TABLE
}
