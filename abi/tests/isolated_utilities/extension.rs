//! Fixed, synthetic extension callbacks. No device, encoder or session handles
//! leave the owner. Track stream generations so pauses and cleanup are observable.
use super::{Error, Result, Value, bytes, json, parse, read, write};
use std::collections::BTreeMap;

pub(super) fn process() -> Result<()> {
    let mut active = BTreeMap::new();
    let mut history = Vec::new();
    loop {
        let request = read();
        if request == json!({"finish":true}) {
            assert!(active.is_empty());
            write(json!(history));
            return Ok(());
        }
        let name = request["method"].as_str().unwrap();
        let mut data: Vec<u8> = serde_json::from_value(request["payload"].clone()).unwrap();
        let (channel, suffix) = name.split_once('/').unwrap();
        let (channel, action) = channel.split_once('.').unwrap_or((channel, ""));
        if !action.is_empty() {
            assert!(matches!(
                (channel, suffix),
                ("application", "launch")
                    | ("input", "mapping")
                    | ("capture" | "audio" | "encoder", "filter")
            ));
            let stream = parse(&data);
            assert_eq!(stream["session_id"], 8);
            let generation = stream["generation"].as_u64().unwrap();
            history.push(json!([name, generation]));
            match action {
                "open" => assert!(active.insert(channel.to_string(), generation).is_none()),
                "close" => assert_eq!(active.remove(channel), Some(generation)),
                _ => return Err(Error::new(1, "invalid lifecycle callback")),
            }
            write(json!([]));
            continue;
        }
        let stage = match channel {
            "feedback" => "input",
            "encoded" => "encoder",
            _ => channel,
        };
        assert!(active.contains_key(stage));
        let output = match name {
            "capture/filter" => {
                let metadata = parse(&data);
                assert_eq!(
                    metadata,
                    json!({"width":2,"height":2,"sequence":7,"timestamp_ns":22})
                );
                bytes(json!({"observed":metadata["sequence"]}))
            }
            "input/mapping" => {
                let mut event = parse(&data);
                event["Key"]["usage"] = json!(event["Key"]["usage"].as_u64().unwrap() + 1);
                bytes(event)
            }
            "feedback/mapping" => {
                let mut feedback = parse(&data);
                for key in ["low", "high"] {
                    let value = &mut feedback[0]["effect"]["Rumble"][key];
                    *value = Value::from(value.as_u64().unwrap() / 2);
                }
                bytes(feedback)
            }
            "audio/filter" => {
                assert_eq!(u64::from_le_bytes(data[..8].try_into().unwrap()), 7);
                data[9] = !data[9];
                data[8..].to_vec()
            }
            "encoder/filter" => {
                let n = data.iter().position(|byte| *byte == b'\n').unwrap();
                assert_eq!(parse(&data[..n])["Cpu"]["sequence"], 7);
                assert_eq!(data.len() - n - 1, 16);
                *data.last_mut().unwrap() = 255;
                data
            }
            "encoded/filter" => {
                assert_eq!(
                    u32::from_le_bytes(data[..4].try_into().unwrap()) as usize,
                    data.len() - 4
                );
                *data.last_mut().unwrap() ^= 1;
                data
            }
            _ => return Err(Error::new(1, "invalid data callback")),
        };
        write(json!(output));
    }
}
