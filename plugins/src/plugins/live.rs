//! A field belongs to an open provider, never to a caller-supplied file or
//! installation ID. Reuse plugin-settings/1 validation, revisions and lock.
use super::{
    manifest::Setting,
    packaged::{self, Provider},
    settings, store,
};
use crate::{Manager, Result, native::draw::EffectPlan};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::BTreeSet,
    fs::File,
    io::Read,
    path::Path,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
};

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct LiveRequest {
    pub contract: String,
    pub key: String,
}
impl LiveRequest {
    pub fn valid(&self) -> bool {
        matches!(
            self.contract.as_str(),
            "video-draw/1" | "video-filter/1" | "video-pacing/1"
        ) && super::manifest::symbol(&self.key, 64)
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct LiveField {
    pub owner: String,
    pub contract: String,
    pub key: String,
    pub revision: String,
    pub value: Value,
    pub spec: Setting,
}
impl LiveField {
    pub fn accepts(&self, revision: &str, value: &Value) -> bool {
        self.revision == revision && settings::accepts(&self.spec, value)
    }
}

/// Non-blocking check supplied by the host. Must not pin the worker or run IPC.
pub type Current = Arc<dyn Fn() -> bool + Send + Sync>;
pub type Delivery = Arc<dyn Fn(&str, &str) -> Result<Option<EffectPlan>> + Send + Sync>;
struct Pending {
    key: String,
    text: String,
    caller: Current,
}

fn until_revoked(revoked: Arc<AtomicBool>) -> Current {
    Arc::new(move || !revoked.load(Ordering::Acquire))
}

pub struct Live {
    id: String,
    contract: String,
    keys: BTreeSet<String>,
    legacy_publication: bool,
    specs: Vec<Setting>,
    schema: Vec<u8>,
    digest: [u8; 32],
    delivery: Option<(Current, Delivery)>,
    pending: Mutex<Option<Pending>>,
    updated: AtomicBool,
    plan: AtomicU32,
    closed: AtomicBool,
    authority: OnceLock<(streaming_security::Mediator, &'static str, bool)>,
}

fn digest(path: &Path) -> Result<[u8; 32]> {
    let mut file = File::open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() || meta.len() > 128 << 20 {
        return Err("invalid provider image".into());
    }
    let mut hash = openssl::sha::Sha256::new();
    let mut buf = [0; 16384];
    let mut reader = (&mut file).take((128 << 20) + 1);
    loop {
        let count = reader.read(&mut buf)?;
        if count == 0 {
            break;
        }
        if reader.limit() == 0 {
            return Err("provider image too large".into());
        }
        hash.update(&buf[..count]);
    }
    Ok(hash.finish())
}

fn schema(p: &Provider) -> Result<Vec<u8>> {
    Ok(serde_json::to_vec(&(
        &p.descriptor,
        &p.settings,
        &p.live_settings,
        p.legacy_publication,
    ))?)
}

impl Live {
    pub fn new(
        provider: &Provider,
        image: Option<[u8; 32]>,
        delivery: Option<(Current, Delivery)>,
    ) -> Result<Arc<Self>> {
        let digest = match image {
            Some(v) => v,
            None => digest(provider.path())?,
        };
        Ok(Arc::new(Self {
            id: provider.id().into(),
            contract: provider.descriptor.contract.clone(),
            keys: provider.live_settings.clone(),
            legacy_publication: provider.legacy_publication,
            specs: provider.settings.clone(),
            schema: schema(provider)?,
            digest,
            delivery,
            pending: Mutex::new(None),
            updated: AtomicBool::new(false),
            plan: AtomicU32::new(0),
            closed: AtomicBool::new(false),
            authority: OnceLock::new(),
        }))
    }

    // The bit order is the host's own with_settings() order, never key
    // names provided by the worker. Called once before registration.
    pub(crate) fn restrict_to_open(&mut self, config: &crate::manifest::Config, mask: u32) -> bool {
        let legacy = std::mem::take(&mut self.legacy_publication);
        if !matches!(self.contract.as_str(), "video-draw/1" | "video-pacing/1")
            || config.len() > 32
            || (config.len() < 32 && (mask >> config.len()) != 0)
        {
            self.keys.clear();
            return false;
        }
        self.keys = config
            .keys()
            .enumerate()
            .filter(|(i, key)| {
                mask & (1_u32 << i) != 0
                    && (legacy || self.keys.contains(*key))
                    && self.specs.iter().any(|spec| spec.key == **key)
            })
            .map(|(_, key)| key.clone())
            .collect();
        !self.keys.is_empty()
    }

    pub fn id(&self) -> &str {
        &self.id
    }
    pub fn contract(&self) -> &str {
        &self.contract
    }
    /// Candidate rows for the host's own controls. A viewer hook must use
    /// its declared requests instead. The live ABI can narrow this set at
    /// open, including for an image without a manifest publication.
    pub fn published_requests(&self) -> impl Iterator<Item = LiveRequest> + '_ {
        self.keys
            .iter()
            .map(|key| LiveRequest {
                contract: self.contract.clone(),
                key: key.clone(),
            })
            .filter(LiveRequest::valid)
    }
    pub fn active(&self) -> bool {
        !self.closed.load(Ordering::Acquire)
    }
    /// Bind the same revocable callback grant used at provider admission.
    /// Direct hosts without an authorizer remain responsible for admission.
    pub fn bind_authority(
        &self,
        grant: streaming_security::Mediator,
        slot: crate::Slot,
        effect_plan: bool,
    ) -> Result<()> {
        self.authority
            .set((grant, slot.interface(), effect_plan))
            .map_err(|_| "live setting authority already bound".into())
    }

    pub fn editable(&self) -> bool {
        self.active()
            && self.delivery.as_ref().is_none_or(|(current, _)| current())
            && self.authority.get().is_none_or(|(g, interface, plan)| {
                g.allows(interface, 1, "settings")
                    && (!plan || g.allows(interface, 1, "effect-plan"))
            })
    }
    pub fn retire(&self) {
        self.closed.store(true, Ordering::Release);
    }

    pub fn effect_plan(&self) -> Option<EffectPlan> {
        let word = self.plan.load(Ordering::Acquire);
        (word != 0).then_some(EffectPlan {
            size: size_of::<EffectPlan>() as u32,
            scale: (word >> 16) & 1,
            deband: (word >> 8) & 255,
            dither: word & 255,
        })
    }
    pub fn set_effect_plan(&self, value: EffectPlan) {
        if value.valid() {
            let word = (1 << 31) | (value.scale << 16) | (value.deband << 8) | value.dither;
            self.plan.store(word, Ordering::Release);
        }
    }

    fn resolve(&self, manager: &Manager) -> Result<Provider> {
        let provider = packaged::inventory(manager)
            .into_iter()
            .find(|p| p.id() == self.id)
            .ok_or("provider no longer selected")?;
        if !self.editable()
            || schema(&provider)? != self.schema
            || digest(provider.path())? != self.digest
        {
            return Err("provider changed during playback".into());
        }
        Ok(provider)
    }

    pub fn fields(
        &self,
        manager: &Manager,
        requested: &BTreeSet<LiveRequest>,
    ) -> Result<Vec<LiveField>> {
        if !requested
            .iter()
            .any(|r| self.contract == r.contract && self.keys.contains(&r.key))
        {
            return Ok(Vec::new());
        }
        let provider = self.resolve(manager)?;
        let page = provider.page(&store::read_core(manager)?)?;
        if page.invalid {
            return Err("invalid provider settings".into());
        }
        Ok(page
            .settings
            .iter()
            .filter(|spec| {
                self.keys.contains(&spec.key)
                    && requested.contains(&LiveRequest {
                        contract: self.contract.clone(),
                        key: spec.key.clone(),
                    })
            })
            .map(|spec| LiveField {
                owner: self.id.clone(),
                contract: self.contract.clone(),
                key: spec.key.clone(),
                value: page.config[&spec.key].clone(),
                revision: page.revision.clone(),
                spec: spec.clone(),
            })
            .collect())
    }

    /// Called only after explicit approval on the private control thread.
    /// A false return means persisted but not confirmed live.
    pub fn save(
        &self,
        manager: &Manager,
        field: &LiveField,
        value: &Value,
        revoked: Arc<AtomicBool>,
        current: impl Fn() -> bool,
    ) -> Result<bool> {
        self.save_scoped(manager, field, value, until_revoked(revoked), current)
    }

    /// Retain the originating scope's nonblocking lifetime check through
    /// consumption of a deferred native or pacing callback. The page check
    /// is only valid until the host commits the approved revision.
    pub fn save_scoped(
        &self,
        manager: &Manager,
        field: &LiveField,
        value: &Value,
        caller: Current,
        page_current: impl Fn() -> bool,
    ) -> Result<bool> {
        let active = || self.editable() && caller() && page_current();
        if !active()
            || self.id != field.owner
            || self.contract != field.contract
            || !self.keys.contains(&field.key)
            || self.updated.load(Ordering::Acquire)
        {
            return Err("unavailable live setting".into());
        }
        store::change_core(manager, |prefs| {
            let provider = self.resolve(manager)?;
            let page = provider.page(prefs)?;
            let mut next = prefs.get(&self.id).cloned().unwrap_or_default();
            next.insert(field.key.clone(), value.clone());
            page.check(&field.revision, &next)?;
            if page.invalid || !active() {
                return Err("setting approval expired".into());
            }
            prefs.insert(self.id.clone(), next);
            Ok(())
        })?;
        if !active() {
            return Ok(false);
        }
        // Persistence is complete. A racing revocation, provider shutdown or
        // busy delivery path cannot turn an approved save into a failed save.
        Ok(self
            .apply_scoped(&field.key, value, caller)
            .unwrap_or(false))
    }

    /// For an application that already owns approval and persistence.
    pub fn apply(&self, key: &str, value: &Value, revoked: Arc<AtomicBool>) -> Result<bool> {
        self.apply_scoped(key, value, until_revoked(revoked))
    }

    fn apply_scoped(&self, key: &str, value: &Value, caller: Current) -> Result<bool> {
        if !self.editable()
            || !self.keys.contains(key)
            || !caller()
            || !self
                .specs
                .iter()
                .any(|s| s.key == key && settings::accepts(s, value))
        {
            return Err("field unavailable".into());
        }
        let text = match value {
            Value::String(s) => s.clone(),
            _ => value.to_string(),
        };
        if text.len() > 128 || text.contains('\0') {
            return Err("invalid field value".into());
        }
        if let Some((_, send)) = self.delivery.as_ref() {
            let result = send(key, &text);
            if !self.editable() || !caller() {
                return Ok(false);
            }
            return match result {
                Ok(Some(plan)) if plan.valid() => {
                    self.set_effect_plan(plan);
                    Ok(true)
                }
                Ok(None) => Ok(true),
                _ => Ok(false),
            };
        }
        let mut pending = self.pending.lock().map_err(|_| "provider unavailable")?;
        if pending.is_some() {
            return Err("setting still pending".into());
        }
        *pending = Some(Pending {
            key: key.into(),
            text,
            caller,
        });
        self.updated.store(true, Ordering::Release);
        Ok(false)
    }

    /// Native callbacks run on the owning context's normal thread. The hot
    /// path does one atomic load, never an IPC operation or a blocking lock.
    pub fn take(&self) -> Option<(String, String)> {
        if !self.updated.load(Ordering::Acquire) {
            return None;
        }
        let mut slot = self.pending.try_lock().ok()?;
        let pending = slot.take()?;
        self.updated.store(false, Ordering::Release);
        // A queued update already passed the immutable operation grant. Only
        // its revocation bit can change. Do not call an audit sink here.
        (self.active()
            && self.authority.get().is_none_or(|(g, _, _)| g.active())
            && (pending.caller)())
        .then_some((pending.key, pending.text))
    }
}
