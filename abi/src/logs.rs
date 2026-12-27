//! Trusted host log storage. Process-wide factory and collector are explicit opt-ins.
use crate::common::*;
use host::logging::{Diagnostic, Logger};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    io,
    path::{Path, PathBuf},
    sync::Arc,
};
use streaming_host_plugins::{
    diagnostic_logger, log_directory,
    logging::{LogStore, StoredLog, diagnostics::Diagnostics},
    parse_log_level, set_diagnostic_factory,
};

#[cfg(test)]
mod tests;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    directory: Option<PathBuf>,
    database: Option<PathBuf>,
    owner: Option<String>,
}

struct Logs {
    writer: Option<(PathBuf, LogStore)>,
    owner: Option<String>,
    peer: Option<Arc<Peer>>,
}

pub fn open(config: &[u8], peer: Option<Peer>) -> Result<Box<dyn Endpoint>> {
    let Config {
        directory,
        database,
        owner,
    } = parse(config)?;
    if let Some(id) = &owner
        && (id.trim().is_empty() || id.len() > 512 || id.chars().any(char::is_control))
    {
        return Err(Error::invalid("invalid diagnostic owner"));
    }
    let directory = match (directory, database) {
        (None, None) => None,
        (Some(path), None) if path.is_absolute() => Some(path),
        (None, Some(path)) if path.is_absolute() => Some(log_directory(&path)),
        _ => {
            return Err(Error::invalid(
                "supply only one absolute log directory or database path",
            ));
        }
    };
    let writer = if let Some(path) = directory {
        let store = LogStore::new(&path)?;
        Some((path, store))
    } else {
        None
    };
    Ok(Box::new(Logs {
        writer,
        owner,
        peer: peer.map(Arc::new),
    }))
}

fn level(value: &Value) -> Result<u8> {
    parse_log_level(value).ok_or_else(|| Error::invalid("invalid log severity"))
}

fn io_error(error: io::Error) -> Error {
    match error.kind() {
        io::ErrorKind::InvalidInput => Error::invalid(error),
        _ => Error::failed(error),
    }
}

fn record(logger: Logger, diagnostic: Diagnostic) -> Result<()> {
    match diagnostic {
        Diagnostic::Log(event) => logger.record_log(event),
        Diagnostic::Failure(event) => logger.record(event),
        Diagnostic::Warning(event) => logger.record_warning(event),
    }
    .map_err(io_error)
}

impl Logs {
    fn writer(&self) -> Result<&(PathBuf, LogStore)> {
        self.writer
            .as_ref()
            .ok_or_else(|| Error::invalid("missing log store"))
    }
    fn store(&self) -> Result<&LogStore> {
        Ok(&self.writer()?.1)
    }
    fn owner(&self) -> Result<&str> {
        self.owner
            .as_deref()
            .ok_or_else(|| Error::invalid("missing logger owner"))
    }
    fn peer(&self) -> Result<&Arc<Peer>> {
        self.peer
            .as_ref()
            .ok_or_else(|| Error::invalid("missing log callback"))
    }

    fn visit(&self, reverse: bool) -> Result<Vec<u8>> {
        let peer = self.peer()?;
        let store = self.store()?;
        let mut count = 0u64;
        // Preserve the callback's status and message across the SDK's io::Result
        // visitor boundary, without treating an error as a normal early stop.
        let mut failed = None;
        let mut visit = |event: StoredLog| -> io::Result<bool> {
            let data = serde_json::to_vec(&event)?;
            let reply = peer.invoke("logs.visit", &data).and_then(|reply| {
                if reverse {
                    parse::<bool>(&reply)
                } else {
                    Ok(true)
                }
            });
            match reply {
                Ok(more) => {
                    count += 1;
                    Ok(more)
                }
                Err(error) => {
                    failed = Some(error);
                    Err(io::Error::other("log visitor failed"))
                }
            }
        };
        let result = if reverse {
            store.visit_reverse(visit)
        } else {
            store.visit(|record| visit(record).map(|_| ()))
        };
        if let Some(error) = failed {
            return Err(error);
        }
        result?;
        json(count)
    }

    fn install_peer(&self) -> Result<()> {
        // The factory is permanent. Keep only a weak reference so closing this
        // endpoint relinquishes foreign runtime state even for cached loggers.
        let registration = Arc::downgrade(self.peer()?);
        set_diagnostic_factory(move |owner| {
            let weak = registration.clone();
            let name = owner.to_owned();
            Logger::with_diagnostics(move |event| {
                let peer = weak
                    .upgrade()
                    .ok_or_else(|| io::Error::other("host logging callback has closed"))?;
                let input = serde_json::to_vec(&json!({"owner":name,"diagnostic":event}))?;
                peer.invoke("logs.record", &input)
                    .map_err(|_| io::Error::other("host logging callback failed"))?;
                Ok(())
            })
            .with_owner(owner)
        })
        .map_err(Error::failed)
    }
}

impl Endpoint for Logs {
    fn call(&mut self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        match method {
            "parse_log_level" => return json(level(&parse(input)?)?),
            "log_directory" => return json(log_directory(Path::new(&parse::<String>(input)?))),
            "directory" => return json(&self.writer()?.0),
            "submit" => {
                let event: StoredLog = parse(input)?;
                if self
                    .owner
                    .as_ref()
                    .is_some_and(|owner| owner != &event.plugin)
                {
                    return Err(Error::invalid("stored record conflicts with bound owner"));
                }
                self.store()?.submit(event).map_err(io_error)?;
            }
            "record" => record(self.store()?.logger(self.owner()?), parse(input)?)?,
            "flush" => self.store()?.flush()?,
            "set_minimum_level" => {
                let (revision, value): (u64, Value) = parse(input)?;
                self.store()?.set_minimum_level(revision, level(&value)?);
            }
            "status" => {
                let store = self.store()?;
                return json(
                    json!({"is_writer":store.is_writer(),"healthy":store.healthy(),"dropped":store.dropped()}),
                );
            }
            "snapshot" => return json(self.store()?.snapshot()?),
            "visit" | "visit_reverse" => return self.visit(method == "visit_reverse"),
            "factory.store" => {
                let store = self.store()?.clone();
                set_diagnostic_factory(move |owner| store.logger(owner)).map_err(Error::failed)?;
            }
            "factory.peer" => self.install_peer()?,
            "factory.record" => record(diagnostic_logger(self.owner()?), parse(input)?)?,
            "diagnostics.start" => {
                if Diagnostics::current().is_some() {
                    return Err(Error::failed("host diagnostics already started"));
                }
                let collector = Diagnostics::start(&self.writer()?.0)?;
                return json(collector.snapshot().as_ref());
            }
            "diagnostics.current" => {
                return json(Diagnostics::current().map(Diagnostics::snapshot).as_deref());
            }
            _ => return Err(Error::unsupported()),
        }
        json(())
    }
}
