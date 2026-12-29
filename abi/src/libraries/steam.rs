//! Only host-selected Steam installations and the libraries indexed by them
//! are consulted. The SDK owns discovery, image validation and launch syntax.
use super::*;
use host::{
    library::{LibraryCoverage, LibraryEntryKind, LibraryProvider},
    logging::{Diagnostic, Logger, Warning},
    outcome::{Completion, Disposition, report_violation},
    stream::ProviderResult,
};
use serde::Serialize;
use std::{
    path::PathBuf,
    sync::{Arc, OnceLock},
};
use streaming_host_steam_library as sdk;

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Roots {
    Default,
    Roots(Vec<PathBuf>),
}

pub(super) struct Library {
    roots: Roots,
    provider: sdk::SteamProvider,
    logger: Logger,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Artwork {
    id: String,
    max_bytes: usize,
}

#[derive(Serialize)]
struct Game {
    app_id: u32,
    name: String,
    install_directory: PathBuf,
    kind: LibraryEntryKind,
    last_played: Option<u64>,
}

#[derive(Serialize)]
struct Scan {
    games: Vec<Game>,
    complete: bool,
    warning: Option<Warning>,
}

// Keep fallback and denial decisions even if the optional diagnostic sink fails.
// Never serialize arbitrary provider errors into the caller's diagnostic stream.
fn checked<T: Serialize>(
    logger: &Logger,
    operation: &str,
    reply: Completion<ProviderResult<T>>,
    valid: impl FnOnce(&T, Disposition) -> bool,
) -> Result<Vec<u8>> {
    let Completion { result, decision } = reply;
    let check = decision.check_result(result.is_ok()).and_then(|_| {
        if let Ok(item) = &result
            && !valid(item, decision.disposition())
        {
            return Err("The library output contradicts its limit or coverage");
        }
        Ok(())
    });
    if let Err(reason) = check {
        report_violation(
            logger,
            operation,
            reason,
            "The host discards the unconfirmed library output",
        );
        return Err(Error::failed("invalid library completion"));
    }
    json(Completion {
        result: result.map_err(|_| ()),
        decision,
    })
}

impl Library {
    pub(super) fn new(roots: Roots, logger: Logger) -> Result<Self> {
        let provider = match &roots {
            Roots::Default => sdk::SteamProvider::default(),
            Roots::Roots(paths) => {
                if paths
                    .iter()
                    .any(|p| !p.is_absolute() || p.as_os_str().as_encoded_bytes().contains(&0))
                {
                    return Err(Error::invalid(
                        "Steam roots must be absolute paths without NUL",
                    ));
                }
                sdk::SteamProvider::new(paths.clone())
            }
        };
        Ok(Self {
            roots,
            provider,
            logger,
        })
    }

    fn scan(&self) -> Result<Vec<u8>> {
        // Raw discovery has no Decision argument. Preserve its first warning
        // inline without buffering a diagnostic per malformed manifest.
        let first = Arc::new(OnceLock::new());
        let captured = first.clone();
        let sink = self.logger.clone();
        let log = Logger::with_diagnostics(move |event| match event {
            Diagnostic::Warning(w) => {
                captured.get_or_init(|| w.clone());
                sink.record_warning(w.clone())
            }
            Diagnostic::Failure(f) => sink.record(f.clone()),
            Diagnostic::Log(l) => sink.record_log(l.clone()),
        });
        let scan = match &self.roots {
            Roots::Default => sdk::discover(&sdk::default_roots(), &log),
            Roots::Roots(paths) => sdk::discover(paths, &log),
        };
        json(Scan {
            games: scan
                .games
                .into_iter()
                .map(|g| Game {
                    app_id: g.app_id,
                    name: g.name,
                    install_directory: g.install_directory,
                    kind: g.kind,
                    last_played: g.last_played,
                })
                .collect(),
            complete: scan.complete,
            warning: first.get().cloned(),
        })
    }

    pub(super) fn call(&self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        let log = &self.logger;
        match method {
            "steam.default_roots" if matches!(self.roots, Roots::Default) => {
                empty(input, sdk::default_roots)
            }
            "steam.scan" | "steam.discover" => {
                if !input.is_empty() {
                    return Err(Error::invalid("Steam roots are fixed at open"));
                }
                if method == "steam.scan" {
                    return self.scan();
                }
                checked(
                    log,
                    "library.discover",
                    Completion::run(|d| self.provider.discover(log, d)),
                    |snapshot, disposition| match snapshot.coverage {
                        LibraryCoverage::Complete => true,
                        LibraryCoverage::Partial => disposition != Disposition::Fulfilled,
                        LibraryCoverage::Absent => {
                            snapshot.entries.is_empty() && disposition != Disposition::Fulfilled
                        }
                    },
                )
            }
            "steam.artwork" => {
                let Artwork { id, max_bytes } = parse(input)?;
                checked(
                    log,
                    "library.artwork",
                    Completion::run(|d| {
                        self.provider
                            .artwork_with_provenance(&id, max_bytes, log, d)
                    }),
                    |cover, _| {
                        cover
                            .as_ref()
                            .is_none_or(|c| c.artwork.bytes.len() <= max_bytes)
                    },
                )
            }
            _ => Err(Error::unsupported()),
        }
    }
}

#[cfg(test)]
#[test]
fn provider_completions_preserve_changes_and_reject_missing_explanations() {
    use host::{
        logging::FailureAction,
        outcome::{
            Decision,
            contract::{self, Effect, Scenario},
        },
    };
    use std::sync::atomic::{AtomicBool, Ordering};

    contract::verify(|scenario| {
        use Scenario::*;
        let reported = Arc::new(AtomicBool::new(false));
        let observed = reported.clone();
        let sink = Logger::new(move |event| {
            observed.store(event.operation == "library.artwork", Ordering::Relaxed);
            Err(std::io::Error::other("dropped diagnostic"))
        });
        let change = |action| {
            Decision::with_explanation(
                Warning::new(
                    "Cover unavailable",
                    "The first image was unreadable",
                    "The host can use a placeholder",
                )
                .for_operation("library.artwork", action)
                .with_audit_id(81),
            )
        };
        let decision = match scenario {
            Fulfilled | Idle | Recovery => Decision::fulfilled(),
            Unanswered => Decision::default(),
            UnexplainedFallback => parse(br#"{"disposition":{"Changed":"UseFallback"}}"#).unwrap(),
            Failed | ContradictoryDisposition => change(FailureAction::FailOperation),
            ExplainedFallback => change(FailureAction::UseFallback),
        };
        let result: ProviderResult<_> = match scenario {
            Failed => Err("invalid image".into()),
            Idle => Ok(None),
            _ => Ok(Some(1u32)),
        };
        let output = checked(
            &sink,
            "library.artwork",
            Completion { result, decision },
            |_, _| true,
        );
        let effect = match output {
            Err(_) => Effect::Failed,
            Ok(bytes) => {
                let reply: Completion<std::result::Result<Option<u32>, ()>> =
                    parse(&bytes).unwrap();
                if let Some(w) = reply.decision.explanation() {
                    assert_eq!(w.audit_id, Some(81));
                }
                match reply.result {
                    Err(_) => Effect::Failed,
                    Ok(None) => Effect::Idle,
                    Ok(Some(_)) if reply.decision.explanation().is_some() => Effect::Fallback,
                    Ok(Some(_)) => Effect::Delivered,
                }
            }
        };
        (effect, reported.load(Ordering::Relaxed))
    });
}
