use super::*;
use std::collections::BTreeMap;
use streaming_host_plugins::VerifiedModule;

#[derive(Deserialize)]
#[serde(untagged)]
pub(super) enum Source {
    File(PathBuf),
    Explicit(Explicit),
}
#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub(super) struct Explicit {
    distribution: Option<Distribution>,
    bundles: BTreeMap<String, PathBuf>,
    #[cfg(any(target_os = "linux", windows))]
    sessions: Vec<PathBuf>,
    #[cfg(target_os = "linux")]
    observers: Vec<PathBuf>,
    #[cfg(target_os = "linux")]
    encoders: Vec<PathBuf>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Distribution {
    config: Option<PathBuf>,
    version: String,
}

impl Source {
    pub(super) fn load(self) -> Result<Inventory> {
        let spec = match self {
            Self::File(path) => return Inventory::from_config(&path).map_err(Error::failed),
            Self::Explicit(spec) => spec,
        };
        let mut inventory = match spec.distribution {
            None => Inventory::new(),
            Some(d) => Inventory::distribution(d.config.as_deref(), &d.version),
        };
        for (id, path) in spec.bundles {
            inventory.add(Package::bundle_named(&id, &path).map_err(Error::failed)?);
        }
        #[cfg(any(target_os = "linux", windows))]
        for path in spec.sessions {
            inventory.add_session(&path);
        }
        #[cfg(target_os = "linux")]
        for path in spec.observers {
            inventory.add_observers(&path);
        }
        #[cfg(target_os = "linux")]
        for path in spec.encoders {
            inventory.add_encoder(&path);
        }
        Ok(inventory)
    }
}

pub(super) fn queue(
    manager: &Manager,
    source: Source,
    https: bool,
    peer: Option<Peer>,
) -> Result<PackageUpdates> {
    let inventory = source.load()?;
    if !https {
        return manager.updates(inventory).map_err(Error::failed);
    }
    let peer = peer.ok_or_else(|| Error::invalid("updates.https requires a host peer"))?;
    manager
        .updates_with_https(inventory, move |req| {
            let mut last = 0;
            let reply = peer.invoke_scoped(
                "updates.https",
                &json(json!({
                    "origin":req.origin,"path":req.path,"limit":req.limit
                }))?,
                |method, data| {
                    if method != "progress" {
                        return Err(Error::unsupported());
                    }
                    let notify = req.progress.ok_or_else(Error::unsupported)?;
                    let (received, total): (usize, usize) = parse(data)?;
                    if received < last || received > total || total > req.limit {
                        return Err(Error::invalid("invalid download progress"));
                    }
                    notify(received, total);
                    last = received;
                    json(())
                },
            )?;
            if reply.len() > req.limit || reply.len() < last {
                return Err("update response exceeds package limit".into());
            }
            if let Some(progress) = req.progress {
                progress(reply.len(), reply.len());
            }
            Ok(reply)
        })
        .map_err(Error::failed)
}

pub(super) fn register(manager: &Manager, input: &[u8]) -> Result<Vec<u8>> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Signed {
        id: String,
        pinned_key: PathBuf,
        executable: PathBuf,
        signature: PathBuf,
        schema: Schema,
        #[serde(default)]
        peer_edits: PeerEdits,
    }
    let s: Signed = parse(input)?;
    let module = VerifiedModule::verify_files(&s.id, &s.pinned_key, &s.executable, &s.signature)
        .map_err(Error::failed)?;
    let reader = manager
        .register_verified_with_peer_edits(&module, s.schema, s.peer_edits)
        .map_err(settings)?;
    json(reader.snapshot().map_err(settings)?)
}
