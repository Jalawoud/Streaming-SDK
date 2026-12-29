//! Identical playback and standalone model checks over synthetic inputs.
use crate::model::{
    Activity, DecoderPolicy, Mode, Presentation, Server, SessionAction, Ullm, WindowMode,
};
use serde_json::{Value, json};

fn modes() -> Value {
    let modes = ["1280x720x60", "1001x701x116", "3840x2160x240"].map(|text| {
        let mode = Mode::parse(text).unwrap();
        json!([mode.width, mode.height, mode.fps, mode.pixels()])
    });
    for invalid in ["255x256x60", "1280x720x0", "1280x720x60x1", "8192x8192x120"] {
        assert!(Mode::parse(invalid).is_err());
    }
    json!(modes)
}

fn presentation() -> Value {
    let window = |mode| match mode {
        WindowMode::Fullscreen => "fullscreen",
        WindowMode::Borderless => "borderless",
        WindowMode::Windowed => "windowed",
    };
    let plans = ["windowed,1,1", "fullscreen,1,0", "borderless,0,1"].map(|text| {
        let parsed = Presentation::parse(text).unwrap();
        json!([
            window(parsed.effective_window(false)),
            window(parsed.effective_window(true)),
            parsed.vsync,
            parsed.pacing
        ])
    });
    for invalid in ["fullscreen,1", "bad,0,0", "windowed,1,2"] {
        assert!(Presentation::parse(invalid).is_err());
    }
    let latency = ["--ultra-low-latency", "--fixed-composition-control"].map(|flag| {
        let mode = Ullm::parse(flag).unwrap();
        let valid = [(false, false), (false, true), (true, false), (true, true)]
            .map(|(vsync, vrr)| mode.validate(vsync, vrr).is_ok());
        json!([mode as i32, valid])
    });
    assert!(Ullm::parse("--unknown").is_none());
    json!({"plans":plans,"latency":latency})
}

fn actions() -> Value {
    // The public snapshot is a value object. This does not connect to,
    // authenticate, pair with, control or launch anything on a real server.
    let mut server = Server {
        fields: None,
        run: None,
        name: "Test".into(),
        id: "synthetic".into(),
        state: "SDK_SERVER_FREE".into(),
        app: 0,
        version: "1".into(),
        gfe_version: None,
        codecs: 0,
        https_port: 0,
        sleep_supported: false,
        paired_session_control: false,
        legacy_pyrowave: false,
        addresses: Default::default(),
        paired: false,
    };
    assert_eq!(server.activity(), Activity::Idle);
    server.require_idle().unwrap();
    let idle = server.session_action(42, Some(false)).unwrap();
    assert!(server.session_action(42, Some(true)).is_err());
    server.app = 42;
    assert_eq!(server.activity(), Activity::Undetermined);
    assert!(server.require_idle().is_err());
    assert!(server.session_action(42, None).is_err()); // inconsistent snapshot
    server.state = "SDK_SERVER_BUSY".into();
    assert_eq!(server.activity(), Activity::ReportedApp);
    assert!(server.require_idle().is_err());
    let busy = server.session_action(42, None).unwrap();
    assert!(server.session_action(42, Some(false)).is_err());
    assert!(server.session_action(41, None).is_err());
    server.paired = true;
    server.paired_session_control = true;
    let paired = server.session_action(42, Some(true)).unwrap();
    let proposals = [idle, busy, paired];
    assert_eq!(
        proposals,
        [
            SessionAction::Launch,
            SessionAction::Resume,
            SessionAction::ResumePaired
        ]
    );
    json!(proposals.map(|action| json!([format!("{action:?}"), action.is_resume()])))
}

pub(super) fn sample() -> Value {
    let policies = ["auto", "software", "hardware"].map(|name| DecoderPolicy::parse(name).unwrap());
    assert!(DecoderPolicy::parse("unknown").is_err());
    json!({"modes":modes(),"presentation":presentation(),"actions":actions(),
        "policies":policies.map(|decision| format!("{decision:?}"))})
}
