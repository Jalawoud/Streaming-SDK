//! Host-owned device endpoints. Decoding bytes does not confer an input grant.
use crate::common::*;
use host::{
    logging::Logger,
    stream::{GamepadCapabilities, InputEvent},
};
use serde::{Deserialize, Serialize};
use serde_json::json as object;
use std::io;
use streaming_host_input_devices as sdk;

#[cfg(target_os = "linux")]
mod linux;
mod portable;
mod provider;
#[cfg(test)]
mod tests;
mod usb;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Options {}

#[derive(Clone)]
struct Host {
    peer: Peer,
    logger: Logger,
}

impl Host {
    fn new(peer: Peer) -> Self {
        let diagnostics = peer.clone();
        let logger = Logger::with_diagnostics(move |record| {
            let data = serde_json::to_vec(record).map_err(io::Error::other)?;
            diagnostics
                .invoke("devices.diagnostic", &data)
                .map_err(io::Error::other)?;
            Ok(())
        });
        Self { peer, logger }
    }

    // Identity and grants belong to the retained peer. Authorize the parsed
    // operation and dispatch that same value, never a second wire copy.
    fn authorize(
        &self,
        operation: &str,
        target: impl Serialize,
        request: impl Serialize,
    ) -> Result<()> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Approval {
            operation: String,
            allow: bool,
        }
        let data = json(object!({"operation":operation,"target":target,"request":request}))?;
        let reply = self.peer.invoke("devices.authorize", &data)?;
        if matches!(parse::<Approval>(&reply), Ok(r) if r.allow && r.operation == operation) {
            Ok(())
        } else {
            Err(Error::failed(
                "host did not authorize this device operation",
            ))
        }
    }
}

fn event(input: &[u8]) -> Result<InputEvent> {
    let event: InputEvent = parse(input).map_err(|_| Error::invalid("invalid input event"))?;
    if event.controller_slot().is_some_and(|p| p >= 16)
        || matches!(
            event,
            InputEvent::GamepadBattery {
                percent: Some(101..),
                ..
            }
        )
    {
        return Err(Error::invalid("invalid gamepad metadata"));
    }
    Ok(event)
}

fn empty(input: &[u8]) -> Result<()> {
    if input.is_empty() {
        Ok(())
    } else {
        Err(Error::invalid("expected empty input"))
    }
}

#[derive(Default)]
struct Devices {
    host: Option<Host>,
    report: Option<(u8, sdk::dualsense_report::DualSenseReport)>,
    pad: Option<portable::Pad>,
    provider: Option<provider::Session>,
    #[cfg(target_os = "linux")]
    linux: linux::State,
    #[cfg(any(windows, target_os = "macos"))]
    desktop: sdk::DesktopInput,
}

pub fn open(config: &[u8], peer: Option<Peer>) -> Result<Box<dyn Endpoint>> {
    let _: Options = parse(config)?;
    Ok(Box::new(Devices {
        host: peer.map(Host::new),
        #[cfg(any(windows, target_os = "macos"))]
        desktop: shared::<sdk::DesktopInput>()
            .as_deref()
            .cloned()
            .unwrap_or_default(),
        ..Default::default()
    }))
}

impl Devices {
    fn host(&self) -> Result<&Host> {
        self.host
            .as_ref()
            .ok_or_else(|| Error::failed("trusted device host required"))
    }
}

impl Endpoint for Devices {
    #[cfg(any(windows, target_os = "macos"))]
    fn share(&self, name: &str) -> Result<Shared> {
        match name {
            "desktop" => Ok(Shared::new(self.desktop.clone())),
            _ => Err(Error::unsupported()),
        }
    }

    fn call(&mut self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        match method.split('.').next() {
            Some("provider" | "pcm") => self.provider_call(method, input),
            #[cfg(target_os = "linux")]
            Some("uinput" | "player") => self.linux.call(self.host.as_ref(), method, input),
            _ => self.portable(method, input),
        }
    }
}
