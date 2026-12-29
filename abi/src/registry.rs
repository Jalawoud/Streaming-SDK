//! Trusted host orchestration. The registry owns exactly one admission or stream.
//! Keep the authority, recording and enforcement entirely outside provider callbacks.
use crate::{
    common::*,
    encoder::{foreign, media},
};
use host::{
    encoder::{
        AccessUnit, ControlResult, DrainResult, EncoderConfig, EncoderProvider, valid_backend_id,
        valid_preference,
    },
    lifecycle::ResourceReuse,
    logging::Logger,
    outcome::Completion,
    stream::ProviderResult,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json as object};
use services::{
    Decision,
    encoder::{EncoderFailure, EncoderRegistry, EncoderSelection, EncoderVideo},
    stream_layers::{LayerError, Pending},
};
use std::{collections::BTreeSet, num::NonZeroU64, sync::Arc};

mod authority;
mod hooks;
#[cfg(test)]
mod tests;

#[cfg(feature = "host-modules")]
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CodecRegistration {
    provider: String,
    backends: Option<Vec<String>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    admission: Option<authority::Mode>,
    #[serde(default)]
    providers: Vec<String>,
    #[serde(default)]
    configured: Vec<String>,
    #[serde(default)]
    ffmpeg: bool,
    #[cfg(feature = "host-modules")]
    #[serde(default)]
    codecs: Vec<CodecRegistration>,
    #[serde(default)]
    order: Vec<String>,
    #[serde(default)]
    pending_alternative: bool,
    ceiling_bps: Option<NonZeroU64>,
    ceiling_provider: Option<String>,
    #[serde(default)]
    builtins: Vec<String>,
    #[serde(default)]
    color_predicate: bool,
    #[serde(default)]
    hook_factory: bool,
    #[serde(default)]
    diagnostics: bool,
    deadline_ms: Option<u32>,
    #[serde(default)]
    hook_resources: std::collections::BTreeMap<String, String>,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
enum Selection {
    #[default]
    Auto,
    Require(String),
    Prefer(String),
    PreferExcluding {
        preferred: String,
        excluded: Vec<String>,
    },
}
fn qualified(id: &str) -> bool {
    id.contains('/') && valid_preference(id)
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    config: EncoderConfig,
    #[serde(default)]
    selection: Selection,
    /// A trusted adapter could not verify the configured capture device.
    adapter_inventory_incomplete: Option<bool>,
}
fn request(input: &[u8]) -> Result<(EncoderConfig, EncoderSelection)> {
    let r: Request = parse(input)?;
    let selection = match r.selection {
        Selection::Auto => EncoderSelection::Auto,
        Selection::Require(name) if valid_preference(&name) => EncoderSelection::Require(name),
        Selection::Prefer(name) if valid_preference(&name) => EncoderSelection::Prefer(name),
        Selection::PreferExcluding {
            preferred,
            excluded,
        } if valid_preference(&preferred) && excluded.iter().all(|id| qualified(id)) => {
            EncoderSelection::PreferExcluding {
                preferred,
                excluded,
            }
        }
        _ => return Err(Error::invalid("Invalid backend selection")),
    };
    let selection = match r.adapter_inventory_incomplete {
        Some(inventory_incomplete) => EncoderSelection::WithoutVerifiedAdapter {
            selection: Box::new(selection),
            reason: "The host could not verify the configured adapter",
            inventory_incomplete,
        },
        None => selection,
    };
    Ok((r.config, selection))
}

pub fn open(config: &[u8], peer: Option<Peer>) -> Result<Box<dyn Endpoint>> {
    let c: Config = parse(config)?;
    let authority = authority::Authority::open(c.admission, c.deadline_ms)?;
    let mut registry = EncoderRegistry::default();
    let mut ids = BTreeSet::new();
    if (c.color_predicate || c.hook_factory || c.diagnostics) && peer.is_none() {
        return Err(Error::invalid("Host callback required"));
    }
    if !c.hook_resources.is_empty() && !c.hook_factory {
        return Err(Error::invalid("Resource slots require a hook factory"));
    }
    if c.hook_resources.values().any(|v| {
        !matches!(
            v.as_str(),
            "d3d11.texture" | "d3d11.fence" | "cv.pixel_buffer"
        )
    }) {
        return Err(Error::invalid("Expected an encoder-native resource kind"));
    }
    let diagnostics = peer.clone().filter(|_| c.diagnostics);
    if c.ffmpeg {
        #[cfg(not(feature = "streaming-host-encode"))]
        return Err(Error::unsupported());
        #[cfg(feature = "streaming-host-encode")]
        {
            ids.insert("ffmpeg".to_owned());
            registry.add_builtin(
                "ffmpeg",
                Arc::new(streaming_host_encode::FfmpegProvider::default()),
                logger(&diagnostics, "encoder.ffmpeg"),
            );
        }
    }
    #[cfg(feature = "host-modules")]
    for CodecRegistration { provider, backends } in c.codecs {
        if !valid_backend_id(&provider) || !ids.insert(provider.clone()) {
            return Err(Error::invalid("Invalid or repeated provider"));
        }
        let builtin = crate::codecs::builtin(&provider, backends.as_deref(), peer.as_ref())?;
        let log = logger(&diagnostics, &format!("encoder.{provider}"));
        registry.add_builtin(provider, builtin, log);
    }
    enum Source {
        Instance,
        Configured,
        Builtin,
    }
    for (source, names) in [
        (Source::Instance, c.providers),
        (Source::Configured, c.configured),
        (Source::Builtin, c.builtins),
    ] {
        for id in names {
            if !valid_backend_id(&id) || !ids.insert(id.clone()) {
                return Err(Error::invalid("Invalid or repeated provider"));
            }
            let callback = peer
                .clone()
                .ok_or_else(|| Error::invalid("Provider callback required"))?;
            let prefix = format!("registry.{id}.");
            let provider: Arc<dyn EncoderProvider> = Arc::new(foreign::Provider {
                regions: false,
                peer: callback.prefixed(&prefix),
                reuse: ResourceReuse::AfterRelease(format!("registry.{id}")),
            });
            let logger = logger(&diagnostics, &format!("encoder.{id}"));
            match source {
                Source::Configured => registry.add_configured(id, provider, logger),
                Source::Builtin => registry.add_builtin(id, provider, logger),
                Source::Instance => registry.add(id, provider, logger),
            }
        }
    }
    if c.order.iter().any(|id| !qualified(id)) {
        return Err(Error::invalid("Expected qualified backend IDs"));
    }
    registry.set_backend_order(&c.order.iter().map(String::as_str).collect::<Vec<_>>());
    if c.pending_alternative {
        registry = registry.with_pending_input_alternative();
    }
    match (c.ceiling_bps, c.ceiling_provider) {
        (Some(bps), None) => registry = registry.with_bitrate_ceiling(bps, "ffmpeg"),
        (Some(bps), Some(id)) if ids.contains(&id) => {
            registry = registry.with_provider_ceiling(bps, &id)
        }
        (None, None) => {}
        _ => {
            return Err(Error::invalid(
                "Bitrate ceiling requires a rate and a registered provider",
            ));
        }
    }
    if let Some(callback) = peer.clone().filter(|_| c.color_predicate) {
        let log = logger(&diagnostics, "encoder.color");
        registry.set_color_matrix_predicate(move |route, config| {
            let result = json(object!({"route":route,"config":config}))
                .and_then(|payload| callback.invoke("registry.color", &payload))
                .and_then(|reply| parse::<bool>(&reply));
            result.unwrap_or_else(|_| {
                let _ = log.log_warning(
                    "Encoder color predicate unavailable",
                    "The host could not confirm support",
                    "This candidate bypasses the optional matrix.",
                );
                false
            })
        });
    }
    Ok(Box::new(Registry {
        registry,
        authority,
        hook_resources: c.hook_resources,
        hook_factory: peer.filter(|_| c.hook_factory),
        diagnostics,
        last_failure: None,
        admission: None,
        video: None,
        pending: None,
    }))
}

type Control<T> = Completion<ProviderResult<T>>;
struct Registry {
    registry: EncoderRegistry,
    authority: authority::Authority,
    diagnostics: Option<Peer>,
    hook_factory: Option<Peer>,
    hook_resources: std::collections::BTreeMap<String, String>,
    last_failure: Option<Value>,
    admission: Option<services::ManagedTarget>,
    video: Option<EncoderVideo>,
    pending: Option<Receipt>,
}

fn logger(callback: &Option<Peer>, owner: &str) -> Logger {
    let Some(callback) = callback.clone() else {
        return Logger::stderr(owner);
    };
    let id = owner.to_owned();
    Logger::with_diagnostics(move |record| {
        json(object!({"owner":id,"record":record}))
            .and_then(|input| callback.invoke("registry.diagnostic", &input))
            .map(|_| ())
            .map_err(|_| std::io::Error::other("registry diagnostics unavailable"))
    })
    .with_owner(owner)
}
fn layer(e: LayerError) -> Error {
    if matches!(e, LayerError::Busy(_)) {
        Error {
            code: 4,
            message: e.to_string(),
        }
    } else {
        Error::failed(e)
    }
}
fn decision(d: Decision) -> Value {
    match d {
        Decision::UseFallback { candidate } => object!({"UseFallback":candidate}),
        other => Value::String(format!("{other:?}")),
    }
}
fn control<T: Serialize>(result: Control<T>) -> Result<Vec<u8>> {
    json(Completion {
        decision: result.decision,
        result: result.result.map_err(|e| e.to_string()),
    })
}
fn units(output: Vec<AccessUnit>) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    for unit in output {
        let item = media::encode_output(Ok(DrainResult::Output(unit)))?;
        bytes.extend_from_slice(&(item.len() as u64).to_le_bytes());
        bytes.extend(item);
    }
    Ok(bytes)
}
enum Receipt {
    Encode(Pending<Option<Vec<AccessUnit>>>),
    Control(Pending<Control<ControlResult>>),
    Bitrate(Pending<Control<Option<u64>>>),
    Output(Pending<Vec<AccessUnit>>),
    Drain(Pending<DrainResult>),
}
impl Receipt {
    fn is_media(&self) -> bool {
        matches!(self, Self::Encode(_) | Self::Output(_) | Self::Drain(_))
    }

