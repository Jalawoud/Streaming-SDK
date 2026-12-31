//! Staging for a single, reviewed native trust unit. A normal group instead
//! creates one independent `Sandbox` per installation. Nothing in a package
//! can request this mode, name a file, obtain another grant or select a peer.
use super::{Error, Resources, Sandbox, Snapshot, Supervision};
use std::{collections::BTreeSet, sync::Arc};
use streaming_host_sdk::privileges::{EffectiveGrants, Level, Operation};

/// A separate decision for this exact set of verified installations. Never
/// construct this from a shared publisher, group name or worker reply.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Consent {
    Alone,
    ShareMemoryDataAndFailure,
}

/// Trusted host input. Bind the immutable library snapshot to the same
/// authenticated installation, revision and activation as `approval`.
pub struct Member<'a, A: Supervision> {
    pub approval: A,
    pub image: &'a [u8],
    /// Canonical full authority, including user, session, resource selectors,
    /// permitted data flows and shared storage. Never use operation names
    /// alone. Do not submit a member requiring private state or enforcement.
    pub authority: &'a str,
}

#[derive(Clone)]
pub(super) struct Membership(Arc<dyn Fn(bool) -> bool + Send + Sync>);

impl Membership {
    pub(super) fn active(&self) -> bool {
        (self.0)(false)
    }

    pub(super) fn refresh(&self) -> bool {
        (self.0)(true)
    }
}

/// Single-use staging proof. Its library bytes cannot be substituted after
/// review. The process exposes a single broker identity. Its host supervision
/// must also revoke that identity on withdrawal of any member.
pub struct TrustUnit<'a> {
    pub(super) images: Vec<&'a [u8]>,
    pub(super) membership: Membership,
    binding: Binding<'a>,
    operations: Vec<Operation>,
}

enum Binding<'a> {
    Solo(String, u64),
    Shared(&'a str),
}

fn grants<A: Supervision>(approval: &A) -> Result<&EffectiveGrants, Error> {
    match approval.snapshot() {
        Snapshot::Isolated(g)
            if g.level() == Level::User
                && approval.owner().is_some_and(|id| !id.is_empty())
                && approval.refresh() =>
        {
            Ok(g)
        }
        _ => Err("broker-only workers require a live, identified User activation".into()),
    }
}

impl<'a> TrustUnit<'a> {
    /// Check equal effective grants and resource scopes without combining
    /// them. The application obtains consent for the ordered identities and
    /// bytes before calling this method again on every fresh activation.
    pub fn review<A: Supervision>(
        members: Vec<Member<'a, A>>,
        consent: Consent,
    ) -> Result<Self, Error> {
        let count = members.len();
        if !matches!(
            (count, consent),
            (1, Consent::Alone) | (2..=8, Consent::ShareMemoryDataAndFailure)
        ) {
            return Err("expected a single library or explicit consent for 2 to 8 members".into());
        }
        let authority = members[0].authority;
        let first = &members[0].approval;
        let approved = grants(first)?;
        let binding = if count == 1 {
            Binding::Solo(
                first.owner().ok_or("missing activation owner")?.to_owned(),
                approved.revision(),
            )
        } else {
            Binding::Shared(authority)
        };
        let operations = approved.operations().to_vec();
        if authority.is_empty()
            || (count > 1 && operations.iter().any(Operation::is_private_storage))
        {
            return Err("private or unspecified authority cannot be shared".into());
        }
        let mut owners = BTreeSet::new();
        let mut images = Vec::with_capacity(count);
        let mut approvals = Vec::with_capacity(count);
        let mut remaining: usize = 128 << 20;
        for member in members {
            if member.authority != authority
                || (count > 1 && member.approval.unit_scope() != Some(authority))
                || grants(&member.approval)?.operations() != operations
                || !owners.insert(
                    member
                        .approval
                        .owner()
                        .ok_or("missing activation owner")?
                        .to_owned(),
                )
            {
                return Err(
                    "trust unit requires distinct owners and identical effective authority".into(),
                );
            }
            if member.image.is_empty()
                || member.image.len() > 64 << 20
                || member.image.len() > remaining
            {
                return Err("invalid trust unit library size".into());
            }
            remaining -= member.image.len();
            images.push(member.image);
            approvals.push(member.approval);
        }
        let membership = Membership(Arc::new(move |refresh| {
            approvals.iter().all(|member| {
                if refresh {
                    member.refresh()
                } else {
                    member.active()
                }
            })
        }));
        Ok(Self {
            images,
            membership,
            binding,
            operations,
        })
    }

