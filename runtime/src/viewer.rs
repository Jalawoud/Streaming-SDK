//! One authoritative viewer state per playback. Frame and audio producers
//! only attempt a bounded local copy. The session hook owns its own cursor,
//! consent, proposal deadline and result, all dropped with its connection.
use crate::control::{Cancellation, Result};
use serde_json::{Value, json};
use std::{
    collections::{BTreeSet, VecDeque},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};
use streaming_client_plugins::{
    native::extra::AudioMetrics,
    negotiation::ViewerGrant as Grant,
    pacing::PacingDetail,
    viewer::{Current, Proposal, REPLY_LIMIT},
};
pub(crate) mod controller;
pub(crate) mod fields;
mod launcher;
mod menu;
#[cfg(any(sdl_controllers, test))]
pub(crate) mod navigation;
mod pcm;
pub(crate) use launcher::listen;

const WINDOW: usize = 32;
const FRESH: Duration = Duration::from_secs(1);

struct History<T> {
    series: VecDeque<(Instant, T)>,
    last: u64,
}

impl<T: Copy> Default for History<T> {
    fn default() -> Self {
        Self {
            series: VecDeque::with_capacity(WINDOW),
            last: 0,
        }
    }
}

impl<T: Copy + PartialEq> History<T> {
    fn push(&mut self, sample: T) {
        if self.series.back().is_some_and(|(_, v)| *v == sample) {
            return;
        }
        if self.series.len() == WINDOW {
            self.series.pop_front();
        }
        self.series.push_back((Instant::now(), sample));
        self.last += 1;
    }

    fn read(&self, cursor: &mut u64) -> Vec<T> {
        let take = self.last.saturating_sub(*cursor).min(WINDOW as u64) as usize;
        *cursor = self.last;
        let mut out = Vec::with_capacity(take);
        if take != 0 {
            let now = Instant::now();
            for (at, sample) in self.series.range(self.series.len() - take..) {
                if now.duration_since(*at) < FRESH {
                    out.push(*sample);
                }
            }
        }
        out
    }
}

#[derive(Default)]
pub(crate) struct Viewer {
    // Low bit = visible. The whole word is an opaque monotonically advancing
    // revision. A stale menu write never overwrites a newer hotkey event.
    state: AtomicU64,
    // A read-only projection of the launch request. Never expose argv, paths,
    // endpoints, game IDs, certificates or provider-specific launch fields.
    profile: OnceLock<Value>,
    menu: Mutex<Vec<menu::Row>>,
    pub(crate) controllers: controller::Bus,
    #[cfg(any(sdl_controllers, test))]
    pub(crate) navigation: navigation::Navigation,
    audio: Mutex<History<AudioMetrics>>,
    media_hooks: pcm::Media,
    pacing: Mutex<History<PacingDetail>>,
}

impl Viewer {
    #[cfg(all(test, any(target_os = "linux", all(windows, target_env = "gnu"))))]
    pub(crate) fn history_bytes(&self) -> usize {
        self.audio.lock().unwrap().series.capacity() * size_of::<(Instant, AudioMetrics)>()
            + self.pacing.lock().unwrap().series.capacity() * size_of::<(Instant, PacingDetail)>()
    }

    pub fn profile(&self, kbps: u64, vsync: bool, vrr: Option<crate::video::VrrSettings>) {
        let _ = self.profile.set(json!({
            "kbps": kbps,
            "vsync": vsync,
            "vrr": vrr.is_some_and(|v| v.0[0] == 1)
        }));
    }

    pub fn set(&self, visible: bool) {
        let _ = self
            .state
            .try_update(Ordering::AcqRel, Ordering::Acquire, |n| {
                (n & 1 != visible as u64).then(|| n.wrapping_add(1))
            });
    }

    pub fn visible(&self) -> bool {
        self.state.load(Ordering::Acquire) & 1 != 0
    }

    pub fn toggle(&self) {
        self.state.fetch_add(1, Ordering::AcqRel);
    }

    pub fn audio(&self, sample: AudioMetrics) {
        if sample.valid()
            && let Ok(mut history) = self.audio.try_lock()
        {
            history.push(sample);
        }
    }
    pub fn pacing(&self, sample: PacingDetail) {
        if sample.valid()
            && let Ok(mut history) = self.pacing.try_lock()
        {
            history.push(sample);
        }
    }
}

struct Pending {
    tag: u32,
    proposal: Proposal,
    question: launcher::Question,
}

