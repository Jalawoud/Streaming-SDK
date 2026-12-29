//! CPU-only worker. This exercises the ABI publication adapter in the
//! child, including the opted-in region callback. The output is synthetic.
use super::{Endpoint, Error, Result, bytes, json, ok, parse};
use std::sync::Mutex;

#[derive(Default)]
struct Session {
    keyframe: bool,
    hdr_marker: Option<u8>,
    delayed: bool,
    pending: Option<Vec<u8>>,
}

impl Session {
    fn call(&mut self, name: &str, data: &[u8]) -> Result<Vec<u8>> {
        let response = match name {
            "encoder.enumerate" => json!({"Ok":[{
                "id":"software","name":"Test","hardware":false,
                "codecs":["H264"],"inputs":[{"Cpu":"Rgba8"}]
            }]}),
            "encoder.probe" | "encoder.open" => {
                let route = parse(data);
                assert_eq!(route["candidate"], "software");
                assert_eq!(route["config"]["input"], json!({"Cpu":"Rgba8"}));
                json!({"Ok":null})
            }
            "encoder.control" => {
                let request = parse(data);
                if request == "RequestKeyframe" {
                    self.keyframe = true;
                } else {
                    let hdr = &request["SetRtxHdr"];
                    assert_eq!(hdr["enabled"], true);
                    assert_eq!(hdr["contrast"], -20);
                    self.hdr_marker = Some((hdr["peak_brightness"].as_u64().unwrap() / 100) as u8);
                }
                ok(json!("Applied"))
            }
            "encoder.submit" => {
                let n = data.iter().position(|b| *b == b'\n').unwrap();
                let metadata = parse(&data[..n]);
                let frame = &metadata["frame"]["Cpu"];
                assert_eq!(
                    metadata["regions"],
                    json!([{
                        "x":1,"y":2,"width":8,"height":6,"qp_delta":-4
                    }])
                );
                assert_eq!(frame["sequence"], 71);
                assert_eq!(frame["timestamp_ns"], 1000);
                assert!(
                    data[n + 1..]
                        .iter()
                        .copied()
                        .eq((0..=255).cycle().take(1024))
                );
                let mut body = bytes(json!({"Output":{
                    "sequence":frame["sequence"],"timestamp_ns":frame["timestamp_ns"],
                    "keyframe":std::mem::take(&mut self.keyframe),
                    "after_reference_invalidation":false,"pyrowave":null
                }}));
                let marker = metadata["regions"][0]["qp_delta"]
                    .as_i64()
                    .unwrap()
                    .unsigned_abs();
                body.extend_from_slice(&[b'\n', 0, 0, 0, 1, 0x65, 0xff, b'\n', marker as u8]);
                body.push(self.hdr_marker.expect("missing HDR control"));
                assert!(self.pending.replace(body).is_none());
                self.delayed = true;
                ok(json!(true))
            }
            "encoder.poll" if std::mem::take(&mut self.delayed) => {
                return Ok(b"\"Pending\"\n".to_vec());
            }
            "encoder.poll" => {
                return Ok(self
                    .pending
                    .take()
                    .unwrap_or_else(|| b"\"Pending\"\n".to_vec()));
            }
            "encoder.output_due" => json!({"Ok": self.pending.is_some()}),
            "encoder.drain" => {
                assert!(self.pending.is_none());
                return Ok(b"\"Complete\"\n".to_vec());
            }
            "encoder.cleanup" => {
                *self = Self::default();
                json!({"Ok":null})
            }
            _ => return Err(Error::new(1, "unexpected encoder callback")),
        };
        Ok(bytes(response))
    }
}

pub(super) fn serve() -> Result<()> {
    let state = Mutex::new(Session::default());
    let mut endpoint = Endpoint::open_with(
        "encoder",
        br#"{"provider":"callback","regions":true}"#,
        move |name, data| state.lock().unwrap().call(name, data),
    )?;
    endpoint.call("worker_publish", b"")?;
    endpoint.close()
}
