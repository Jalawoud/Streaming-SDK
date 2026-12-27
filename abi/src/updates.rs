//! Application-owned core release channels. Never lend this endpoint to a worker
//! or forward publisher-controlled descriptors or paths to it.
use crate::common::*;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{collections::BTreeSet, fs::File, path::PathBuf};
use streaming_updates::{self as sdk, components, updater};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    package_root: Option<PathBuf>,
}

#[cfg(feature = "managers")]
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ClientRegistration {
    id: String,
    private_data: Option<PathBuf>,
    channels: Value,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Registration {
    path: PathBuf,
    channels: Value,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Action {
    id: String,
    action: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Run {
    app: String,
    action: String,
    argument: Option<String>,
}

struct Updates {
    root: Option<PathBuf>,
    components: Vec<components::Component>,
}

fn backend<T>(result: sdk::Result<T>) -> Result<T> {
    result.map_err(|_| Error::failed("core module operation failed"))
}

fn register(path: PathBuf, channels: Value) -> Result<Vec<u8>> {
    updater::register_channels(&channels.to_string(), path)
        .map_err(|_| Error::failed("invalid or already registered release channels"))?;
    json(true)
}

pub fn open(config: &[u8], _: Option<Peer>) -> Result<Box<dyn Endpoint>> {
    let Config { package_root: root } = parse(config)?;
    let components = match &root {
        Some(path) if path.is_absolute() => backend(components::inventory(path))?,
        Some(_) => return Err(Error::invalid("package_root must be absolute")),
        None => Vec::new(),
    };
    let mut ids = BTreeSet::new();
    if !components.iter().all(|c| ids.insert(c.module().id)) {
        return Err(Error::invalid("duplicate module in package"));
    }
    Ok(Box::new(Updates { root, components }))
}

impl Updates {
    fn component(&self, id: &str) -> Result<&components::Component> {
        self.components
            .iter()
            .find(|c| c.module().id == id)
            .ok_or_else(|| Error::invalid("unknown package component"))
    }
}

impl Endpoint for Updates {
    fn call(&mut self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        match method {
            #[cfg(feature = "managers")]
            "register_client" => {
                if std::env::var_os("STREAMING_MODULES").is_some() { return json(false); }
                let ClientRegistration { id, private_data, channels } = parse(input)?;
                let paths = streaming_plugins::Paths { private_data, ..Default::default() };
                let profile = streaming_plugins::storage::ensure_plugin_root(&paths, &id)
                    .map_err(|_| Error::failed("could not initialize private client storage"))?;
                register(profile.with_file_name("module-channels.json"), channels)
            }
            "register_channels" => {
                if std::env::var_os("STREAMING_MODULES").is_some() { return json(false); }
                let Registration { path, channels } = parse(input)?;
                register(path, channels)
            }
            "target" => json(sdk::TARGET),
            "sources_enabled" => json(sdk::sources_enabled()),
            "library_format" => {
                sdk::library_format(input).map_err(Error::invalid)?;
                json(())
            }
            "inventory" => json(self.components.iter().map(|component| {
                let m = component.module();
                json!({"id":m.id,"contract":m.contract,"target":m.target,"bundled":m.bundled,"limit":m.limit})
            }).collect::<Vec<_>>()),
            "configured" | "selected" | "selected_bytes" | "prepare" => {
                let component = self.component(&parse::<String>(input)?)?;
                let module = component.module();
                match method {
                    "configured" => json(backend(sdk::configured(&module))?),
                    "selected" => json(backend(sdk::selected(&module))?
                        .map(|s| json!({"version":s.version,"path":s.path,"size":s.bytes.len()}))),
                    "selected_bytes" => Ok(backend(sdk::selected(&module))?
                        .map(|s| s.bytes).unwrap_or_default()),
                    _ => {
                        let root = self.root.as_ref().ok_or_else(|| Error::invalid("missing package root"))?;
                        let lock = File::open(root.join("components.json")).map_err(|_| Error::failed("missing inventory"))?;
                        lock.try_lock().map_err(|_| Error::failed("package busy"))?;
                        backend(component.prepare(root))?;
                        json(())
                    }
                }
            }
            "execute" => {
                let Action { id, action } = parse(input)?;
                if !matches!(action.as_str(),"status"|"check"|"update"|"rollback") {
                    return Err(Error::invalid("invalid module action"));
                }
                json(backend(sdk::execute(&self.component(&id)?.module(), &action))?)
            }
            "run" => {
                let Run { app, action, argument } = parse(input)?;
                let modules: Vec<_> = self.components.iter().map(|c| c.module()).collect();
                json(backend(updater::run(&app,&modules,&action,argument.as_deref()))?)
            }
            _ => Err(Error::unsupported()),
        }
    }
}

#[cfg(test)]
mod tests;
