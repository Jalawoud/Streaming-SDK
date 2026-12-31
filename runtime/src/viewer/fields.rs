//! Per-activation registry of *open* providers. Weak entries do not keep
//! devices, modules or workers alive. Invitations are scoped by contract/key,
//! then resolved to the exact active image by the host.
use super::*;
use std::sync::Weak;
use streaming_client_plugins::viewer::{Live, LiveField, LiveRequest};

type Entry = (u64, Weak<Live>);
static OPEN: Mutex<Vec<Entry>> = Mutex::new(Vec::new());
static CHANGES: AtomicU64 = AtomicU64::new(1);

pub(super) fn generation() -> u64 {
    #[cfg(any(windows, target_os = "linux"))]
    return crate::plugins::authority::generation();
    #[cfg(not(any(windows, target_os = "linux")))]
    0
}

pub(crate) fn register(live: &Arc<Live>) {
    if let Ok(mut active) = OPEN.lock() {
        active.retain(|(g, w)| *g == generation() && w.strong_count() > 0);
        active.push((generation(), Arc::downgrade(live)));
        CHANGES.fetch_add(1, Ordering::Release);
    }
}

pub(crate) fn pacing_update() -> Option<(String, String)> {
    let open = OPEN.try_lock().ok()?;
    let now = generation();
    open.iter()
        .filter(|(g, _)| *g == now)
        .filter_map(|(_, weak)| weak.upgrade())
        .find(|p| p.contract() == "video-pacing/1" && p.active())?
        .take()
}

#[derive(Default)]
pub(super) struct Fields {
    pub requests: BTreeSet<LiveRequest>,
    rows: Vec<(Weak<Live>, LiveField, String)>,
    generation: u64,
    catalog: u64,
    #[cfg(test)]
    pub manager: Option<Arc<streaming_client_plugins::Manager>>,
}

impl Fields {
    fn manager(&self) -> &streaming_client_plugins::Manager {
        #[cfg(test)]
        if let Some(test) = self.manager.as_deref() {
            return test;
        }
        crate::plugins::manager()
    }

    pub fn new(requests: BTreeSet<LiveRequest>) -> Self {
        Self {
            requests,
            generation: generation(),
            ..Self::default()
        }
    }

    // Never return these requests or the host's row handles to a hook.
    // Both callers resolve and save against the same image and revision.
    pub(super) fn for_user() -> Self {
        let now = generation();
        let mut requests = BTreeSet::new();
        if let Ok(open) = OPEN.lock() {
            for (g, weak) in open.iter() {
                if *g == now
                    && let Some(provider) = weak.upgrade()
                {
                    requests.extend(provider.published_requests());
                }
            }
        }
        Self::new(requests)
    }

    pub(super) fn user_rows(&self) -> impl Iterator<Item = (usize, &LiveField)> {
        self.rows
            .iter()
            .enumerate()
            .filter_map(|(index, (weak, field, _))| {
                (self.generation == generation() && weak.upgrade()?.editable())
                    .then_some((index + 1, field))
            })
    }

    pub(super) fn save_user(
        &mut self,
        handle: usize,
        value: &Value,
        launcher: &launcher::Launcher,
    ) -> Result<Vec<u8>> {
        let revision = self
            .rows
            .get(handle.checked_sub(1).ok_or("invalid field")?)
            .map(|(_, _, token)| token.clone())
            .ok_or("invalid field")?;
        let current: Current = Arc::new(|| true);
        self.save(
            handle,
            &revision,
            value,
            &Cancellation::default(),
            launcher,
            &current,
        )
    }

    pub fn refresh(&mut self) {
        self.rows.clear();
        self.catalog = CHANGES.load(Ordering::Acquire);
        if self.requests.is_empty() || self.generation != generation() {
            return;
        }
        let Ok(open) = OPEN.lock().map(|v| v.clone()) else {
            return;
        };
        // Leave room for both 32-record telemetry windows. A verbose
        // choice list must not suppress visibility or base measurements.
        let mut remaining = REPLY_LIMIT - 48 * 1024;
        for (g, weak) in open {
            if g != self.generation {
                continue;
            }
            let Some(provider) = weak.upgrade() else {
                continue;
            };
            let Ok(fields) = provider.fields(self.manager(), &self.requests) else {
                continue;
            };
            for field in fields {
                if self.rows.len() < 16 {
                    let Ok(encoded) = serde_json::to_vec(&field) else {
                        continue;
                    };
                    let Some(left) = remaining.checked_sub(encoded.len() + 128) else {
                        continue;
                    };
                    remaining = left;
                    // A page revision alone is shared by all its keys and can
                    // repeat across sessions. Bind a fresh opaque token to this
                    // hook, this row and this open instance. Keep the real page
                    // revision private for the compare-and-save transaction.
                    let mut token = [0u8; 32];
                    if openssl::rand::rand_bytes(&mut token).is_ok() {
                        self.rows.push((weak.clone(), field, hex::encode(token)));
                    }
                }
            }
        }
    }

    pub fn snapshot(&mut self) -> Value {
        if self.catalog != CHANGES.load(Ordering::Acquire) {
            self.refresh();
        }
        Value::Array(
            self.rows
                .iter()
                .enumerate()
                .filter_map(|(index, (weak, field, token))| {
                    weak.upgrade()
                        .filter(|p| p.editable() && self.generation == generation())?;
                    Some(
                        json!({"handle":index+1,"contract":field.contract,"key":field.key,
                "revision":token,"value":field.value,"kind":field.spec.kind,
                "min":field.spec.min,"max":field.spec.max,"choices":field.spec.choices}),
                    )
                })
                .collect(),
        )
    }

    fn resolve(
        &self,
        handle: usize,
        revision: &str,
        value: &Value,
    ) -> Option<(Arc<Live>, &LiveField)> {
        let (weak, field, token) = self.rows.get(handle.checked_sub(1)?)?;
        if self.catalog != CHANGES.load(Ordering::Acquire) || revision != token {
            return None;
        }
        let provider = weak
            .upgrade()
            .filter(|p| p.editable() && self.generation == generation())?;
        field
            .accepts(&field.revision, value)
            .then_some((provider, field))
    }

    pub fn question(&self, handle: usize, revision: &str, value: &Value) -> Result<Value> {
        let (_, field) = self
            .resolve(handle, revision, value)
            .ok_or("unknown or stale live field")?;
        Ok(json!({"op":"set","owner":field.owner,"key":field.key,"value":value}))
    }

    pub fn save(
        &mut self,
        handle: usize,
        revision: &str,
        value: &Value,
        stop: &Cancellation,
        launcher: &launcher::Launcher,
        current: &Current,
    ) -> Result<Vec<u8>> {
        let (provider, field) = self.resolve(handle, revision, value).ok_or("stale field")?;
        let generation_at_review = self.generation;
        let revoked = launcher.revoked.clone();
        let origin = current.clone();
        let saved = provider.save_scoped(
            self.manager(),
            field,
            value,
            Arc::new(move || {
                !revoked.load(Ordering::Acquire) && generation_at_review == generation() && origin()
            }),
            || {
                self.catalog == CHANGES.load(Ordering::Acquire)
                    && !stop.stopped()
                    && launcher.active()
            },
        );
        CHANGES.fetch_add(1, Ordering::Release);
        self.refresh();
        Ok(serde_json::to_vec(
            &json!({"version":1,"saved":true,"confirmed_live":saved?}),
        )?)
    }
}
