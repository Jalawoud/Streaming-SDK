//! Administrative endpoints for trusted application code. Never lend these handles to plugins.
mod operations;

use crate::common::*;
use host::settings::{Error as SettingsError, PeerEdits, Schema, Values};
use serde::Deserialize;
use serde_json::json;
use std::path::PathBuf;
use streaming_host_plugins::{
    Manager,
    queue::{Action, Inventory, Mode, PackageUpdates},
    updates::Package,
};
use streaming_plugins::{Manager as Viewer, Paths, Problem};

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Config {
    Host {
        database: PathBuf,
        inventory: Option<PathBuf>,
    },
    Client {
        id: String,
        version: String,
        private_data: Option<PathBuf>,
        bundled_plugins: Option<PathBuf>,
    },
}

pub fn open(config: &[u8], peer: Option<Peer>) -> Result<Box<dyn Endpoint>> {
    match parse(config)? {
        Config::Host {
            database,
            inventory,
        } => {
            if database.as_os_str().is_empty() {
                return Err(Error::invalid("missing host database path"));
            }
            let manager = Manager::open(&database).map_err(Error::failed)?;
            let queue = inventory
                .as_ref()
                .map(|path| manager.updates(Inventory::from_config(path)?))
                .transpose()
                .map_err(Error::failed)?;
            Ok(Box::new(Host {
                manager,
                queue,
                operations: operations::Operations::new(peer),
            }))
        }
        Config::Client {
            id,
            version,
            private_data,
            bundled_plugins,
        } => {
            let viewer = Viewer::new(
                &id,
                &version,
                Paths {
                    private_data,
                    bundled_plugins,
                },
            )
            .map_err(Error::failed)?;
            Ok(Box::new(viewer))
        }
    }
}

impl Endpoint for Viewer {
    fn call(&mut self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        let args: Vec<String> = match method {
            "state" => vec!["state".into()],
            "request" => parse(input)?,
            "module" => {
                let (action, id): (String, String) = parse(input)?;
                return json(self.module(&action, &id).map_err(Error::failed)?);
            }
            "module_updater" => {
                let (action, arg): (String, Option<String>) = parse(input)?;
                return json(
                    self.module_updater(&action, arg.as_deref())
                        .map_err(Error::failed)?,
                );
            }
            "selected" => {
                let slot = streaming_plugins::Slot::from_contract(&parse::<String>(input)?)
                    .ok_or_else(|| Error::invalid("unknown plugin contract"))?;
                return json(self.selected(slot).map_err(Error::failed)?);
            }
            "managed" => {
                use streaming_plugins::Filter;
                let (selection, active) = self.managed(parse(input)?).map_err(Error::failed)?;
                let filter = selection.filter.map(|filter| match filter {
                    Filter::Grayscale => json!({"kind":"grayscale"}),
                    Filter::Signed(id, lut) => json!({"kind":"signed","id":id,
                        "eight": &lut.video_table(false)[..256], "ten":&lut.video_table(true)[..]}),
                });
                let pad = selection.pad.map(|(id, map)| {
                    let destinations =
                        [0, 1, 2, 3].map(|i| map.apply(1 << (12 + i)).trailing_zeros() - 12);
                    json!({"id":id,"destinations":destinations})
                });
                return json(json!({"active":active,"filter":filter,"pad":pad}));
            }
            _ => return Err(Error::unsupported()),
        };
        if !(1..=4).contains(&args.len())
            || args
                .iter()
                .any(|arg| arg.len() > 16 * 1024 || arg.contains('\0'))
        {
            return Err(Error::invalid("invalid plugin arguments"));
        }
        self.request(&args.iter().map(String::as_str).collect::<Vec<_>>())
            .map_err(|error| {
                let code = error
                    .downcast_ref::<Problem>()
                    .map_or("failed", |p| p.code());
                Error::failed(format!("{code}: {error}"))
            })
    }
}

