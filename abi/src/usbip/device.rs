use super::stream::Context;
use crate::common::*;
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use streaming_usbip::{Device, DeviceInfo, MAX_TRANSFER, Transfer};

#[derive(Serialize, Deserialize)]
#[serde(remote = "DeviceInfo", deny_unknown_fields)]
struct Descriptor {
    path: String,
    bus_id: String,
    bus: u16,
    number: u16,
    speed: u32,
    vendor: u16,
    product: u16,
    revision: u16,
    class: [u8; 3],
    configuration: u8,
    configurations: u8,
    interfaces: Vec<[u8; 3]>,
}

#[derive(Serialize, Deserialize)]
#[serde(transparent)]
pub(super) struct Info(#[serde(with = "Descriptor")] pub DeviceInfo);

pub(crate) fn info(device: &DeviceInfo) -> Result<Vec<u8>> {
    json(Info(device.clone()))
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Request {
    endpoint: u8,
    input: bool,
    length: usize,
    #[serde(default)]
    setup: [u8; 8],
    #[serde(default)]
    interval: u32,
    #[serde(default)]
    data: Vec<u8>,
}

impl Request {
    pub fn transfer(&self) -> Result<Transfer<'_>> {
        if self.endpoint > 15
            || self.length > MAX_TRANSFER
            || self.data.len() != if self.input { 0 } else { self.length }
        {
            return Err(Error::invalid("invalid USB/IP endpoint, length or payload"));
        }
        Ok(Transfer {
            endpoint: self.endpoint,
            input: self.input,
            setup: self.setup,
            interval: self.interval,
            length: self.length,
            data: &self.data,
        })
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Reply {
    pub status: i32,
    pub actual: usize,
    pub data: Vec<u8>,
}

// The gamepad endpoint uses this same transfer shape in the opposite direction.
#[cfg(feature = "host-modules")]
pub(crate) fn transfer_request(device: &mut dyn Device, request: &Request) -> Result<Vec<u8>> {
    let transfer = request.transfer()?;
    let mut data = vec![0; if transfer.input { transfer.length } else { 0 }];
    let (status, actual) = match device.transfer(transfer, &mut data) {
        Ok(n) if n <= transfer.length => (0, n),
        Err(status) if status < 0 => (status, 0),
        _ => return Err(Error::failed("invalid USB/IP device completion")),
    };
    data.truncate(actual);
    json(Reply {
        status,
        actual,
        data,
    })
}

pub(super) struct Export {
    context: Arc<Context>,
    descriptor: DeviceInfo,
    draining: Option<bool>,
}

impl Export {
    pub fn new(context: &Arc<Context>) -> Result<Self> {
        let Info(descriptor) = context.ask("device.info", &[])?;
        Ok(Self {
            context: context.clone(),
            descriptor,
            draining: None,
        })
    }

    #[cfg(any(target_os = "macos", test))]
    pub fn private_bus(&mut self, bus_id: String) {
        self.descriptor.bus_id = bus_id;
    }

    fn dispatch(
        &mut self,
        req: Transfer<'_>,
        input: &mut [u8],
    ) -> Result<std::result::Result<usize, i32>> {
        // As in the SDK receiver, detachment is irreversible. Only an
        // explicitly isolated neutral provider may finish pending requests.
        if self.draining.is_none() && !self.context.live()? {
            self.begin_detach();
        }
        if self.draining == Some(false) {
            return Ok(Err(-108)); // -ESHUTDOWN
        }
        let body = json(Request {
            endpoint: req.endpoint,
            input: req.input,
            length: req.length,
            setup: req.setup,
            interval: req.interval,
            data: req.data.to_vec(),
        })?;
        let Reply {
            status,
            actual,
            data,
        } = self.context.ask("device.transfer", &body)?;
        if status < 0 && actual == 0 && data.is_empty() {
            return Ok(Err(status));
        }
        if status != 0 || actual > req.length || data.len() != if req.input { actual } else { 0 } {
            return Err(Error::failed(
                "invalid USB/IP completion from device.transfer",
            ));
        }
        if req.input {
            input[..actual].copy_from_slice(&data);
        }
        Ok(Ok(actual))
    }
}

impl Device for Export {
    fn info(&self) -> DeviceInfo {
        self.descriptor.clone()
    }

    fn begin_detach(&mut self) -> bool {
        if let Some(isolated) = self.draining {
            return isolated;
        }
        let isolated = match self.context.ask("device.begin_detach", &[]) {
            Ok(isolated) => isolated,
            Err(e) if e.code == Error::unsupported().code => false,
            Err(e) => {
                self.context.record(e);
                false
            }
        };
        self.draining = Some(isolated);
        isolated
    }

    fn transfer(&mut self, req: Transfer<'_>, input: &mut [u8]) -> std::result::Result<usize, i32> {
        if self.context.failed() {
            return Err(-5);
        }
        self.dispatch(req, input).unwrap_or_else(|e| {
            self.context.record(e);
            // Stop further callbacks in a multi-packet request. The stream
            // rejects the write and the ABI returns the original explanation.
            Err(-5) // -EIO
        })
    }
}
