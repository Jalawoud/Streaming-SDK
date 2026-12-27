//! Host side of a pre-authenticated worker pipe. One endpoint per worker.
//! The embedding host binds identity to the callback context at creation.
use super::*;
use host::{
    interfaces::{DeferredId, Descriptor, InterfaceError, ReportedCall, worker::CallId},
    state::worker::{Access, Broker, Files, SettingsRegistration},
};
use serde::de::DeserializeOwned;
type Reply<T, E> = std::result::Result<T, E>;

pub(super) struct Host {
    peer: Peer,
    governed: bool,
    retired: bool,
}

impl Host {
    pub(super) fn open(peer: Option<Peer>, governed: bool) -> Result<Box<dyn Endpoint>> {
        let peer = peer.ok_or_else(|| Error::invalid("worker broker requires host callbacks"))?;
        Ok(Box::new(Self {
            peer,
            governed,
            retired: false,
        }))
    }

    fn query<T: DeserializeOwned>(&self, name: &str, value: Value) -> Option<T> {
        let input = serde_json::to_vec(&value).ok()?;
        let reply = self.peer.invoke(name, &input).ok()?;
        serde_json::from_slice(&reply).ok()
    }

    fn allows(&self, access: Access<'_>) -> bool {
        let requirement = match access {
            Access::Worker(operation) => json!({"worker":operation}),
            Access::Resolve(interface) if interface.validate().is_ok() => {
                json!({"resolve":interface})
            }
            Access::Invoke(interface, operation)
                if interface.validate_call(operation, "").is_ok() =>
            {
                json!({"invoke":interface,"operation":operation})
            }
            _ => return false,
        };
        self.query("broker.allows", requirement).unwrap_or(false)
    }

    fn state<T: DeserializeOwned>(&self, method: &str, value: Value) -> StateResult<T> {
        self.query(method, value)
            .unwrap_or(Err(StateError::Unavailable))
    }

    fn service<T: DeserializeOwned>(
        &self,
        method: &str,
        interface: &Requirement,
        operation: &str,
        input: Value,
    ) -> Reply<T, InterfaceError> {
        interface.validate_call(operation, input.as_str().unwrap_or_default())?;
        self.query(method,json!({"call":CallId::current(),"interface":interface,"operation":operation,"input":input}))
            .unwrap_or(Err(InterfaceError::Unavailable))
    }
}

impl Endpoint for Host {
    fn call(&mut self, method: &str, frame: &[u8]) -> Result<Vec<u8>> {
        if method == "broker.check_completion" {
            let completion: host::outcome::Completion<bool> = parse(frame)?;
            completion
                .decision
                .check_result(completion.result)
                .map_err(Error::invalid)?;
            return json(completion.result);
        }
        if method != "broker.dispatch" {
            return Err(Error::unsupported());
        }
        if self.retired {
            return Err(Error::failed("worker connection retired"));
        }
        // Fail closed on invalid input, lost activation or an unconfirmed completion.
        self.retired = true;
        let Some((prefix, payload)) = frame.split_first_chunk::<4>() else {
            return Err(Error::invalid("missing worker frame"));
        };
        if u32::from_be_bytes(*prefix) as usize != payload.len() {
            return Err(Error::invalid("expected exactly one worker frame"));
        }
        let broker = Broker {
            ordinary: Some(self),
            protected: Some(self),
            services: Some(self),
            settings: Some(self),
        };
        let mut reply = Vec::new();
        let active = || self.query("broker.active", Value::Null).unwrap_or(false);
        if self.governed {
            let completed = broker
                .serve_run_checked(frame, &mut reply, active, |access| self.allows(access))
                .map_err(|_| Error::failed("worker frame rejected"))?;
            self.retired = completed.is_some();
            return json(json!({"reply":reply,"completion":completed}));
        }
        broker
            .serve_with_files(
                frame,
                &mut reply,
                active,
                |access| self.allows(access),
                Some(self),
            )
            .map_err(|_| Error::failed("worker frame rejected"))?;
        self.retired = false;
        Ok(reply)
    }
}

