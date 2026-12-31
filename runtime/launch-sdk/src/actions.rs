//! Same-library actions. The distributor binds a worker image and a trusted
//! module to the same client ID. Only the module constructs routes and rows.
use crate::{Config, Contract, Feature, Result, Worker};
use serde::{Deserialize, Serialize};
use std::io::{Read, Write};
use streaming_client_sdk::actions::Describe;

const LIMIT: usize = 64 * 1024;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Query {
    provider: String,
    feature: String,
    client: String,
    version: u16,
    key: String,
    settings: Config,
}

/// A proposal has no port, URL, raw CLI text, or host identity.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Action {
    pub id: String,
    pub label: String,
    pub focused: bool,
}

/// Re-evaluate a local menu against a fresh, authenticated advertisement.
/// Missing settings or duplicate matching declarations never authorize Play.
pub fn describe(
    worker: &mut dyn Worker,
    contract: Contract,
    key: &str,
    features: &[Feature],
    settings: Option<&Config>,
) -> Result<Vec<Action>> {
    let Some(settings) = settings else {
        return Ok(vec![]);
    };
    let mut claims = features.iter().filter(|f| f.id == contract.feature);
    let Some(ad) = claims.next() else {
        return Ok(vec![]);
    };
    if claims.next().is_some() || !ad.matches(contract, key) {
        return Ok(vec![]);
    }
    let request = serde_json::to_vec(&Query {
        provider: ad.provider.clone(),
        feature: ad.id.clone(),
        client: ad.client.clone(),
        version: ad.version,
        key: ad.capability.clone(),
        settings: settings.clone(),
    })?;
    if request.len() > LIMIT {
        return Err("launch settings exceed worker capacity".into());
    }
    let reply = worker.request(&request, LIMIT)?;
    if reply.len() > LIMIT {
        return Err("launch proposal exceeds worker capacity".into());
    }
    let actions: Vec<Action> = serde_json::from_slice(&reply)?;
    let mut seen = std::collections::BTreeSet::new();
    if actions.len() > 16
        || actions.iter().any(|a| {
            !streaming_client_sdk::launch::identifier(&a.id)
                || !seen.insert(&a.id)
                || a.label.trim().is_empty()
                || a.label.len() > 128
                || a.label.chars().any(char::is_control)
        })
    {
        return Err("invalid launch worker actions".into());
    }
    Ok(actions)
}

/// Invoke this from the executable's main function. One control channel,
/// one approved identity, no connected socket or other broker grants.
pub fn serve(owner: &str, describe: Describe) -> Result<()> {
    #[cfg(not(windows))]
    let (mut input, mut output) = (std::io::stdin().lock(), std::io::stdout().lock());
    // On Windows stdout belongs to a separate audio lane. Keep both halves
    // on the primary duplex pipe, without requesting a media mailbox.
    #[cfg(windows)]
    let (mut input, mut output) = {
        use std::os::windows::io::AsHandle;
        let pipe = std::io::stdin().as_handle().try_clone_to_owned()?;
        (
            std::io::PipeReader::from(pipe.try_clone()?),
            std::io::PipeWriter::from(pipe),
        )
    };
    let mut opened = None;
    loop {
        let mut h = [0u8; 18];
        input.read_exact(&mut h)?;
        let word = |i| u32::from_le_bytes(h[i..i + 4].try_into().unwrap());
        let (seq, id, len, max) = (word(0), word(4), word(8) as usize, word(12) as usize);
        if h[17] != 2 || id == 0 || len > LIMIT || max > LIMIT {
            return Err("invalid launch channel".into());
        }
        let mut bytes = vec![0; len];
        input.read_exact(&mut bytes)?;
        let reply = match h[16] {
            1 if opened.is_none() && bytes == owner.as_bytes() => {
                opened = Some(id);
                b"STCORE03".to_vec()
            }
            2 if opened == Some(id) => {
                let q: Query = serde_json::from_slice(&bytes)?;
                if q.client != owner {
                    return Err("incorrect launch role".into());
                }
                let ad = Feature {
                    provider: q.provider,
                    id: q.feature,
                    client: q.client,
                    version: q.version,
                    capability: q.key,
                };
                let mut proposals = Vec::new();
                if let Some(menu) = describe(&ad, Some(&q.settings)) {
                    if !menu.valid()
                        || !ad.matches(menu.contract, menu.source)
                        || menu.actions.iter().any(|a| a.port.is_some() || a.primary)
                    {
                        return Err("expected an explicit same-library action".into());
                    }
                    proposals.extend(menu.actions.into_iter().map(|a| Action {
                        id: a.id.into(),
                        label: a.label.into(),
                        focused: a.focused,
                    }));
                }
                serde_json::to_vec(&proposals)?
            }
            3 if opened == Some(id) && bytes.is_empty() => Vec::new(),
            _ => return Err("invalid launch request".into()),
        };
        if reply.len() > max {
            return Err("launch worker response exceeds budget".into());
        }
        output.write_all(&seq.to_le_bytes())?;
        output.write_all(&(reply.len() as u32).to_le_bytes())?;
        output.write_all(&reply)?;
        output.flush()?;
        if h[16] == 3 {
            return Ok(());
        }
    }
}
