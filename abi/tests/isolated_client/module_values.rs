//! Host module value types only. No native module selection, device,
//! seat, input source, encoder provider, GPU resource or display is opened.
mod auxiliary;

use serde_json::{Value, json};
use streaming_host_device_output::{
    Contact, Phase, Pointer, Request, Sample, Tool, desktop::Event, platform,
};
use streaming_host_encode::av1_access_unit_is_framed;
#[cfg(target_os = "linux")]
use streaming_host_encode_pyrowave::PyroWaveProvider;
use streaming_host_input_devices::{
    Packet, decode, dualsense_report::accepts_sensor_command, snapshot::Snapshot,
    usbip::GamepadProfile,
};
use streaming_host_sdk::stream::{GamepadFamily, InputEvent};
use streaming_input::sdl::SdlModel;

fn output() -> Value {
    let events = [
        Event::key(65, true),
        Event::button(3, false),
        Event::motion(5, -3),
        Event::wheel(-1, 2),
    ]
    .map(|e| {
        [
            i32::from(e.kind),
            i32::from(e.down),
            i32::from(e.code),
            e.x,
            e.y,
        ]
    });
    let phases = [
        Phase::Hover,
        Phase::Down,
        Phase::Up,
        Phase::Move,
        Phase::Cancel,
        Phase::Buttons,
        Phase::Leave,
        Phase::CancelAll,
    ]
    .map(Phase::ends);
    let sample = Sample {
        x: 27,
        y: 45,
        pressure: 1024,
        tilt: Some(45),
        rotation: Some(90),
        ..Default::default()
    };
    assert_eq!(sample.tilt_axes(), Some([-45, 0]));
    assert_eq!(Sample::default().tilt_axes(), None);
    let pointer = Pointer::default();
    assert!(!pointer.is_updated());
    // Use a synthetic rectangle with a one-to-one mapping of u16 coordinates.
    let bounded = |mut request: Request| {
        request.bounds = [0, 0, 65536, 65536];
        request
    };
    #[cfg(target_os = "linux")]
    let project = |request: &Request| {
        let raw = platform::convert(request).unwrap();
        let checked = pointer.convert(request).unwrap();
        assert_eq!(raw.events(), checked.events());
        checked
            .events()
            .iter()
            .map(|e| [i32::from(e.kind), i32::from(e.code), e.value])
            .collect::<Vec<_>>()
    };
    #[cfg(windows)]
    let project = |request: &Request| {
        // The checked converter validates the tagged pen record. Only keep
        // coordinates and its public type. No Win32 handles or union data.
        let parts = |r: platform::Response| [r.point.x, r.point.y, r.record.r#type];
        let raw = parts(platform::convert(request).unwrap());
        let checked = parts(pointer.convert(request).unwrap());
        assert_eq!(checked, raw);
        checked
    };
    let mouse = project(&bounded(Request::mouse(5, 10)));
    let pen = Contact {
        tool: Tool::Pen {
            eraser: false,
            buttons: 1,
        },
        sample,
        touching: true,
    };
    let mut down = bounded(Request::contact(0, pen, Phase::Down));
    assert_eq!(
        [down.kind, down.touching, down.phase, down.buttons],
        [2, 1, 1, 1]
    );
    let stroke = project(&down);
    let release = project(&bounded(Request::contact(0, pen, Phase::Leave)));
    down.phase = 17;
    assert!(platform::convert(&down).is_none());
    assert!(pointer.convert(&down).is_err());
    json!({"desktop":events, "phases":phases, "mouse":mouse,"stroke":stroke,"release":release})
}

fn devices() -> Value {
    let Packet::Event(InputEvent::PointerMove { dx, dy }) = decode(7, &[255, 255, 0, 8]) else {
        panic!("missing movement");
    };
    assert!(!matches!(decode(7, &[255, 255, 0]), Packet::Event(_)));
    let initial = Snapshot {
        buttons: 9,
        ..Default::default()
    };
    let key = |usage, pressed| InputEvent::GamepadButton {
        pad: 0,
        usage,
        pressed,
    };
    let changed = initial.updated(key(1, true)).unwrap().unwrap();
    assert_eq!(
        changed.updated(key(1, false)).unwrap().unwrap().buttons,
        initial.buttons
    );
    assert!(initial.updated(key(0, true)).is_err());
    let mut sensor = [0; 48];
    sensor[0] = 8;
    sensor[1] = 2;
    assert!(accepts_sensor_command(&sensor));
    assert!(!accepts_sensor_command(&sensor[..47]));
    sensor[47] = 1;
    assert!(!accepts_sensor_command(&sensor));
    let families = [
        GamepadFamily::Xbox,
        GamepadFamily::PlayStation,
        GamepadFamily::Nintendo,
        GamepadFamily::Steam,
        GamepadFamily::Unknown,
    ]
    .map(GamepadProfile::from_family);
    let models = [
        SdlModel::Xbox360,
        SdlModel::DualShock3,
        SdlModel::JoyCon,
        SdlModel::DualSense,
    ]
    .map(GamepadProfile::from_sdl);
    json!({"movement":[dx,dy],"buttons":changed.buttons, "hat":changed.hat(),
        "families":families.map(|p| format!("{p:?}")), "models":models.map(|p| format!("{p:?}"))})
}

fn display() -> Value {
    let management = streaming_host_display_engine::schema();
    let capture = streaming_host_virtual_screen::settings::schema();
    let fields = [management, capture].map(|schema| {
        let defaults: serde_json::Map<_, _> = schema
            .fields
            .into_iter()
            .map(|field| (field.key, field.kind.default_value()))
            .collect();
        json!({"title":schema.title,"defaults":defaults})
    });
    json!(fields)
}

fn codecs() -> Value {
    let framed = [
        av1_access_unit_is_framed(&[0x32, 1, 9], false),
        av1_access_unit_is_framed(&[0x32, 1, 9], true),
        av1_access_unit_is_framed(&[0x0a, 1, 4, 0x32, 1, 9], true),
        av1_access_unit_is_framed(&[0x0a, 1, 4, 0x32, 1], true),
    ];
    #[cfg(target_os = "linux")]
    let sizes = [(1280, 720), (1280, 800), (0, 0), (3840, 2160), (1920, 1080)]
        .map(|size| PyroWaveProvider::supports_dmabuf_size((1920, 1080), size));
    #[cfg(windows)]
    let sizes: [bool; 0] = [];
    json!({"framed":framed,"scale":sizes})
}

fn main() {
    auxiliary::activate(1);
    auxiliary::send(
        json!({"output":output(),"devices":devices(),"display":display(),"codecs":codecs()}),
    );
}