impl StateStore for Host {
    fn get(&self, key: &str) -> StateResult<Option<Vec<u8>>> {
        state::validate_key(key, false)?;
        let result: Option<Vec<u8>> = self.state("broker.get", json!({"key":key}))?;
        limit(result.as_deref())?;
        Ok(result)
    }
    fn list(&self, prefix: &str) -> StateResult<Vec<String>> {
        state::validate_key(prefix, true)?;
        let keys: Vec<String> = self.state("broker.list", json!({"prefix":prefix}))?;
        for key in &keys {
            state::validate_key(key, false)?;
            if !key.starts_with(prefix) {
                return Err(StateError::InvalidKey);
            }
        }
        Ok(keys)
    }
    fn apply(&self, checks: &[Check], changes: &[Change]) -> StateResult<()> {
        state::validate_batch(checks, changes)?;
        self.state("broker.apply", json!({"checks":checks,"changes":changes}))
    }
}

fn limit(bytes: Option<&[u8]>) -> StateResult<()> {
    if bytes.is_some_and(|b| b.len() > state::MAX_VALUE_BYTES) {
        Err(StateError::LimitExceeded)
    } else {
        Ok(())
    }
}

impl ProtectedStateStore for Host {
    fn get_secret(&self, key: &str) -> StateResult<Option<Vec<u8>>> {
        state::validate_key(key, false)?;
        let value: Option<Vec<u8>> = self.state("broker.secret.get", json!({"key":key}))?;
        limit(value.as_deref())?;
        Ok(value)
    }
    fn compare_exchange_secret(
        &self,
        key: &str,
        expected: Option<&[u8]>,
        value: Option<&[u8]>,
    ) -> StateResult<()> {
        state::validate_key(key, false)?;
        limit(expected)?;
        limit(value)?;
        self.state(
            "broker.secret.exchange",
            json!({"key":key,"expected":expected,"value":value}),
        )
    }
}

impl Files for Host {
    fn read(&self, name: &str) -> StateResult<Vec<u8>> {
        self.state(
            "broker.alias.read",
            json!({"call":CallId::current(),"name":name}),
        )
    }
    fn write(&self, name: &str, data: &[u8]) -> StateResult<()> {
        self.state(
            "broker.alias.write",
            json!({"call":CallId::current(),"name":name,"data":data}),
        )
    }
}

impl SettingsRegistration for Host {
    fn publish(&self, schema: Schema) -> Reply<(), settings::Error> {
        self.publish_with_peer_edits(schema, PeerEdits::default())
    }
    fn publish_with_peer_edits(
        &self,
        schema: Schema,
        edits: PeerEdits,
    ) -> Reply<(), settings::Error> {
        schema.validate()?;
        self.query(
            "broker.settings.register",
            json!({"schema":schema,"peer_edits":edits}),
        )
        .unwrap_or(Err(settings::Error::Unavailable))
    }
    fn snapshot(&self) -> Reply<settings::Snapshot, settings::Error> {
        self.query("broker.settings.snapshot", Value::Null)
            .unwrap_or(Err(settings::Error::Unavailable))
    }
}

impl Services for Host {
    fn resolve(&self, interface: &Requirement) -> Reply<Descriptor, InterfaceError> {
        interface.validate()?;
        let d: Descriptor = self
            .query(
                "broker.resolve",
                json!({"call":CallId::current(),"interface":interface}),
            )
            .unwrap_or(Err(InterfaceError::Unavailable))?;
        d.validate()?;
        if d.id != interface.id || d.major != interface.major || d.minor < interface.min_minor {
            return Err(InterfaceError::IncompatibleVersion);
        }
        Ok(d)
    }
    fn invoke(
        &self,
        interface: &Requirement,
        operation: &str,
        payload: &str,
    ) -> Reply<String, InterfaceError> {
        self.service("broker.invoke", interface, operation, json!(payload))
    }
    fn invoke_reported(
        &self,
        interface: &Requirement,
        operation: &str,
        payload: &str,
    ) -> ReportedCall<String> {
        self.service(
            "broker.invoke_reported",
            interface,
            operation,
            json!(payload),
        )
    }
    fn defer(
        &self,
        interface: &Requirement,
        operation: &str,
        payload: &str,
    ) -> Reply<DeferredId, InterfaceError> {
        self.service("broker.defer", interface, operation, json!(payload))
    }
    fn run_deferred(
        &self,
        interface: &Requirement,
        operation: &str,
        id: DeferredId,
    ) -> ReportedCall<String> {
        self.service("broker.run_deferred", interface, operation, json!(id))
    }
}
