//! Trusted application-owned native selections. See native.md.
use crate::common::*;
use serde::{Deserialize, Serialize};
use serde_json::json as obj;
use std::path::PathBuf;
use streaming_plugins::{
    Manager, Paths, Slot,
    native::{DeviceOpen, FrameMeta, Open, Session},
};
mod media;
mod pacing;
#[cfg(test)]
mod tests;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    id: String,
    version: String,
    private_data: Option<PathBuf>,
    bundled_plugins: Option<PathBuf>,
}

struct Native {
    media: Option<media::Media>,
    pacing: Option<pacing::Stack>,
    manager: Manager,
    peer: Option<Peer>,
}
pub fn open(config: &[u8], peer: Option<Peer>) -> Result<Box<dyn Endpoint>> {
    let Config {
        id,
        version,
        private_data,
        bundled_plugins,
    } = parse(config)?;
    let manager = Manager::new(
        &id,
        &version,
        Paths {
            private_data,
            bundled_plugins,
        },
    )
    .map_err(Error::failed)?;
    Ok(Box::new(Native {
        manager,
        peer,
        media: None,
        pacing: None,
    }))
}
fn slot(contract: &str) -> Result<Slot> {
    Slot::from_contract(contract).ok_or_else(|| Error::invalid("unknown contract"))
}
impl Native {
    fn authorize(&self, contract: &str) -> Result<()> {
        let peer = self
            .peer
            .as_ref()
            .ok_or_else(|| Error::invalid("trusted application callback required"))?;
        let args = json(
            obj!({"contract":contract,"id":self.manager.id(),"version":self.manager.version(),
            "bundled_plugins":self.manager.paths().bundled_plugins}),
        )?;
        if !parse::<bool>(&peer.invoke("native.authorize", &args)?)? {
            return Err(Error::failed(
                "the host did not authorize native package execution",
            ));
        }
        Ok(())
    }
    fn arrange(&self, slot: Slot) -> Result<Vec<u8>> {
        let selected = self
            .manager
            .preferences()
            .arrange(slot)
            .map_err(Error::failed)?;
        let providers = selected
            .plugins
            .into_iter()
            .map(|s| {
                obj!({
                    "id":s.provider.id(),"claims":s.provider.claims(false),"next":s.next,
                })
            })
            .collect::<Vec<_>>();
        json(obj!({"chain":selected.chain,"providers":providers}))
    }
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
struct Meta {
    tags: [u32; 4],
    receive_us: u64,
    reassembled_us: u64,
    decode_submit_us: u64,
    lost_packets: u32,
    modeled_lead_us: u32,
    capture_host_us: u64,
}
impl From<Meta> for FrameMeta {
    fn from(m: Meta) -> Self {
        Self {
            tags: m.tags,
            receive_us: m.receive_us,
            reassembled_us: m.reassembled_us,
            decode_submit_us: m.decode_submit_us,
            lost_packets: m.lost_packets,
            modeled_lead_us: m.modeled_lead_us,
            capture_host_us: m.capture_host_us,
        }
    }
}
impl From<FrameMeta> for Meta {
    fn from(m: FrameMeta) -> Self {
        Self {
            tags: m.tags,
            receive_us: m.receive_us,
            reassembled_us: m.reassembled_us,
            decode_submit_us: m.decode_submit_us,
            lost_packets: m.lost_packets,
            modeled_lead_us: m.modeled_lead_us,
            capture_host_us: m.capture_host_us,
        }
    }
}
impl Endpoint for Native {
    fn call(&mut self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        match method {
            "layout" => {
                let s = slot(&parse::<String>(input)?)?;
                json(obj!({"layout":s.layout(),"can_support":s.can_support(),"extra":s.is_extra()}))
            }
            "selected" => json(
                self.manager
                    .selected(slot(&parse::<String>(input)?)?)
                    .map_err(Error::failed)?,
            ),
            "arrange" => self.arrange(slot(&parse::<String>(input)?)?),
            "generated" => json(FrameMeta::from(parse::<Meta>(input)?).generated()),
            "check_media" => {
                if self.media.is_some() {
                    return Err(Error::invalid("close media first"));
                }
                self.authorize("check_media")?;
                // SAFETY: application attests to the entire immutable package.
                json(unsafe { self.manager.check_media() }.map_err(Error::failed)?)
            }
            "media.open" => {
                if self.media.is_some() {
                    return Err(Error::invalid("close media first"));
                }
                self.media = Some(media::Media::open(self, parse(input)?)?);
                json(self.media.as_ref().unwrap().session.len())
            }
            "media.close" => {
                self.media = None;
                json(())
            }
            "pacing.load" => {
                if self.pacing.is_some() {
                    return Err(Error::invalid("pacing already loaded"));
                }
                self.authorize("video-pacing/1")?;
                // SAFETY: trusted package only. Pacing handle closes any active policy first.
                let stack = unsafe { self.manager.pacing() }.map_err(Error::failed)?;
                self.pacing = Some(pacing::Stack::new(stack));
                json(())
            }
            "pacing.unload" => {
                self.pacing = None;
                json(())
            }
            _ if method.starts_with("media.") => self
                .media
                .as_mut()
                .ok_or_else(|| Error::invalid("no media session"))?
                .call(method, input),
            _ if method.starts_with("pacing.") => self
                .pacing
                .as_mut()
                .ok_or_else(|| Error::invalid("no pacing stack"))?
                .call(method, input),
            _ => Err(Error::unsupported()),
        }
    }
}
