//! Optional receiver mode. Only the local embedding can choose a bundle.
//! Policy and lifecycle are exercised against an offline receiver in tests.
use super::{Context, Export, Info, Stream};
use crate::common::*;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json as object};
use std::{
    io,
    path::{Component, Path},
    sync::Arc,
};
use streaming_usbip::Device;

trait Attachment {
    fn finished(&self) -> bool;
    fn close(&mut self) -> io::Result<()>;
}

trait Receiver {
    type Owner: Attachment;
    fn select(bundle: Option<&str>) -> Self;
    fn available(&self) -> bool;
    fn attach(&self, device: Export) -> io::Result<Self::Owner>;
    fn forward(&self, wire: Stream, ids: Ids, live: impl Fn() -> bool) -> io::Result<()>;
}

#[cfg(target_os = "macos")]
mod native {
    use super::*;
    use streaming_usbip::macos as sdk;

    impl Attachment for sdk::Attachment {
        fn finished(&self) -> bool {
            sdk::Attachment::finished(self)
        }

        fn close(&mut self) -> io::Result<()> {
            sdk::Attachment::close(self)
        }
    }

    impl Receiver for sdk::MacUsbIp {
        type Owner = sdk::Attachment;
        fn select(bundle: Option<&str>) -> Self {
            bundle.map_or_else(Self::default, Self::new)
        }

        fn available(&self) -> bool {
            sdk::MacUsbIp::available(self)
        }

        fn attach(&self, device: Export) -> io::Result<Self::Owner> {
            sdk::MacUsbIp::attach(self, device)
        }

        fn forward(&self, wire: Stream, ids: Ids, live: impl Fn() -> bool) -> io::Result<()> {
            sdk::MacUsbIp::forward(self, wire, ids.vendor, ids.product, live)
        }
    }
}

#[cfg(target_os = "macos")]
pub(super) fn open(peer: Peer) -> Box<dyn Endpoint> {
    Box::new(Session::<streaming_usbip::macos::MacUsbIp>::new(peer))
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Ids {
    vendor: u16,
    product: u16,
}

struct Access {
    bundle: Option<String>,
    target: Value,
}

impl Access {
    fn new(context: &Context, target: Value) -> Result<Self> {
        // This is a raw reply from the trusted host, never an endpoint argument.
        let bytes = context.invoke("macos.bundle", &[])?;
        let bundle = if bytes.is_empty() {
            None
        } else {
            let text = String::from_utf8(bytes)
                .map_err(|_| Error::invalid("expected a UTF-8 app bundle"))?;
            let path = Path::new(&text);
            if !path.is_absolute()
                || path.extension().is_none_or(|s| s != "app")
                || text.chars().any(char::is_control)
                || path.components().any(|c| matches!(c, Component::ParentDir))
            {
                return Err(Error::invalid("expected an absolute macOS app bundle"));
            }
            Some(text)
        };
        Ok(Self { bundle, target })
    }

    fn authorize(&self, context: &Context, method: &str) -> Result<()> {
        let plan = json(object!({"method":method,"bundle":self.bundle,"target":self.target}))?;
        if !context.ask::<bool>("macos.authorize", &plan)? {
            return Err(Error::failed(format!("USB/IP {method} denied")));
        }
        Ok(())
    }
}

struct Active<A: Attachment> {
    access: Access,
    worker: Arc<Context>,
    owner: A,
}

impl<A: Attachment> Active<A> {
    fn close(mut self) -> Result<()> {
        // Join before draining the callback fault. Report both if detach failed too.
        let close = self.owner.close();
        match (self.worker.finish(Ok(())), close) {
            (Err(mut e), Err(detach)) => {
                e.message.push_str(&format!(" (detach: {detach})"));
                Err(e)
            }
            (Err(e), _) => Err(e),
            (Ok(()), result) => result.map_err(Error::failed),
        }
    }
}

struct Session<R: Receiver> {
    context: Arc<Context>,
    active: Option<Active<R::Owner>>,
}

impl<R: Receiver> Session<R> {
    fn new(peer: Peer) -> Self {
        Self {
            context: Context::new(peer),
            active: None,
        }
    }

    fn dispatch(&mut self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        let ids = match method {
            "macos.forward" => Some(parse::<Ids>(input)?),
            "macos.available" | "macos.attach" | "macos.finished" | "macos.close" => {
                if !input.is_empty() {
                    return Err(Error::invalid("expected no macOS receiver payload"));
                }
                None
            }
            _ => return Err(Error::unsupported()),
        };
        let context = &self.context;
        if matches!(method, "macos.close" | "macos.finished") {
            let active = self
                .active
                .as_ref()
                .ok_or_else(|| Error::invalid("no macOS attachment"))?;
            active.access.authorize(context, method)?;
            if method == "macos.finished" && !active.worker.failed() {
                return json(active.owner.finished());
            }
            self.active.take().unwrap().close()?;
            return Ok(vec![]);
        }
        if self.active.is_some() {
            return Err(Error::invalid("close the macOS attachment first"));
        }
        let mut device = None;
        let target = if method == "macos.attach" {
            let worker = context.local_device();
            let mut export = Export::new(&worker)?;
            let source = Info(export.info());
            let mut bytes = [0; 16];
            getrandom::fill(&mut bytes[..12]).map_err(Error::failed)?;
            let id = format!("1-{:024x}", u128::from_le_bytes(bytes));
            export.private_bus(id.clone());
            device = Some((worker, export));
            object!({"device": source, "private_bus_id":id})
        } else {
            object!(ids)
        };
        let access = Access::new(context, target)?;
        access.authorize(context, method)?;
        let receiver = R::select(access.bundle.as_deref());
        let available = receiver.available();
        if method == "macos.available" {
            return json(available);
        }
        if !available {
            return Err(Error::failed("signed MacUSBIP receiver unavailable"));
        }
        if let Some((worker, export)) = device {
            if !worker.live()? {
                return Err(Error::failed("macOS device grant revoked"));
            }
            let owner = receiver.attach(export)?;
            self.active = Some(Active {
                access,
                worker,
                owner,
            });
        } else if let Some(ids) = ids {
            let wire = context.open("wire", object!({"method":method,"selection":ids}))?;
            receiver.forward(wire, ids, || context.forwarding())?;
        }
        Ok(vec![])
    }
}

impl<R: Receiver> Endpoint for Session<R> {
    fn call(&mut self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        let result = self.dispatch(method, input);
        self.context.finish(result)
    }
}

impl<R: Receiver> Drop for Session<R> {
    fn drop(&mut self) {
        // Ownership always includes cleanup, even if permission has since expired.
        if let Some(active) = self.active.take() {
            let _ = active.close();
        }
    }
}

#[cfg(test)]
mod tests;
