//! Trusted host adapters for the standalone TrueHDR effects.
use crate::common::*;
use host::encoder::RtxHdrSettings;
use serde::Deserialize;
use serde_json::json;
use streaming_host_encode_truehdr::{WindowsTuning, use_auto_hdr};

#[cfg(target_os = "linux")]
mod linux;
#[cfg(windows)]
mod windows;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Options {}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Selection {
    nvidia: bool,
    request_auto: bool,
}

#[derive(Default)]
struct Hdr {
    #[cfg(any(target_os = "linux", windows))]
    peer: Option<Peer>,
    #[cfg(target_os = "linux")]
    cuda: linux::Cuda,
    #[cfg(windows)]
    d3d: windows::D3d,
}

pub fn open(config: &[u8], peer: Option<Peer>) -> Result<Box<dyn Endpoint>> {
    parse::<Options>(config)?;
    #[cfg(not(any(target_os = "linux", windows)))]
    drop(peer);
    Ok(Box::new(Hdr {
        #[cfg(any(target_os = "linux", windows))]
        peer,
        ..Default::default()
    }))
}

fn validate(settings: RtxHdrSettings) -> Result<()> {
    settings.validate().map_err(|e| Error::invalid(e.reason()))
}

impl Endpoint for Hdr {
    fn call(&mut self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        match method {
            "use_auto_hdr" => {
                let selection: Selection = parse(input)?;
                json(use_auto_hdr(selection.nvidia, selection.request_auto))
            }
            "windows_tuning" => {
                let settings = parse(input)?;
                validate(settings)?;
                let t = WindowsTuning::from(settings);
                json(json!({
                    "parameters": {
                        "contrast": t.parameters.contrast,
                        "saturation": t.parameters.saturation,
                        "middle_gray": t.parameters.middle_gray,
                        "peak_brightness": t.parameters.peak_brightness,
                    },
                    "luminance_scale": t.luminance_scale,
                    "sdr_white_nits": t.sdr_white_nits,
                }))
            }
            #[cfg(target_os = "linux")]
            _ => self.cuda.call(method, input, self.peer.as_ref()),
            #[cfg(windows)]
            _ => self.d3d.call(method, input, self.peer.as_ref()),
            #[cfg(not(any(target_os = "linux", windows)))]
            _ => Err(Error::unsupported()),
        }
    }
}

#[cfg(any(target_os = "linux", windows))]
fn empty(input: &[u8]) -> Result<()> {
    if !input.is_empty() {
        return Err(Error::invalid("Expected an empty HDR request"));
    }
    Ok(())
}

#[cfg(any(target_os = "linux", windows))]
fn opaque(name: &str, kind: &str) -> Result<Resource> {
    let value = resource(name, kind)?;
    if value.len() != 0 {
        return Err(Error::invalid("The HDR handle must be opaque"));
    }
    Ok(value)
}

#[cfg(any(target_os = "linux", windows))]
fn borrow<'a>(name: &'a str, pin: &'a Resource) -> View<'a> {
    View::new(name, pin.kind(), pin.address(), pin.len())
}

/// Callers approve the actual pinned registrations, even after slot replacement.
#[cfg(any(target_os = "linux", windows))]
fn authorize(peer: &Peer, request: serde_json::Value, views: &[View<'_>]) -> Result<()> {
    let reply = peer.invoke_borrowed("hdr.authorize", &json(request)?, views)?;
    if !parse::<bool>(&reply)? {
        return Err(Error::failed("The host declined this HDR operation"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selection_and_tuning_do_not_activate_a_device() {
        assert!(open(br#"{"runtime":"/tmp"}"#, None).is_err());
        let mut hdr = crate::open("hdr", b"{}", None).unwrap();
        for (nvidia, request_auto, expected) in [
            (true, false, false),
            (true, true, true),
            (false, false, true),
            (false, true, true),
        ] {
            let request = json(json!({"nvidia":nvidia,"request_auto":request_auto})).unwrap();
            assert_eq!(
                hdr.call("use_auto_hdr", &request).unwrap(),
                json(expected).unwrap()
            );
        }
        let mut settings = RtxHdrSettings {
            sdr_brightness: 25,
            contrast: -40,
            saturation: 15,
            middle_gray: 51,
            peak_brightness: 2001,
            ..Default::default()
        };
        assert_eq!(
            hdr.call("windows_tuning", &json(settings).unwrap())
                .unwrap_err()
                .code,
            1
        );
        settings.peak_brightness = 2000;
        let actual = hdr
            .call("windows_tuning", &json(settings).unwrap())
            .unwrap();
        assert_eq!(
            parse::<serde_json::Value>(&actual).unwrap(),
            json!({
                "parameters":{"contrast":60,"saturation":115,"middle_gray":26,"peak_brightness":1000},
                "luminance_scale":2.0,"sdr_white_nits":125.0
            })
        );
        assert_eq!(hdr.call("unknown", &[]).unwrap_err().code, 3);
    }
}