/// Never shared between hooks or carried to a subsequent activation.
pub(crate) struct Scope {
    viewer: Arc<Viewer>,
    id: String,
    current: Current,
    lifetime: Arc<()>,
    menu_aliases: Vec<menu::Alias>,
    digest: Option<[u8; 32]>,
    #[cfg(any(sdl_controllers, test))]
    navigation: Option<Arc<navigation::Lease>>,
    grants: BTreeSet<Grant>,
    controller: Option<Arc<controller::Lease>>,
    read: Option<bool>,
    fields: fields::Fields,
    audio_cursor: u64,
    media_slot: Option<usize>,
    pacing_cursor: u64,
    pending: Option<Pending>,
    last_action: Option<Instant>,
    launcher: Option<Arc<launcher::Launcher>>,
}

impl Scope {
    pub fn new(
        viewer: Arc<Viewer>,
        id: String,
        digest: Option<[u8; 32]>,
        grants: BTreeSet<Grant>,
        requests: BTreeSet<streaming_client_plugins::viewer::LiveRequest>,
        current: Current,
    ) -> Self {
        let lifetime = Arc::new(());
        let alive = Arc::downgrade(&lifetime);
        Self {
            viewer,
            id,
            current: Arc::new(move || alive.strong_count() != 0 && current()),
            lifetime,
            menu_aliases: Vec::new(),
            grants,
            controller: None,
            read: None,
            fields: fields::Fields::new(requests),
            audio_cursor: 0,
            media_slot: None,
            pacing_cursor: 0,
            pending: None,
            digest,
            #[cfg(any(sdl_controllers, test))]
            navigation: None,
            last_action: None,
            launcher: launcher::current(),
        }
    }

    pub fn until(mut self, stop: Arc<Cancellation>) -> Self {
        let active = self.current;
        self.current = Arc::new(move || !stop.stopped() && active());
        self
    }

