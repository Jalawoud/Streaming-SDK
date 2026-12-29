//! Exercise only inert ABI endpoints. Nothing here selects or opens a device.
use serde_json::{Value, json};
use streaming_abi as _;
use streaming_sdk::{Endpoint, Result};

fn call(owner: &mut Endpoint, operation: &str, request: &[u8]) -> Result<Value> {
    let data = owner.call(operation, request)?;
    Ok(serde_json::from_slice(&data).unwrap())
}

fn output() -> Result<Value> {
    #[cfg(windows)]
    let mut api = Endpoint::open("output", br#"{"bounds":[0,0,65536,65536]}"#)?;
    #[cfg(not(windows))]
    let mut api = Endpoint::open("output", br#"{"bounds":[0,0,1920,1080]}"#)?;
    let mouse = br#"{"kind":"mouse","x":5,"y":10}"#;
    let request = call(&mut api, "pointer.request", mouse)?;
    let events = call(&mut api, "pointer.convert", mouse)?;
    assert_eq!(call(&mut api, "pointer.bundled", mouse)?, events);
    let wheel = call(
        &mut api,
        "desktop.event",
        br#"{"kind":"wheel","x":-1,"y":2}"#,
    )?;
    let phases = [
        call(&mut api, "phase.ends", br#""buttons""#)?,
        call(&mut api, "phase.ends", br#""cancel_all""#)?,
    ];
    assert!(api.call("phase.ends", br#""bad-phase""#).is_err());
    let axes = call(
        &mut api,
        "sample.tilt_axes",
        br#"{"tilt":45,"rotation":90}"#,
    )?;
    assert_eq!(
        call(&mut api, "sample.tilt_axes", br#"{"tilt":45}"#)?,
        Value::Null
    );
    api.close()?;
    Ok(json!({"request":request,"events":events,"wheel":wheel,"phases":phases,"tilt":axes}))
}

fn devices() -> Result<Value> {
    let mut api = Endpoint::open("devices", b"{}")?;
    let movement = call(&mut api, "decode", br#"{"kind":7,"data":[255,255,0,8]}"#)?;
    let family = call(&mut api, "profile.from_family", br#""PlayStation""#)?;
    let model = call(&mut api, "profile.from_sdl", br#""dualsense""#)?;
    let descriptor = api.call("report.descriptor", &[])?;
    assert_eq!(descriptor.len(), 272);
    let mut command = [0u8; 48];
    command[..2].copy_from_slice(&[8, 2]);
    let accepted = call(&mut api, "report.accepts_sensor_command", &command)?;
    command[47] = 1;
    let rejected = call(&mut api, "report.accepts_sensor_command", &command)?;
    let buttons = call(&mut api, "snapshot.buttons", &[])?;
    let snapshot = call(&mut api,"snapshot.updated",
        br#"{"snapshot":{"buttons":9},"event":{"GamepadButton":{"pad":0,"usage":1,"pressed":true}}}"#)?;
    let hat = call(
        &mut api,
        "snapshot.hat",
        &serde_json::to_vec(&snapshot).unwrap(),
    )?;
    api.close()?;
    Ok(
        json!({"movement":movement,"family":family,"model":model,"descriptor":descriptor,
        "sensor":[accepted,rejected],"buttons":buttons,"snapshot":snapshot,"hat":hat}),
    )
}

fn display() -> Result<Value> {
    let mut api = Endpoint::open("display", b"{}")?;
    let mut schemas = Vec::new();
    for method in ["schema", "capture.schema"] {
        let schema = call(&mut api, method, &[])?;
        let fields = schema["fields"].as_array().unwrap();
        assert_eq!(fields.len(), 2);
        let values: serde_json::Map<_, _> = fields
            .iter()
            .map(|field| {
                (
                    field["key"].as_str().unwrap().to_owned(),
                    field["default"].clone(),
                )
            })
            .collect();
        schemas.push(json!({"title":schema["title"],"defaults":values}));
    }
    api.close()?;
    Ok(json!(schemas))
}

fn codecs() -> Result<Value> {
    let mut api = Endpoint::open("codecs", b"{}")?;
    let mut framed = Vec::new();
    for unit in [
        &[0, 0x32, 1, 9][..],
        &[1, 0x32, 1, 9],
        &[1, 0x0a, 1, 4, 0x32, 1, 9],
        &[1, 0x0a, 1, 4, 0x32, 1],
    ] {
        framed.push(call(&mut api, "av1_access_unit_is_framed", unit)?);
    }
    assert!(
        api.call("av1_access_unit_is_framed", &[2, 0x32, 1, 9])
            .is_err()
    );
    #[cfg(windows)]
    let sizes: Vec<Value> = {
        let error = api
            .call("pyrowave.supports_dmabuf_size", b"{}")
            .unwrap_err();
        assert_eq!(error.code, streaming_sdk::sys::STREAMING_UNSUPPORTED as i32);
        Vec::new()
    };
    #[cfg(not(windows))]
    let mut sizes = Vec::new();
    #[cfg(not(windows))]
    for output in [[1280, 720], [1280, 800], [0, 0], [3840, 2160], [1920, 1080]] {
        let size = json!({"capture":[1920,1080],"output":output});
        sizes.push(call(
            &mut api,
            "pyrowave.supports_dmabuf_size",
            &serde_json::to_vec(&size).unwrap(),
        )?);
    }
    api.close()?;
    Ok(json!({"framed":framed,"scale":sizes}))
}

pub(crate) fn sample() -> Result<Value> {
    Ok(json!({"output":output()?,"devices":devices()?,"display":display()?,"codecs":codecs()?}))
}
