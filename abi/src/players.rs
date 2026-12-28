//! Standalone viewer module consumers. See players.md for the wire and host contracts.
use crate::common::*;
use serde::{Deserialize, Serialize};
use serde_json::json as object;

mod decode;
mod hud;
mod launcher;
#[cfg(test)]
mod tests;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {}

pub fn open(config: &[u8], peer: Option<Peer>) -> Result<Box<dyn Endpoint>> {
    parse::<Config>(config)?;
    Ok(Box::new(Players {
        hud: None,
        decoder: decode::Selection::default(),
        launcher: None,
        peer,
    }))
}

struct Players {
    hud: Option<hud::Hud>,
    decoder: decode::Selection,
    launcher: Option<launcher::Launcher>,
    peer: Option<Peer>,
}

fn authorize(
    peer: Option<&Peer>,
    module: &streaming_updates::Module<'_>,
    operation: &str,
    request: impl Serialize,
) -> Result<()> {
    let peer = peer.ok_or_else(|| Error::invalid("trusted application callback required"))?;
    let payload = object!({"id": module.id, "contract": module.contract,
        "target": module.target, "operation": operation, "request": request});
    let reply = peer
        .invoke("players.authorize", &json(payload)?)
        .map_err(|mut error| {
            if error.message.trim().is_empty() {
                error.message = "player authorization failed without an explanation".into();
            }
            error
        })?;
    match parse::<bool>(&reply) {
        Ok(true) => Ok(()),
        Ok(false) => Err(Error::failed("application denied player module operation")),
        Err(_) => Err(Error::failed("expected a player authorization decision")),
    }
}

fn empty(input: &[u8]) -> Result<()> {
    if input.is_empty() {
        Ok(())
    } else {
        Err(Error::invalid("expected empty input"))
    }
}

impl Endpoint for Players {
    fn share(&self, name: &str) -> Result<Shared> {
        use crate::updates::ModuleGrant;
        match name {
            "client_hud" => ModuleGrant::share(streaming_client_hud::MODULE.id, "client", |_| {
                Ok(streaming_client_hud::MODULE)
            }),
            "client_redirection" => {
                ModuleGrant::share(streaming_redirection::client::MODULE.id, "client", |_| {
                    Ok(streaming_redirection::client::MODULE)
                })
            }
            "client_launcher_input" => {
                ModuleGrant::share(launcher::MODULE.id, "client", |_| Ok(launcher::MODULE))
            }
            #[cfg(target_os = "linux")]
            "client_decode" => ModuleGrant::share(streaming_client_decode::MODULE.id, "client", |_| {
                if std::env::var_os("STREAMING_MODULAR_CLIENT").is_some() {
                    return Err("the modular launcher owns client.video.decoder".into());
                }
                Ok(streaming_client_decode::MODULE)
            }),
            _ => Err(Error::unsupported()),
        }
    }

    fn call(&mut self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        let peer = self.peer.as_ref();
        match method {
            "redirection.allows_paste" => {
                let text = std::str::from_utf8(input)
                    .map_err(|_| Error::invalid("expected UTF-8 text"))?;
                json(streaming_redirection::client::allows_paste(text))
            }
            "hud.open" | "hud.format" | "hud.close" => {
                hud::call(&mut self.hud, peer, method, input)
            }
            "decoder.updated" | "decoder.clock" | "decoder.open" | "decoder.send"
            | "decoder.receive" | "decoder.reset" | "decoder.counts" | "decoder.failure"
            | "decoder.close" => self.decoder.call(peer, method, input),
            "launcher.open" | "launcher.poll" | "launcher.action" | "launcher.suspend"
            | "launcher.close" => launcher::call(&mut self.launcher, peer, method, input),
            _ => Err(Error::unsupported()),
        }
    }
}
