//! Host diagnostics and log storage through the `logs` C domain.
//!
//! These operations require an SDK built with `host-managers`. The store
//! retains a shared C service, so its clones use the same threshold, writer
//! queue and health counters on all threads. Keep store access in the host.
use crate::{Endpoint, Error, Result, Shared, catalog as api, sys::STREAMING_FAILED};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::{
    io,
    path::{Path, PathBuf},
};

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct StoredLog {
    pub timestamp_ms: u64,
    pub level: String,
    pub plugin: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    pub outcome: Option<String>,
    pub audit_id: Option<u64>,
    pub operation: Option<String>,
    pub action: Option<String>,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
pub struct Status {
    pub is_writer: bool,
    pub healthy: bool,
    pub dropped: u64,
}

fn decode<T: DeserializeOwned>(bytes: &[u8]) -> Result<T> {
    serde_json::from_slice(bytes).map_err(|e| Error::new(STREAMING_FAILED as i32, e.to_string()))
}

fn query<T: DeserializeOwned>(mut endpoint: Endpoint, method: &str) -> Result<T> {
    decode(&endpoint.call(method, b"")?)
}

fn open(config: &Value) -> Result<Endpoint> {
    Endpoint::open(api::DOMAIN_LOGS, config.to_string().as_bytes())
}

fn absolute(path: &Path) -> Result<String> {
    let path = std::path::absolute(path).map_err(|e| Error::invalid(e.to_string()))?;
    path.into_os_string()
        .into_string()
        .map_err(|_| Error::invalid("log path must be UTF-8"))
}

/// Decode a saved numeric or named log threshold using the SDK's parser.
pub fn parse_log_level(value: &Value) -> Result<u8> {
    Endpoint::open(api::DOMAIN_LOGS, b"")?.call_json(api::METHOD_LOGS_PARSE_LOG_LEVEL, value)
}

/// Compute the SDK log path without opening or rotating a store.
pub fn log_directory(database: &Path) -> Result<PathBuf> {
    Endpoint::open(api::DOMAIN_LOGS, b"")?.call_json(api::METHOD_LOGS_LOG_DIRECTORY, &database)
}

/// Start the process-wide incident journal and timing collector independently
/// of a store. The returned value is the initial snapshot.
pub fn start_diagnostics(directory: &Path) -> Result<Value> {
    Endpoint::open(api::DOMAIN_LOGS, b"")?
        .call_json(api::METHOD_LOGS_DIAGNOSTICS_START, &absolute(directory)?)
}

/// Return the latest process-wide snapshot, or None before startup.
pub fn diagnostics() -> Result<Option<Value>> {
    diagnostics_json()?.as_deref().map(decode).transpose()
}

/// Return the SDK's serialized snapshot for forwarding to a console.
pub fn diagnostics_json() -> Result<Option<Vec<u8>>> {
    let bytes =
        Endpoint::open(api::DOMAIN_LOGS, b"")?.call(api::METHOD_LOGS_DIAGNOSTICS_CURRENT, b"")?;
    Ok((bytes != b"null").then_some(bytes))
}

/// A host-owned reference to one writer and its live policy.
#[derive(Clone, Debug)]
pub struct LogStore(Shared);

impl LogStore {
    /// Create or recover a persistent log directory.
    pub fn new(directory: impl AsRef<Path>) -> Result<Self> {
        Self::from_endpoint(open(&json!({"directory":absolute(directory.as_ref())?}))?)
    }

    /// Open the log directory associated with a host database.
    pub fn for_database(database: impl AsRef<Path>) -> Result<Self> {
        Self::from_endpoint(open(&json!({"database":absolute(database.as_ref())?}))?)
    }

    fn from_endpoint(mut endpoint: Endpoint) -> Result<Self> {
        Ok(Self(endpoint.share(api::SHARE_LOGS_LOGS)?))
    }

    fn endpoint(&self) -> Result<Endpoint> {
        Endpoint::open_shared(api::DOMAIN_LOGS, b"", &[&self.0])
    }

    pub fn directory(&self) -> Result<PathBuf> {
        query(self.endpoint()?, api::METHOD_LOGS_DIRECTORY)
    }

    pub fn status(&self) -> Result<Status> {
        query(self.endpoint()?, api::METHOD_LOGS_STATUS)
    }

    pub fn flush(&self) -> Result<()> {
        query(self.endpoint()?, api::METHOD_LOGS_FLUSH)
    }

    /// A stale revision leaves the current policy intact.
    pub fn set_minimum_level(&self, revision: u64, level: u8) -> Result<()> {
        self.endpoint()?
            .call_json(api::METHOD_LOGS_SET_MINIMUM_LEVEL, &(revision, level))
    }

    pub fn submit(&self, event: &StoredLog) -> Result<()> {
        self.endpoint()?.call_json(api::METHOD_LOGS_SUBMIT, event)
    }

    pub fn snapshot(&self) -> Result<Vec<StoredLog>> {
        query(self.endpoint()?, api::METHOD_LOGS_SNAPSHOT)
    }

    /// Deliver records in chronological order. Errors stop the visit.
    pub fn visit(&self, mut visitor: impl FnMut(StoredLog) -> io::Result<()>) -> io::Result<()> {
        self.scan(api::METHOD_LOGS_VISIT, |record| {
            visitor(record).map(|_| true)
        })
    }

    /// Deliver records newest first, stopping when the callback returns false.
    pub fn visit_reverse(
        &self,
        visitor: impl FnMut(StoredLog) -> io::Result<bool>,
    ) -> io::Result<()> {
        self.scan(api::METHOD_LOGS_VISIT_REVERSE, visitor)
    }

    /// Bind a logger to the host-selected identity. This operation uses
    /// the same writer without modifying the global factory.
    pub fn logger(&self, owner: &str) -> Result<Logger> {
        let config = json!({"owner":owner}).to_string();
        let mut endpoint = Endpoint::open_shared(api::DOMAIN_LOGS, config.as_bytes(), &[&self.0])?;
        Ok(Logger(endpoint.share(api::SHARE_LOGS_LOGGER)?))
    }

    /// Permanently route process-wide diagnostic loggers to this store.
    pub fn install_factory(&self) -> Result<()> {
        query(self.endpoint()?, api::METHOD_LOGS_FACTORY_STORE)
    }

    /// Start the process-wide collector in this store's directory.
    pub fn start_diagnostics(&self) -> Result<Value> {
        query(self.endpoint()?, api::METHOD_LOGS_DIAGNOSTICS_START)
    }
}

/// Owner-bound SDK logger. Pass any serializable SDK Diagnostic to
/// [Logger::record], including a failure or warning with its audit ID.
#[derive(Clone, Debug)]
pub struct Logger(Shared);

impl Logger {
    pub fn record(&self, event: &impl Serialize) -> Result<()> {
        Endpoint::open_shared(api::DOMAIN_LOGS, b"", &[&self.0])?
            .call_json(api::METHOD_LOGS_RECORD, event)
    }

    pub fn log(&self, level: &str, message: &str) -> Result<()> {
        self.record(&json!({"level":level,"message":message}))
    }

    /// Have the SDK supply the default feature-warning operation and action.
    pub fn log_warning(&self, warning: &str, reason: &str, outcome: &str) -> Result<()> {
        self.record(&json!({"warning":warning,"reason":reason,"outcome":outcome}))
    }

    pub fn trace(&self, message: &str) -> Result<()> {
        self.log("Trace", message)
    }
    pub fn debug(&self, message: &str) -> Result<()> {
        self.log("Debug", message)
    }
    pub fn info(&self, message: &str) -> Result<()> {
        self.log("Info", message)
    }
    pub fn warn(&self, message: &str) -> Result<()> {
        self.log("Warn", message)
    }
    pub fn error(&self, message: &str) -> Result<()> {
        self.log("Error", message)
    }
    pub fn fatal(&self, message: &str) -> Result<()> {
        self.log("Fatal", message)
    }
}

/// Bind a process-wide factory logger. The SDK validates the owner.
pub fn diagnostic_logger(owner: &str) -> Result<Logger> {
    Ok(Logger(
        open(&json!({"owner":owner}))?.share(api::SHARE_LOGS_LOGGER)?,
    ))
}

/// Bind a factory sink for a host adapter that has already attributed each
/// event to this owner in the SDK trace. Use [diagnostic_logger] otherwise.
pub fn forwarded_diagnostic_logger(owner: &str) -> Result<Logger> {
    Ok(Logger(
        open(&json!({"owner":owner}))?.share(api::SHARE_LOGS_FORWARDED_LOGGER)?,
    ))
}

/// Keep this thread-affine registration alive through plugin shutdown.
/// Dropping it retires the callback. The SDK accepts a single factory
/// installation for the life of the process.
#[must_use]
pub struct DiagnosticFactory(Endpoint);

impl DiagnosticFactory {
    /// Shut down the sink explicitly and report any close error.
    pub fn close(mut self) -> Result<()> {
        self.0.close()
    }
}

/// Install a host callback for owner-bound SDK diagnostics. The sink may run
/// concurrently on multiple threads and receives the original diagnostic.
pub fn set_diagnostic_factory(
    sink: impl Fn(&str, &Value) -> Result<()> + Send + Sync + 'static,
) -> Result<DiagnosticFactory> {
    #[derive(Deserialize)]
    struct Event {
        owner: String,
        diagnostic: Value,
    }
    let mut endpoint = Endpoint::open_with(api::DOMAIN_LOGS, b"", move |name, input| {
        if name != "logs.record" {
            return Err(Error::invalid("unexpected diagnostic callback"));
        }
        let event: Event = decode(input)?;
        sink(&event.owner, &event.diagnostic)?;
        Ok(Vec::new())
    })?;
    endpoint.call(api::METHOD_LOGS_FACTORY_PEER, b"")?;
    Ok(DiagnosticFactory(endpoint))
}

impl LogStore {
    fn scan(
        &self,
        method: &str,
        mut visitor: impl FnMut(StoredLog) -> io::Result<bool>,
    ) -> io::Result<()> {
        let mut failed = None;
        let result = crate::scoped::with_peer(
            |name, input| {
                if name != "logs.visit" {
                    return Err(Error::invalid("unexpected log visitor callback"));
                }
                match visitor(decode(input)?) {
                    Ok(true) => Ok(b"true".to_vec()),
                    Ok(false) => Ok(b"false".to_vec()),
                    Err(error) => {
                        failed = Some(error);
                        Err(Error::new(STREAMING_FAILED as i32, "log visitor failed"))
                    }
                }
            },
            |peer| {
                let endpoint = Endpoint::open_shared_with(api::DOMAIN_LOGS, b"", &[&self.0], peer)?;
                query::<u64>(endpoint, method)
            },
        );
        if let Some(error) = failed {
            return Err(error);
        }
        result.map(|_| ()).map_err(io::Error::other)
    }
}
