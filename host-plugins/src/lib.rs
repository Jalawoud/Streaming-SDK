#![doc = include_str!("../README.md")]

// Let the private protected-state test reuse the integration enrollment fixture.
#[cfg(all(test, feature = "protected-state", target_os = "linux"))]
extern crate self as streaming_host_plugins;

mod database;
pub mod extensions;
#[cfg(any(target_os = "linux", windows))]
pub mod interfaces;
#[cfg(all(target_os = "macos", feature = "macos-keychain"))]
pub mod keychain;
pub mod logging;
mod module;
#[cfg(target_os = "linux")]
pub mod observers;
pub mod operation;
pub mod permissions;
/// Built-in host credentials and platform provisioning.
#[cfg(feature = "protected-state")]
pub mod protected;
pub mod queue;
#[cfg(any(target_os = "linux", windows))]
pub mod session_config;
mod settings;
pub mod stage;
pub mod updates;
pub use database::{Database, DriverClaim};
#[cfg(any(target_os = "linux", windows))]
pub use module::{ConfiguredPackage, WorkerLaunch, WorkerOperationFailure, media_observers};
pub use module::{
    MAX_MANIFEST_BYTES, VerifiedModule, package_worker, read_regular_file, signing_message,
};
pub use settings::{CatalogEntry, Manager, Manager as PluginSettings, SettingsUpdate};
/// The provider interfaces used by the host and its plugins.
pub use streaming_host_sdk as sdk;
/// Host-only services. Give plugins scoped capabilities from these services.
pub use streaming_host_services as services;

use std::sync::OnceLock;
use streaming_host_sdk::logging::Logger;

type DiagnosticFactory = dyn Fn(&str) -> Logger + Send + Sync;
static DIAGNOSTIC_FACTORY: OnceLock<Box<DiagnosticFactory>> = OnceLock::new();

/// Install the host's process-wide sink before launching plugins.
pub fn set_diagnostic_factory(
    factory: impl Fn(&str) -> Logger + Send + Sync + 'static,
) -> Result<(), &'static str> {
    DIAGNOSTIC_FACTORY
        .set(Box::new(factory))
        .map_err(|_| "plugin diagnostic factory is already installed")
}

/// Bind a diagnostic logger to an identity selected by the host.
pub fn diagnostic_logger(owner: &str) -> Logger {
    match DIAGNOSTIC_FACTORY.get() {
        Some(factory) => factory(owner),
        None => Logger::stderr(owner),
    }
}

mod log_level;

/// Decode a saved log threshold, accepting the conventional names and UI values.
pub fn parse_log_level(value: &serde_json::Value) -> Option<u8> {
    log_level::parse(value)
}

/// Directory used for logs associated with this database.
pub fn log_directory(database: &std::path::Path) -> std::path::PathBuf {
    let mut name = database.as_os_str().to_os_string();
    name.push(".logs");
    name.into()
}

pub type Error = Box<dyn std::error::Error + Send + Sync>;

#[cfg(test)]
mod logging_path_tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn database_filenames_keep_distinct_log_directories() {
        assert_eq!(
            log_directory(Path::new("/tmp/a.logs")),
            Path::new("/tmp/a.logs.logs")
        );
        assert_ne!(
            log_directory(Path::new("/tmp/a.sqlite")),
            log_directory(Path::new("/tmp/a.db"))
        );
    }
}
