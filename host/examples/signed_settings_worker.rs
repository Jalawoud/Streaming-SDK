//! One SDK-only executable signed under distinct provider and editor identities.
//! The provider serves typed calls over stdio and gets its own private broker.
//! A one-shot editor uses stdio for both its own records and one field grant.
#[path = "signed_settings/contract.rs"]
mod contract;
use contract::{API, DECLARE, LEVEL, LOCKED, READ, View};
use sdk::{
    Worker,
    interfaces::{
        InterfaceError, catalog,
        worker::{Router, SCOPED_CALLS_ENV},
    },
    privileges::{EffectiveGrants, Level},
    settings::{self, Field, FieldKind, PeerEdits, Schema, peer::Reply},
    state::{Change, Check, JsonState, StateError, StateStore, worker},
};
use streaming_host_sdk as sdk;
type Error = Box<dyn std::error::Error + Send + Sync>;

fn main() -> Result<(), Error> {
    let grants = EffectiveGrants::from_env()?.ok_or("missing launch approval")?;
    assert_eq!(grants.level(), Level::User);
    let state = grants.allows("streaming.worker", 1, "state");
    assert_eq!(state, grants.allows("streaming.worker", 1, "settings"));
    if std::env::var_os(worker::COMPLETION_ENV).as_deref() == Some("2".as_ref()) {
        return editor(&grants, state);
    }
    assert!(state);
    provider(grants.allows(
        catalog::LIST.interface,
        catalog::LIST.major,
        catalog::LIST.operation,
    ))
}

// These checks run on both transports. The two modules use identical keys, so
// sharing records even between modules signed by the same key fails the test.
fn records(store: &dyn StateStore, role: &[u8]) -> Result<u32, Error> {
    let launch =
        store.update_json::<u32>("profile/launch", 1, |prior| Ok(prior.unwrap_or(0) + 1))?;
    if launch == 1 {
        assert!(store.get("profile/owner")?.is_none());
        store.put("profile/owner", role)?;
    }
    assert_eq!(store.get("profile/owner")?.as_deref(), Some(role));
    let checks = [Check {
        key: "profile/draft".into(),
        expected: Some(vec![0, 255]),
    }];
    let changes = [
        Change::Put {
            key: "profile/committed".into(),
            value: role.into(),
        },
        Change::Delete {
            key: "profile/draft".into(),
        },
    ];
    store.put("profile/draft", &[1])?;
    assert_eq!(store.apply(&checks, &changes), Err(StateError::Conflict));
    assert_eq!(store.get("profile/draft")?, Some(vec![1]));
    assert_eq!(
        store.get("profile/committed")?.as_deref(),
        (launch > 1).then_some(role)
    );
    store.put("profile/draft", &[0, 255])?;
    store.apply(&checks, &changes)?;
    assert_eq!(store.get("profile/committed")?.as_deref(), Some(role));
    assert!(store.get("profile/draft")?.is_none());
    store.put_json("profile/value", &serde_json::Value::Null)?;
    assert_eq!(
        store.get_json("profile/value")?,
        Some(serde_json::Value::Null)
    );
    store.delete("profile/value")?;
    assert_eq!(store.get_json::<u8>("profile/value")?, None);
    let mut keys = store.list("profile/")?;
    keys.sort();
    assert_eq!(
        keys,
        ["profile/committed", "profile/launch", "profile/owner"]
    );
    assert!(store.list("Profile/")?.is_empty());
    Ok(launch)
}

fn schema() -> Result<Schema, settings::Error> {
    Schema::from_fields(
        "Controller",
        [
            Field::integer("level", "Level", 35, 0..=100),
            Field::new("locked", "Locked", FieldKind::Boolean { default: true }),
        ],
    )
}

