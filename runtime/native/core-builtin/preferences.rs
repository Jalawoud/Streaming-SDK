//! One-shot tables. No raw key presses, pad state or HUD telemetry crosses
//! this boundary. The broker validates the choices before using them.
pub fn launcher_input(request: &[u8]) -> Option<Vec<u8>> {
    (request == b"launcher-input/1\n").then(|| (0..10).collect())
}

pub fn input_policy(request: &[u8]) -> Option<Vec<u8>> {
    // Mouse dead zone, units per pixel and hold time in milliseconds.
    (request == b"input-policy/1\n").then(|| {
        [6000u16, 3500, 750]
            .into_iter()
            .flat_map(u16::to_le_bytes)
            .collect()
    })
}

pub fn hud(request: &[u8]) -> Option<Vec<u8>> {
    (request == b"stats-layout/1\n").then(|| {
        br#"{"contract":"stats-layout/1","scale_percent":100,"rows":["stream_stats","compact_vrr","capture_latency_estimate"]}"#.to_vec()
    })
}
