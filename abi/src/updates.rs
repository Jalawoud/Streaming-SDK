//! Application-owned core release channels. Never lend this endpoint to a worker
//! or forward publisher-controlled descriptors or paths to it.
use crate::common::*;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{collections::BTreeSet, fs::File, path::PathBuf, sync::Arc};
use streaming_updates::{self as sdk, components, updater};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    package_root: Option<PathBuf>,
    #[serde(default)]
    modules: Vec<Descriptor>,
}

#[derive(Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Check {
    Library,
    Peer,
    LibraryAndPeer,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Descriptor {
    id: String,
    contract: String,
    bundled: String,
    target: String,
    limit: usize,
    validate: Check,
}

impl Descriptor {
    fn module(&self) -> sdk::Module<'_> {
        sdk::Module {
            id: &self.id,
            contract: &self.contract,
            bundled: &self.bundled,
            target: &self.target,
            limit: self.limit,
            validate: match self.validate {
                Check::Library | Check::LibraryAndPeer => sdk::library_format,
                // Arbitrary packages require the scoped application check.
                Check::Peer => |data| {
                    if data.is_empty() {
                        return Err("empty application module".into());
                    }
                    Ok(())
                },
            },
        }
    }
}

#[cfg(feature = "client-managers")]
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

/// A first-party provider supplies a fixed descriptor and a trusted resolver.
/// The validator may depend on the action, for example staging a managed seat
/// only on update or tick. No wire input can call that validator directly.
pub(crate) struct ModuleGrant {
    initial: sdk::Module<'static>,
    app: &'static str,
    resolve: fn(&str) -> sdk::Result<sdk::Module<'static>>,
}

impl ModuleGrant {
    #[cfg(any(test, feature = "host-console", feature = "client-modules"))]
    pub(crate) fn share(
        name: &'static str,
        app: &'static str,
        resolve: fn(&str) -> sdk::Result<sdk::Module<'static>>,
    ) -> Result<Shared> {
        let initial = backend(resolve("status"))?;
        initial.check_descriptor().map_err(Error::invalid)?;
        if initial.id != name || !matches!(app, "host" | "client") {
            return Err(Error::invalid("invalid application module grant"));
        }
        Ok(Shared::collection(Self {
            initial,
            app,
            resolve,
        }))
    }

    fn module(&self, action: &str) -> Result<sdk::Module<'static>> {
        // Recheck machine eligibility each time. Metadata cannot change
        // between authorizing a grant and using it on another thread.
        let m = (self.resolve)(action).map_err(|_| Error::failed("module grant unavailable"))?;
        let p = &self.initial;
        if (m.id, m.contract, m.bundled, m.target, m.limit)
            != (p.id, p.contract, p.bundled, p.target, p.limit)
        {
            return Err(Error::failed("changed module grant"));
        }
        Ok(m)
    }
}

struct Updates {
    root: Option<PathBuf>,
    components: Vec<components::Component>,
    grants: Vec<Arc<ModuleGrant>>,
    modules: Vec<Descriptor>,
    peer: Option<Peer>,
}

fn backend<T>(result: sdk::Result<T>) -> Result<T> {
    result.map_err(|_| Error::failed("core module operation failed"))
}

fn register(path: PathBuf, channels: Value) -> Result<Vec<u8>> {
    updater::register_channels(&channels.to_string(), path)
        .map_err(|_| Error::failed("invalid or already registered release channels"))?;
    json(true)
}

pub fn open(config: &[u8], peer: Option<Peer>) -> Result<Box<dyn Endpoint>> {
    let Config {
        package_root: root,
        modules,
    } = parse(config)?;
    let components = match &root {
        Some(path) if path.is_absolute() => backend(components::inventory(path))?,
        Some(_) => return Err(Error::invalid("package_root must be absolute")),
        None => Vec::new(),
    };

    if modules.iter().any(|m| m.validate != Check::Library) && peer.is_none() {
        return Err(Error::invalid(
            "application module requires a trusted validator",
        ));
    }
    let grants = shared_many::<ModuleGrant>();
    if let Some(first) = grants.first()
        && grants.iter().any(|g| g.app != first.app)
    {
        return Err(Error::invalid("mixed client and host update grants"));
    }
    let updates = Updates {
        grants,
        root,
        components,
        modules,
        peer,
    };
    let mut ids = BTreeSet::new();
    for module in updates.inventory("status")? {
        module.check_descriptor().map_err(Error::invalid)?;
        if !ids.insert(module.id) {
            return Err(Error::invalid("duplicate module in application inventory"));
        }
    }
    Ok(Box::new(updates))
}

fn metadata(file: &sdk::Installed) -> Value {
    json!({"version":file.version,"path":file.path,"size":file.bytes.len()})
}

