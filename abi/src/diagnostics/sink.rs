//! Select one SDK sink when binding the host-provided identity.
use super::*;
use host::logging::Level;

#[derive(Default, Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Sink {
    #[default]
    Peer,
    Failures,
    Stderr,
    Worker,
}

impl Sink {
    pub(super) fn logger(self, owner: &str, peer: Option<Peer>) -> Logger {
        let send = move |event: &Diagnostic| {
            let target = peer
                .as_ref()
                .ok_or_else(|| io::Error::new(io::ErrorKind::NotConnected, "no diagnostic sink"))?;
            target
                .invoke("diagnostics.record", &serde_json::to_vec(event)?)
                .map_err(|_| io::Error::other("diagnostic delivery failed"))?;
            Ok(())
        };
        match self {
            Self::Peer => Logger::with_diagnostics(send),
            Self::Failures => Logger::new(move |f| send(&Diagnostic::Failure(f.clone()))),
            Self::Stderr => Logger::stderr(owner),
            Self::Worker => logging::worker::logger(),
        }
        .with_owner(owner)
    }
    pub(super) fn requires_peer(self) -> bool {
        matches!(self, Self::Peer | Self::Failures)
    }
}

fn event(log: &Logger, diagnostic: Diagnostic) -> io::Result<()> {
    match diagnostic {
        Diagnostic::Log(record) => log.record_log(record),
        Diagnostic::Failure(record) => log.record(record),
        Diagnostic::Warning(record) => log.record_warning(record),
    }
}

pub(super) fn warning(owner: &str, input: &[u8]) -> Result<Vec<u8>> {
    let diagnostic: Diagnostic = parse(input)?;
    if matches!(&diagnostic, Diagnostic::Log(record) if record.level < Level::Warn) {
        return Err(Error::invalid("expected a warning or failure diagnostic"));
    }
    // Let the SDK validate the record and generate an owner-bound Notice
    // while avoiding a second submission to the downstream sink.
    let observer = Logger::with_diagnostics(|_| Ok(())).with_owner(owner);
    event(&observer, diagnostic).map_err(Error::invalid)?;
    json(())
}

impl Diagnostics {
    pub(super) fn emit(&self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        if self.needs_sink && self.peer.is_none() {
            return Err(Error::invalid("missing diagnostic peer"));
        }
        let logger = &self.logger;
        let result = match method {
            "log" => event(logger, parse(input)?),
            "log.warning" => {
                let (what, reason, outcome): (String, String, String) = parse(input)?;
                logger.log_warning(&what, &reason, &outcome)
            }
            "log.message" => {
                let (level, text): (Level, String) = parse(input)?;
                match level {
                    Level::Trace => logger.trace(text),
                    Level::Debug => logger.debug(text),
                    Level::Info => logger.info(text),
                    Level::Warn => logger.warn(text),
                    Level::Error => logger.error(text),
                    Level::Fatal => logger.fatal(text),
                }
            }
            "log.forward" => logging::worker::forward(input, logger),
            "log.forward_with_stages" => {
                logging::worker::forward_with_stages(input, logger, |name, omitted| {
                    self.activities.worker_stage(name, omitted);
                })
            }
            "lifecycle.log" => event(self.scope()?.context().logger(), parse(input)?),
            _ => return Err(Error::unsupported()),
        };
        result.map_err(|e| {
            if e.kind() == io::ErrorKind::InvalidInput {
                Error::invalid(e)
            } else {
                Error::failed(e)
            }
        })?;
        json(())
    }
}
