//! streaming-client-sdk presentation hooks, read-only timing, linked actions and dependency metadata.
use crate::common::*;
use serde::Deserialize;
use streaming_client_sdk::{
    PresentHook, Submission,
    timing_feed::{CONTRACT, StatsLayout, TimingSnapshot},
    with_present_hook,
};

mod actions;
mod plugins;
#[cfg(test)]
mod tests;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    #[serde(default)]
    hooks: Vec<String>,
    contract: Option<actions::Registration>,
}

pub fn open(config: &[u8], peer: Option<Peer>) -> Result<Box<dyn Endpoint>> {
    let config: Config = parse(config)?;
    if config.hooks.len() > 32
        || config
            .hooks
            .iter()
            .any(|id| !streaming_client_sdk::launch::identifier(id))
    {
        return Err(Error::invalid("expected up to 32 local hook identifiers"));
    }
    if config
        .contract
        .as_ref()
        .is_some_and(|c| !c.borrow().valid())
    {
        return Err(Error::invalid("invalid local launch contract"));
    }
    Ok(Box::new(Viewer { config, peer }))
}

struct Viewer {
    config: Config,
    peer: Option<Peer>,
}

struct Hook<'a> {
    peer: &'a Peer,
    name: &'a str,
}

fn submission(bytes: &[u8]) -> Result<Submission> {
    match bytes {
        [0] => Ok(Submission::Skipped),
        [1] => Ok(Submission::Accepted),
        _ => Err(Error::failed("invalid presentation outcome")),
    }
}

impl PresentHook<Vec<u8>, Error> for Hook<'_> {
    fn submit(
        &mut self,
        frame: Vec<u8>,
        next: impl FnOnce(Vec<u8>) -> Result<Submission>,
    ) -> Result<Submission> {
        let mut result = self
            .peer
            .invoke(&format!("viewer.hook.{}", self.name), &frame)?;
        match result.as_slice() {
            [2] => next(frame),
            [3, ..] => {
                result.remove(0);
                next(result)
            }
            _ => submission(&result),
        }
    }
}

fn present(peer: &Peer, hooks: &[String], frame: Vec<u8>) -> Result<Submission> {
    if let Some((name, rest)) = hooks.split_first() {
        with_present_hook(|frame| present(peer, rest, frame), Hook { peer, name })(frame)
    } else {
        submission(&peer.invoke("viewer.present", &frame)?)
    }
}

impl Endpoint for Viewer {
    fn call(&mut self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        match method {
            "present" => {
                let peer = self.peer.as_ref().ok_or_else(Error::unsupported)?;
                let outcome = present(peer, &self.config.hooks, input.to_vec())?;
                Ok(vec![u8::from(outcome == Submission::Accepted)])
            }
            #[cfg(any(feature = "client", feature = "client-values"))]
            "runtime.version" => json(crate::client::RUNTIME_VERSION),
            "timing.contract" => json(CONTRACT),
            "timing.snapshot" => {
                let snapshot: TimingSnapshot = parse(input)?;
                if snapshot.contract != CONTRACT {
                    return Err(Error::invalid("unknown timing contract"));
                }
                json(snapshot)
            }
            "timing.layout" | "timing.layout.parse" => {
                let layout = if input.is_empty() && method == "timing.layout" {
                    StatsLayout::default()
                } else {
                    StatsLayout::parse(input).map_err(Error::invalid)?
                };
                Ok(layout.renderer_bytes().to_vec())
            }
            "actions.valid" => actions::valid(input),
            "actions.describe" => actions::describe(
                self.config
                    .contract
                    .as_ref()
                    .ok_or_else(Error::unsupported)?,
                self.peer.as_ref().ok_or_else(Error::unsupported)?,
                input,
            ),
            _ => plugins::call(method, input),
        }
    }
}
