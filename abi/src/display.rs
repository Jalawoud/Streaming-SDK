//! A display handle pins one SDK settings selection for its entire lifetime.
use crate::common::*;
use host::settings::Snapshot;
use serde::Deserialize;
use serde_json::json as object;
use streaming_host_display_engine as engine;
use streaming_host_virtual_screen::{VirtualScreenSource, settings};

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
use linux::{Process, Runtime};
#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows::{Process, Runtime};
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
use macos::Runtime;
#[cfg(any(windows, target_os = "macos", target_os = "linux"))]
mod trusted;
#[cfg(any(windows, target_os = "macos", target_os = "linux"))]
use trusted::Gate;
#[cfg(any(windows, target_os = "linux"))]
use trusted::confirmed;
#[cfg(test)]
mod tests;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    #[cfg(any(target_os = "linux", windows))]
    process: Option<Process>,
    source: Option<Snapshot>,
    #[cfg(any(windows, target_os = "macos", target_os = "linux"))]
    #[serde(default)]
    diagnostics: bool,
    #[cfg(any(windows, target_os = "macos", target_os = "linux"))]
    #[serde(default)]
    watch_cancel: bool,
}

struct Display {
    #[cfg(any(target_os = "linux", windows))]
    process: Option<Process>,
    source: VirtualScreenSource,
    #[cfg(any(windows, target_os = "macos", target_os = "linux"))]
    runtime: Runtime,
}

pub fn open(config: &[u8], peer: Option<Peer>) -> Result<Box<dyn Endpoint>> {
    let config: Config = parse(config)?;
    let mut snapshot = config.source.unwrap_or(Snapshot {
        revision: 0,
        values: Default::default(),
    });
    let schema = settings::schema();
    schema
        .validate_edits(&snapshot.values)
        .map_err(Error::invalid)?;
    snapshot.values = schema
        .effective_values(&snapshot.values)
        .map_err(Error::invalid)?;
    let source = settings::selected_source(&snapshot).map_err(Error::invalid)?;
    #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
    let _ = peer;
    Ok(Box::new(Display {
        #[cfg(any(target_os = "linux", windows))]
        process: config.process,
        source,
        #[cfg(any(windows, target_os = "macos", target_os = "linux"))]
        runtime: Runtime::new(Gate::new(peer, config.diagnostics, config.watch_cancel)?),
    }))
}

fn empty(input: &[u8]) -> Result<()> {
    if !input.is_empty() {
        return Err(Error::invalid("expected empty display input"));
    }
    Ok(())
}

impl Display {
    fn selection(&self) -> serde_json::Value {
        object!({"card":self.source.card,"connector":self.source.connector})
    }
}

impl Endpoint for Display {
    fn call(&mut self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        match method {
            "schema" | "capture.schema" | "capture.driver" | "capture.source" => {
                empty(input)?;
                match method {
                    "schema" => json(engine::schema()),
                    "capture.schema" => json(settings::schema()),
                    "capture.driver" => json(settings::driver_dependency()),
                    _ => json(self.selection()),
                }
            }
            // Resolve platform availability before parsing the active platform's input.
            #[cfg(not(windows))]
            m if m.starts_with("windows.") => Err(Error::unsupported()),
            #[cfg(not(target_os = "macos"))]
            m if m.starts_with("macos.") => Err(Error::unsupported()),
            #[cfg(any(windows, target_os = "macos", target_os = "linux"))]
            _ => self.platform(method, input),
            #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
            _ => Err(Error::unsupported()),
        }
    }
}