#[cfg(any(target_os = "linux", windows))]
fn provider(scoped: bool) -> Result<(), Error> {
    use settings::worker::{reader, register, register_with_peer_edits};
    assert_eq!(
        std::env::var_os(SCOPED_CALLS_ENV).as_deref(),
        scoped.then_some("1".as_ref())
    );
    assert_eq!(
        std::env::var_os(worker::PRIVATE_RPC_ENV).as_deref(),
        Some("1".as_ref())
    );
    #[cfg(windows)]
    for variable in [worker::PRIVATE_READ_ENV, worker::PRIVATE_WRITE_ENV] {
        assert!(std::env::var_os(variable).is_some());
    }
    let launches = records(worker::private()?, b"provider")?;
    assert_eq!(scoped, launches > 1);
    if launches == 1 {
        assert!(matches!(
            reader().snapshot(),
            Err(settings::Error::UnknownPlugin)
        ));
        register(schema()?)?;
    } else {
        // This cached declaration is sufficient for private reads only.
        reader().snapshot()?;
    }
    let mut router = Router::new(API, 1, 0).with_client_crate("example-settings");
    router.add(READ, move |caller, (), decision| {
        #[derive(serde::Deserialize)]
        struct Controls {
            level: u8,
            locked: bool,
        }
        if scoped {
            let api = worker::private().map_err(|_| InterfaceError::Unavailable)?;
            let entries = catalog::discover(api).collect::<Result<Vec<_>, _>>()?;
            assert_eq!(entries.len(), 1);
            assert_eq!(entries[0].operations, [catalog::LIST.operation]);
        }
        let frame = reader()
            .snapshot()
            .map_err(|_| InterfaceError::Unavailable)?;
        let controls: Controls = frame.decode().map_err(|_| InterfaceError::InvalidPayload)?;
        assert_eq!(frame.get::<u8>("level"), Ok(controls.level));
        Ok(decision.fulfill(View {
            caller: caller.to_owned(),
            launches,
            revision: frame.revision,
            level: controls.level,
            locked: controls.locked,
        }))
    })?;
    let schema = schema()?;
    router.add_with_context(DECLARE, move |caller, policy, _, decision| {
        assert_eq!(caller, "builtin:fixture");
        register_with_peer_edits(schema.clone(), policy)
            .map_err(|_| InterfaceError::Unavailable)?;
        decision.fulfill(Ok(()))
    })?;
    assert_eq!(router.descriptor().operations, ["read", "declare"]);
    router.publish()?;
    Ok(())
}

#[cfg(not(any(target_os = "linux", windows)))]
fn provider(_: bool) -> Result<(), Error> {
    Err("this example requires a native sandbox".into())
}

fn editor(grants: &EffectiveGrants, storage: bool) -> Result<(), Error> {
    Worker::run_with_context(|api, _, decision| -> Result<(), Error> {
        assert_eq!(LOCKED.revision(api), Err(InterfaceError::Denied));
        assert_eq!(LOCKED.set(api, 0, false), Err(InterfaceError::Denied));
        if storage {
            assert_eq!(
                std::env::var_os(worker::STDIO_SETTINGS_ENV).as_deref(),
                Some("1".as_ref())
            );
            records(api, b"editor")?;
            api.register_settings(schema()?)?;
            api.register_settings_with_peer_edits(schema()?, PeerEdits::Deny)?;
            assert_eq!(api.settings_reader().snapshot()?.get::<u8>("level")?, 35);
        } else {
            assert_eq!(api.get("profile/owner"), Err(StateError::Unavailable));
            assert_eq!(
                api.put("profile/owner", b"unapproved"),
                Err(StateError::Unavailable)
            );
            assert_eq!(
                api.register_settings(schema()?),
                Err(settings::Error::Unavailable)
            );
            assert!(matches!(
                api.settings_reader().snapshot(),
                Err(settings::Error::Unavailable)
            ));
        }
        match LEVEL.revision(api) {
            Err(InterfaceError::Denied) => {
                assert_eq!(LEVEL.set(api, 0, 85), Err(InterfaceError::Denied));
            }
            Ok(revision) => {
                let grant = LEVEL.grant();
                assert!(grants.allows(&grant.interface, grant.major, &grant.operation));
                assert_eq!(
                    LEVEL.set(api, revision, 101),
                    Err(InterfaceError::InvalidPayload)
                );
                assert_eq!(LEVEL.revision(api)?, revision);
                let Reply::Revision(next) = LEVEL.set(api, revision, 72)? else {
                    return Err("change unexpectedly conflicted".into());
                };
                assert!(next > revision);
                assert_eq!(LEVEL.set(api, revision, 19)?, Reply::Conflict);
                assert_eq!(LEVEL.revision(api)?, next);
            }
            Err(error) => return Err(error.into()),
        }
        decision.fulfill(Ok(()))
    })
}
