//! Applications, library discovery and locally registered launch targets.
//! The endpoint never treats a remote path or label as an executable.
use crate::common::*;
use host::{
    application::{ApplicationExit, ApplicationProvider, LaunchRequest},
    launch::{self, ContractRef, Feature},
    library::{
        Artwork, ArtworkMime, ArtworkWithProvenance, LibraryCoverage, LibraryProvider,
        LibrarySnapshot,
    },
    lifecycle::{CleanupFailure, CleanupResult, ProviderContext, ProviderScope},
    logging::Logger,
    outcome::{Completion, Decision, Disposition, report_violation},
    stream::ProviderResult,
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    collections::HashSet,
    io,
    sync::{Arc, atomic::AtomicBool},
};

mod control;
#[cfg(test)]
mod tests;
#[cfg(windows)]
mod windows;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    controller: Option<control::Key>,
    contract: Option<Registration>,
    #[serde(default)]
    diagnostics: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Registration {
    provider: String,
    feature: String,
    client: String,
    version: u16,
    namespace: String,
}

impl Registration {
    fn contract(&self) -> ContractRef<'_> {
        ContractRef {
            provider: &self.provider,
            feature: &self.feature,
            client: &self.client,
            version: self.version,
            namespace: &self.namespace,
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Match {
    provider: String,
    id: String,
    client: String,
    version: u16,
    capability: String,
    key: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Path {
    key: String,
    resume: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ImageRequest<'a> {
    id: std::borrow::Cow<'a, str>,
    max_bytes: usize,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Launch {
    app_id: u32,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct CleanupWarning {
    reason: String,
    audit_id: Option<u64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Empty {}

/// Keep the host's decision attached even when the provider reports a local
/// error. Do not forward arbitrary backend error strings to diagnostics.
type Reply<T> = Completion<std::result::Result<T, ()>>;

struct Provider {
    peer: Peer,
    logger: Logger,
}

impl Provider {
    fn invoke<T: DeserializeOwned>(
        &self,
        operation: &'static str,
        request: impl Serialize,
        decision: &mut Decision,
        valid: impl FnOnce(&T, &Decision) -> bool,
    ) -> ProviderResult<T> {
        self.accept(
            operation,
            self.peer.invoke(operation, &serde_json::to_vec(&request)?),
            decision,
            valid,
        )
    }

    fn accept<T: DeserializeOwned>(
        &self,
        operation: &'static str,
        response: Result<Vec<u8>>,
        decision: &mut Decision,
        valid: impl FnOnce(&T, &Decision) -> bool,
    ) -> ProviderResult<T> {
        let bytes = response.map_err(|_| io::Error::other("provider callback failed"))?;
        let reply: Reply<T> = serde_json::from_slice(&bytes)
            .map_err(|_| io::Error::other("invalid provider completion"))?;
        reply
            .decision
            .check_result(reply.result.is_ok())
            .map_err(io::Error::other)?;
        if reply
            .decision
            .explanation()
            .is_some_and(|w| w.operation != operation)
        {
            return Err(io::Error::other("mismatched provider operation").into());
        }
        if let Ok(value) = &reply.result
            && !valid(value, &reply.decision)
        {
            return Err(io::Error::other("invalid provider result").into());
        }
        *decision = reply.decision;
        if let Some(w) = decision.explanation() {
            let _ = self.logger.record_warning(w.clone());
        }
        reply
            .result
            .map_err(|_| io::Error::other("provider operation failed").into())
    }
}

impl ApplicationProvider for Provider {
    fn launch(
        &mut self,
        request: &LaunchRequest,
        context: &ProviderContext,
        decision: &mut Decision,
    ) -> ProviderResult<()> {
        let cancelled = || request.is_cancelled() || context.cancellation().is_cancelled();
        let input = serde_json::to_vec(&serde_json::json!({
            "app_id": request.app_id,
            "cancelled": cancelled(),
        }))?;
        let response = self
            .peer
            .invoke_scoped("application.launch", &input, |method, input| {
                if method != "is_cancelled" {
                    return Err(Error::unsupported());
                }
                parse::<Empty>(input)?;
                json(cancelled())
            });
        self.accept("application.launch", response, decision, |_, _| true)
    }

    fn running(&mut self, decision: &mut Decision) -> ProviderResult<bool> {
        self.invoke("application.running", (), decision, |running: &bool, d| {
            *running || d.disposition() == Disposition::Fulfilled
        })
    }

    fn poll_exit(&mut self, decision: &mut Decision) -> ProviderResult<Option<ApplicationExit>> {
        self.invoke(
            "application.poll_exit",
            (),
            decision,
            |exit: &Option<ApplicationExit>, d| {
                exit.is_none() || d.disposition() == Disposition::Fulfilled
            },
        )
    }

    fn cleanup(&mut self) -> CleanupResult {
        match self
            .peer
            .invoke("application.cleanup", b"null")
            .and_then(|bytes| parse::<Option<CleanupWarning>>(&bytes))
        {
            Ok(None) => Ok(()),
            Ok(Some(w)) => {
                let failure = CleanupFailure::new(w.reason);
                Err(match w.audit_id {
                    Some(id) => failure.with_audit_id(id),
                    None => failure,
                })
            }
            Err(_) => Err(CleanupFailure::new("Application cleanup was not confirmed")),
        }
    }
}

fn valid_artwork(art: &Artwork, max: usize) -> bool {
    let bytes = &art.bytes;
    bytes.len() <= max
        && match art.mime {
            ArtworkMime::Png => bytes.starts_with(b"\x89PNG\r\n\x1a\n"),
            ArtworkMime::Jpeg => bytes.starts_with(b"\xff\xd8\xff") && bytes.ends_with(b"\xff\xd9"),
            ArtworkMime::Webp => bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP"),
        }
}

impl LibraryProvider for Provider {
    fn discover(&self, _: &Logger, decision: &mut Decision) -> ProviderResult<LibrarySnapshot> {
        self.invoke(
            "library.discover",
            (),
            decision,
            |snapshot: &LibrarySnapshot, decision| {
                let mut ids = HashSet::new();
                (snapshot.coverage == LibraryCoverage::Complete
                    || decision.disposition() != Disposition::Fulfilled)
                    && (snapshot.coverage != LibraryCoverage::Absent || snapshot.entries.is_empty())
                    && snapshot.entries.len() <= 100_000
                    && snapshot.entries.iter().all(|e| {
                        !e.id.trim().is_empty()
                            && !e.id.chars().any(char::is_control)
                            && ids.insert(&e.id)
                            && !e.name.trim().is_empty()
                            && e.name.len() <= 512
                            && !e.name.chars().any(char::is_control)
                    })
            },
        )
    }

    fn artwork(
        &self,
        id: &str,
        max_bytes: usize,
        _: &Logger,
        decision: &mut Decision,
    ) -> ProviderResult<Option<Artwork>> {
        self.invoke(
            "library.artwork",
            ImageRequest {
                id: id.into(),
                max_bytes,
            },
            decision,
            |item: &Option<Artwork>, _| item.as_ref().is_none_or(|a| valid_artwork(a, max_bytes)),
        )
    }

    fn artwork_with_provenance(
        &self,
        id: &str,
        max_bytes: usize,
        _: &Logger,
        decision: &mut Decision,
    ) -> ProviderResult<Option<ArtworkWithProvenance>> {
        self.invoke(
            "library.artwork_with_provenance",
            ImageRequest {
                id: id.into(),
                max_bytes,
            },
            decision,
            |item: &Option<ArtworkWithProvenance>, _| {
                item.as_ref()
                    .is_none_or(|a| valid_artwork(&a.artwork, max_bytes))
            },
        )
    }
}

fn complete<T: Serialize>(
    logger: &Logger,
    operation: &str,
    result: ProviderResult<T>,
    decision: Decision,
) -> Result<Vec<u8>> {
    if let Err(reason) = decision.check_result(result.is_ok()) {
        report_violation(
            logger,
            operation,
            reason,
            "The host discards the unconfirmed result",
        );
        return Err(Error::failed("invalid provider completion"));
    }
    json(Completion {
        result: result.map_err(|_| ()),
        decision,
    })
}

struct Instance {
    registration: Option<Registration>,
    provider: Option<Provider>,
    prepared: Option<control::Attempt>,
    active: Option<(control::Attempt, ProviderScope)>,
    #[cfg(windows)]
    desktop: windows::Desktop,
    launched: bool,
}

impl Instance {
    fn cleanup(&mut self) -> Option<CleanupWarning> {
        self.prepared = None;
        let (attempt, mut scope) = self.active.take()?;
        drop(attempt);
        self.launched = false;
        let mut warning = None;
        scope.finish_with(|| {
            let result = self.provider.as_mut().expect("active provider").cleanup();
            if let Err(error) = &result {
                warning = Some(CleanupWarning {
                    reason: error.reason().to_owned(),
                    audit_id: error.audit_id(),
                });
            }
            result
        });
        #[cfg(windows)]
        self.desktop.retire();
        warning
    }

    fn contract(&self) -> Result<ContractRef<'_>> {
        self.registration
            .as_ref()
            .map(Registration::contract)
            .ok_or_else(|| Error::invalid("no local launch contract registered"))
    }
}

impl Drop for Instance {
    fn drop(&mut self) {
        self.cleanup();
    }
}

impl Endpoint for Instance {
    #[cfg(windows)]
    fn share(&self, name: &str) -> Result<Shared> {
        if name != "windows_activity" {
            return Err(Error::unsupported());
        }
        let (attempt, _) = self
            .active
            .as_ref()
            .filter(|(attempt, _)| self.launched && !attempt.request().is_cancelled())
            .ok_or_else(|| Error::invalid("no active application"))?;
        Ok(self.desktop.observer(attempt.request()))
    }

    fn call(&mut self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        match method {
            "identifier" => return json(launch::identifier(&parse::<String>(input)?)),
            "valid" => return json(parse::<Registration>(input)?.contract().valid()),
            "prefix" => {
                parse::<Empty>(input)?;
                return json(self.contract()?.prefix());
            }
            "path" => {
                let path: Path = parse(input)?;
                return json(self.contract()?.path(&path.key, path.resume));
            }
            "matches" => {
                let m: Match = parse(input)?;
                let feature = Feature {
                    provider: m.provider,
                    id: m.id,
                    client: m.client,
                    version: m.version,
                    capability: m.capability,
                };
                return json(feature.matches(self.contract()?, &m.key));
            }
            "resolve" => {
                parse::<Empty>(input)?;
                self.contract()?;
                let provider = self
                    .provider
                    .as_ref()
                    .ok_or_else(|| Error::invalid("no resolver"))?;
                let key = provider
                    .peer
                    .invoke("launch.resolve", b"null")
                    .and_then(|v| parse::<Option<String>>(&v))
                    .ok()
                    .flatten()
                    .filter(|s| launch::identifier(s));
                return json(key);
            }
            "cleanup" => {
                parse::<Empty>(input)?;
                return json(self.cleanup());
            }
            "prepare_launch" => {
                let launch: Launch = parse(input)?;
                if self.provider.is_none() || self.prepared.is_some() || self.active.is_some() {
                    return Err(Error::invalid("a ready application provider is required"));
                }
                let mut attempt = control::Attempt::new(launch.app_id);
                let config = attempt.publish()?;
                self.prepared = Some(attempt);
                return Ok(config);
            }
            #[cfg(windows)]
            "windows.connected" | "windows.generation" | "windows.handoff" | "windows.limit"
            | "windows.input" | "windows.feedback" => {
                return self.desktop.call(
                    method,
                    input,
                    self.active.as_ref(),
                    self.launched,
                    self.provider.as_ref(),
                );
            }
            "cancel_attempt" | "is_cancelled" => {
                parse::<Empty>(input)?;
                let request = self
                    .active
                    .as_ref()
                    .map(|(attempt, _)| attempt)
                    .or(self.prepared.as_ref())
                    .ok_or_else(|| Error::invalid("no launch attempt"))?
                    .request();
                if method == "cancel_attempt" && !request.is_cancelled() {
                    request.cancel_attempt();
                    if self.active.is_some() {
                        self.provider
                            .as_ref()
                            .expect("active provider")
                            .peer
                            .invoke("application.cancel_attempt", b"null")?;
                    }
                }
                return json(request.is_cancelled());
            }
            #[cfg(windows)]
            "windows.launch" => {}
            "launch"
            | "running"
            | "poll_exit"
            | "discover"
            | "artwork"
            | "artwork_with_provenance" => {}
            _ => return Err(Error::unsupported()),
        }
        let p = self
            .provider
            .as_mut()
            .ok_or_else(|| Error::invalid("provider callback required"))?;
        let log = p.logger.clone();
        let mut d = Decision::default();
        match method {
            "launch" | "windows.launch" => {
                let launch: Launch = if method == "launch" {
                    parse(input)?
                } else {
                    parse::<Empty>(input)?;
                    let attempt = self
                        .prepared
                        .as_ref()
                        .ok_or_else(|| Error::invalid("desktop launch requires preparation"))?;
                    Launch {
                        app_id: attempt.request().app_id,
                    }
                };
                if self.active.is_some() {
                    return Err(Error::invalid("clean up the previous launch attempt first"));
                }
                if self
                    .prepared
                    .as_ref()
                    .is_some_and(|a| a.request().app_id != launch.app_id)
                {
                    return Err(Error::invalid("application changed after preparation"));
                }
                let attempt = self
                    .prepared
                    .take()
                    .unwrap_or_else(|| control::Attempt::new(launch.app_id));
                if attempt.request().is_cancelled() {
                    return Err(Error::failed(
                        "application launch cancelled before provider entry",
                    ));
                }
                let (attempt, scope) = self
                    .active
                    .insert((attempt, ProviderScope::new(log.clone())));
                let result = match method {
                    #[cfg(windows)]
                    "windows.launch" => self.desktop.launch(attempt, scope, p, &mut d)?,
                    _ => p.launch(attempt.request(), &scope.context(), &mut d),
                };
                if result.is_ok() {
                    if attempt.request().is_cancelled() {
                        return Err(Error::failed(
                            "application launch cancelled during provider entry",
                        ));
                    }
                    scope.started();
                    self.launched = true;
                }
                complete(&log, "application.launch", result, d)
            }
            "running" | "poll_exit" => {
                parse::<Empty>(input)?;
                if !self.launched {
                    return Err(Error::invalid("no launched application"));
                }
                if method == "running" {
                    complete(&log, "application.running", p.running(&mut d), d)
                } else {
                    complete(&log, "application.poll_exit", p.poll_exit(&mut d), d)
                }
            }
            "discover" => {
                parse::<Empty>(input)?;
                complete(&log, "library.discover", p.discover(&log, &mut d), d)
            }
            "artwork" | "artwork_with_provenance" => {
                let r: ImageRequest<'_> = parse(input)?;
                if r.id.trim().is_empty() || r.id.chars().any(char::is_control) {
                    return Err(Error::invalid("invalid library id"));
                }
                if method == "artwork" {
                    complete(
                        &log,
                        "library.artwork",
                        p.artwork(&r.id, r.max_bytes, &log, &mut d),
                        d,
                    )
                } else {
                    complete(
                        &log,
                        "library.artwork_with_provenance",
                        p.artwork_with_provenance(&r.id, r.max_bytes, &log, &mut d),
                        d,
                    )
                }
            }
            _ => Err(Error::unsupported()),
        }
    }
}

pub fn open(config: &[u8], peer: Option<Peer>) -> Result<Box<dyn Endpoint>> {
    #[cfg(windows)]
    if let Some(observer) = shared::<windows::Observer>() {
        parse::<Empty>(config)?;
        if peer.is_some() {
            return Err(Error::invalid("activity reader cannot own a provider"));
        }
        return Ok(Box::new(observer.as_ref().clone()));
    }
    let config: Config = parse(config)?;
    if let Some(key) = config.controller {
        if peer.is_some() || config.contract.is_some() || config.diagnostics {
            return Err(Error::invalid("controller cannot also own a provider"));
        }
        return control::attach(key);
    }
    if config
        .contract
        .as_ref()
        .is_some_and(|c| !c.contract().valid())
    {
        return Err(Error::invalid("invalid local launch contract"));
    }
    let provider = peer.map(|peer| {
        let diagnostics = config.diagnostics.then(|| peer.clone());
        let logger = Logger::with_diagnostics(move |event| {
            if let Some(sink) = &diagnostics {
                sink.invoke("application.diagnostic", &serde_json::to_vec(event)?)
                    .map_err(|_| io::Error::other("diagnostic dropped"))?;
            }
            Ok(())
        });
        Provider { peer, logger }
    });
    Ok(Box::new(Instance {
        registration: config.contract,
        provider,
        active: None,
        prepared: None,
        #[cfg(windows)]
        desktop: windows::Desktop::default(),
        launched: false,
    }))
}
