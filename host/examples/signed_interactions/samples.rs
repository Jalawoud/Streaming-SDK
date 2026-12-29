//! Synthetic inputs shared by the signed SDK-only worker and the test host.
use streaming_host_sdk::interfaces::capture_observer::{
    Color, Event, Frame, Observation, Outcome, Source,
};
use streaming_host_sdk::{interfaces::Method, session::SessionSnapshot};

pub const ID: u32 = 641;
pub const ART: &[u8] = b"fixture-icon";
pub const SNAPSHOT: Method<(), SessionSnapshot> = Method::new("fixture.snapshot", 1, 0, "read");

pub const FIRST: Observation = Observation {
    attempt: 39,
    source: Source {
        card: None,
        connector: 12,
    },
    event: Event::Before,
};
pub const LAST: Observation = Observation {
    event: Event::After(Outcome::Frame(Frame {
        width: 1280,
        height: 720,
        fourcc: u32::from_le_bytes(*b"XR24"),
        modifier: 0,
        sequence: 97,
        timestamp_ns: 1_484_000,
        color: Color::Srgb,
    })),
    ..FIRST
};
