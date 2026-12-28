//! Windows host conversions. COM registrations here are interface pointers,
//! distinct from the shared NT handles accepted by encoder.submit.
use super::*;
use ::windows::{
    Win32::Graphics::Direct3D11::{ID3D11Device5, ID3D11Texture2D},
    core::Interface,
};
use serde::Serialize;
use std::{num::NonZeroUsize, ptr};
use streaming_host_encode_truehdr::{Outcome, TrueHdr, WindowsHdr};

const TEXTURE: &str = "d3d11.texture2d";

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
enum Provider {
    Adapter { nvidia: bool },
    TrueHdr,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Open {
    provider: Provider,
    device: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Prepare {
    source: String,
    settings: RtxHdrSettings,
}

enum Effect {
    Adapter(WindowsHdr),
    Nvidia(TrueHdr),
}

struct Session {
    effect: Effect,
    output: Option<ID3D11Texture2D>,
    source: Option<Resource>,
    device: Resource,
    peer: Peer,
}

#[derive(Default)]
pub(super) struct D3d(Option<Session>);

impl D3d {
    fn active(&mut self) -> Result<&mut Session> {
        self.0
            .as_mut()
            .ok_or_else(|| Error::failed("No active D3D11 HDR effect"))
    }

    pub(super) fn call(
        &mut self,
        method: &str,
        input: &[u8],
        peer: Option<&Peer>,
    ) -> Result<Vec<u8>> {
        match method {
            "windows_open" => {
                if self.0.is_some() {
                    return Err(Error::failed("Retire the previous D3D11 HDR effect"));
                }
                let peer = peer.ok_or_else(|| Error::invalid("A D3D11 peer is required"))?;
                let request: Open = parse(input)?;
                let device = opaque(&request.device, "d3d11.device5")?;
                authorize(
                    peer,
                    json!({"operation":method,"provider":request.provider}),
                    &[borrow("device", &device)],
                )?;
                let effect = match request.provider {
                    Provider::Adapter { nvidia } => {
                        Effect::Adapter(WindowsHdr::for_adapter(nvidia))
                    }
                    Provider::TrueHdr => Effect::Nvidia(TrueHdr::new()),
                };
                self.0 = Some(Session {
                    effect,
                    output: None,
                    source: None,
                    device,
                    peer: peer.clone(),
                });
                Ok(vec![])
            }
            "windows_prepare" => self.active()?.prepare(parse(input)?),
            "windows_wait" | "windows_retire" => {
                empty(input)?;
                self.active()?.wait()?;
                if method == "windows_retire" {
                    self.0.take();
                }
                Ok(vec![])
            }
            _ => Err(Error::unsupported()),
        }
    }
}

impl Session {
    fn prepare(&mut self, request: Prepare) -> Result<Vec<u8>> {
        if self.source.is_some() {
            return Err(Error::failed(
                "Confirm D3D11 conversion completion with windows_wait",
            ));
        }
        validate(request.settings)?;
        let source = opaque(&request.source, TEXTURE)?;
        authorize(
            &self.peer,
            json!({"operation":"windows_prepare","settings":request.settings}),
            &[borrow("device", &self.device), borrow("source", &source)],
        )?;
        let device = ptr::with_exposed_provenance_mut(self.device.address().get());
        let image = ptr::with_exposed_provenance_mut(source.address().get());
        self.source = Some(source);
        let tuning = WindowsTuning::from(request.settings);
        // SAFETY: the trusted host binds current same-device COM interface
        // pointers of precisely these types. Both remain pinned through wait.
        let outcome = unsafe {
            let device = ID3D11Device5::from_raw_borrowed(&device)
                .ok_or_else(|| Error::invalid("Missing D3D11 device"))?;
            let source = ID3D11Texture2D::from_raw_borrowed(&image)
                .ok_or_else(|| Error::invalid("Missing D3D11 texture"))?;
            match &mut self.effect {
                Effect::Adapter(effect) => effect.prepare(device, source, tuning.parameters),
                Effect::Nvidia(effect) => effect.prepare(device, source, tuning.parameters),
            }
        };
        match outcome {
            Outcome::Fallback(reason) => json(json!({"Fallback":reason})),
            Outcome::Ready(texture) => {
                let address = NonZeroUsize::new(texture.as_raw().expose_provenance())
                    .expect("non-null COM interface");
                self.output = Some(texture);
                let payload = json(json!({"luminance_scale":tuning.luminance_scale,
                    "sdr_white_nits":tuning.sdr_white_nits}))?;
                let reply = self.peer.invoke_borrowed(
                    "hdr.scrgb",
                    &payload,
                    &[View::new("output", TEXTURE, address, 0)],
                )?;
                if !parse::<bool>(&reply)? {
                    return Err(Error::failed("The host did not accept the scRGB texture"));
                }
                json(json!({"Ready":null}))
            }
        }
    }

    fn wait(&mut self) -> Result<()> {
        let Some(source) = self.source.as_ref() else {
            return Ok(());
        };
        let views = [borrow("device", &self.device), borrow("source", source)];
        let reply = self.peer.invoke_borrowed("hdr.wait", &[], &views)?;
        if !parse::<bool>(&reply)? {
            return Err(Error::failed("D3D11 conversion completion is unconfirmed"));
        }
        self.output.take();
        self.source.take();
        Ok(())
    }
}

impl Drop for D3d {
    fn drop(&mut self) {
        if let Some(mut session) = self.0.take()
            && session.wait().is_err()
        {
            // A failed final fence check cannot authorize releasing driver inputs.
            std::mem::forget((
                session.effect,
                session.output,
                session.source,
                session.device,
            ));
            let warning = host::logging::Warning::new(
                "Could not retire a D3D11 HDR conversion",
                "The host could not confirm completion of the conversion fence",
                "The effect and its GPU resources remain retained.",
            );
            if let Ok(payload) = json(warning) {
                let _ = session.peer.invoke("hdr.diagnostic", &payload);
            }
        }
    }
}

#[cfg(test)]
#[test]
fn device_selection_and_denied_conversion_never_dereference_com() {
    use std::sync::Arc;
    let owner = Arc::new(());
    let gate = Peer::new(|method, data| {
        assert_eq!(method, "hdr.authorize");
        assert_eq!(view("device", "d3d11.device5")?.0.get(), 8);
        let event: serde_json::Value = parse(data)?;
        json(event["operation"] == "windows_open")
    });
    let mut endpoint = open(b"{}", Some(gate)).unwrap();
    for provider in [json!("TrueHdr"), json!({"Adapter":{"nvidia":false}})] {
        let request = json(json!({"device":"gpu","provider":provider})).unwrap();
        with_test_resource(
            "gpu",
            "d3d11.device5",
            NonZeroUsize::new(8).unwrap(),
            0,
            owner.clone(),
            || endpoint.call("windows_open", &request).unwrap(),
        );
        assert_eq!(Arc::strong_count(&owner), 2);
        let frame = json(json!({"source":"src","settings":RtxHdrSettings::default()})).unwrap();
        with_test_resource(
            "src",
            TEXTURE,
            NonZeroUsize::new(16).unwrap(),
            0,
            owner.clone(),
            || {
                assert_eq!(
                    endpoint.call("windows_prepare", &frame).unwrap_err().code,
                    2
                )
            },
        );
        assert_eq!(Arc::strong_count(&owner), 2);
        endpoint.call("windows_retire", &[]).unwrap();
        assert_eq!(Arc::strong_count(&owner), 1);
    }
}
