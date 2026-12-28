//! Administrative endpoints for trusted application code. Never lend these handles to plugins.
#[cfg(feature = "host-managers")]
mod administration;
#[cfg(feature = "host-managers")]
mod operations;
#[cfg(feature = "host-managers")]
use administration::{Host, settings};
#[cfg(feature = "host-managers")]
mod update;
#[cfg(feature = "client-managers")]
mod viewer;
#[cfg(feature = "client-managers")]
use viewer::Client;

use crate::common::*;
#[cfg(feature = "host-managers")]
use host::settings::{Error as SettingsError, PeerEdits, Schema, Values};
use serde::Deserialize;
use serde_json::json;
use std::path::PathBuf;
#[cfg(feature = "client-managers")]
use streaming_client_plugins::{Manager as Viewer, Paths, Problem};
#[cfg(feature = "host-managers")]
use streaming_host_plugins::{
    Manager,
    queue::{Action, Inventory, Mode, PackageUpdates},
    updates::Package,
};

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Config {
    #[cfg(feature = "host-managers")]
    Operations,
    #[cfg(feature = "host-managers")]
    Queue {},
    #[cfg(feature = "host-managers")]
    Host {
        database: Option<PathBuf>,
        inventory: Option<update::Source>,
        #[serde(default)]
        https: bool,
    },
    #[cfg(feature = "client-managers")]
    Client {
        id: Option<String>,
        version: Option<String>,
        private_data: Option<PathBuf>,
        bundled_plugins: Option<PathBuf>,
        #[serde(default)]
        builtins: Vec<viewer::Builtin>,
    },
}

pub fn open(config: &[u8], peer: Option<Peer>) -> Result<Box<dyn Endpoint>> {
    let config = parse(config)?;
    #[cfg(feature = "host-managers")]
    if !matches!(config, Config::Queue {}) && shared::<PackageUpdates>().is_some() {
        return Err(Error::invalid("expected a queue endpoint"));
    }
    match config {
        #[cfg(feature = "host-managers")]
        Config::Queue {} => administration::open_queue(),
        #[cfg(feature = "host-managers")]
        Config::Operations => operations::Operations::import(peer),
        #[cfg(feature = "host-managers")]
        Config::Host {
            database,
            inventory,
            https,
        } => {
            let manager = match (
                database,
                shared::<Manager>(),
                shared::<streaming_host_plugins::Database>(),
            ) {
                (Some(path), None, None) if !path.as_os_str().is_empty() => {
                    Manager::open(&path).map_err(Error::failed)?
                }
                (None, Some(manager), None) => (*manager).clone(),
                (None, None, Some(db)) => Manager::new((*db).clone()),
                _ => {
                    return Err(Error::invalid(
                        "supply a database path or one host manager or database capability",
                    ));
                }
            };
            if https && inventory.is_none() {
                return Err(Error::invalid("missing HTTPS queue inventory"));
            }
            let queue = inventory
                .map(|source| update::queue(&manager, source, https, peer.clone()))
                .transpose()?;
            Ok(Box::new(Host {
                manager,
                queue,
                operations: operations::Operations::new(peer),
            }))
        }
        #[cfg(feature = "client-managers")]
        Config::Client {
            id,
            version,
            private_data,
            bundled_plugins,
            builtins,
        } => {
            let (manager, pins) = match (id, version, shared::<(Viewer, Vec<Resource>)>()) {
                (None, None, Some(owner))
                    if private_data.is_none()
                        && bundled_plugins.is_none()
                        && builtins.is_empty() =>
                {
                    (*owner).clone()
                }
                (Some(id), Some(version), None) => {
                    let viewer = Viewer::new(
                        &id,
                        &version,
                        Paths {
                            private_data,
                            bundled_plugins,
                        },
                    )
                    .map_err(Error::failed)?;
                    let viewer = viewer
                        .with_owned_builtins(builtins.into_iter().map(viewer::Builtin::owned))
                        .map_err(Error::invalid)?;
                    (viewer, vec![])
                }
                _ => {
                    return Err(Error::invalid(
                        "supply client identity and paths or one viewer capability",
                    ));
                }
            };
            Ok(Box::new(Client {
                manager,
                pins,
                peer,
            }))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    #[test]
    fn catalog_tracks_the_linked_managers() {
        let table = crate::contract("managers").unwrap();
        let advertised = |name| {
            table
                .lines()
                .any(|row| row.split('\t').next() == Some(name))
        };
        for method in [
            "catalog",
            "operation.open",
            "updates.status",
            "@share.manager",
        ] {
            assert_eq!(advertised(method), cfg!(feature = "host-managers"));
        }
        for method in ["identity", "state", "run_command", "@share.viewer"] {
            assert_eq!(advertised(method), cfg!(feature = "client-managers"));
        }
    }

    fn invoke(m: &mut dyn Endpoint, method: &str, v: Value) -> Result<Value> {
        parse(&m.call(method, &json(v)?)?)
    }

    #[cfg(feature = "host-managers")]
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

    #[cfg(feature = "client-managers")]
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

    #[cfg(feature = "host-managers")]
    #[test]
    fn dispatches_real_decorators_and_replacement() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let config = json(json!({"kind":"host","database":dir.path().join("db")}))?;
        let peer = Peer::new(|method, input| {
            let mut output = input.to_vec();
            output.push(match method {
                "operation.capture.owner" if input.first() == Some(&9) => {
                    return Err(Error::invalid("private implementation detail"));
                }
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
        let err = m.call("operation.call", &[9]).unwrap_err();
        assert!(!err.message.contains("private implementation detail"));
        let last = invoke(m, "operation.last", Value::Null)?;
        assert_eq!(last["cause_code"], 1);
        assert!(last["decision"]["explanation"].is_object());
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

#[cfg(test)]
#[path = "managers/tests.rs"]
mod additional_tests;
