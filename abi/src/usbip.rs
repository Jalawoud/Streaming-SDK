//! One application-owned USB/IP wire or authorized macOS attachment per handle.
use crate::common::*;
use serde::{Deserialize, Serialize};
use serde_json::json as object;
use std::{io, sync::Arc};
use streaming_usbip::{self as usb, Client, Request, forward};

mod device;
#[cfg(any(target_os = "macos", test))]
mod macos;
mod stream;
pub(crate) use device::info;
use device::{Export, Info, Reply};
#[cfg(feature = "host-modules")]
pub(crate) use device::{Request as TransferRequest, transfer_request};
use stream::{Context, Stream};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    #[cfg(target_os = "macos")]
    #[serde(default)]
    macos_receiver: bool,
}

pub fn open(config: &[u8], peer: Option<Peer>) -> Result<Box<dyn Endpoint>> {
    let _config: Config = parse(config)?;
    let peer = peer.ok_or_else(|| Error::invalid("USB/IP requires stream callbacks"))?;
    #[cfg(target_os = "macos")]
    if _config.macos_receiver {
        return Ok(macos::open(peer));
    }
    Ok(Box::new(UsbIp {
        context: Context::new(peer),
        state: State::Idle,
    }))
}

enum State {
    Idle,
    Client(Client<Stream>),
    Forward(forward::Import<Stream>),
}

struct UsbIp {
    context: Arc<Context>,
    state: State,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Import {
    bus_id: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Serve {
    #[serde(default)]
    advertise: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Selection {
    bus_id: String,
    vendor: u16,
    product: u16,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Iso {
    transfer: device::Request,
    start_frame: u32,
    lengths: Vec<u32>,
}

fn name(request: Request) -> &'static str {
    match request {
        Request::List => "list",
        Request::Import => "import",
    }
}

impl UsbIp {
    fn submit(&mut self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        let State::Client(client) = &mut self.state else {
            return Err(Error::invalid("import a USB/IP device first"));
        };
        if method == "device" {
            return info(client.device());
        }
        let (request, schedule) = if method == "submit_iso" {
            let Iso {
                transfer,
                start_frame,
                lengths,
            } = parse(input)?;
            (transfer, Some((start_frame, lengths)))
        } else {
            (parse(input)?, None)
        };
        let t = request.transfer()?;
        match self.context.live() {
            Ok(true) => {}
            other => {
                self.state = State::Idle;
                return Err(other
                    .err()
                    .unwrap_or_else(|| Error::failed("USB/IP import revoked")));
            }
        }
        let result = match schedule {
            Some((start, lengths)) => client
                .submit_iso(t, start, &lengths)
                .map(|(c, packets)| (c, Some(packets))),
            None => client.submit(t).map(|c| (c, None)),
        };
        let (c, packets) = result.inspect_err(|_| self.state = State::Idle)?;
        let reply = Reply {
            status: c.status,
            actual: c.actual,
            data: c.data,
        };
        if let Some(packets) = packets {
            json(
                object!({"status":reply.status,"actual":reply.actual,"data":reply.data,"packets":packets}),
            )
        } else {
            json(reply)
        }
    }

    fn dispatch(&mut self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        if matches!(method, "disconnect" | "device" | "list" | "forward.serve") && !input.is_empty()
        {
            return Err(Error::invalid("expected no USB/IP payload"));
        }
        let ctx = &self.context;
        match method {
            "disconnect" => {
                self.state = State::Idle;
                return Ok(Vec::new());
            }
            "device" | "submit" | "submit_iso" => return self.submit(method, input),
            "forward.serve" => {
                let State::Forward(import) = &mut self.state else {
                    return Err(Error::invalid("accept a forwarded USB/IP device first"));
                };
                let mut receiver = ctx.open("local", "receiver")?;
                let result = import.serve(&mut receiver, || ctx.forwarding());
                if !matches!(result, Ok(Request::List)) {
                    self.state = State::Idle;
                }
                return json(name(result?));
            }
            "list" | "import" | "serve" | "forward.export" | "forward.accept" => {}
            _ => return Err(Error::unsupported()),
        }
        if !matches!(self.state, State::Idle) {
            return Err(Error::invalid("disconnect the active USB/IP wire first"));
        }
        match method {
            "list" => {
                let wire = ctx.open("wire", object!({"method":method}))?;
                json(usb::list(wire)?.into_iter().map(Info).collect::<Vec<_>>())
            }
            "import" => {
                let Import { bus_id } = parse(input)?;
                let wire = ctx.open("wire", object!({"method":method,"bus_id":bus_id}))?;
                let client = Client::import(wire, &bus_id)?;
                let result = info(client.device())?;
                self.state = State::Client(client);
                Ok(result)
            }
            "serve" => {
                let Serve { advertise } = parse(input)?;
                let mut wire =
                    ctx.open("wire", object!({"method":method,"advertise":advertise}))?;
                let mut device = Export::new(ctx)?;
                json(name(usb::serve(&mut wire, &mut device, advertise)?))
            }
            "forward.accept" | "forward.export" => {
                let selection: Selection = parse(input)?;
                let mut wire =
                    ctx.open("wire", object!({"method":method,"selection":selection}))?;
                let Selection {
                    vendor,
                    product,
                    bus_id,
                } = selection;
                if method == "forward.accept" {
                    let import = forward::Import::accept(wire, vendor, product, &bus_id)?;
                    self.state = State::Forward(import);
                } else {
                    forward::export_with_streams(
                        &mut wire,
                        |request| {
                            ctx.open("local", name(request)).map_err(|e| {
                                ctx.record(e);
                                io::Error::other("USB/IP local.open failed")
                            })
                        },
                        &bus_id,
                        vendor,
                        product,
                        || ctx.forwarding(),
                    )?;
                }
                Ok(Vec::new())
            }
            _ => Err(Error::unsupported()),
        }
    }
}

impl Endpoint for UsbIp {
    fn call(&mut self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        let result = self.dispatch(method, input);
        if self.context.failed() {
            self.state = State::Idle;
        }
        self.context.finish(result)
    }
}

#[cfg(test)]
mod tests;