impl Updates {
    fn local_modules(&self) -> impl Iterator<Item = sdk::Module<'_>> {
        self.components
            .iter()
            .map(components::Component::module)
            .chain(self.modules.iter().map(Descriptor::module))
    }

    fn inventory(&self, action: &str) -> Result<Vec<sdk::Module<'_>>> {
        self.local_modules()
            .map(Ok)
            .chain(self.grants.iter().map(|g| g.module(action)))
            .collect()
    }

    fn module(&self, id: &str, action: &str) -> Result<sdk::Module<'_>> {
        if let Some(grant) = self.grants.iter().find(|g| g.initial.id == id) {
            return grant.module(action);
        }
        self.local_module(id)
    }

    fn local_module(&self, id: &str) -> Result<sdk::Module<'_>> {
        self.local_modules()
            .find(|m| m.id == id)
            .ok_or_else(|| Error::invalid("unknown application module"))
    }

    fn custom(&self, id: &str) -> bool {
        self.modules
            .iter()
            .any(|m| m.id == id && m.validate != Check::Library)
    }

    fn validate(&self, module: &sdk::Module, data: &[u8]) -> sdk::Result<()> {
        if self.custom(module.id) {
            let peer = self.peer.as_ref().ok_or("missing validator")?;
            let reply = peer.invoke(&format!("updates.validate.{}", module.id), data)?;
            if !parse::<bool>(&reply)? {
                return Err("application rejected module".into());
            }
        }
        Ok(())
    }

    fn prepare(&self, id: &str) -> Result<Vec<u8>> {
        let component = self
            .components
            .iter()
            .find(|c| c.module().id == id)
            .ok_or_else(|| Error::invalid("unknown package component"))?;
        let root = self
            .root
            .as_ref()
            .ok_or_else(|| Error::invalid("missing package root"))?;
        let lock = File::open(root.join("components.json"))
            .map_err(|_| Error::failed("missing inventory"))?;
        lock.try_lock().map_err(|_| Error::failed("package busy"))?;
        backend(component.prepare(root))?;
        json(())
    }

    fn selection(&self, method: &str, id: &str) -> Result<Vec<u8>> {
        // An updater grant does not convey access to raw installed packages.
        let module = self.local_module(id)?;
        let member = matches!(method, "member" | "member_bytes");
        let raw = matches!(method, "selected_bytes" | "member_bytes");
        if member && !self.custom(id) {
            return Err(Error::invalid(
                "members require an application-validated package",
            ));
        }
        let selected = if self.custom(id) {
            sdk::selected_with(&module, Some(&|m, b| self.validate(m, b)))
        } else {
            sdk::selected(&module)
        };
        let Some(mut file) = backend(selected)? else {
            return if raw { Ok(Vec::new()) } else { json(()) };
        };
        if member {
            let peer = self
                .peer
                .as_ref()
                .ok_or_else(|| Error::failed("missing extractor"))?;
            let data = peer
                .invoke(&format!("updates.member.{id}"), &file.bytes)
                .map_err(|_| Error::failed("application extraction failed"))?;
            file = backend(file.member(&data))?;
        }
        if raw {
            Ok(file.bytes)
        } else {
            json(metadata(&file))
        }
    }

    fn execute(&self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        let Action { id, action } = parse(input)?;
        if !matches!(action.as_str(), "status" | "check" | "update" | "rollback") {
            return Err(Error::invalid("invalid module action"));
        }
        let module = self.module(&id, &action)?;
        if method == "command" && !self.custom(&id) {
            backend(sdk::command(&module, &action))?;
            return json(());
        }
        let outcome = backend(if self.custom(&id) {
            sdk::execute_with(&module, &action, Some(&|m, b| self.validate(m, b)))
        } else {
            sdk::execute(&module, &action)
        })?;
        if method == "command" {
            println!("{outcome}");
            json(())
        } else {
            json(outcome)
        }
    }
}

impl Endpoint for Updates {
    fn call(&mut self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        match method {
            #[cfg(feature = "client-managers")]
            "register_client" => {
                if std::env::var_os("STREAMING_MODULES").is_some() {
                    return json(false);
                }
                let ClientRegistration {
                    id,
                    private_data,
                    channels,
                } = parse(input)?;
                let paths = streaming_client_plugins::Paths {
                    private_data,
                    ..Default::default()
                };
                let profile = streaming_client_plugins::storage::ensure_plugin_root(&paths, &id)
                    .map_err(|_| Error::failed("could not initialize private client storage"))?;
                register(profile.with_file_name("module-channels.json"), channels)
            }
            "register_channels" => {
                if std::env::var_os("STREAMING_MODULES").is_some() {
                    return json(false);
                }
                let Registration { path, channels } = parse(input)?;
                register(path, channels)
            }
            "target" => json(sdk::TARGET),
            "sources_enabled" => json(sdk::sources_enabled()),
            "library_format" => {
                sdk::library_format(input).map_err(Error::invalid)?;
                json(())
            }

            "inventory" => {
                let inventory = self.inventory("status")?.into_iter().map(|m| {
                    json!({
                        "id":m.id,"contract":m.contract,"target":m.target,
                        "bundled":m.bundled,"limit":m.limit
                    })
                });
                json(inventory.collect::<Vec<_>>())
            }
            "describe" => {
                sdk::describe(&self.module(&parse::<String>(input)?, "status")?);
                json(())
            }
            "configured" => {
                let module = self.module(&parse::<String>(input)?, "status")?;
                json(backend(sdk::configured(&module))?)
            }
            "selected" | "selected_bytes" | "member" | "member_bytes" => {
                self.selection(method, &parse::<String>(input)?)
            }
            "prepare" => self.prepare(&parse::<String>(input)?),
            "execute" | "command" => self.execute(method, input),
            "run" => {
                let Run {
                    app,
                    action,
                    argument,
                } = parse(input)?;
                if self.grants.iter().any(|g| g.app != app) {
                    return Err(Error::invalid("wrong application for update grant"));
                }
                if !matches!(
                    action.as_str(),
                    "status" | "check" | "update" | "rollback" | "tick" | "policy" | "channel"
                ) {
                    return Err(Error::invalid("invalid scheduler action"));
                }
                let modules = self.inventory(&action)?;
                let result = if self.modules.iter().any(|m| m.validate != Check::Library) {
                    updater::run_with(
                        &app,
                        &modules,
                        &action,
                        argument.as_deref(),
                        Some(&|m, b| self.validate(m, b)),
                    )
                } else {
                    updater::run(&app, &modules, &action, argument.as_deref())
                };
                json(backend(result)?)
            }
            _ => Err(Error::unsupported()),
        }
    }
}

#[cfg(test)]
mod tests;
