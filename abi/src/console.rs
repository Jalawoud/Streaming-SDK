//! Trusted host console and managed-seat packages. Keep the distribution's
//! checks and pins in the SDK. No wire field may name a helper, worker or feed.
use crate::common::*;
use crate::updates::ModuleGrant;
use serde_json::{Value, json};
use std::cell::OnceCell;
use streaming_seat_helpers::{self as seat, PacingPolicy};
use streaming_updates::{self as updates, Module};
use streaming_web_console as web;

#[cfg(test)]
mod tests;

struct Console {
    peer: Option<Peer>,
    web: OnceCell<updates::Result<Option<web::Console>>>,
    seat: OnceCell<updates::Result<Option<seat::Selection>>>,
}

pub fn open(config: &[u8], peer: Option<Peer>) -> Result<Box<dyn Endpoint>> {
    if parse::<Value>(config)? != json!({}) {
        return Err(Error::invalid("expected empty console configuration"));
    }
    Ok(Box::new(Console {
        peer,
        web: OnceCell::new(),
        seat: OnceCell::new(),
    }))
}

fn descriptor(module: &Module<'_>) -> Value {
    json!({
        "id": module.id, "contract": module.contract, "target": module.target,
        "bundled": module.bundled, "limit": module.limit
    })
}

fn pacing(p: PacingPolicy) -> Value {
    json!({
        "overload_samples": p.overload_samples,
        "contention_samples": p.contention_samples,
        "recovery_samples": p.recovery_samples,
        "overload_floor": p.overload_floor,
        "contention_floor": p.contention_floor,
        "recovery_multiplier": p.recovery_multiplier
    })
}

fn empty(input: &[u8]) -> Result<()> {
    if !input.is_empty() {
        return Err(Error::invalid("expected empty input"));
    }
    Ok(())
}

impl Console {
    // Remember absence and failed verification too. Neither may cause a
    // running listener to adopt a different release between asset requests.
    fn web(&self) -> Result<Option<&web::Console>> {
        self.web
            .get_or_init(web::Console::selected)
            .as_ref()
            .map(Option::as_ref)
            .map_err(|_| Error::failed("web console selection failed, use the bundled console"))
    }

    fn seat_selection(&self) -> Result<Vec<u8>> {
        let selection = self
            .seat
            .get_or_init(seat::selected)
            .as_ref()
            .map_err(|_| Error::failed("seat selection failed, use the bundled helper set"))?;
        let Some(release) = selection else {
            return json(());
        };
        let directory = release.directory().to_str().ok_or_else(|| {
            Error::failed("seat directory is not UTF-8, use the bundled helper set")
        })?;
        json(json!({"directory": directory, "pacing": pacing(release.pacing)}))
    }

    fn authorize(&self, method: &str, action: &str, module: &Module<'_>) -> Result<()> {
        let request = json(json!({
            "method": method, "action": action, "module": descriptor(module)
        }))?;
        let peer = self
            .peer
            .as_ref()
            .ok_or_else(|| Error::failed("package update requires a host authorizer"))?;
        let reply = peer
            .invoke("console.authorize", &request)
            .map_err(|_| Error::failed("package authorization callback failed"))?;
        let approved = parse::<bool>(&reply)
            .map_err(|_| Error::failed("expected a boolean package authorization reply"))?;
        if !approved {
            return Err(Error::failed("host did not authorize package update"));
        }
        Ok(())
    }

    fn update(&self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        let action: String = parse(input)?;
        let inspect = method == "seat.updater_module";
        match action.as_str() {
            "status" | "check" | "update" | "rollback" => {}
            "tick" | "policy" | "channel" if inspect => {}
            _ => return Err(Error::invalid("unknown seat update action")),
        }
        if !inspect {
            self.authorize(method, &action, &seat::MODULE)?;
        }
        // Only a signed SDK update may reach the staging validator. Never
        // invoke the validator returned by updater_module on wire bytes.
        let failure = |_| Error::failed(format!("managed seat {action} failed"));
        if method == "seat.command" {
            seat::command(&action).map_err(failure)?;
            return json(());
        }
        let module = seat::updater_module(&action)
            .map_err(|_| Error::failed("seat updates require the machine module configuration"))?;
        if inspect {
            json(descriptor(&module))
        } else {
            json(updates::execute(&module, &action).map_err(failure)?)
        }
    }
}

impl Endpoint for Console {
    fn share(&self, name: &str) -> Result<Shared> {
        // Authorization covers the lifetime of this module's updater grant.
        // The seat resolver rechecks machine eligibility for every action.
        match name {
            "web" => {
                self.authorize("@share.web", "grant_updater", &web::MODULE)?;
                ModuleGrant::share(web::MODULE.id, "host", |_| Ok(web::MODULE))
            }
            "seat" => {
                self.authorize("@share.seat", "grant_updater", &seat::MODULE)?;
                ModuleGrant::share(seat::MODULE.id, "host", seat::updater_module)
            }
            _ => Err(Error::unsupported()),
        }
    }

    fn call(&mut self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        match method {
            "inventory" => {
                empty(input)?;
                json([descriptor(&web::MODULE), descriptor(&seat::MODULE)])
            }
            "web.validate" | "seat.validate" => {
                let module = if method == "web.validate" {
                    web::MODULE
                } else {
                    seat::MODULE
                };
                (module.validate)(input).map_err(Error::invalid)?;
                json(())
            }
            "web.selected" => {
                empty(input)?;
                json(self.web()?.is_some())
            }
            "web.get" => {
                let name: String = parse(input)?;
                let ui = self
                    .web()?
                    .ok_or_else(|| Error::failed("no updated web console selected"))?;
                Ok(ui.get(&name).unwrap_or_default().to_vec())
            }
            "seat.selected" => {
                empty(input)?;
                self.seat_selection()
            }
            "seat.pacing.bundled" => {
                empty(input)?;
                json(pacing(PacingPolicy::BUNDLED))
            }
            "seat.pacing.decode" => {
                json(pacing(PacingPolicy::decode(input).map_err(Error::invalid)?))
            }
            "seat.worker_for_helper" => {
                empty(input)?;
                let path = std::env::current_exe()
                    .and_then(|exe| seat::worker_for_helper(&exe))
                    .map_err(|_| Error::failed("could not locate the managed worker"))?;
                json(
                    path.to_str()
                        .ok_or_else(|| Error::failed("worker path is not UTF-8"))?,
                )
            }
            "seat.updater_module" | "seat.command" | "seat.execute" => self.update(method, input),
            _ => Err(Error::unsupported()),
        }
    }
}