    pub(super) fn validate<A: Supervision>(
        &self,
        approval: Option<&A>,
        resources: &Resources<'_>,
    ) -> Result<(), Error> {
        let approved = resources.require_brokered(approval)?;
        let approval = approval.ok_or("unapproved library adapter")?;
        let bound = match &self.binding {
            Binding::Solo(owner, revision) => {
                approval.owner() == Some(owner.as_str()) && approved.revision() == *revision
            }
            Binding::Shared(authority) => approval.unit_scope() == Some(*authority),
        };
        if !bound || approved.operations() != self.operations || !self.membership.refresh() {
            return Err("trust unit approval changed before launch".into());
        }
        if self.images.len() > 1
            && (resources.state.is_some()
                || resources.settings.is_some()
                || resources.stdio_settings)
        {
            return Err("shared libraries cannot receive private storage".into());
        }
        Ok(())
    }
}

impl Resources<'_> {
    // Deliberately exhaustive. Every future resource must have a policy
    // here before it can cross a reviewed group boundary.
    pub(super) fn require_empty(&self) -> Result<(), Error> {
        match self {
            Self {
                client_plugin: None,
                client_profile: super::ClientProfile::General,
                overlay_launcher: None,
                shader_pack: None,
                #[cfg(target_os = "linux")]
                    pacing_display: None,
                #[cfg(target_os = "linux")]
                    pacing_profile: None,
                network: None,
                named_network: None,
                gpu: None,
                encoder: None,
                files: None,
                #[cfg(target_os = "linux")]
                    processor: None,
                encoder_channel: None,
                settings: None,
                services: None,
                scoped_calls: false,
                state: None,
                observer_error_replies: false,
                stdio_settings: false,
            } => Ok(()),
            _ => Err("worker resources changed after broker review".into()),
        }
    }

    pub(super) fn require_brokered<'b, A: Supervision>(
        &self,
        approval: Option<&'b A>,
    ) -> Result<&'b EffectiveGrants, Error> {
        if self.client_plugin.is_some()
            || self.client_profile != super::ClientProfile::General
            || self.gpu.is_some()
            || self.encoder.is_some()
            || self.encoder_channel.is_some()
            || self.network.is_some()
            || self.named_network.is_some()
            || self.observer_error_replies
            || self.files.as_ref().is_some_and(|files| !files.scoped())
        {
            return Err("worker requires a broker-only resource set".into());
        }
        #[cfg(target_os = "linux")]
        if self.processor.is_some() {
            return Err("broker-only workers cannot receive hardware channels".into());
        }
        grants(approval.ok_or("missing broker-only worker approval")?)
    }
}

impl<'a, A: Supervision> Sandbox<'a, A> {
    fn review_channels(&self) -> Result<&Resources<'a>, Error> {
        match self.brokered.as_deref() {
            Some(locked) => {
                self.resources.require_empty()?;
                Ok(locked)
            }
            None => Ok(&self.resources),
        }
    }

    fn pin_channels(&mut self) {
        if self.brokered.is_none() {
            self.brokered = Some(Box::new(std::mem::take(&mut self.resources)));
        }
    }

    /// Select the group baseline for one independent executable. Each launch
    /// still receives its own OS container and broker. Windows additionally
    /// opts out of the All Application Packages access group.
    /// Discards worker stderr, including structured diagnostics and trace
    /// stages. Host lifecycle events and host-authored warnings remain enabled.
    /// Consumes the configured resources. Further changes fail launch.
    pub fn broker_only(&mut self) -> Result<(), Error> {
        self.review_channels()?
            .require_brokered(self.authority.as_ref())?;
        self.pin_channels();
        Ok(())
    }

    /// Give an isolated adapter read-only snapshots at `/unit/N.so` on Linux
    /// or `unit/N.dll` beside the Windows executable. N starts at zero. Only
    /// the count (STREAMING_UNIT_COUNT) and bytes enter the worker. Identity,
    /// host paths, selectors, and the approval records remain with the host.
    /// Applies the same diagnostic restrictions as [Self::broker_only].
    /// Consumes the configured resources. Further changes fail launch.
    pub fn stage_trust_unit(&mut self, unit: TrustUnit<'a>) -> Result<(), Error> {
        if self.unit.is_some() {
            return Err("a trust unit is already staged".into());
        }
        unit.validate(self.authority.as_ref(), self.review_channels()?)?;
        self.pin_channels();
        self.unit = Some(unit);
        Ok(())
    }
}

