//! Pair the immutable vectors with their opposite decisions. Also exercise
//! operations whose meaningful result requires several calls to one endpoint.
use super::{Endpoint, Result, Value, json, parse};
use crate::call;

pub(super) fn check() -> Result<Value> {
    let mut diagnostics = Endpoint::open("diagnostics", b"{}")?;
    let mut protocol = Endpoint::open("protocol", b"{}")?;
    let mut reporting = Endpoint::open("reporting", b"{}")?;
    let mut encoder = Endpoint::open("encoder", b"{}")?;
    let mut handoff = Vec::new();
    for enabled in [true, false] {
        let request = json!({"interface":"streaming.worker","major":1,
            "operation":if enabled {"state"} else {"network"}});
        assert_eq!(
            call(&mut diagnostics, "privileges.is_private_storage", request)?,
            enabled
        );
        let title = if enabled { " Monitor" } else { "monitoring" };
        assert_eq!(
            call(
                &mut protocol,
                "session.reserved_title",
                json!([{"reserved_titles":["monitor"]}, title])
            )?,
            enabled
        );
        let path = if enabled {
            "/item/{id}"
        } else {
            "/item/{id}/{id}"
        };
        assert_eq!(
            call(&mut protocol, "source.valid_template", json!(path))?,
            enabled
        );
        let id = if enabled {
            "linux.module.example"
        } else {
            "../file"
        };
        assert_eq!(
            call(
                &mut reporting,
                "driver.valid_id",
                json!({"id":id,"requirement":"optional"})
            )?,
            enabled
        );
        let backend = if enabled { "codec-1" } else { "invalid name" };
        assert_eq!(
            call(&mut encoder, "valid_backend_id", json!(backend))?,
            enabled
        );
        let preference = if enabled {
            "group/codec-1"
        } else {
            "group//codec"
        };
        assert_eq!(
            call(&mut encoder, "valid_preference", json!(preference))?,
            enabled
        );
        let mut methods = vec![
            "enumerate",
            "probe",
            "open",
            "submit",
            "poll",
            "control",
            "drain",
        ];
        if enabled {
            methods.push("handoff");
        }
        let descriptor = json!({"id":"streaming.encoder","major":1,"minor":5,"operations":methods});
        let supports = call(&mut encoder, "worker_descriptor", descriptor)?;
        assert_eq!(supports, enabled);
        handoff.push(supports);
    }
    #[cfg(target_os = "linux")]
    let peak = {
        let mut raw = [0u8; 32];
        raw[4] = 2;
        raw[22..24].copy_from_slice(&1000u16.to_ne_bytes());
        raw[26..28].copy_from_slice(&860u16.to_ne_bytes());
        let hdr = parse(&encoder.call("drm_pq", &raw)?);
        assert_eq!(hdr["max_mastering_luminance"], 10_000_000);
        assert_eq!(hdr["max_content_light_level"], 860);
        raw[4] = 1;
        assert_eq!(encoder.call("drm_pq", &raw)?, b"null");
        hdr["max_content_light_level"].clone()
    };
    #[cfg(windows)]
    let peak = Value::Null;
    Ok(json!([handoff, peak, settings()?, reports()?]))
}

fn settings() -> Result<Value> {
    let mut state = Endpoint::open("state", b"{}")?;
    assert_eq!(
        call(&mut state, "settings.peer_default", json!("allow"))?,
        true
    );
    assert_eq!(
        call(&mut state, "settings.peer_default", json!("admin_only"))?,
        false
    );
    let mut schema = json!({"title":"Speaker","fields":[{"key":"level","label":"Volume",
        "kind":"integer","default":1,"min":0,"max":3}],"components":[{"kind":"field","key":"level"}]});
    assert!(call(&mut state, "settings.validate", schema.clone())?.is_null());
    let edits = json!({"schema":schema, "values":{"level":3}});
    assert!(call(&mut state, "settings.validate_edits", edits.clone())?.is_null());
    let effective = call(&mut state, "settings.effective", edits)?;
    assert_eq!(effective["level"], 3);
    let too_high = json!({"schema":schema, "values":{"level":4}});
    assert!(call(&mut state, "settings.validate_edits", too_high).is_err());
    schema["fields"][0]["default"] = json!(4);
    assert!(call(&mut state, "settings.validate", schema).is_err());
    for key in ["level", ""] {
        let request = json!({"key":key});
        let batch = json!({"checks":[],"changes":[{"Put":{"key":key,"value":[7]}}]});
        assert_eq!(
            call(&mut state, "validate_key", request).is_ok(),
            !key.is_empty()
        );
        assert_eq!(
            call(&mut state, "validate_batch", batch).is_ok(),
            !key.is_empty()
        );
    }
    Ok(effective)
}

fn reports() -> Result<Value> {
    // Three fixed plaintext packets in the SDK's synthetic framing. Reorder
    // the tail and repeat it to check that a duplicate cannot publish twice.
    let mut e = Endpoint::open("transport", br#"{"framing":1,"packet_size":256}"#)?;
    let mut first = Value::Null;
    let mut frames = 0;
    for i in [2u16, 2, 0, 1] {
        let mut record = [0; 16 + 272];
        record[..8].copy_from_slice(&100u64.to_le_bytes());
        record[8..16].copy_from_slice(&u64::MAX.to_le_bytes());
        let p = &mut record[16..];
        p[0] = 0x90;
        p[2..4].copy_from_slice(&i.wrapping_sub(1).to_be_bytes());
        p[4..8].copy_from_slice(&90000u32.to_be_bytes());
        p[20..24].copy_from_slice(&7u32.to_le_bytes());
        p[24] = [5, 1, 3][i as usize];
        p[25] = 0x80;
        p[28..32].copy_from_slice(&((3u32 << 22) | (u32::from(i) << 12)).to_le_bytes());
        p[32..].fill(42 + i as u8);
        if i == 0 {
            p[32..40].copy_from_slice(&[1, 0, 0, 2, 12, 0, 2, 0]);
        }
        let bytes = e.call("video.push", &record)?;
        let length = u32::from_le_bytes(bytes[..4].try_into().unwrap());
        let (metadata, pixels) = bytes[4..].split_at(length as usize);
        for event in parse(metadata).as_array().unwrap() {
            if event["start"] == 7 {
                first = parse(&e.call("video.first", b"")?);
                continue;
            }
            assert_eq!(event["sequence"], 7);
            assert_eq!(
                pixels,
                [vec![42; 232], vec![43; 240], vec![44; 12]].concat()
            );
            frames += 1;
        }
    }
    assert_eq!(frames, 1);
    assert_eq!(first, json!([7, 90000]));
    assert_eq!(e.call("video.first", b"")?, b"null");
    let reports = parse(&e.call("video.reports", b"")?);
    assert_eq!(reports[0]["sequence"], 7);
    assert_eq!(reports[0]["got_data"], 3);
    assert_eq!(e.call("video.reports", b"")?, b"[]");
    Ok(json!([first, frames, reports[0]["got_data"]]))
}
