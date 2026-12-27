//! State, virtual files and worker settings. No worker API accepts a
//! filesystem path, publisher, owner, or unchecked list of permissions.
use crate::common::*;
use host::{
    interfaces::{self, Requirement, Services},
    settings::{self, PeerEdits, Schema, Values, peer},
    state::{
        self, Change, Check, JsonState, PrivateFiles, ProtectedStateStore, StateError, StateResult,
        StateStore, config::ConfigRecord, worker::WorkerState,
    },
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::{Arc, mpsc::Receiver};

mod broker;
mod worker;

#[derive(Deserialize)]
#[serde(tag = "channel", rename_all = "snake_case", deny_unknown_fields)]
enum Channel {
    Local {},
    Worker {},
    Stdio {},
    Broker {
        #[serde(default)]
        governed: bool,
    },
    #[cfg(any(target_os = "linux", windows))]
    Private {},
    #[cfg(any(target_os = "linux", windows))]
    Settings {},
    #[cfg(feature = "managers")]
    Builtin {
        id: String,
        database: Option<String>,
        #[serde(default)]
        initialize: Vec<Put>,
    },
}

enum Backend {
    Local,
    Stdio(WorkerState),
    #[cfg(any(target_os = "linux", windows))]
    Private(&'static state::worker::StateConnection<state::worker::PrivateChannel>),
    #[cfg(any(target_os = "linux", windows))]
    Settings,
    #[cfg(feature = "managers")]
    Builtin {
        id: String,
        store: Arc<dyn StateStore>,
        manager: streaming_host_plugins::Manager,
    },
}

impl Backend {
    fn store(&self) -> StateResult<&dyn StateStore> {
        match self {
            Self::Stdio(worker) => Ok(worker),
            #[cfg(any(target_os = "linux", windows))]
            Self::Private(connection) => Ok(*connection),
            #[cfg(feature = "managers")]
            Self::Builtin { store, .. } => Ok(store.as_ref()),
            _ => Err(StateError::Unavailable),
        }
    }

    fn secrets(&self) -> Result<&dyn ProtectedStateStore> {
        match self {
            Self::Stdio(worker) => Ok(worker),
            #[cfg(any(target_os = "linux", windows))]
            Self::Private(connection) => Ok(*connection),
            _ => Err(Error::failed(StateError::Unavailable)),
        }
    }

    fn services(&self) -> Result<&dyn Services> {
        match self {
            Self::Stdio(worker) => Ok(worker),
            #[cfg(any(target_os = "linux", windows))]
            Self::Private(connection) => Ok(*connection),
            _ => Err(Error::failed(interfaces::InterfaceError::Unavailable)),
        }
    }

    fn register(&self, schema: Schema, edits: PeerEdits) -> Result<()> {
        schema.validate().map_err(Error::invalid)?;
        match self {
            Self::Stdio(worker) => worker.register_settings_with_peer_edits(schema, edits),
            #[cfg(any(target_os = "linux", windows))]
            Self::Private(_) | Self::Settings => {
                settings::worker::register_with_peer_edits(schema, edits)
            }
            #[cfg(feature = "managers")]
            Self::Builtin { id, manager, .. } => manager
                .register_builtin_with_peer_edits(id, schema, edits)
                .map(drop),
            Self::Local => Err(settings::Error::Unavailable),
        }
        .map_err(Error::failed)
    }

    fn snapshot(&self) -> Result<settings::Snapshot> {
        match self {
            Self::Stdio(worker) => worker.settings_reader().snapshot(),
            #[cfg(any(target_os = "linux", windows))]
            Self::Private(_) | Self::Settings => settings::worker::reader().snapshot(),
            #[cfg(feature = "managers")]
            Self::Builtin { id, manager, .. } => manager.snapshot(id),
            Self::Local => Err(settings::Error::Unavailable),
        }
        .map_err(Error::failed)
    }
}

// ConfigRecord owns a reference-counted store, including when the connection
// itself belongs to the SDK's private worker channel.
impl StateStore for Backend {
    fn get(&self, key: &str) -> StateResult<Option<Vec<u8>>> {
        self.store()?.get(key)
    }
    fn list(&self, prefix: &str) -> StateResult<Vec<String>> {
        self.store()?.list(prefix)
    }
    fn apply(&self, checks: &[Check], changes: &[Change]) -> StateResult<()> {
        self.store()?.apply(checks, changes)
    }
}

#[cfg(feature = "managers")]
fn builtin(id: String, database: Option<String>, initialize: Vec<Put>) -> Result<Backend> {
    use streaming_host_plugins::{Database, Manager};
    let db = match database {
        Some(path) => Database::open(std::path::Path::new(&path)),
        None => Database::in_memory(),
    }
    .map_err(|_| Error::failed("could not open private state database"))?;
    let (_, store) = db
        .initialize_builtin(&id, |_, tx| {
            for record in initialize {
                if tx.get(&record.key)?.is_none() {
                    tx.put(&record.key, &record.value)?;
                }
            }
            Ok(())
        })
        .map_err(|_| Error::failed("builtin initialization failed"))?;
    Ok(Backend::Builtin {
        id,
        store,
        manager: Manager::new(db),
    })
}

struct Record {
    value: ConfigRecord<Value>,
    changes: Receiver<()>,
}

struct State {
    backend: Arc<Backend>,
    temp: PrivateFiles<'static>,
    peer: Option<Peer>,
    record: Option<Record>,
}

pub fn open(config: &[u8], peer: Option<Peer>) -> Result<Box<dyn Endpoint>> {
    let channel = if config
        .iter()
        .filter(|c| !c.is_ascii_whitespace())
        .copied()
        .eq(*b"{}")
    {
        Channel::Local {}
    } else {
        parse(config)?
    };
    let backend = match channel {
        Channel::Broker { governed } => return broker::Host::open(peer, governed),
        Channel::Worker {} => {
            if peer.is_none() {
                return Err(Error::invalid("worker.run requires a callback"));
            }
            return Ok(Box::new(worker::Worker(peer)));
        }
        Channel::Local {} => Backend::Local,
        Channel::Stdio {} => Backend::Stdio(WorkerState::stdio()),
        #[cfg(any(target_os = "linux", windows))]
        Channel::Private {} => Backend::Private(state::worker::private().map_err(Error::failed)?),
        #[cfg(any(target_os = "linux", windows))]
        Channel::Settings {} => Backend::Settings,
        #[cfg(feature = "managers")]
        Channel::Builtin {
            id,
            database,
            initialize,
        } => builtin(id, database, initialize)?,
    };
    Ok(Box::new(State {
        backend: Arc::new(backend),
        temp: PrivateFiles::temporary(),
        peer,
        record: None,
    }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Key {
    key: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Put<T = Vec<u8>> {
    key: String,
    value: T,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Batch {
    checks: Vec<Check>,
    changes: Vec<Change>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Exchange {
    key: String,
    // An explicit null deletes a record. Missing fields must never delete it.
    #[serde(deserialize_with = "Deserialize::deserialize")]
    expected: Option<Vec<u8>>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    value: Option<Vec<u8>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Area {
    Temporary,
    Data,
    Cache,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    area: Area,
    name: Option<String>,
    data: Option<Vec<u8>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Registration {
    schema: Schema,
    #[serde(default)]
    peer_edits: PeerEdits,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Edit {
    interface: String,
    major: u16,
    key: String,
    change: peer::Change<Value>,
}

fn checked<T>(result: StateResult<T>) -> Result<T> {
    result.map_err(|e| match e {
        StateError::InvalidKey | StateError::InvalidValue | StateError::LimitExceeded => {
            Error::invalid(e)
        }
        StateError::Conflict | StateError::Unavailable => Error::failed(e),
    })
}

fn optional(value: Option<Value>) -> Value {
    json!({"present":value.is_some(), "value":value})
}

impl State {
    fn file(&mut self, method: &str, file: File) -> Result<Vec<u8>> {
        match file.area {
            Area::Temporary => Self::file_op(&mut self.temp, method, file),
            Area::Data => {
                Self::file_op(&mut PrivateFiles::data(self.backend.as_ref()), method, file)
            }
            Area::Cache => Self::file_op(
                &mut PrivateFiles::cache(self.backend.as_ref()),
                method,
                file,
            ),
        }
    }
    fn file_op(files: &mut PrivateFiles<'_>, method: &str, file: File) -> Result<Vec<u8>> {
        match (method, file.name, file.data) {
            ("files.read", Some(name), None) => json(checked(files.read(&name))?),
            ("files.write", Some(name), Some(data)) => json(checked(files.write(&name, &data))?),
            ("files.remove", Some(name), None) => json(checked(files.remove(&name))?),
            ("files.list", None, None) => json(checked(files.list())?),
            _ => Err(Error::invalid("invalid file arguments")),
        }
    }

    fn config(&mut self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        if method == "config.bind" {
            let Key { key } = parse(input)?;
            checked(self.backend.store())?;
            let value = checked(ConfigRecord::new(self.backend.clone(), &key))?;
            let changes = value.subscribe();
            self.record = Some(Record { value, changes });
            return json(());
        }
        let record = self
            .record
            .as_ref()
            .ok_or_else(|| Error::invalid("bind a config key first"))?;
        match method {
            "config.changed" => json(record.changes.try_recv().is_ok()),
            "config.snapshot" => {
                let (snapshot, check) = checked(record.value.snapshot_with_check())?;
                json(json!({"revision":snapshot.revision, "value":snapshot.value, "check":check}))
            }
            "config.update" => {
                #[derive(Deserialize)]
                #[serde(deny_unknown_fields)]
                struct Update {
                    revision: Option<u64>,
                    #[serde(default)]
                    checks: Vec<Check>,
                    value: Value,
                }
                let Update {
                    revision,
                    checks,
                    value,
                } = parse(input)?;
                checked(state::validate_batch(&checks, &[]))?;
                let snapshot = checked(
                    record
                        .value
                        .update_with_checks(revision, &checks, |_| Ok(value)),
                )?;
                json(json!({"revision":snapshot.revision, "value":snapshot.value}))
            }
            _ => Err(Error::unsupported()),
        }
    }
}

impl Endpoint for State {
    fn call(&mut self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        let backend = self.backend.as_ref();
        match method {
            "get" => json(checked(backend.get(&parse::<Key>(input)?.key))?),
            "put" => {
                let Put { key, value } = parse::<Put>(input)?;
                json(checked(backend.put(&key, &value))?)
            }
            "delete" => json(checked(backend.delete(&parse::<Key>(input)?.key))?),
            "list" => {
                #[derive(Deserialize)]
                #[serde(deny_unknown_fields)]
                struct List {
                    prefix: String,
                }
                json(checked(backend.list(&parse::<List>(input)?.prefix))?)
            }
            "validate_batch" | "apply" => {
                let Batch { checks, changes } = parse(input)?;
                checked(state::validate_batch(&checks, &changes))?;
                if method == "apply" {
                    checked(backend.apply(&checks, &changes))?;
                }
                json(())
            }
            "json.get" => json(optional(checked(
                backend.get_json(&parse::<Key>(input)?.key),
            )?)),
            "json.put" => {
                let Put { key, value } = parse::<Put<Value>>(input)?;
                json(checked(backend.put_json(&key, &value))?)
            }
            "json.update" => {
                #[derive(Deserialize)]
                #[serde(deny_unknown_fields)]
                struct Update {
                    key: String,
                    #[serde(default)]
                    retries: u8,
                }
                let Update { key, retries } = parse(input)?;
                let peer = self
                    .peer
                    .as_ref()
                    .ok_or_else(|| Error::invalid("json.update requires a transform callback"))?;
                let result = backend.update_json(&key, retries, |previous| {
                    let request = serde_json::to_vec(&optional(previous))
                        .map_err(|_| StateError::InvalidValue)?;
                    let reply = peer
                        .invoke("json.transform", &request)
                        .map_err(|_| StateError::Unavailable)?;
                    serde_json::from_slice(&reply).map_err(|_| StateError::InvalidValue)
                });
                json(checked(result)?)
            }
            "secret.get" => {
                let Key { key } =
                    parse(input).map_err(|_| Error::invalid("invalid protected key"))?;
                json(checked(backend.secrets()?.get_secret(&key))?)
            }
            "secret.exchange" => {
                let Exchange {
                    key,
                    expected,
                    value,
                } = parse(input).map_err(|_| Error::invalid("invalid protected exchange"))?;
                json(checked(backend.secrets()?.compare_exchange_secret(
                    &key,
                    expected.as_deref(),
                    value.as_deref(),
                ))?)
            }
            "files.read" | "files.write" | "files.list" | "files.remove" => {
                self.file(method, parse(input)?)
            }
            #[cfg(any(target_os = "linux", windows))]
            "alias.read" | "alias.write" => {
                #[derive(Deserialize)]
                #[serde(deny_unknown_fields)]
                struct Alias {
                    name: String,
                    data: Option<Vec<u8>>,
                }
                let Alias { name, data } = parse(input)?;
                let Backend::Private(connection) = backend else {
                    return Err(Error::failed(StateError::Unavailable));
                };
                match (method, data) {
                    ("alias.read", None) => json(checked(connection.read_file(&name))?),
                    ("alias.write", Some(data)) => {
                        json(checked(connection.write_file(&name, &data))?)
                    }
                    _ => Err(Error::invalid("invalid alias arguments")),
                }
            }
            "config.bind" | "config.changed" | "config.snapshot" | "config.update" => {
                self.config(method, input)
            }
            "settings.from_fields" => {
                #[derive(Deserialize)]
                #[serde(deny_unknown_fields)]
                struct Fields {
                    title: String,
                    fields: Vec<settings::Field>,
                }
                let Fields { title, fields } = parse(input)?;
                json(Schema::from_fields(title, fields).map_err(Error::invalid)?)
            }
            "settings.validate" => {
                json(parse::<Schema>(input)?.validate().map_err(Error::invalid)?)
            }
            "settings.effective" | "settings.validate_edits" => {
                #[derive(Deserialize)]
                #[serde(deny_unknown_fields)]
                struct Form {
                    schema: Schema,
                    values: Values,
                }
                let Form { schema, values } = parse(input)?;
                schema.validate().map_err(Error::invalid)?;
                if method == "settings.effective" {
                    json(schema.effective_values(&values).map_err(Error::invalid)?)
                } else {
                    json(schema.validate_edits(&values).map_err(Error::invalid)?)
                }
            }
            "settings.register" => {
                let Registration { schema, peer_edits } = parse(input)?;
                json(backend.register(schema, peer_edits)?)
            }
            "settings.snapshot" => json(backend.snapshot()?),
            "settings.peer" => {
                let Edit {
                    interface,
                    major,
                    key,
                    change,
                } = parse(input)?;
                let op = format!("{}{key}", peer::PREFIX);
                peer::field(&op).ok_or_else(|| Error::invalid("invalid setting key"))?;
                let req = Requirement::new(&interface, major, 0);
                let reply: peer::Reply = interfaces::call(backend.services()?, &req, &op, &change)
                    .map_err(Error::failed)?;
                json(reply)
            }
            _ => Err(Error::unsupported()),
        }
    }
}

#[cfg(test)]
mod tests;
