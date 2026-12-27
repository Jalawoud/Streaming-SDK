//! Open the embedded SDK through its Rust binding. The runtime provides C symbols only.
extern crate streaming_abi as _;

use serde_json::{Value, json};
use std::path::Path;
use streaming_sdk::{Endpoint, Result as SdkResult, catalog};

pub type Error = Box<dyn std::error::Error + Send + Sync>;

pub fn manager(
    database: &Path,
    peer: impl Fn(&str, &[u8]) -> SdkResult<Vec<u8>> + Send + Sync + 'static,
) -> Result<Endpoint, Error> {
    let path = database.to_str().ok_or("expected a UTF-8 database path")?;
    let config = json!({"kind": "host", "database": path});
    Ok(Endpoint::open_with(
        catalog::DOMAIN_MANAGERS,
        config.to_string().as_bytes(),
        peer,
    )?)
}

pub fn revision(manager: &mut Endpoint, id: &str) -> Result<u64, Error> {
    let snapshot: Value = manager.call_json(catalog::METHOD_MANAGERS_SNAPSHOT, &id)?;
    snapshot["revision"]
        .as_u64()
        .ok_or_else(|| "missing revision".into())
}

pub fn select_provider(manager: &mut Endpoint, id: &str, provider: &str) -> Result<(), Error> {
    let revision = revision(manager, id)?;
    manager.call_json::<Value>(
        catalog::METHOD_MANAGERS_OPERATION_SELECT,
        &json!({ "id": id, "revision": revision, "provider": provider }),
    )?;
    Ok(())
}

pub fn set_enabled(manager: &mut Endpoint, id: &str, enabled: bool) -> Result<(), Error> {
    let revision = revision(manager, id)?;
    manager.call_json::<Value>(
        catalog::METHOD_MANAGERS_SET_ENABLED,
        &json!({ "id": id, "revision": revision, "enabled": enabled }),
    )?;
    Ok(())
}