    fn read_grants(&self) -> impl Iterator<Item = Grant> + '_ {
        self.grants.iter().copied().filter(|g| {
            (cfg!(any(sdl_controllers, test)) && *g == Grant::Navigation)
                || (controller::SUPPORTED && *g == Grant::ControllerActivity)
                || matches!(
                    g,
                    Grant::Read
                        | Grant::Change
                        | Grant::Pacing
                        | Grant::Audio
                        | Grant::VideoSamples
                        | Grant::AudioSamples
                        | Grant::AudioMix
                        | Grant::FieldRead
                        | Grant::StreamRead
                        | Grant::MenuContribute
                        | Grant::MenuAction
                        | Grant::MenuRead
                        | Grant::MenuActivate
                )
        })
    }

    fn snapshot(&mut self) -> Result<Vec<u8>> {
        // Serialize the typed records once, after releasing each history
        // lock. No intermediate per-sample JSON maps or copied field names.
        use serde::{Serializer, ser::SerializeMap};
        let mut reply = Vec::with_capacity(128);
        let mut writer = serde_json::Serializer::new(&mut reply);
        let mut state = writer.serialize_map(None)?;
        state.serialize_entry("version", &1u8)?;
        if self.read == Some(true)
            && let Some(activity) = self.controller.as_ref().and_then(|lease| lease.read())
        {
            state.serialize_entry("controller", &activity)?;
        }
        if self.read == Some(true) && self.grants.contains(&Grant::MenuRead) {
            state.serialize_entry("menu", &self.menu_list()?)?;
        }
        if self.read == Some(true) && self.grants.contains(&Grant::MenuContribute) {
            let (published, action) = self.menu_poll()?;
            state.serialize_entry("published", &published)?;
            if let Some(id) = action {
                state.serialize_entry("menu_action", &id)?;
            }
        }
        #[cfg(any(sdl_controllers, test))]
        if let Some(lease) = &self.navigation
            && let Some(actions) = lease.read()
        {
            state.serialize_entry("navigation", &actions)?;
        }
        if self.grants.contains(&Grant::StreamRead)
            && let Some(profile) = self.viewer.profile.get()
        {
            state.serialize_entry("profile", profile)?;
        }
        if self.grants.contains(&Grant::FieldRead) {
            state.serialize_entry("fields", &self.fields.snapshot())?;
        }
        if self.grants.contains(&Grant::Read) {
            let revision = self.viewer.state.load(Ordering::Acquire);
            state.serialize_entry("revision", &revision)?;
            state.serialize_entry("visible", &(revision & 1 != 0))?;
        }
        if self.grants.contains(&Grant::Pacing) {
            let samples = self
                .viewer
                .pacing
                .lock()
                .map_err(|_| "metrics unavailable")?
                .read(&mut self.pacing_cursor);
            if !samples.is_empty() {
                state.serialize_entry("pacing", &samples)?;
            }
        }
        if self.grants.contains(&Grant::Audio) {
            let samples = self
                .viewer
                .audio
                .lock()
                .map_err(|_| "metrics unavailable")?
                .read(&mut self.audio_cursor);
            if !samples.is_empty() {
                state.serialize_entry("audio", &samples)?;
            }
        }
        if let Some(picture) = self.picture_snapshot() {
            state.serialize_entry("picture", &picture)?;
        }
        if let Some(samples) = self.pcm_snapshot() {
            state.serialize_entry("samples", &samples)?;
        }
        state.end()?;
        if reply.len() > REPLY_LIMIT
            || !(self.current)()
            || !self.launcher.as_ref().is_some_and(|l| l.active())
        {
            return Err("viewer response too large or hook retired".into());
        }
        Ok(reply)
    }

    fn live(&self, stop: &Cancellation) -> bool {
        !stop.stopped() && (self.current)() && self.launcher.as_ref().is_some_and(|l| l.active())
    }

    pub fn waiting(&self) -> bool {
        self.pending.is_some()
    }

    pub fn request(
        &mut self,
        stop: &Cancellation,
        tag: u32,
        bytes: &[u8],
    ) -> Result<Option<Vec<u8>>> {
        if self.waiting() || !self.live(stop) {
            return Err("viewer unavailable".into());
        }
        let proposal = Proposal::parse(bytes).ok_or("invalid viewer proposal")?;
        let question = match &proposal {
            Proposal::Snapshot {} if self.read_grants().next().is_some() => match self.read {
                Some(true) => return self.snapshot().map(Some),
                Some(false) => return Err("viewer request declined".into()),
                None => {
                    json!({"op":"access","scopes":self.read_grants().collect::<Vec<_>>(),"fields":self.fields.requests })
                }
            },
            Proposal::Contribute { id, label } => {
                return self.menu_publish(&[(id, label)]).map(Some);
            }
            Proposal::Contributions { items } => {
                let rows: Vec<_> = items
                    .iter()
                    .map(|(id, label)| (id.as_str(), label.as_str()))
                    .collect();
                return self.menu_publish(&rows).map(Some);
            }
            Proposal::Withdraw {} => return self.menu_publish(&[]).map(Some),
            Proposal::Trim {
                speaker_mask,
                gains,
            } => {
                return self.trim(*speaker_mask, gains).map(Some);
            }
            Proposal::Mix {
                gain,
                balance,
                mono,
                ceiling,
            } => {
                return self.mix(*gain, *balance, *mono, *ceiling).map(Some);
            }
            Proposal::Visibility { revision, visible }
                if self.read == Some(true) && self.grants.contains(&Grant::Change) =>
            {
                let next = revision.wrapping_add((revision & 1 != *visible as u64) as u64);
                self.viewer
                    .state
                    .compare_exchange(*revision, next, Ordering::AcqRel, Ordering::Acquire)
                    .map_err(|_| "stale viewer state")?;
                return self.snapshot().map(Some);
            }
            _ => {
                let required = match &proposal {
                    Proposal::Controller { deadzone, rumble } if controller::SUPPORTED => {
                        if rumble.is_some() && !self.grants.contains(&Grant::FeedbackAttenuate) {
                            return Err("undeclared motor adjustment".into());
                        }
                        if deadzone.is_some() {
                            Grant::ControllerDeadzone
                        } else {
                            Grant::FeedbackAttenuate
                        }
                    }
                    Proposal::Settings { patch } if valid_settings(patch) => Grant::Settings,
                    Proposal::Reconnect { patch }
                        if valid_settings(patch) && self.grants.contains(&Grant::Settings) =>
                    {
                        Grant::Reconnect
                    }
                    Proposal::Set { .. } if self.read == Some(true) => Grant::FieldChange,
                    Proposal::Activate { .. } if self.read == Some(true) => Grant::MenuActivate,
                    Proposal::Disconnect {} => Grant::Disconnect,
                    Proposal::End {} => Grant::End,
                    _ => return Err("undeclared viewer proposal".into()),
                };
                if !self.grants.contains(&required)
                    || self
                        .last_action
                        .is_some_and(|at| at.elapsed() < Duration::from_secs(2))
                {
                    return Err("viewer action unavailable".into());
                }
                self.last_action = Some(Instant::now());
                match &proposal {
                    Proposal::Set {
                        handle,
                        revision,
                        value,
                    } => self.fields.question(*handle, revision, value)?,
                    Proposal::Activate { revision } => self.menu_question(revision)?,
                    _ => serde_json::to_value(&proposal)?,
                }
            }
        };
        let question = self.launcher.as_ref().ok_or("no launcher")?.ask(
            &self.id,
            self.digest.map(hex::encode).as_deref(),
            question,
        )?;
        self.pending = Some(Pending {
            tag,
            proposal,
            question,
        });
        Ok(None) // Continue observations while the trusted user prompt is open.
    }

    pub fn complete(&mut self, stop: &Cancellation) -> Option<(u32, Option<Vec<u8>>)> {
        let mut pending = self.pending.take()?;
        let access = matches!(pending.proposal, Proposal::Snapshot {});
        let decision = if self.live(stop) {
            pending.question.poll(
                access
                    || matches!(
                        pending.proposal,
                        Proposal::Set { .. }
                            | Proposal::Activate { .. }
                            | Proposal::Controller { .. }
                    ),
            )
        } else {
            Some(false)
        };
        let Some(accepted) = decision else {
            self.pending = Some(pending);
            return None;
        };
        let reply = if access {
            let observe = controller::SUPPORTED && self.grants.contains(&Grant::ControllerActivity);
            let accepted =
                accepted && (!observe || self.controller_lease().is_some()) && self.grant_media();
            self.read = Some(accepted);
            if accepted {
                if observe && let Some(lease) = &self.controller {
                    lease.watch();
                }
                self.fields.refresh();
                #[cfg(any(sdl_controllers, test))]
                if self.grants.contains(&Grant::Navigation) {
                    self.navigation = self.viewer.navigation.grant(
                        &self.id,
                        self.digest,
                        self.launcher.as_ref()?.revoked.clone(),
                        self.current.clone(),
                    );
                }
                self.snapshot().ok()
            } else {
                None
            }
        } else if accepted && let Proposal::Controller { deadzone, rumble } = pending.proposal {
            self.controller_lease()
                .is_some_and(|lease| lease.set(deadzone, rumble))
                .then(|| br#"{"version":1,"accepted":true}"#.to_vec())
        } else if accepted
            && let Proposal::Set {
                handle,
                revision,
                value,
            } = &pending.proposal
        {
            self.fields
                .save(
                    *handle,
                    revision,
                    value,
                    stop,
                    self.launcher.as_ref()?,
                    &self.current,
                )
                .ok()
        } else if accepted && let Proposal::Activate { revision } = &pending.proposal {
            self.menu_activate(revision).ok()
        } else if accepted {
            if let Proposal::Settings { patch } = &pending.proposal
                && let Some(visible) = patch["video"]["stats"].as_bool()
            {
                self.viewer.set(visible);
            }
            Some(br#"{"version":1,"accepted":true}"#.to_vec())
        } else {
            None
        };
        Some((pending.tag, reply))
    }
}

fn valid_settings(patch: &Value) -> bool {
    patch.get("vrr").is_none_or(|v| {
        v.as_str()
            .is_some_and(|s| crate::video::VrrSettings::parse(s).is_ok())
    })
}

#[cfg(test)]
impl Scope {
    pub(crate) fn test_manager(&mut self, manager: Arc<streaming_client_plugins::Manager>) {
        self.fields.manager = Some(manager);
    }

    #[cfg(any(target_os = "linux", all(windows, target_env = "gnu")))]
    pub(crate) fn test_connected(&self) -> bool {
        self.launcher.as_ref().is_some_and(|l| l.active())
    }

    pub(crate) fn fixture(&mut self, manager: Arc<streaming_client_plugins::Manager>) {
        self.launcher = Some(Arc::default());
        self.test_manager(manager);
        self.answer("hello 0123456789abcdef0123456789abcdef");
    }

    pub(crate) fn answer(&self, body: &str) {
        assert!(
            self.launcher
                .as_ref()
                .unwrap()
                .receive(&format!("viewer {body}"))
        );
    }

    pub(crate) fn check_field_token_is_scoped(&mut self) {
        let first = self.fields.snapshot();
        let token = first[0]["revision"].as_str().expect("selected peer");
        let change = json!(112);
        assert!(self.fields.question(1, token, &change).is_ok());
        assert!(self.fields.question(1, token, &json!(-1)).is_err());
        let mut other = fields::Fields::new(self.fields.requests.clone());
        other.manager = self.fields.manager.clone();
        other.refresh();
        let foreign = other.snapshot();
        assert_ne!(foreign[0]["revision"], first[0]["revision"]);
        assert!(other.question(1, token, &change).is_err());
        other.refresh();
        assert!(
            other
                .question(1, foreign[0]["revision"].as_str().unwrap(), &change)
                .is_err()
        );
    }
}

#[cfg(test)]
mod tests;
