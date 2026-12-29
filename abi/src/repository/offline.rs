//! A reviewer supplies a pinned data-only table to a local consumer.
//! This handle has no manager, mutable package selection, paths or peer.
use super::*;
use openssl::pkey::{Id, PKey};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Selection {
    id: String,
    contract: String,
    publisher_key: [u8; 32],
    sha256: [u8; 32],
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Artifact {
    bytes: Vec<u8>,
    signature: Vec<u8>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Snapshot {
    offline: Selection,
    artifact: Artifact,
}

struct Table(Option<Operation>);

// Detect the opt-in shape without first allocating unbounded JSON arrays.
// The typed parse below rejects duplicate or unknown fields.
pub(super) fn selected(config: &[u8]) -> bool {
    #[derive(Deserialize)]
    struct Kind {
        #[serde(rename = "offline")]
        _offline: serde::de::IgnoredAny,
    }
    config.iter().find(|c| !c.is_ascii_whitespace()) == Some(&b'{')
        && serde_json::from_slice::<Kind>(config).is_ok()
}

pub(super) fn open(config: &[u8], peer: Option<Peer>) -> Result<Box<dyn Endpoint>> {
    if peer.is_some() || config.len() > 16 * 1024 {
        return Err(Error::invalid(
            "expected a bounded offline table without a peer",
        ));
    }
    let Snapshot { offline, artifact } = parse(config)?;
    if artifact.bytes.len() > 2560
        || artifact.signature.len() != 64
        || openssl::sha::sha256(&artifact.bytes) != offline.sha256
    {
        return Err(Error::failed(
            "offline package does not match the approved bytes",
        ));
    }
    let key = PKey::public_key_from_raw_bytes(&offline.publisher_key, Id::ED25519)
        .map_err(|_| Error::invalid("invalid publisher key"))?;
    let verified = backend(sdk::verify_bytes(
        &artifact.bytes,
        &artifact.signature,
        &key,
    ))?;
    if verified.id != offline.id || verified.operation.contract() != offline.contract {
        return Err(Error::failed(
            "offline package does not match the approved operation",
        ));
    }
    Ok(Box::new(Table(Some(verified.operation))))
}

impl Endpoint for Table {
    fn call(&mut self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        apply(&mut self.0, method, input)
    }
}

pub(super) fn apply(
    operation: &mut Option<Operation>,
    method: &str,
    input: &[u8],
) -> Result<Vec<u8>> {
    match (operation.as_ref(), method) {
        (Some(Operation::Face(map)), "map") => json(map.apply(parse(input)?)),
        (Some(Operation::Luma(lut)), "table") => json(&lut.video_table(parse(input)?)[..]),
        (Some(Operation::Luma(lut)), "luma8" | "luma10") => {
            if method == "luma10" && !input.len().is_multiple_of(2) {
                return Err(Error::invalid("incomplete ten bit sample"));
            }
            let mut data = input.to_vec();
            lut.map_luma(&mut data, method == "luma10");
            Ok(data)
        }
        (_, "release") => {
            *operation = None;
            json(())
        }
        (_, "map" | "luma8" | "luma10" | "table") => {
            Err(Error::invalid("no matching verified operation"))
        }
        _ => Err(Error::unsupported()),
    }
}
