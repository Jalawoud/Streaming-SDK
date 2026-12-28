//! Lower-level native factories and peers, separate from the managed media session.
use super::*;
use serde_json::Value;
use streaming_client_plugins::{
    native::{Factories, Factory, Instance, Module, Plugins, playback_selection, with_settings},
    packaged::Sharing,
};
enum State {
    Factory(Factory),
    Factories(Factories),
    Instance(Instance),
    Plugins(Plugins),
}
pub(super) struct Stage {
    slot: Slot,
    // Release native objects before borrowed device resources.
    state: State,
    _pins: device::Pins,
}
fn module(m: &Module) -> Value {
    obj!({"id":m.id,"contract":m.contract,"claims":m.claims,"capabilities":m.api.capabilities,"version":m.api.version,"size":m.api.size})
}

fn contract(input: &[u8]) -> Result<(String, Slot)> {
    let name: String = parse(input)?;
    let s = slot(&name)?;
    if !Slot::MEDIA.contains(&s) {
        return Err(Error::invalid("expected media contract"));
    }
    Ok((name, s))
}
fn single(s: Slot) -> Result<()> {
    if s.sharing() == Sharing::Shared || s.can_support() {
        return Err(Error::invalid(
            "use factories for chainable or shared slots",
        ));
    }
    Ok(())
}
impl Native {
    pub(super) fn factory_call(&mut self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        match method {
            "settings.borrow" => {
                let config = parse(input)?;
                let peer = device::peer(self.peer.as_ref())?;
                return with_settings(&config, |pairs| {
                    peer.invoke_borrowed(
                        "native.settings",
                        b"",
                        &[View::new(
                            "settings",
                            "native.settings",
                            device::address(pairs)?,
                            (config.len() + 1)
                                * size_of::<streaming_client_plugins::native::KeyValue>(),
                        )],
                    )
                })
                .map_err(Error::invalid)?;
            }
            "playback_selection" => {
                let (_, slot) = contract(input)?;
                single(slot)?;
                let x = playback_selection(&mut self.manager.preferences(), slot)
                    .map_err(Error::failed)?;
                return json(
                    x.map(|s| obj!({"id":s.provider.id(),"config":s.config,"next":s.next})),
                );
            }
            "factory.prepare" | "factories.load" => {
                if self.media.is_some() || self.factory.is_some() {
                    return Err(Error::invalid("release previous media or factory first"));
                }
                let (name, slot) = contract(input)?;
                self.authorize(&name)?;
                let mut prefs = self.manager.preferences();
                let state = if method == "factory.prepare" {
                    single(slot)?;
                    let selection = playback_selection(&mut prefs, slot)
                        .map_err(Error::failed)?
                        .ok_or_else(|| Error::failed("no enabled provider"))?;
                    // SAFETY: only a trusted authorized package and SDK-selected contract.
                    State::Factory(
                        unsafe { Factory::prepare(slot, selection) }.map_err(Error::failed)?,
                    )
                } else {
                    let mut arranged = prefs.arrange(slot).map_err(Error::failed)?;
                    if slot == Slot::VideoRepair
                        && arranged.plugins.first().is_some_and(|s| {
                            s.config.get("enabled").and_then(Value::as_bool) != Some(true)
                        })
                    {
                        arranged.plugins.clear();
                        arranged.chain.clear();
                    }
                    // SAFETY: resolver validated the host's trusted selections and claim chain.
                    State::Factories(
                        unsafe { Factories::load(slot, arranged) }.map_err(Error::failed)?,
                    )
                };
                self.factory = Some(Stage {
                    slot,
                    state,
                    _pins: Default::default(),
                });
                return json(());
            }
            "factory.close" => {
                self.factory = None;
                return json(());
            }
            _ => (),
        }
        let stage = self
            .factory
            .as_mut()
            .ok_or_else(|| Error::invalid("prepare a factory first"))?;
        if matches!(method, "factory.open" | "factories.open") {
            let request: media::Request = parse(input)?;
            let (s, args, pins, _) = request.prepare()?;
            if stage.slot != s || !pins.owner().is_null() {
                return Err(Error::invalid("wrong contract or unsupported owner"));
            }
            if !matches!(
                (&stage.state, method),
                (State::Factory(_), "factory.open") | (State::Factories(_), "factories.open")
            ) {
                return Err(Error::invalid("wrong factory phase"));
            }
            if matches!(s, Slot::VideoDraw | Slot::VideoSource) && args.device.is_null()
                || s == Slot::Renderer && args.base.window.is_null()
                || s == Slot::VideoRepair && args.device.is_null() && args.base.flags & 8 == 0
            {
                return Err(Error::invalid("missing native device"));
            }
            if s == Slot::VideoRepair && args.base.flags & 8 != 0
                || s == Slot::Renderer && args.base.flags & 16 != 0
            {
                return Err(Error::invalid("use media.open for capability negotiation"));
            }
            // SAFETY: the prepared factory owns validated code, request pins live
            // until the native objects retire, and there is no linked owner borrow.
            let state = match self.factory.take().unwrap().state {
                State::Factory(f) => State::Instance(
                    unsafe { f.open_with_device(args.base, args.device, args.detail) }
                        .map_err(Error::failed)?,
                ),
                State::Factories(f) => State::Plugins(
                    unsafe { f.open(args.base, args.device, args.detail) }
                        .map_err(Error::failed)?,
                ),
                _ => unreachable!(),
            };
            self.factory = Some(Stage {
                slot: s,
                state,
                _pins: pins,
            });
            return json(());
        }
        match (&mut stage.state, method) {
            (State::Factory(f), "factory.module") => json(module(f.module())),
            (State::Factories(f), "factories.empty") => json(f.is_empty()),
            (State::Plugins(p), "plugins.modules") => {
                json(p.iter().map(|i| module(i.module())).collect::<Vec<_>>())
            }
            (State::Plugins(p), "plugins.running") => json(p.running().collect::<Vec<_>>()),
            (State::Plugins(p), "plugins.chain") => {
                json(p.chain(&parse::<String>(input)?).collect::<Vec<_>>())
            }
            (State::Plugins(p), "plugins.answer") => {
                let claim: String = parse(input)?;
                let peer = device::peer(self.peer.as_ref())?;
                let error = std::cell::RefCell::new(None);
                let index = p.answer(&claim, |i| {
                    if error.borrow().is_some() {
                        return false;
                    }
                    let result = json(module(i.module()))
                        .and_then(|b| peer.invoke("native.answer", &b))
                        .and_then(|b| parse(&b));
                    result.unwrap_or_else(|e| {
                        *error.borrow_mut() = Some(e);
                        false
                    })
                });
                if let Some(e) = error.into_inner() {
                    return Err(e);
                }
                json(index)
            }
            (State::Plugins(p), "plugins.disable") => {
                let index: usize = parse(input)?;
                if !p.running().any(|i| i == index) {
                    return Err(Error::invalid("invalid or disabled index"));
                }
                json(p.turn_off(index))
            }
            (State::Plugins(p), "plugins.reset") => {
                p.reset();
                json(())
            }
            (state, m) if m.starts_with("instance.") => {
                let (index, arg): (usize, Value) = parse(input)?;
                let i = match state {
                    State::Instance(i) if index == 0 => i,
                    State::Plugins(p) if p.running().any(|n| n == index) => {
                        // SAFETY: checked live index. No replacement, move, or swap.
                        unsafe { p.item_mut(index) }
                    }
                    _ => return Err(Error::invalid("missing or disabled instance")),
                };
                match method {
                    "instance.module" => json(module(i.module())),
                    "instance.reset" => {
                        i.reset();
                        json(())
                    }
                    "instance.check" => {
                        i.check(serde_json::from_value(arg)?)
                            .map_err(Error::failed)?;
                        json(())
                    }
                    "instance.feedback" => json(
                        i.poll_local_feedback(serde_json::from_value(arg)?)
                            .map(|p| [p.low, p.high, p.duration_ms]),
                    ),
                    "instance.borrow" => device::borrow(
                        device::peer(self.peer.as_ref())?,
                        i.module().extensions.table,
                        i.raw().as_ptr(),
                        input,
                    ),
                    _ => Err(Error::unsupported()),
                }
            }
            _ => Err(Error::invalid("operation incompatible with factory state")),
        }
    }
}
