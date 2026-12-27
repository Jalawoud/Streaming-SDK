//! A share grants access to one original peer, including its authorizer.
//! Opening another desktop never substitutes the importing peer for it.
use super::*;
use services::stream_layers::{ServiceLayer, ServiceSlot};

struct Slot {
    gate: Arc<ServiceSlot>,
    peer: Peer,
}
struct Handler {
    worker: ServiceLayer<Vec<u8>, Result<Vec<u8>>>,
    peer: Peer,
}
struct Export(Arc<Handler>);
#[derive(Default)]
pub(super) struct Services {
    slot: Arc<ServiceSlot>,
    slot_peer: Option<Peer>,
    handler: Option<Arc<Handler>>,
}
impl Services {
    pub(super) fn import() -> Self {
        let slot = shared::<Slot>();
        Self {
            slot: slot.as_ref().map(|s| s.gate.clone()).unwrap_or_default(),
            slot_peer: slot.map(|s| s.peer.clone()),
            handler: shared::<Export>().map(|s| s.0.clone()),
        }
    }

    fn registered(peer: Option<&Peer>) -> Result<Peer> {
        peer.cloned()
            .ok_or_else(|| Error::invalid("provider required"))
    }

    pub(super) fn share(&self, name: &str, peer: &Option<Peer>) -> Result<Shared> {
        match name {
            "desktop.slot" => Ok(Shared::new(Slot {
                gate: self.slot.clone(),
                peer: Self::registered(self.slot_peer.as_ref().or(peer.as_ref()))?,
            })),
            "desktop.service" => {
                Ok(Shared::new(Export(self.handler.clone().ok_or_else(
                    || Error::invalid("initialize service before sharing"),
                )?)))
            }
            _ => Err(Error::unsupported()),
        }
    }

    pub(super) fn call(
        &mut self,
        local: &Option<Peer>,
        method: &str,
        input: &[u8],
        deadline: Instant,
    ) -> Result<Vec<u8>> {
        match method {
            "service.slot" => {
                let peer = self
                    .slot_peer
                    .as_ref()
                    .or(local.as_ref())
                    .ok_or_else(|| Error::invalid("provider required"))?;
                let _reservation = self.slot.wait_until(deadline).map_err(layer)?;
                return peer.invoke("desktop.service.invoke", input);
            }
            "service.init" if self.handler.is_some() => {
                return Err(Error::invalid("service already started"));
            }
            "service.init" | "service.invoke" | "service.ready" | "service.reserve" => (),
            _ => return Err(Error::unsupported()),
        }
        if self.handler.is_none() {
            let peer = Self::registered(local.as_ref())?;
            let provider = peer.clone();
            let init = method == "service.init";
            let worker = ServiceLayer::start_with_context(&logger(), move |ctx| {
                if init {
                    context::run_named(&provider, "desktop.service.init", &[], &ctx)?;
                }
                Ok(move |b: Vec<u8>| provider.invoke("desktop.service.invoke", &b))
            })
            .map_err(layer)?;
            self.handler = Some(Arc::new(Handler { worker, peer }));
        }
        let handler = self.handler.as_ref().unwrap();
        match method {
            "service.init" => return json(()),
            "service.ready" => handler.worker.invoke_when_ready(input.to_vec(), deadline),
            "service.reserve" => {
                let invoke = handler.worker.reserve_until(deadline).map_err(layer)?;
                if handler.peer.invoke("desktop.service.authorize", input)? != [1] {
                    return Err(Error::failed("service not authorized"));
                }
                invoke(input.to_vec())
            }
            _ => handler.worker.invoke(input.to_vec(), deadline),
        }
        .map_err(layer)?
    }
}