    fn result(&self) -> Option<Result<Vec<u8>>> {
        match self {
            Self::Encode(r) => r
                .try_wait()
                .map(|v| units(v.map_err(layer)?.unwrap_or_default())),
            Self::Control(r) => r.try_wait().map(|v| control(v.map_err(layer)?)),
            Self::Bitrate(r) => r.try_wait().map(|v| control(v.map_err(layer)?)),
            Self::Output(r) => r.try_wait().map(|v| units(v.map_err(layer)?)),
            Self::Drain(r) => r
                .try_wait()
                .map(|v| media::encode_output(Ok(v.map_err(layer)?))),
        }
    }
}

impl Endpoint for Registry {
    fn call(&mut self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        match method {
            "failure" => return json(&self.last_failure),
            "audit" => {
                let events = self.authority.audit().snapshot().map_err(Error::failed)?;
                return json(
                    events
                        .into_iter()
                        .map(|e| {
                            object!({
                                "audit_id": e.id.get(),
                                "target": e.target.serial(),
                                "phase": format!("{:?}",e.target.kind()),
                                "reason": e.condition.reason.as_str(),
                                "decision": decision(e.decision),
                                "policy": e.policy_version
                            })
                        })
                        .collect::<Vec<_>>(),
                );
            }
            "enforcement" => {
                return json(self.authority.enforcement().map(|(e, delivered)| {
                    let mut receipt = object!({
                        "target": e.target().serial(),
                        "phase": format!("{:?}",e.target().kind()),
                        "reason": e.reason().as_str(),
                        "audit_id": e.audit_id().get()
                    });
                    if let Some(delivered) = delivered {
                        receipt["delivered"] = object!(delivered);
                    }
                    receipt
                }));
            }
            "finish" => {
                let receipt = self
                    .pending
                    .as_ref()
                    .ok_or_else(|| Error::invalid("No pending request"))?;
                let Some(result) = receipt.result() else {
                    return Err(Error {
                        code: 4,
                        message: "Request pending".into(),
                    });
                };
                let media = receipt.is_media();
                self.pending = None;
                if media && result.is_ok() {
                    self.authority.check()?;
                }
                return result;
            }
            _ => {}
        }
        if self.pending.is_some() {
            return Err(Error {
                code: 4,
                message: "Collect outstanding reply first".into(),
            });
        }
        if method != "activate" {
            self.authority.check()?;
        }
        if matches!(method, "qualifies_offer" | "start") {
            if self.video.is_some() {
                return Err(Error::invalid("Encoder already started"));
            }
            let (config, selection) = request(input)?;
            if method == "qualifies_offer" {
                return json(self.registry.qualifies_offer(
                    &config,
                    &selection,
                    &logger(&self.diagnostics, "encoder.offer"),
                ));
            }
            // Resolve only the caller's explicit allowlist on its own thread.
            let pins = self
                .hook_resources
                .iter()
                .map(|(slot, kind)| Ok((slot.clone(), resource(slot, kind)?)))
                .collect::<Result<hooks::Pins>>()?;
            let admission = match &mut self.admission {
                Some(target) => target,
                None => self.admission.insert(self.authority.request()?),
            };
            let target = admission.id().serial();
            self.last_failure = None;
            let hooks = self.hook_factory.clone().map(|peer| (peer, config.clone()));
            let video = self
                .registry
                .try_start_for_request(
                    config,
                    admission,
                    selection,
                    logger(&self.diagnostics, "encoder.start"),
                    move |context| match hooks {
                        Some((peer, config)) => hooks::prepare(peer, context, &config, pins),
                        None => Ok(Default::default()),
                    },
                )
                .inspect_err(|error| {
                    if let LayerError::Provider(_, cause) = error
                        && let Some(failure) = cause.downcast_ref::<EncoderFailure>()
                    {
                        self.last_failure = Some(object!({
                            "reason":failure.reason().as_str(),
                            "decision":decision(failure.receipt.decision.clone()),
                            "audit_id":failure.receipt.audit_id.get(),
                            "cause":failure.cause
                        }));
                    }
                })
                .map_err(layer)?;
            self.authority.check()?;
            video
                .bind_admission(self.admission.take().expect("admission initialized above"))
                .map_err(layer)?;
            self.video = Some(video);
            return json(target);
        }
        let v = self
            .video
            .as_ref()
            .ok_or_else(|| Error::invalid("Start an encoder first"))?;
        match method {
            "activate" => {
                if !input.is_empty() {
                    parse::<()>(input)?;
                }
                json(self.authority.activate(v)?)
            }
            "assess_target" => {
                let (condition, evidence) = self.authority.assessment(input)?;
                let receipt = v.assess_target(condition, evidence).map_err(layer)?;
                json(
                    object!({"audit_id":receipt.audit_id.get(),"decision":decision(receipt.decision)}),
                )
            }
            "selected" => json(v.selected().map_err(layer)?),
            "ensure_available" => json(format!("{:?}", v.ensure_available().map_err(layer)?)),
            "control_status" => json(v.control(parse(input)?).map_err(layer)?),
            "control" => control(v.control_reported(parse(input)?).map_err(layer)?),
            "encode" | "poll" | "drain" => {
                let output = match method {
                    "encode" => units(
                        v.encode(media::decode_frame(input)?)
                            .map_err(layer)?
                            .unwrap_or_default(),
                    ),
                    "poll" => units(v.poll().map_err(layer)?),
                    _ => media::encode_output(Ok(v.drain().map_err(layer)?)),
                }?;
                self.authority.check()?;
                Ok(output)
            }
            _ => {
                self.pending = Some(match method {
                    "request_encode" => Receipt::Encode(
                        v.video()
                            .try_encode(media::decode_frame(input)?)
                            .map_err(|(err, _)| layer(err))?,
                    ),
                    "request_control" => {
                        Receipt::Control(v.request_control(parse(input)?).map_err(layer)?)
                    }
                    "request_bitrate" => {
                        Receipt::Bitrate(v.request_bitrate(parse(input)?).map_err(layer)?)
                    }
                    "request_output" => Receipt::Output(v.request_output().map_err(layer)?),
                    "request_drain" => Receipt::Drain(v.request_drain().map_err(layer)?),
                    _ => return Err(Error::unsupported()),
                });
                json(())
            }
        }
    }
}