struct Host {
    operations: operations::Operations,
    queue: Option<PackageUpdates>,
    manager: Manager,
}

fn settings(error: SettingsError) -> Error {
    use SettingsError::*;
    let code = match error {
        InvalidSchema => "invalid_schema",
        InvalidValue => "invalid_value",
        AlreadyRegistered => "already_registered",
        UnknownPlugin => "unknown_plugin",
        Conflict => "conflict",
        LimitExceeded => "limit_exceeded",
        Unavailable => "unavailable",
    };
    Error::failed(format!("{code}: {error}"))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Register {
    id: String,
    schema: Schema,
    #[serde(default)]
    peer_edits: PeerEdits,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Save {
    id: String,
    revision: u64,
    values: Values,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Enable {
    id: String,
    revision: u64,
    enabled: bool,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    action: Action,
    id: Option<String>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Policy {
    revision: u64,
    mode: Mode,
}

impl Host {
    fn queue(&self) -> Result<&PackageUpdates> {
        self.queue
            .as_ref()
            .ok_or_else(|| Error::invalid("missing update inventory"))
    }
}

impl Endpoint for Host {
    fn call(&mut self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        if method == "operation.call" {
            return self.operations.call(&self.manager, method, input);
        }
        if input.len() > host::state::MAX_VALUE_BYTES {
            return Err(settings(SettingsError::LimitExceeded));
        }
        let m = &self.manager;
        match method {
            "register_builtin" => {
                let Register {
                    id,
                    schema,
                    peer_edits,
                } = parse(input)?;
                m.register_builtin_with_peer_edits(&id, schema, peer_edits)
                    .map_err(settings)?;
                json(())
            }
            "catalog" => json(m.catalog().map_err(settings)?),
            "entry" => json(m.entry(&parse::<String>(input)?).map_err(settings)?),
            "snapshot" => json(m.snapshot(&parse::<String>(input)?).map_err(settings)?),
            "save" => {
                let Save {
                    id,
                    revision,
                    values,
                } = parse(input)?;
                json(m.save(&id, revision, values).map_err(settings)?)
            }
            "set_enabled" => {
                let Enable {
                    id,
                    revision,
                    enabled,
                } = parse(input)?;
                json(m.set_enabled(&id, revision, enabled).map_err(settings)?)
            }
            "updates.status" => json(self.queue()?.status().map_err(Error::failed)?),
            "updates.tick" => {
                let q = self.queue()?;
                q.tick();
                json(q.status().map_err(Error::failed)?)
            }
            "updates.request" => {
                let Request { action, id } = parse(input)?;
                json(
                    self.queue()?
                        .request(action, id.as_deref())
                        .map_err(Error::failed)?,
                )
            }
            "updates.set_mode" => {
                let Policy { revision, mode } = parse(input)?;
                json(self.queue()?.save(revision, mode).map_err(Error::failed)?)
            }
            "installed_bundle" => {
                #[derive(Deserialize)]
                #[serde(deny_unknown_fields)]
                struct Bundle {
                    id: String,
                    config: PathBuf,
                }
                let Bundle { id, config } = parse(input)?;
                let package = Package::bundle_named(&id, &config).map_err(Error::failed)?;
                json(package.installed_bundle().map_err(Error::failed)?)
            }
            _ => self.operations.call(m, method, input),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    fn invoke(m: &mut dyn Endpoint, method: &str, v: Value) -> Result<Value> {
        parse(&m.call(method, &json(v)?)?)
    }

    #[test]
    fn settings_survive_reopen_and_reject_stale_edits() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let config = json(json!({"kind":"host","database":dir.path().join("db")}))?;
        let definition = json!({"id":"linked.gain","schema":{"title":"Gain","fields":[
            {"key":"gain","label":"Gain","kind":"integer","default":1,"min":1,"max":4}],
            "components":[{"kind":"field","key":"gain"}]}});
        let mut manager = open(&config, None)?;
        invoke(&mut *manager, "register_builtin", definition.clone())?;
        let snapshot = invoke(&mut *manager, "snapshot", json!("linked.gain"))?;
        let update =
            json!({"id":"linked.gain","revision":snapshot["revision"],"values":{"gain":3}});
        let saved = invoke(&mut *manager, "save", update.clone())?;
        assert_eq!(saved["values"]["gain"], 3);
        assert!(
            invoke(&mut *manager, "save", update)
                .unwrap_err()
                .message
                .starts_with("conflict:")
        );
        drop(manager);
        let mut manager = open(&config, None)?;
        invoke(&mut *manager, "register_builtin", definition)?;
        let snapshot = invoke(&mut *manager, "snapshot", json!("linked.gain"))?;
        assert_eq!(snapshot["values"]["gain"], 3);
        assert!(manager.call("updates.tick", b"").is_err());
        Ok(())
    }

    #[test]
    fn client_uses_manager_protocol() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let config = json(
            json!({"kind":"client","private_data":dir.path(),"bundled_plugins":dir.path(),
            "id":"org.example.viewer","version":"1.2.3"}),
        )?;
        let mut manager = open(&config, None)?;
        let state = invoke(&mut *manager, "state", Value::Null)?;
        assert!(state["state"].is_object());
        assert_eq!(
            invoke(&mut *manager, "request", json!(["state"]))?["state"],
            state["state"]
        );
        assert_eq!(
            invoke(&mut *manager, "managed", json!(false))?,
            json!({"active":[],"filter":null,"pad":null})
        );
        assert_eq!(
            invoke(&mut *manager, "selected", json!("video-filter/1"))?,
            0
        );
        assert!(manager.call("request", b"[]").is_err());
        assert!(manager.call("catalog", b"").is_err());
        Ok(())
    }

    #[test]
    fn dispatches_real_decorators_and_replacement() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let config = json(json!({"kind":"host","database":dir.path().join("db")}))?;
        let peer = Peer::new(|method, input| {
            let mut output = input.to_vec();
            output.push(match method {
                "operation.capture.owner" => 1,
                "operation.alternate.replace" => 2,
                "operation.transform.before" => 3,
                "operation.transform.after" => 4,
                "operation.transform.open" | "operation.alternate.open" => {
                    let request: Value = parse(input)?;
                    assert_eq!(request["session"], "test");
                    return Ok(vec![]);
                }
                _ => return Err(Error::unsupported()),
            });
            Ok(output)
        });
        let mut manager = open(&config, Some(peer))?;
        let m = &mut *manager;
        invoke(
            m,
            "operation.register",
            json!({"id":"capture","title":"Capture","plugins":[
                {"id":"transform","title":"Transform","before":true,"after":true},
                {"id":"alternate","title":"Alternate","replace":true}
            ]}),
        )?;
        let settings = invoke(m, "snapshot", json!("transform"))?;
        invoke(
            m,
            "set_enabled",
            json!({"id":"transform","revision":settings["revision"],"enabled":true}),
        )?;
        let session = json!({"id":"capture","session":"test"});
        invoke(m, "operation.open", session.clone())?;
        assert_eq!(m.call("operation.call", &[0])?, vec![0, 3, 1, 4]);
        let settings = invoke(m, "snapshot", json!("capture"))?;
        invoke(
            m,
            "operation.select",
            json!({"id":"capture","revision":settings["revision"],"provider":"alternate"}),
        )?;
        assert_eq!(m.call("operation.call", &[5])?, vec![5, 3, 1, 4]);
        m.call("operation.close", b"")?;
        assert!(m.call("operation.call", &[0]).is_err());
        invoke(m, "operation.open", session)?;
        assert_eq!(m.call("operation.call", &[5])?, vec![5, 3, 2, 4]);
        Ok(())
    }
}
