//! Bind one private host storage namespace to the sandbox connection.
use super::*;
use host::{
    settings::{self, PeerEdits, Schema, Snapshot},
    state::{self, StateError, StateResult, StateStore, worker::SettingsRegistration},
};

impl Broker {
    fn private<T: serde::de::DeserializeOwned>(
        &self,
        grant: &str,
        method: &str,
        args: Value,
    ) -> Option<T> {
        let b = self.1.binding();
        let request =
            json(json!({"owner":b.owner,"scope":b.scope,"revision":b.revision,"args":args}))
                .ok()?;
        if !self.1.allows_worker(grant) {
            return None;
        }
        let reply = self.0.invoke(method, &request).ok()?;
        if !self.1.active() {
            return None;
        }
        parse(&reply).ok()
    }
}

impl StateStore for Broker {
    fn get(&self, key: &str) -> StateResult<Option<Vec<u8>>> {
        state::validate_key(key, false)?;
        let data: Option<Vec<u8>> = self
            .private::<StateResult<Option<Vec<u8>>>>(
                "state",
                "security.state.get",
                json!({"key":key}),
            )
            .ok_or(StateError::Unavailable)??;
        if data
            .as_ref()
            .is_some_and(|b| b.len() > state::MAX_VALUE_BYTES)
        {
            return Err(StateError::LimitExceeded);
        }
        Ok(data)
    }
    fn list(&self, prefix: &str) -> StateResult<Vec<String>> {
        state::validate_key(prefix, true)?;
        let keys: Vec<String> = self
            .private::<StateResult<Vec<String>>>(
                "state",
                "security.state.list",
                json!({"prefix":prefix}),
            )
            .ok_or(StateError::Unavailable)??;
        for key in &keys {
            state::validate_key(key, false)?;
            if !key.starts_with(prefix) {
                return Err(StateError::InvalidKey);
            }
        }
        Ok(keys)
    }
    fn apply(&self, checks: &[state::Check], changes: &[state::Change]) -> StateResult<()> {
        state::validate_batch(checks, changes)?;
        self.private(
            "state",
            "security.state.apply",
            json!({"checks":checks,"changes":changes}),
        )
        .ok_or(StateError::Unavailable)?
    }
}
impl SettingsRegistration for Broker {
    fn publish(&self, schema: Schema) -> std::result::Result<(), settings::Error> {
        self.publish_with_peer_edits(schema, PeerEdits::Allow)
    }
    fn publish_with_peer_edits(
        &self,
        schema: Schema,
        edits: PeerEdits,
    ) -> std::result::Result<(), settings::Error> {
        schema.validate()?;
        self.private(
            "settings",
            "security.settings.publish",
            json!({"schema":schema,"peer_edits":edits}),
        )
        .ok_or(settings::Error::Unavailable)?
    }
    fn snapshot(&self) -> std::result::Result<Snapshot, settings::Error> {
        self.private("settings", "security.settings.snapshot", json!({}))
            .ok_or(settings::Error::Unavailable)?
    }
}

#[test]
fn private_state_is_bound_to_approved_owner() {
    use security_sdk::*;
    let op = Operation::private_storage()
        .into_iter()
        .find(|o| o.operation == "state")
        .unwrap();
    let mut policy = Policy::default();
    policy.register(op.clone(), Access::Ordinary).unwrap();
    let grant = policy
        .activate(
            Binding {
                owner: "example.app".into(),
                scope: "seat".into(),
                revision: 1,
            },
            &Request {
                required: vec![op.clone()],
                ..Default::default()
            },
            vec![op],
        )
        .unwrap();
    let broker = Broker(
        Peer::new(|method, input| {
            let v: Value = parse(input)?;
            assert_eq!(v["owner"], "example.app");
            match method {
                "security.state.get" => json(json!({"Ok":[1,2,3]})),
                "security.state.apply" => json(json!({"Err":"Conflict"})),
                _ => panic!("unexpected call"),
            }
        }),
        grant.clone(),
        None,
        deferred::Queue::default(),
    );
    assert_eq!(broker.get("x"), Ok(Some(vec![1, 2, 3])));
    assert_eq!(broker.put("x", &[42]), Err(StateError::Conflict));
    assert_eq!(broker.snapshot().unwrap_err(), settings::Error::Unavailable);
    grant.revoke();
    assert_eq!(broker.get("x"), Err(StateError::Unavailable));
}