#[cfg(all(test, feature = "security"))]
mod tests {
    use super::*;
    use crate::{Local, files::FileSet};
    use streaming_host_sdk::privileges::FileAction;
    use streaming_security::{Access, Binding, Mediator, Policy, Request};

    fn activation(owner: &str, operations: Vec<Operation>) -> Mediator {
        scoped_activation(owner, operations, "operator:session:resource=one")
    }

    fn scoped_activation(owner: &str, operations: Vec<Operation>, scope: &str) -> Mediator {
        let mut policy = Policy::default();
        for op in &operations {
            policy.register(op.clone(), Access::Ordinary).unwrap();
        }
        policy
            .activate(
                Binding {
                    owner: owner.into(),
                    scope: scope.into(),
                    revision: 1,
                },
                &Request {
                    required: operations.clone(),
                    ..Default::default()
                },
                operations,
            )
            .unwrap()
    }

    fn member(approval: Mediator) -> Member<'static, Mediator> {
        Member {
            approval,
            image: b"sample",
            authority: "operator:session:resource=one",
        }
    }

    #[test]
    fn review_requires_consent_by_exact_scope_and_owner() {
        let a = activation(
            "reader.one",
            vec![FileAction::Read.operation("text").unwrap()],
        );
        let b = activation("reader.two", a.grants().operations().to_vec());
        let c = activation("reader.none", vec![]);
        let share = Consent::ShareMemoryDataAndFailure;
        assert!(TrustUnit::review::<Mediator>(vec![], share).is_err());
        assert!(TrustUnit::review(vec![member(a.clone())], share).is_err());
        assert!(
            TrustUnit::review(vec![member(a.clone()), member(b.clone())], Consent::Alone).is_err()
        );
        assert!(TrustUnit::review(vec![member(a.clone()), member(a.clone())], share).is_err());
        assert!(TrustUnit::review(vec![member(a.clone()), member(c.clone())], share).is_err());
        let mut different_resource = member(b.clone());
        different_resource.authority = "operator:session:resource=two";
        assert!(TrustUnit::review(vec![member(a.clone()), different_resource], share).is_err());
        let mut different_session = member(b.clone());
        different_session.authority = "operator:other_session:resource=one";
        assert!(TrustUnit::review(vec![member(a.clone()), different_session], share).is_err());
        let solo = || TrustUnit::review(vec![member(a.clone())], Consent::Alone).unwrap();
        let unit = || TrustUnit::review(vec![member(a.clone()), member(b.clone())], share).unwrap();
        assert!(
            Sandbox::new("reader.one", b"unused")
                .stage_trust_unit(solo())
                .is_err()
        );
        assert!(
            Sandbox::supervised("reader.none", b"unused", c)
                .stage_trust_unit(unit())
                .is_err()
        );
        assert!(
            Sandbox::supervised("reader.two", b"unused", b.clone())
                .stage_trust_unit(solo())
                .is_err()
        );
        let mismatch = TrustUnit::review(
            vec![
                Member {
                    authority: "other",
                    ..member(a.clone())
                },
                Member {
                    authority: "other",
                    ..member(b.clone())
                },
            ],
            share,
        );
        assert!(mismatch.is_err());
        let misbound = scoped_activation(
            "aggregate",
            a.grants().operations().to_vec(),
            "operator:session:resource=two",
        );
        assert!(
            Sandbox::supervised("aggregate", b"unused", misbound)
                .stage_trust_unit(unit())
                .is_err()
        );
        let mut launch = Sandbox::supervised("reader.one", b"unused", a.clone());
        launch.stage_trust_unit(unit()).unwrap();
        assert!(launch.stage_trust_unit(unit()).is_err());
        b.revoke();
        assert!(launch.spawn_piped().is_err());
        assert!(TrustUnit::review(vec![member(a), member(b)], share).is_err());
    }

    #[test]
    fn private_state_stays_solo_and_late_mutations_do_not_enable_direct_access() {
        let p = Operation::private_storage().to_vec();
        let a = activation("first", p.clone());
        let b = activation("second", p);
        assert!(
            TrustUnit::review(
                vec![member(a.clone()), member(b)],
                Consent::ShareMemoryDataAndFailure
            )
            .is_err()
        );
        let solo = TrustUnit::review(vec![member(a.clone())], Consent::Alone).unwrap();
        let mut launch = Sandbox::supervised("first", b"unused", a.clone());
        launch.stage_trust_unit(solo).unwrap();
        launch.resources.gpu = Some("/dev/dri/renderD128".as_ref());
        assert_eq!(
            launch.spawn_piped().err().unwrap().to_string(),
            "worker resources changed after broker review"
        );
        #[cfg(target_os = "linux")]
        {
            use std::process::Stdio;
            let mut launch = Sandbox::supervised("first", b"unused", a.clone());
            launch.broker_only().unwrap();
            assert!(launch.spawn(Stdio::null(), Stdio::null()).is_err());
        }
        let mut launch = Sandbox::supervised("first", b"unused", a);
        launch.resources.files = Some(FileSet::default().with_authorizer(|_| false));
        launch.broker_only().unwrap();
        launch.resources.files = Some(FileSet::default().with_authorizer(|_| true));
        assert!(launch.broker_only().is_err());
        assert_eq!(
            launch.spawn_piped().err().unwrap().to_string(),
            "worker resources changed after broker review"
        );
        let anonymous = Local::new(EffectiveGrants::new(Level::User, 1, vec![]).unwrap());
        assert!(
            Sandbox::supervised("first", b"unused", anonymous)
                .broker_only()
                .is_err()
        );
    }

    #[test]
    fn withdrawal_during_authorization_closes_a_shared_file_gate() -> Result<(), Error> {
        use crate::files::{Broker, FileGrant, FileMode};
        use streaming_host_sdk::state::{StateError, worker::Files};
        let path = std::env::temp_dir().join(format!("sdk-unit-{}", std::process::id()));
        std::fs::File::create_new(&path)?;
        {
            let files = FileSet::open(&[FileGrant {
                name: "sample".into(),
                path: path.clone(),
                access: FileMode::Write,
            }])?;
            let make = |id| scoped_activation(id, files.operations().to_vec(), files.scope());
            let approval = make("unit");
            let b = make("two");
            let unit = TrustUnit::review(
                [make("one"), b.clone()]
                    .into_iter()
                    .map(|approval| Member {
                        approval,
                        authority: files.scope(),
                        image: b"sample",
                    })
                    .collect(),
                Consent::ShareMemoryDataAndFailure,
            )?;
            let channels = files.clone().with_authorizer(move |_| {
                b.revoke();
                true
            });
            let broker = Broker {
                approval: &approval,
                files: &channels,
                membership: Some(&unit.membership),
            };
            assert_eq!(
                broker.write("sample", b"withdrawn"),
                Err(StateError::Unavailable)
            );
            assert!(approval.active() && !unit.membership.active());
        }
        assert!(std::fs::read(&path)?.is_empty());
        std::fs::remove_file(path)?;
        Ok(())
    }

    #[test]
    fn snapshot_limits_are_checked_before_launch() {
        let empty = |id: &str| member(activation(id, vec![]));
        let mut one = empty("a");
        one.image = b"";
        assert!(TrustUnit::review(vec![one], Consent::Alone).is_err());
        let mut one = empty("a");
        one.authority = "";
        assert!(TrustUnit::review(vec![one], Consent::Alone).is_err());
        let members = (0..9).map(|n| empty(&format!("a{n}"))).collect();
        assert!(TrustUnit::review(members, Consent::ShareMemoryDataAndFailure).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn windows_encoder_cannot_be_attached_to_a_group_or_other_role() -> Result<(), Error> {
        use streaming_host_sdk::privileges::{WORKER_INTERFACE, WORKER_MAJOR};
        let media = || {
            let (r, _) = std::io::pipe().unwrap();
            let (_, w) = std::io::pipe().unwrap();
            Resources {
                encoder_channel: Some((r, w)),
                ..Default::default()
            }
        };
        let op = Operation {
            interface: WORKER_INTERFACE.into(),
            major: WORKER_MAJOR,
            operation: "encoder".into(),
        };
        let encoder = activation("one", vec![op.clone()]);
        assert!(media().prepare::<Mediator>(None).is_err());
        assert!(media().prepare(Some(&activation("one", vec![]))).is_err());
        let mut elevated = Policy::default();
        elevated.register(op.clone(), Access::Ordinary)?;
        let admin = elevated.activate(
            encoder.binding().clone(),
            &Request {
                level: Level::Admin,
                required: vec![op.clone()],
                ..Default::default()
            },
            vec![op.clone()],
        )?;
        assert!(media().prepare(Some(&admin)).is_err());
        media().prepare(Some(&encoder))?;
        let mut combined = media();
        combined.gpu = Some("gpu".as_ref());
        assert!(combined.prepare(Some(&encoder)).is_err());
        combined.gpu = None;
        combined.stdio_settings = true;
        assert!(combined.prepare(Some(&encoder)).is_err());
        combined.stdio_settings = false;
        combined.scoped_calls = true;
        assert!(combined.prepare(Some(&encoder)).is_err());
        combined.scoped_calls = false;
        combined.observer_error_replies = true;
        assert!(combined.prepare(Some(&encoder)).is_err());
        combined.observer_error_replies = false;
        // An empty table or an unapproved read slot is discarded. The only
        // additional file access permitted is a separately approved named read.
        use crate::files::{FileGrant, FileMode};
        combined.files = Some(FileSet::default());
        combined.prepare(Some(&encoder))?;
        assert!(combined.files.is_none());
        let path = std::env::temp_dir().join(format!("encoder-slot-{}", std::process::id()));
        std::fs::File::create_new(&path)?;
        let slot = |access| {
            FileSet::open(&[FileGrant {
                name: "preset".into(),
                path: path.clone(),
                access,
            }])
        };
        combined.files = Some(slot(FileMode::Read)?);
        combined.prepare(Some(&encoder))?;
        assert!(combined.files.is_none());
        let reader = activation("one", vec![op, FileAction::Read.operation("preset")?]);
        combined.files = Some(slot(FileMode::Read)?);
        combined.prepare(Some(&reader))?;
        assert!(combined.files.is_some());
        for mode in [FileMode::Write, FileMode::ReadWrite] {
            combined.files = Some(slot(mode)?);
            assert!(combined.prepare(Some(&reader)).is_err());
        }
        drop(combined);
        std::fs::remove_file(path)?;

        let launch = || Sandbox::supervised("one", b"unused", encoder.clone());
        let unit = || TrustUnit::review(vec![member(encoder.clone())], Consent::Alone);
        let mut conflict = launch();
        conflict.resources = media();
        assert!(conflict.broker_only().is_err());
        assert!(conflict.stage_trust_unit(unit()?).is_err());
        for library in [false, true] {
            let mut changed = launch();
            if library {
                changed.stage_trust_unit(unit()?)?;
            } else {
                changed.broker_only()?;
            }
            changed.resources = media();
            assert_eq!(
                changed.spawn_piped().err().unwrap().to_string(),
                "worker resources changed after broker review"
            );
        }
        encoder.revoke();
        assert!(media().prepare(Some(&encoder)).is_err());
        Ok(())
    }
}
