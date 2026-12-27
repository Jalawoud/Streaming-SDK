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
    Decision, Enforcement, MemoryAuditRecorder, NetworkHost, StderrEmergencyLog,
    encoder::{EncoderRegistry, EncoderSelection, EncoderVideo},
    stream_layers::{LayerError, Pending},
};
use std::{
    collections::BTreeSet,
    num::NonZeroU64,
    sync::{Arc, OnceLock},
};

#[cfg(test)]
mod tests;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    #[serde(default)]
    providers: Vec<String>,
    #[serde(default)]
    configured: Vec<String>,
    #[serde(default)]
    ffmpeg: bool,
    #[serde(default)]
    order: Vec<String>,
    #[serde(default)]
    pending_alternative: bool,
    ceiling_bps: Option<NonZeroU64>,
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
    let mut registry = EncoderRegistry::default();
    let mut ids = BTreeSet::new();
    if c.ffmpeg {
        #[cfg(not(feature = "vibeshine-encode"))]
        return Err(Error::unsupported());
        #[cfg(feature = "vibeshine-encode")]
        {
            ids.insert("ffmpeg".to_owned());
            registry.add_builtin(
                "ffmpeg",
                Arc::new(vibeshine_encode::FfmpegProvider::default()),
                Logger::stderr("encoder.ffmpeg"),
            );
        }
    }
    for (configured, names) in [(false, c.providers), (true, c.configured)] {
        for id in names {
            if !valid_backend_id(&id) || !ids.insert(id.clone()) {
                return Err(Error::invalid("Invalid or repeated provider"));
            }
            let callback = peer
                .clone()
                .ok_or_else(|| Error::invalid("Provider callback required"))?;
            let prefix = format!("registry.{id}.");
            let provider: Arc<dyn EncoderProvider> = Arc::new(foreign::Provider {
                peer: Peer::new(move |method, input| {
                    callback.invoke(&format!("{prefix}{method}"), input)
                }),
                reuse: ResourceReuse::AfterRelease(format!("registry.{id}")),
            });
            let logger = Logger::stderr(format!("encoder.{id}"));
            if configured {
                registry.add_configured(id, provider, logger)
            } else {
                registry.add(id, provider, logger)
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
    if let Some(bps) = c.ceiling_bps {
        registry = registry.with_bitrate_ceiling(bps, "ffmpeg");
    }
    let audit = Arc::new(MemoryAuditRecorder::new(256usize.try_into().unwrap()));
    Ok(Box::new(Registry {
        registry,
        host: NetworkHost::new(audit.clone(), Arc::new(StderrEmergencyLog)),
        audit,
        enforcement: Arc::default(),
        admission: None,
        video: None,
        pending: None,
        active: false,
    }))
}

type Control<T> = Completion<ProviderResult<T>>;
struct Registry {
    registry: EncoderRegistry,
    host: NetworkHost,
    audit: Arc<MemoryAuditRecorder>,
    enforcement: Arc<OnceLock<Enforcement>>,
    admission: Option<services::ManagedTarget>,
    video: Option<EncoderVideo>,
    pending: Option<Receipt>,
    active: bool,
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
            "audit" => {
                let events = self.audit.snapshot().map_err(Error::failed)?;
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
                return json(self.enforcement.get().map(|e| {
                    object!({
                        "target": e.target().serial(),
                        "phase": format!("{:?}",e.target().kind()),
                        "reason": e.reason().as_str(),
                        "audit_id": e.audit_id().get()
                    })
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
                self.pending = None;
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
        if self.enforcement.get().is_some() {
            return Err(Error::failed("Host closed the target. Read enforcement."));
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
                    &Logger::stderr("encoder.offer"),
                ));
            }
            let enforced = self.enforcement.clone();
            let admission = self.admission.get_or_insert_with(|| {
                self.host.manage_request(move |e| {
                    let _ = enforced.set(e);
                })
            });
            let target = admission.id().serial();
            let video = self
                .registry
                .start_for_request(
                    config,
                    admission,
                    selection,
                    Logger::stderr("encoder.start"),
                    |_| Default::default(),
                )
                .map_err(layer)?;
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
                if self.active {
                    return Err(Error::invalid("Already active"));
                }
                let enforced = self.enforcement.clone();
                let session = self.host.manage_session(move |e| {
                    let _ = enforced.set(e);
                });
                let target = session.id().serial();
                v.activate(session).map_err(layer)?;
                self.active = true;
                json(target)
            }
            "selected" => json(v.selected().map_err(layer)?),
            "ensure_available" => json(format!("{:?}", v.ensure_available().map_err(layer)?)),
            "control" => control(v.control_reported(parse(input)?).map_err(layer)?),
            "encode" => units(
                v.encode(media::decode_frame(input)?)
                    .map_err(layer)?
                    .unwrap_or_default(),
            ),
            "poll" => units(v.poll().map_err(layer)?),
            "drain" => media::encode_output(Ok(v.drain().map_err(layer)?)),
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
