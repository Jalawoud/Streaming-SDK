//! Compare signed protocol declarations before moving the selection pointer.
//! Local playback changes do not add a destination. A paired request may
//! send data even when its response is read-only.
use super::*;
use serde_json::Value;

#[derive(Debug)]
pub(super) struct Hold {
    pub version: Version,
    pub token: String,
}

impl std::fmt::Display for Hold {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "New outbound access. Review this module in the updater before installing."
        )
    }
}
impl std::error::Error for Hold {}

fn outbound(data: &Value) -> Vec<(&'static str, Value)> {
    let mut rights = Vec::new();
    for key in [
        "/query",
        "/announce",
        "/cancel",
        "/extensions/routes",
        "/extensions/announce",
        "/extensions/parameters",
        "/extensions/app_uuid",
        "/extensions/instance",
    ] {
        if let Some(value) = data.pointer(key) {
            if let Some(entries) = value.as_array() {
                for entry in entries {
                    let mut grant = entry.clone();
                    if key == "/extensions/routes"
                        && let Some(route) = grant.as_object_mut()
                    {
                        // Response capacity does not change the outbound request.
                        route.remove("max_reply");
                    }
                    rights.push((key, grant));
                }
            } else {
                rights.push((key, value.clone()));
            }
        }
    }
    if let Some(channels) = data
        .pointer("/extensions/transport/channels")
        .and_then(Value::as_array)
    {
        for channel in channels {
            let mut route = channel.clone();
            if let Some(messages) = route.get_mut("messages").and_then(Value::as_array_mut) {
                messages.retain(|msg| msg["send"] == true);
            }
            if route["messages"].as_array().is_some_and(|m| !m.is_empty())
                || route["answer"].as_object().is_some_and(|a| !a.is_empty())
                || route["flags"].as_u64().unwrap_or_default() != 0
            {
                rights.push(("transport", route));
            }
        }
    }
    rights
}

pub(super) fn check(
    store: &Store,
    module: &Module,
    state: &State,
    offer: &Signed,
    candidate: &Installed,
    approval: Option<&str>,
) -> Result<()> {
    if module.contract != "client-protocol/1" {
        return Ok(());
    }
    let new = outbound(&serde_json::from_slice(&candidate.bytes)?);
    if new.is_empty() {
        return Ok(());
    }
    let old = if let Some(current) = &state.current {
        outbound(&serde_json::from_slice(
            &store.load(module, current, false)?.bytes,
        )?)
    } else {
        Vec::new()
    };
    if new.iter().all(|right| old.contains(right)) {
        return Ok(());
    }
    let token = token(store, module, state, offer)?;
    if approval == Some(&token) {
        return Ok(());
    }
    Err(Hold {
        token,
        version: candidate.version.clone(),
    }
    .into())
}

pub(super) fn token(
    store: &Store,
    module: &Module,
    state: &State,
    offer: &Signed,
) -> Result<String> {
    // Bind confirmation to both sides of the transition, including the publisher.
    let digest = Sha256::digest(serde_json::to_vec(&(
        updater::cache_key(module, store),
        &state.current,
        offer,
    ))?);
    Ok(format!("{}:{}", module.id, hex::encode(digest)))
}
