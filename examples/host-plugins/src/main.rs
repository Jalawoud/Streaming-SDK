//! An existing host with a grayscale capture loop and two output backends.
//! The SDK wraps one existing operation. The app owns both encoders and transport.
mod loopback;

use serde_json::{Value, json};
use standalone_plugin_host::{Error, manager, revision, select_provider, set_enabled};
use std::{
    env,
    io::Write,
    path::Path,
    process::{Command, Stdio},
    sync::{Arc, Mutex},
};
use streaming_sdk::{
    Endpoint, Error as SdkError, catalog,
    sys::{STREAMING_FAILED, STREAMING_INVALID},
};

const WIDTH: usize = 160;
const HEIGHT: usize = 90;
const FRAMES: u8 = 24;
const ID: &str = "example.brightness";

const OWNER: &str = "example.capture";
const PATTERN: &str = "example.pattern";

struct Capture {
    pixels: Vec<u8>,
    calls: u8,
    gain: u8,
}

impl Capture {
    fn invoke(&mut self, method: &str, input: &[u8]) -> streaming_sdk::Result<Vec<u8>> {
        let invalid = |message| SdkError::new(STREAMING_INVALID as i32, message);
        match (method, input) {
            ("operation.example.capture.owner", [index]) if *index < FRAMES => {
                self.calls += 1;
                capture(*index, &mut self.pixels);
            }
            ("operation.example.pattern.replace", [index]) if *index < FRAMES => {
                self.pixels.fill(80 + index * 2);
            }
            ("operation.example.brightness.open", _) => {
                // This snapshot belongs to this open operation. A concurrent
                // settings edit changes the next stream only.
                let open: Value =
                    serde_json::from_slice(input).map_err(|_| invalid("invalid settings"))?;
                let gain = open["snapshot"]["values"]["gain"]
                    .as_u64()
                    .filter(|n| (1..=32).contains(n))
                    .ok_or_else(|| invalid("invalid gain"))?;
                self.gain = gain as u8;
            }
            ("operation.example.brightness.after", []) => {
                for byte in &mut self.pixels {
                    *byte = byte.saturating_add(self.gain);
                }
            }
            (
                "operation.example.brightness.close"
                | "operation.example.pattern.open"
                | "operation.example.pattern.close",
                _,
            ) => {}
            _ => return Err(invalid("unexpected capture callback or payload")),
        }
        Ok(vec![])
    }
}

fn plugins(path: &Path) -> Result<(Endpoint, Arc<Mutex<Capture>>), Error> {
    let source = Arc::new(Mutex::new(Capture {
        pixels: vec![0; WIDTH * HEIGHT],
        calls: 0,
        gain: 0,
    }));
    let callback = source.clone();
    let mut host = manager(path, move |method, input| {
        callback
            .lock()
            .map_err(|_| SdkError::new(STREAMING_FAILED as i32, "capture unavailable"))?
            .invoke(method, input)
    })?;
    host.call_json::<()>(catalog::METHOD_MANAGERS_OPERATION_REGISTER, &json!({
        "id": OWNER, "title": "Capture source",
        "plugins": [
            {"id": PATTERN, "title": "Test pattern", "replace": true},
            {"id": ID, "title": "Brightness", "after": true, "fields": [
                {"key": "gain", "label": "Gain", "kind": "integer", "default": 8, "min": 1, "max": 32}
            ]}
        ]
    }))?;
    Ok((host, source))
}

fn select(path: &Path, id: &str) -> Result<(), Error> {
    let (mut host, _) = plugins(path)?;
    select_provider(&mut host, OWNER, id)
}

fn configure(path: &Path, gain: Option<u8>) -> Result<(), Error> {
    let (mut host, _) = plugins(path)?;
    if let Some(gain) = gain {
        let revision = revision(&mut host, ID)?;
        host.call_json::<Value>(
            catalog::METHOD_MANAGERS_SAVE,
            &json!({
                "id": ID, "revision": revision, "values": {"enabled": true, "gain": gain}
            }),
        )?;
    } else {
        set_enabled(&mut host, ID, false)?;
    }
    Ok(())
}

