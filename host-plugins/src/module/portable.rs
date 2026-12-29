//! A portable v1 session package signs the adapter, exactly one library,
//! the published operations and the application filter in a single image.
//! The outer worker manifest and supervisor still own every permission.
use super::VerifiedModule;
use crate::{Error, permissions::Activation};
use serde::Deserialize;
use std::{collections::BTreeSet, io::Write, ops::Range};
use streaming_host_sdk::{
    interfaces::{Descriptor, InterfaceError},
    privileges::{Level, Operation, WORKER_INTERFACE, WORKER_MAJOR},
    session::{EVENT, PREPARE, SessionEvent, StreamInfo, worker::MOONLIGHT},
};
use streaming_sandbox::{
    Sandbox,
    unit::{Consent, Member, TrustUnit},
};

const MAGIC: &[u8] = b"STREAMING-PORTABLE-SESSION-V1\0";
const MAX_DESCRIPTOR: usize = 8192;

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Policy {
    pub descriptor: Descriptor,
    pub applications: Vec<u32>,
}

fn channel(operation: &str) -> &'static str {
    match operation {
        "prepare" => "portable.prepare",
        "event" => "portable.event",
        _ => "portable.invoke",
    }
}

pub(crate) fn custom(id: &str, operation: &str) -> bool {
    // Keep all management, display, settings and other broker interfaces
    // out of the generic byte channel, including any future SDK extensions.
    !["streaming", "vibeshine", "builtin", "amaterasu"]
        .contains(&id.split('.').next().unwrap_or_default())
        && !operation.starts_with("settings.")
        && channel(operation) == "portable.invoke"
}

impl Policy {
    fn validate(&self) -> Result<(), Error> {
        let d = &self.descriptor;
        d.validate()?;
        let sessions = d
            .operations
            .iter()
            .any(|op| matches!(op.as_str(), "prepare" | "event"));
        if !custom(&d.id, "service")
            || d.operations
                .iter()
                .any(|op| !matches!(op.as_str(), "prepare" | "event") && !custom(&d.id, op))
            || d.operations.len() > 16
            || d.client_crate.is_some()
            || sessions == self.applications.is_empty()
            || self.applications.len() > 32
            || self.applications.windows(2).any(|pair| pair[0] >= pair[1])
        {
            return Err("expected portable provider operations and explicit sorted application IDs for callbacks".into());
        }
        Ok(())
    }

    pub(crate) fn channels(&self) -> BTreeSet<&'static str> {
        self.descriptor
            .operations
            .iter()
            .map(|op| channel(op))
            .collect()
    }

    /// Callback payloads are only valid inside an authenticated lifecycle
    /// broadcast. A peer cannot supply an app ID to acquire this authority.
    pub(crate) fn allow(
        &self,
        activation: &Activation,
        caller: &str,
        hook: Option<&str>,
        operation: &str,
        payload: &str,
    ) -> Result<(), InterfaceError> {
        if !activation.allows_worker(channel(operation)) {
            return Err(InterfaceError::Denied);
        }
        let stream = match operation {
            "prepare" if caller == MOONLIGHT && hook == Some(PREPARE.name()) => {
                serde_json::from_str::<StreamInfo>(payload).ok()
            }
            "event" if caller == MOONLIGHT && hook == Some(EVENT.name()) => {
                serde_json::from_str::<SessionEvent>(payload)
                    .ok()
                    .map(|event| event.stream)
            }
            "prepare" | "event" => None,
            _ if hook.is_none() => return Ok(()),
            _ => None,
        };
        if stream.is_some_and(|s| {
            s.session_id != 0 && s.generation != 0 && self.applications.contains(&s.app_id)
        }) {
            Ok(())
        } else {
            Err(InterfaceError::Denied)
        }
    }

    pub(crate) fn describe(&self, scope: &mut String) {
        scope.push_str(&format!(
            " · portable v1 isolated adapter and one library · apps {:?} · methods {}",
            self.applications,
            self.descriptor.operations.join(", ")
        ));
    }

    pub(crate) fn announce(&self, stream: &mut impl Write) -> Result<(), Error> {
        let data = serde_json::to_vec(&self.descriptor)?;
        if data.len() > MAX_DESCRIPTOR {
            return Err("portable descriptor is too large".into());
        }
        stream.write_all(&(data.len() as u32).to_le_bytes())?;
        stream.write_all(&data)?;
        stream.flush()?;
        Ok(())
    }
}

pub(crate) struct Bundle {
    pub policy: Policy,
    adapter: Range<usize>,
    library: Range<usize>,
}

