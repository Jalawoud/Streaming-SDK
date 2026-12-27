//! The application supplies an authorized receiver. Each export is addressed
//! by the SDK's fresh bus ID, so an old worker cannot reach a replacement.
use super::*;
use crate::usbip::{TransferRequest, info, transfer_request};
use host::stream::InputProvider;
use sdk::usbip::{Attachment, GamepadDevice, PcmInput, SessionPcm, UsbIpGamepads};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};
use streaming_usbip::Device;

type Exports = Arc<Mutex<BTreeMap<String, GamepadDevice>>>;

struct Attached {
    peer: Peer,
    bus: String,
    devices: Exports,
}

impl Attachment for Attached {
    fn finished(&self) -> bool {
        json(&self.bus)
            .and_then(|b| self.peer.invoke("devices.finished", &b))
            .and_then(|b| parse::<bool>(&b))
            .unwrap_or(true)
    }

    fn close(&mut self) -> io::Result<()> {
        let removed = self.devices.lock().unwrap().remove(&self.bus);
        if removed.is_some() {
            let data = json(&self.bus).map_err(io::Error::other)?;
            self.peer
                .invoke("devices.close", &data)
                .and_then(|reply| empty(&reply))
                .map_err(io::Error::other)?;
        }
        Ok(())
    }
}

impl Drop for Attached {
    fn drop(&mut self) {
        let _ = self.close();
    }
}

#[derive(Clone, Copy, Default, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Audio {
    #[default]
    Off,
    Composite,
    Application,
    #[cfg(target_os = "macos")]
    Native,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Transfer {
    bus_id: String,
    transfer: TransferRequest,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Writer {
    pad: u8,
    #[serde(default)]
    usb: bool,
}

struct Wave {
    bus: String,
    usb: bool,
    device: PcmInput,
}

#[derive(Default)]
pub(super) struct Usb {
    devices: Exports,
    pub(super) pcm: Option<SessionPcm>,
    writers: BTreeMap<u8, Wave>,
}

impl Usb {
    pub(super) fn start(
        &mut self,
        host: &Host,
        desktop: impl InputProvider + 'static,
        profile: Option<portable::Profile>,
        audio: Audio,
    ) -> Box<dyn InputProvider> {
        let peer = host.peer.clone();
        let devices = self.devices.clone();
        let attach = move |device: GamepadDevice| {
            let descriptor = device.info();
            let data = info(&descriptor).map_err(io::Error::other)?;
            let reply = peer
                .invoke("devices.attach", &data)
                .map_err(io::Error::other)?;
            if !matches!(parse::<bool>(&reply), Ok(true)) {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            let bus = descriptor.bus_id;
            devices.lock().unwrap().insert(bus.clone(), device);
            Ok(Attached {
                peer: peer.clone(),
                bus,
                devices: devices.clone(),
            })
        };
        let mut provider = UsbIpGamepads::new(desktop, host.logger.clone(), attach);
        if let Some(profile) = profile {
            provider = provider.with_profile(profile.0);
        }
        match audio {
            Audio::Off => Box::new(provider),
            Audio::Composite => Box::new(provider.with_pcm(true)),
            Audio::Application => {
                let (provider, pcm) = provider.with_pcm_input(true);
                self.pcm = Some(pcm);
                Box::new(provider)
            }
            #[cfg(target_os = "macos")]
            Audio::Native => Box::new(provider.with_native_pcm(true)),
        }
    }

    fn writer(&mut self, bus: &str, usb: bool) -> Result<&mut PcmInput> {
        self.writers
            .values_mut()
            .find(|writer| writer.bus == bus && writer.usb == usb)
            .map(|writer| &mut writer.device)
            .ok_or_else(|| Error::invalid("no PCM writer for this bus and mode"))
    }

    pub(super) fn call(&mut self, host: &Host, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        match method {
            "provider.transfer" | "pcm.transfer" => {
                let Transfer {
                    bus_id,
                    transfer: request,
                } = parse(input)?;
                request.transfer()?;
                host.authorize(method, &bus_id, &request)?;
                if method == "pcm.transfer" {
                    return transfer_request(self.writer(&bus_id, true)?, &request);
                }
                let mut exports = self.devices.lock().unwrap();
                let device = exports
                    .get_mut(&bus_id)
                    .ok_or_else(|| Error::invalid("unknown USB/IP bus"))?;
                transfer_request(device, &request)
            }
            "pcm.open" => {
                let writer: Writer = parse(input)?;
                let session = self
                    .pcm
                    .as_ref()
                    .ok_or_else(|| Error::invalid("no application PCM route"))?;
                host.authorize(method, writer.pad, &writer)?;
                let device = session.open(writer.pad)?;
                let descriptor = device.info();
                let data = info(&descriptor)?;
                // SDK exclusivity rejects an existing live writer. A newly
                // accepted writer for this slot replaces only a stale route.
                self.writers.insert(
                    writer.pad,
                    Wave {
                        bus: descriptor.bus_id,
                        usb: writer.usb,
                        device,
                    },
                );
                Ok(data)
            }
            "pcm.write" => {
                let boundary = input
                    .iter()
                    .position(|b| *b == b'\n')
                    .ok_or_else(|| Error::invalid("expected bus ID and newline"))?;
                let bus = std::str::from_utf8(&input[..boundary]).map_err(Error::invalid)?;
                let data = &input[boundary + 1..];
                let writer = self.writer(bus, false)?;
                host.authorize(method, bus, object!({"bytes":data.len()}))?;
                writer.write_quad(data)?;
                Ok(vec![])
            }
            "pcm.close" => {
                let bus: String = parse(input)?;
                let pad = self
                    .writers
                    .iter()
                    .find(|(_, w)| w.bus == bus)
                    .map(|(p, _)| *p)
                    .ok_or_else(|| Error::invalid("unknown PCM writer"))?;
                self.writers.remove(&pad);
                Ok(vec![])
            }
            _ => Err(Error::unsupported()),
        }
    }
}