// This source, its frame layout and timestamps belong to the application.
fn capture(index: u8, pixels: &mut [u8]) {
    for (y, row) in pixels.as_chunks_mut::<WIDTH>().0.iter_mut().enumerate() {
        for (x, byte) in row.iter_mut().enumerate() {
            *byte = (x / 8 * 13 + y * 7 + index as usize * 3) as u8;
        }
    }
}

fn stream(
    path: &Path,
    mut encode_and_send: impl FnMut(u8, &[u8]) -> Result<(), Error>,
) -> Result<(), Error> {
    let (mut host, source) = plugins(path)?;
    host.call_json::<()>(
        catalog::METHOD_MANAGERS_OPERATION_OPEN,
        &json!({"id": OWNER, "session": null}),
    )?;
    let status: Value = host.call_json_empty(catalog::METHOD_MANAGERS_OPERATION_STATUS)?;
    for id in status["skipped"]
        .as_array()
        .ok_or("missing startup status")?
    {
        eprintln!("Skipped capture plugin {id}");
    }
    let expected = match status["provider"].as_str() {
        Some(OWNER) => FRAMES,
        Some(PATTERN) => 0,
        _ => return Err("unexpected capture provider".into()),
    };
    for index in 0..FRAMES {
        // Only the index crosses the ABI. The selected callbacks write into
        // one application buffer. Never send or replay a failed capture.
        host.call(catalog::METHOD_MANAGERS_OPERATION_CALL, &[index])?;
        let frame = source.lock().map_err(|_| "capture unavailable")?;
        encode_and_send(index, &frame.pixels)?;
    }
    host.call(catalog::METHOD_MANAGERS_OPERATION_CLOSE, &[])?;
    host.close()?;
    assert_eq!(
        source.lock().map_err(|_| "capture unavailable")?.calls,
        expected
    );
    Ok(())
}

// Optional real codec path. The host controls FFmpeg, the clock and the socket.
fn h264(path: &Path, port: u16) -> Result<(), Error> {
    let mut encoder = Command::new("ffmpeg")
        .args([
            "-nostdin",
            "-v",
            "error",
            "-f",
            "rawvideo",
            "-pixel_format",
            "rgb24",
            "-video_size",
            &format!("{WIDTH}x{HEIGHT}"),
            "-framerate",
            "30",
            "-i",
            "pipe:0",
            "-c:v",
            "libx264rgb",
            "-preset",
            "ultrafast",
            "-crf",
            "0",
            "-tune",
            "zerolatency",
            "-f",
            "h264",
            &format!("tcp://127.0.0.1:{port}"),
        ])
        .stdin(Stdio::piped())
        .spawn()?;
    let mut input = encoder.stdin.take().unwrap();
    let mut rgb = vec![0; WIDTH * HEIGHT * 3];
    let result = stream(path, |_, frame| {
        for (&gray, pixel) in frame.iter().zip(rgb.as_chunks_mut::<3>().0) {
            pixel.fill(gray);
        }
        input.write_all(&rgb)?;
        Ok(())
    });
    drop(input);
    let status = encoder.wait()?;
    result?;
    if !status.success() {
        return Err("FFmpeg could not send the stream".into());
    }
    Ok(())
}

fn main() -> Result<(), Error> {
    let args = env::args().skip(1).collect::<Vec<_>>();
    match args.as_slice() {
        [] => loopback::verify(),
        [command, path, gain] if command == "enable" => {
            configure(Path::new(path), Some(gain.parse()?))
        }
        [command, path] if command == "disable" => configure(Path::new(path), None),
        [command, path, id] if command == "provider" => select(Path::new(path), id),
        [command, path, port] if command == "h264" => h264(Path::new(path), port.parse()?),
        _ => {
            Err("usage: standalone-plugin-host [provider DB ID | enable DB GAIN | disable DB | h264 DB PORT]".into())
        }
    }
}
