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
mod connection;
pub(crate) mod context;
mod worker;

#[derive(Deserialize)]
#[serde(tag = "channel", rename_all = "snake_case", deny_unknown_fields)]
enum Channel {
    Local {},
    Worker {},
    Reader {},
    #[cfg(all(target_os = "macos", feature = "host-managers"))]
    Keychain {
        id: String,
    },
    #[cfg(feature = "host-managers")]
    Protected {
        local_operator: bool,
    },
    Connection {
        #[serde(default)]
        diagnostics: bool,
    },
    Stdio {},
    Broker {
        #[serde(default)]
        governed: bool,
    },
    #[cfg(any(target_os = "linux", windows))]
    Private {},
    #[cfg(any(target_os = "linux", windows))]
    Settings {},
    #[cfg(feature = "host-managers")]
    Builtin {
        id: String,
        database: Option<String>,
        #[serde(default)]
        initialize: Vec<Put>,
    },
}

enum Backend {
    Local,
    Reader(settings::Reader),
    #[cfg(feature = "host-managers")]
    Protected(Arc<dyn ProtectedStateStore>),
    Connection(state::worker::StateConnection<connection::Transport>),
    Stdio(WorkerState),
    #[cfg(any(target_os = "linux", windows))]
    Private(&'static state::worker::StateConnection<state::worker::PrivateChannel>),
    #[cfg(any(target_os = "linux", windows))]
    Settings,
    #[cfg(feature = "host-managers")]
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
            Self::Connection(connection) => Ok(connection),
            #[cfg(any(target_os = "linux", windows))]
            Self::Private(connection) => Ok(*connection),
            #[cfg(feature = "host-managers")]
            Self::Builtin { store, .. } => Ok(store.as_ref()),
            _ => Err(StateError::Unavailable),
        }
    }

    fn secrets(&self) -> Result<&dyn ProtectedStateStore> {
        match self {
            #[cfg(feature = "host-managers")]
            Self::Protected(store) => Ok(store.as_ref()),
            Self::Stdio(worker) => Ok(worker),
            Self::Connection(connection) => Ok(connection),
            #[cfg(any(target_os = "linux", windows))]
            Self::Private(connection) => Ok(*connection),
            _ => Err(Error::failed(StateError::Unavailable)),
        }
    }

    fn services(&self) -> Result<&dyn Services> {
        match self {
            Self::Stdio(worker) => Ok(worker),
            Self::Connection(connection) => Ok(connection),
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
            #[cfg(feature = "host-managers")]
            Self::Builtin { id, manager, .. } => manager
                .register_builtin_with_peer_edits(id, schema, edits)
                .map(drop),
            #[cfg(feature = "host-managers")]
            Self::Protected(_) => Err(settings::Error::Unavailable),
            Self::Local | Self::Reader(_) | Self::Connection(_) => {
                Err(settings::Error::Unavailable)
            }
        }
        .map_err(Error::failed)
    }

    fn snapshot(&self) -> Result<settings::Snapshot> {
        match self {
            Self::Stdio(worker) => worker.settings_reader().snapshot(),
            #[cfg(any(target_os = "linux", windows))]
            Self::Private(_) | Self::Settings => settings::worker::reader().snapshot(),
            #[cfg(feature = "host-managers")]
            Self::Builtin { id, manager, .. } => manager.snapshot(id),
            Self::Reader(reader) => reader.snapshot(),
            #[cfg(feature = "host-managers")]
            Self::Protected(_) => Err(settings::Error::Unavailable),
            Self::Local | Self::Connection(_) => Err(settings::Error::Unavailable),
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

#[cfg(feature = "host-managers")]
fn builtin(id: String, database: Option<String>, initialize: Vec<Put>) -> Result<Backend> {
    use streaming_host_plugins::{Database, Manager};
    // Only the trusted host chooses the capability. A shared manager
    // carries both the in-memory registration table and its database.
    let manager = match (shared::<Manager>(), shared::<Database>(), database) {
        (Some(manager), None, None) => (*manager).clone(),
        (None, Some(db), None) => Manager::new((*db).clone()),
        (None, None, path) => {
            let db = match path {
                Some(path) => Database::open(std::path::Path::new(&path)),
                None => Database::in_memory(),
            }
            .map_err(|_| Error::failed("could not open private state database"))?;
            Manager::new(db)
        }
        _ => return Err(Error::invalid("select only one state database or manager")),
    };
    let db = manager.database();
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
    Ok(Backend::Builtin { id, store, manager })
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
        #[cfg(all(target_os = "macos", feature = "host-managers"))]
        Channel::Keychain { id } => {
            if shared::<Arc<dyn ProtectedStateStore>>().is_some() {
                return Err(Error::invalid("select only one protected store"));
            }
            Backend::Protected(
                streaming_host_plugins::keychain::open(&id)
                    .map_err(|_| Error::failed("application Keychain unavailable"))?,
            )
        }
        #[cfg(feature = "host-managers")]
        Channel::Protected { local_operator } => {
            if !local_operator {
                return Err(Error::failed(StateError::Unavailable));
            }
            let scoped = shared::<Arc<dyn ProtectedStateStore>>()
                .ok_or_else(|| Error::failed(StateError::Unavailable))?;
            Backend::Protected((*scoped).clone())
        }
        Channel::Stdio {} => Backend::Stdio(WorkerState::stdio()),
        Channel::Reader {} => Backend::Reader(connection::reader(
            peer.clone()
                .ok_or_else(|| Error::invalid("missing settings reader"))?,
        )),
        Channel::Connection { diagnostics } => Backend::Connection(connection::open(
            peer.clone()
                .ok_or_else(|| Error::invalid("missing state transport"))?,
            diagnostics,
        )),
        #[cfg(any(target_os = "linux", windows))]
        Channel::Private {} => Backend::Private(state::worker::private().map_err(Error::failed)?),
        #[cfg(any(target_os = "linux", windows))]
        Channel::Settings {} => Backend::Settings,
        #[cfg(feature = "host-managers")]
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

// Setting<T> requires compile-time static names. Accept runtime strings
// without leaking them and apply the same reserved field and contract checks.
fn grant(interface: String, major: u16, key: String) -> Result<host::privileges::Operation> {
    let operation = format!("{}{key}", peer::PREFIX);
    peer::field(&operation).ok_or_else(|| Error::invalid("invalid setting key"))?;
    Requirement::new(&interface, major, 0)
        .validate_call(&operation, "")
        .map_err(Error::invalid)?;
    Ok(host::privileges::Operation {
        interface,
        major,
        operation,
    })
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

// Opt-in tagging keeps every JSON value (including {"Err":...}) valid
// as an ordinary payload, while allowing a foreign editor to report StateError.
fn transform(peer: &Peer, method: &str, input: &Value, reported: bool) -> StateResult<Value> {
    let payload = serde_json::to_vec(input).map_err(|_| StateError::InvalidValue)?;
    let reply = peer
        .invoke(method, &payload)
        .map_err(|_| StateError::Unavailable)?;
    if reported {
        serde_json::from_slice(&reply).map_err(|_| StateError::InvalidValue)?
    } else {
        serde_json::from_slice(&reply).map_err(|_| StateError::InvalidValue)
    }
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
            "config.edit" => {
                #[derive(Deserialize)]
                #[serde(deny_unknown_fields)]
                struct EditConfig {
                    revision: Option<u64>,
                    #[serde(default)]
                    checks: Vec<Check>,
                    #[serde(default)]
                    reported: bool,
                }
                let EditConfig {
                    revision,
                    checks,
                    reported,
                } = parse(input)?;
                let peer = self
                    .peer
                    .as_ref()
                    .ok_or_else(|| Error::invalid("config.edit requires a callback"))?;
                checked(state::validate_batch(&checks, &[]))?;
                let edit = |value: &Value| transform(peer, "config.transform", value, reported);
                let snapshot = checked(if checks.is_empty() {
                    record.value.update(revision, edit)
                } else {
                    record.value.update_with_checks(revision, &checks, edit)
                })?;
                json(json!({"revision":snapshot.revision,"value":snapshot.value}))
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
            "validate_key" => {
                #[derive(Deserialize)]
                #[serde(deny_unknown_fields)]
                struct Validate {
                    key: String,
                    #[serde(default)]
                    prefix: bool,
                }
                let Validate { key, prefix } = parse(input)?;
                json(checked(state::validate_key(&key, prefix))?)
            }
            "worker.supports_reported_invocation" => {
                let Backend::Stdio(worker) = backend else {
                    return Err(Error::failed(StateError::Unavailable));
                };
                json(worker.supports_reported_invocation())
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
                    #[serde(default)]
                    reported: bool,
                }
                let Update {
                    key,
                    retries,
                    reported,
                } = parse(input)?;
                let peer = self
                    .peer
                    .as_ref()
                    .ok_or_else(|| Error::invalid("json.update requires a transform callback"))?;
                let result = backend.update_json(&key, retries, |previous| {
                    transform(peer, "json.transform", &optional(previous), reported)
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
            "alias.read" | "alias.write" => match backend {
                #[cfg(any(target_os = "linux", windows))]
                Backend::Private(conn) => connection::alias(*conn, method, input),
                Backend::Connection(conn) => connection::alias(conn, method, input),
                _ => Err(Error::failed(StateError::Unavailable)),
            },
            "config.bind" | "config.changed" | "config.snapshot" | "config.update"
            | "config.edit" => self.config(method, input),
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
            "settings.accepts" => {
                #[derive(Deserialize)]
                #[serde(deny_unknown_fields)]
                struct Candidate {
                    field: settings::Field,
                    value: Value,
                }
                let Candidate { field, value } = parse(input)?;
                let schema = Schema::from_fields("Settings", [field]).map_err(Error::invalid)?;
                json(schema.fields[0].kind.accepts_value(&value))
            }
            "settings.default" => {
                let field: settings::Field = parse(input)?;
                let schema = Schema::from_fields("Settings", [field]).map_err(Error::invalid)?;
                json(schema.fields[0].kind.default_value())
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
            "settings.get" => {
                #[derive(Deserialize)]
                #[serde(deny_unknown_fields)]
                struct Get {
                    snapshot: settings::Snapshot,
                    key: String,
                }
                let Get { snapshot, key } = parse(input)?;
                json(snapshot.get::<Value>(&key).map_err(Error::invalid)?)
            }
            "settings.decode" => json(
                parse::<settings::Snapshot>(input)?
                    .decode::<Values>()
                    .map_err(Error::invalid)?,
            ),
            "settings.peer_grant" => {
                #[derive(Deserialize)]
                #[serde(deny_unknown_fields)]
                struct Grant {
                    interface: String,
                    major: u16,
                    key: String,
                }
                let Grant {
                    interface,
                    major,
                    key,
                } = parse(input)?;
                json(grant(interface, major, key)?)
            }
            "settings.peer_field" => json(peer::field(&parse::<String>(input)?)),
            "settings.peer_default" => json(parse::<PeerEdits>(input)?.is_default()),
            "settings.peer" => {
                let Edit {
                    interface,
                    major,
                    key,
                    change,
                } = parse(input)?;
                let grant = grant(interface, major, key)?;
                let op = grant.operation;
                let req = Requirement::new(&grant.interface, major, 0);
                let reply: peer::Reply = interfaces::call(backend.services()?, &req, &op, &change)
                    .map_err(Error::failed)?;
                if matches!(
                    (&change, reply),
                    (peer::Change::Revision, peer::Reply::Conflict)
                ) {
                    return Err(Error::failed(interfaces::InterfaceError::InvalidPayload));
                }
                json(reply)
            }
            _ => Err(Error::unsupported()),
        }
    }
}

#[cfg(test)]
mod tests;
