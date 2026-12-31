//! A protocol receives only the reports accepted by the normal focus, mapping,
//! release and local shortcut path, just like the linked network sink.
use super::*;
use crate::plugins::native::protocol::Events;
use serde_json::json;

pub(crate) fn protocol_route(
    intent: Intent,
    feed: PadFeed,
    events: Events,
) -> Route<PadFeed, Reports> {
    let mut route = Route::new(
        feed,
        Reports {
            events,
            previous: [None; 15],
        },
    );
    route.intent = intent;
    route
}

pub(crate) struct Reports {
    events: Events,
    previous: [Option<Report>; 15],
}

#[derive(Clone, Copy, PartialEq, serde::Serialize)]
struct Report {
    #[serde(flatten)]
    pad: IndexedPad,
    #[serde(skip_serializing_if = "Option::is_none")]
    telemetry: Option<Readings>,
}

#[derive(Clone, Copy, PartialEq, serde::Serialize)]
struct Readings {
    capabilities: u16,
    motion: u8,
    sensor: [[f32; 3]; 2],
    fingers: [u8; 2],
    contact: [[[f32; 3]; 2]; 2],
}

impl Report {
    fn for_protocol(mut pad: IndexedPad, forward: bool) -> Self {
        // The selected session transports routed controls only. Keep raw
        // pre-policy buttons and broker attachment tokens inside the viewer.
        let telemetry = pad.snapshot.take().filter(|_| forward).map(|s| Readings {
            capabilities: s.capabilities,
            motion: s.motion,
            sensor: s.sensor,
            fingers: s.fingers,
            contact: s.contact,
        });
        if !forward {
            pad.state = Pad::default();
        }
        Self { pad, telemetry }
    }
}

#[test]
fn protocol_gets_forwarded_readings_without_local_identity_or_raw_buttons() {
    use streaming_client_plugins::native::extra::PadSnapshot;
    let input = IndexedPad {
        state: Pad {
            buttons: 0x1000,
            ..Default::default()
        },
        snapshot: Some(PadSnapshot {
            token: 9999999,
            buttons: 0x4320,
            motion: 2,
            sensor: [[0.0; 3], [1.0, 2.0, 3.0]],
            ..Default::default()
        }),
        ..Default::default()
    };
    let output = serde_json::to_value(Report::for_protocol(input, true)).unwrap();
    assert_eq!(output["state"]["buttons"], 0x1000);
    assert_eq!(output["telemetry"]["sensor"][1][1], 2.0);
    assert!(output["telemetry"].get("buttons").is_none());
    assert!(!output.to_string().contains("9999999"));
    let paused = serde_json::to_value(Report::for_protocol(input, false)).unwrap();
    assert!(paused.get("telemetry").is_none());
    assert_eq!(paused["state"]["buttons"], 0);
    let legacy = IndexedPad::default();
    assert_eq!(
        serde_json::to_value(Report::for_protocol(legacy, true)).unwrap(),
        serde_json::to_value(legacy).unwrap()
    );
}

impl Sink for Reports {
    fn arrive(&mut self, family: Family, touchpad: bool, feedback: Feedback) -> bool {
        self.events.send(
            json!({"kind":"controller","family":family as u8,"touchpad":touchpad,
                                "capabilities":feedback.caps}),
        )
    }
    fn report(&mut self, state: Pad, active: bool) -> bool {
        self.events
            .send(json!({"kind":"pad","active":active,"state":state}))
    }
    fn slots(&mut self, pads: &[Option<IndexedPad>; 15], forward: bool) {
        let devices = pads.map(|pad| pad.map(|value| Report::for_protocol(value, forward)));
        if self.previous != devices
            && self
                .events
                .send(json!({"kind":"additional","pads":devices}))
        {
            self.previous = devices;
        }
    }
    fn mouse(&mut self, x: i16, y: i16, left: bool, right: bool) {
        self.events
            .send(json!({"kind":"pad_mouse","x":x,"y":y,"left":left,"right":right}));
    }
    fn pointer(&mut self, event: crate::desktop::Message<'static>) -> bool {
        self.events.send(event)
    }
    fn motion(&mut self, sensor: u8, value: [f32; 3]) -> bool {
        self.events
            .send(json!({"kind":"motion","sensor":sensor,"value":value}))
    }
    fn battery(&mut self, state: u8, percent: u8) -> bool {
        self.events
            .send(json!({"kind":"battery","state":state,"percent":percent}))
    }
    fn surface(&mut self, index: u8, finger: u32, event: Touch) -> bool {
        let (phase, c) = match event {
            Touch::Down(c) => ("down", c),
            Touch::Up(c) => ("up", c),
            Touch::Move(c) => ("move", c),
        };
        self.events.send(
            json!({"kind":"pad_touch","surface":index,"finger":finger,"phase":phase,
                               "x":c.x,"y":c.y,"pressure":c.pressure}),
        )
    }
}
