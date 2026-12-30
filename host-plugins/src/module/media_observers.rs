//! One signed portable observer and its signed worker adapter. Review both
//! under a single source, app, user and PLAY before attaching to StreamHooks.
//! Nothing here authorizes native execution, writable data or service calls.
use super::{VerifiedModule, read_regular_file};
use crate::{
    Database, Error,
    permissions::{Activation, Deployment, Review, Status, check_launch},
};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};
use streaming_host_sdk::{
    privileges::{Level, WORKER_INTERFACE, WORKER_MAJOR},
    session::{StreamInfo, media_copy::Source},
};
use streaming_sandbox::WorkerAccount;
#[cfg(windows)]
pub use streaming_sandbox::windows::eligible_user_session;

mod delivery;
mod hooks;
pub use hooks::{MediaObserver, Metrics};

#[derive(Deserialize, Clone, Copy)]
#[serde(deny_unknown_fields)]
struct Selector {
    app_id: u32,
    session_id: u64,
    generation: u64,
    source: Source,
    raw_divisor: Option<u8>,
}

impl Selector {
    fn raw_divisor(self) -> u8 {
        self.raw_divisor.unwrap_or(1)
    }

    fn matches(self, info: &StreamInfo) -> bool {
        self.app_id == info.app_id
            && self.session_id == info.session_id
            && self.generation == info.generation
            && (self.source != Source::Opus || info.audio)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Installed {
    id: String,
    pinned_key: PathBuf,
    signature: PathBuf,
    executable: PathBuf,
}

impl Installed {
    fn verify(self, source: Source) -> Result<VerifiedModule, Error> {
        for path in [&self.pinned_key, &self.executable, &self.signature] {
            absolute(path)?;
        }
        let image = VerifiedModule::verify_files(
            &self.id,
            &self.pinned_key,
            &self.executable,
            &self.signature,
        )?;
        let request = image
            .privilege_request()
            .ok_or("expected a signed v2 media declaration")?;
        let requested = |op: &streaming_host_sdk::privileges::Operation| {
            op.interface == WORKER_INTERFACE
                && op.major == WORKER_MAJOR
                && op.operation == source.operation()
        };
        if request.level != Level::User
            || image.private_defaults
            || image.artifact.len() > 64 << 20
            || !request.required.iter().all(requested)
            || !request
                .required
                .iter()
                .chain(&request.optional)
                .any(requested)
        {
            return Err(
                "media copies require a signed User declaration for this source alone".into(),
            );
        }
        Ok(image)
    }
}

fn absolute(path: &Path) -> Result<(), Error> {
    if !path.is_absolute()
        || path
            .components()
            .any(|p| p == std::path::Component::ParentDir)
    {
        return Err("expected an absolute operator path without parent traversal".into());
    }
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    version: u32,
    stream: Selector,
    observer: Installed,
    adapter: Installed,
    worker_account: Option<WorkerAccount>,
}

struct Role {
    image: VerifiedModule,
    policy: Deployment<'static>,
    review: Review,
}

impl Role {
    fn consent(&self) -> Result<String, Error> {
        // A launch consumes both approvals independently. Reapproving just
        // one member must not silently renew its partner.
        let review = &self.review;
        Ok(
            data_encoding::HEXLOWER.encode(&Sha256::digest(serde_json::to_vec(&(
                &review.owner,
                &review.artifact,
                &review.scope,
                review.revision,
            ))?)),
        )
    }

    fn inspect(
        db: &Database,
        account: WorkerAccount,
        image: VerifiedModule,
        label: String,
        source: Source,
    ) -> Result<Self, Error> {
        let policy = Deployment::new(label, account);
        let policy = if image
            .privilege_request()
            .is_some_and(|r| !r.required.is_empty())
        {
            policy.requiring_user(source.operation())
        } else {
            policy.channel(source.operation(), true)
        };
        let review = policy
            .preview(&image, db)?
            .ok_or("missing media copy review")?;
        Ok(Self {
            image,
            policy,
            review,
        })
    }

    fn activate(
        self,
        db: &Database,
        source: Source,
    ) -> Result<(VerifiedModule, Activation), Error> {
        let logger = crate::diagnostic_logger(self.image.owner());
        self.image
            .prepare_launch(Some(db), &logger)?
            .ok_or("media observer driver unavailable")?;
        let approval = self
            .policy
            .authorize(&self.image, Some(db))?
            .ok_or("missing media approval")?;
        check_launch(&self.image, Some(&approval))?;
        if approval.mediator().binding().revision != self.review.revision
            || approval.mediator().grants().operations().len() != 1
            || !approval
                .user_gate(source.operation())
                .is_some_and(|gate| gate.active())
        {
            return Err("media copy approval changed or is incomplete".into());
        }
        Ok((self.image, approval))
    }
}

/// Pinned, verified bytes for a trusted operator review. Inspecting never
/// starts a worker or opens a media source.
pub struct MediaDeployment {
    selector: Selector,
    account: WorkerAccount,
    db: Database,
    observer: Role,
    adapter: Role,
    receipt: String,
    consumed: bool,
}

impl MediaDeployment {
    pub fn inspect(application: &str, database: &Path, config: &Path) -> Result<Self, Error> {
        super::validate_id(application)?;
        absolute(config)?;
        let bytes = read_regular_file(config, 64 << 10)?;
        let Config {
            version,
            stream,
            observer,
            adapter,
            worker_account,
        } = serde_json::from_slice(&bytes)?;
        if version != 1 || stream.session_id == 0 || stream.generation == 0 {
            return Err("expected one specific session and PLAY generation".into());
        }
        let sample_label = match (stream.source, stream.raw_divisor) {
            (_, None) | (Source::RawVideo, Some(1)) => String::new(),
            (Source::RawVideo, Some(n @ (2 | 4 | 8 | 16 | 32))) => {
                format!(" · raw grid 1/{n} per axis")
            }
            _ => return Err("raw_divisor requires raw_video and 1, 2, 4, 8, 16 or 32".into()),
        };
        let account = WorkerAccount::select(worker_account)?;
        let observer = observer.verify(stream.source)?;
        let adapter = adapter.verify(stream.source)?;
        if observer.owner() == adapter.owner()
            || !matches!(adapter.reuse, super::manifest::WorkerReuse::Independent)
        {
            return Err("the adapter must have an independent identity and reuse policy".into());
        }
        let label = format!(
            "Media copy v1 · {application} · app {} · session {} · generation {} · {}{sample_label} · observer {} {} · adapter {} {}",
            stream.app_id,
            stream.session_id,
            stream.generation,
            stream.source.operation(),
            observer.owner(),
            observer.artifact_digest(),
            adapter.owner(),
            adapter.artifact_digest()
        );
        let db = Database::open(database)?;
        let observer = Role::inspect(
            &db,
            account,
            observer,
            format!("observer · {label}"),
            stream.source,
        )?;
        let adapter = Role::inspect(
            &db,
            account,
            adapter,
            format!("adapter · {label}"),
            stream.source,
        )?;
        let (consumed, _) = db.initialize_builtin("isolated-media", |_, store| {
            Ok(store.get(&observer.consent()?)?.is_some()
                || store.get(&adapter.consent()?)?.is_some())
        })?;
        // Both role scopes contain the other verified image. Pin every
        // reviewed revision and the operator-provided deployment as well.
        let receipt = data_encoding::HEXLOWER.encode(&Sha256::digest(serde_json::to_vec(&(
            &observer.review,
            &adapter.review,
            database,
            config,
            Sha256::digest(&bytes).as_slice(),
        ))?));
        Ok(Self {
            selector: stream,
            account,
            db,
            observer,
            adapter,
            receipt,
            consumed,
        })
    }

    fn approved(&self) -> bool {
        // The sampling policy is part of each independent reviewed scope.
        // A role approval for the full-resolution stream cannot authorize a
        // reduced copy, or vice versa.
        // Role::inspect derives each DB review key from the stable generated
        // deployment label, which includes the raw divisor. The DB only
        // returns Approved for that exact scope; no prefix matching here.
        !self.consumed
            && [&self.observer, &self.adapter].into_iter().all(|role| {
                role.review.status == Status::Approved
                    && role.review.approved.len() == 1
                    && role.review.approved[0].operation == self.selector.source.operation()
            })
    }

    pub fn summary(&self) -> Value {
        json!({
            "observer": self.observer.review,
            "adapter": self.adapter.review,
            "consumed": self.consumed,
            "one_use_receipt": self.approved().then_some(&self.receipt),
        })
    }

    /// Only accept a locally confirmed receipt. A provider reopen or server
    /// restart must not reuse an old PLAY approval with recycled numeric IDs.
    pub fn activate(self, receipt: &str) -> Result<MediaObserver, Error> {
        if !self.approved() || receipt != self.receipt {
            return Err("missing or mismatched approved media receipt".into());
        }
        let observer_key = self.observer.consent()?;
        let adapter_key = self.adapter.consent()?;
        let (library, member) = self.observer.activate(&self.db, self.selector.source)?;
        let (worker, adapter) = self.adapter.activate(&self.db, self.selector.source)?;
        // Idempotence key is independent of filename and JSON spelling.
        self.db.initialize_builtin("isolated-media", |_, store| {
            for key in [&observer_key, &adapter_key] {
                if store.get(key)?.is_some() {
                    return Err("this media approval was already used".into());
                }
                store.put(key, &[1])?;
            }
            Ok(())
        })?;
        let launch = Launch {
            account: self.account,
            library,
            worker,
            member,
            adapter,
            authority: self.receipt,
        };
        Ok(MediaObserver::new(self.selector, launch))
    }
}

struct Launch {
    account: WorkerAccount,
    library: VerifiedModule,
    worker: VerifiedModule,
    member: Activation,
    adapter: Activation,
    authority: String,
}
