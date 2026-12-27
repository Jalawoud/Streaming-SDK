//! Only expose edits that the SDK can check. Never deserialize replacement storage.
use super::*;

#[derive(Deserialize)]
#[serde(rename_all = "snake_case", tag = "action", deny_unknown_fields)]
enum Edit {
    Install { address: String, id: String },
    Update { address: String, id: String },
    Enable { id: String, enabled: bool },
    Configure { id: String, config: Config },
    Uninstall { id: String },
}

fn apply(state: &mut store::State, edits: Vec<Edit>) -> sdk::Result<()> {
    if edits.is_empty() || edits.len() > 256 {
        return Err(Problem::InvalidRequest.into());
    }
    for edit in edits {
        match edit {
            Edit::Install { address, id } => state.install(&address, &id, false)?,
            Edit::Update { address, id } => state.install(&address, &id, true)?,

            Edit::Enable { id, enabled } => state.enable(&id, enabled)?,
            Edit::Configure { id, config } => state.configure(&id, config)?,
            Edit::Uninstall { id } => state.uninstall(&id)?,
        }
    }
    Ok(())
}

/// A single synchronous read-modify-write, including the foreign decision.
pub(super) fn change(manager: &Manager, peer: Option<&Peer>) -> Result<Vec<u8>> {
    let peer = peer.ok_or_else(|| Error::invalid("repository.change callback required"))?;
    let mut failure = None;
    let result = store::change(manager, |state| {
        let response = peer
            .invoke("repository.change", &serde_json::to_vec(state)?)
            .and_then(|reply| parse::<Vec<Edit>>(&reply));
        match response {
            Ok(edits) => apply(state, edits),
            Err(e) => {
                failure = Some(e);
                Err(Problem::InvalidRequest.into())
            }
        }
    });
    if let Some(e) = failure {
        return Err(e);
    }
    json(backend(result)?)
}