impl Bundle {
    fn parse(data: &[u8]) -> Result<Self, Error> {
        let bytes = data
            .strip_prefix(MAGIC)
            .ok_or("expected a portable session package")?;
        let header = bytes.get(..8).ok_or("incomplete portable header")?;
        let size = u32::from_le_bytes(header[0..4].try_into()?) as usize;
        let executable = u32::from_le_bytes(header[4..8].try_into()?) as usize;
        let start = MAGIC.len() + 8;
        if !(1..=MAX_DESCRIPTOR).contains(&size) || !(1..=64 << 20).contains(&executable) {
            return Err("invalid portable adapter or descriptor size".into());
        }
        let adapter = start + size..start + size + executable;
        let library = adapter.end..data.len();
        if !(1..=64 << 20).contains(&library.len()) {
            return Err("invalid portable library size".into());
        }
        let policy = serde_json::from_slice::<Policy>(&data[start..adapter.start])?;
        policy.validate()?;
        Ok(Self {
            policy,
            adapter,
            library,
        })
    }

    pub(crate) fn worker<'a>(&self, data: &'a [u8]) -> &'a [u8] {
        &data[self.adapter.clone()]
    }

    pub(crate) fn stage<'a>(
        &self,
        module: &'a VerifiedModule,
        sandbox: &mut Sandbox<'a, Activation>,
        approval: Activation,
    ) -> Result<(), Error> {
        if !self
            .policy
            .channels()
            .iter()
            .any(|op| approval.allows_worker(op))
        {
            return Err("no approved portable worker operations".into());
        }
        let member = Member {
            image: &module.artifact[self.library.clone()],
            approval,
            authority: module.artifact_digest(),
        };
        sandbox.stage_trust_unit(TrustUnit::review(vec![member], Consent::Alone)?)?;
        Ok(())
    }
}

impl VerifiedModule {
    pub(crate) fn select_portable(&mut self) -> Result<(), Error> {
        let bundle = Bundle::parse(&self.artifact)?;
        let request = self
            .privilege_request()
            .ok_or("missing signed portable manifest")?;
        let expected = bundle.policy.channels();
        let mut declared = BTreeSet::new();
        for item in request.required.iter().chain(&request.optional) {
            if item.interface == WORKER_INTERFACE && item.major == WORKER_MAJOR {
                declared.insert(item.operation.as_str());
            } else if !custom(&item.interface, &item.operation) {
                return Err("portable services require a custom application interface".into());
            }
        }
        if request.level != Level::User
            || expected != declared
            || self.private_defaults
            || self.tracks_updates()
            || !self.files.operations().is_empty()
            || !matches!(self.reuse, super::manifest::WorkerReuse::Independent)
        {
            return Err("portable session requires one fixed signed User artifact and matching callback grants".into());
        }
        self.portable = Some(bundle);
        Ok(())
    }

    pub(crate) fn offer_portable(&self, offered: &mut Vec<Operation>) {
        if let Some(bundle) = &self.portable {
            offered.extend(bundle.policy.channels().into_iter().map(|op| Operation {
                interface: WORKER_INTERFACE.into(),
                major: WORKER_MAJOR,
                operation: op.into(),
            }));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn trial(operations: &[&str], apps: &[u32]) -> Vec<u8> {
        let policy = serde_json::to_vec(&json!({
            "descriptor":{"id":"example.session","major":1,"minor":0,"operations":operations},
            "applications": apps
        }))
        .unwrap();
        let mut data = MAGIC.to_vec();
        data.extend((policy.len() as u32).to_le_bytes());
        data.extend(1u32.to_le_bytes());
        data.extend(policy);
        data.extend([3, 7]);
        data
    }

    #[test]
    fn bounded_signed_container_distinguishes_callbacks_and_service_only_images() {
        let bytes = trial(&["prepare", "event", "state"], &[1, 3]);
        for n in 0..bytes.len() {
            assert!(Bundle::parse(&bytes[..n]).is_err());
        }
        let parsed = Bundle::parse(&bytes).unwrap();
        assert_eq!(parsed.worker(&bytes), &[3]);
        assert_eq!(bytes[parsed.library], [7]);
        assert_eq!(parsed.policy.channels().len(), 3);
        assert!(Bundle::parse(&trial(&["prepare"], &[])).is_err());
        assert!(Bundle::parse(&trial(&["event"], &[1, 1])).is_err());
        assert!(Bundle::parse(&trial(&["event"], &[2, 1])).is_err());
        assert!(Bundle::parse(&trial(&["phase"], &[1])).is_err());
        assert!(Bundle::parse(&trial(&["phase"], &[])).is_ok());
        for index in [MAGIC.len(), MAGIC.len() + 4] {
            let mut malformed = bytes.clone();
            malformed[index..index + 4].fill(255);
            assert!(Bundle::parse(&malformed).is_err());
        }
        for id in [
            "streaming",
            "streaming.worker",
            "streaming.display",
            "builtin.session",
            "amaterasu.api",
        ] {
            assert!(!custom(id, "status"));
        }
        for operation in ["prepare", "event", "settings.write"] {
            assert!(!custom("example.session", operation));
        }
    }
}
