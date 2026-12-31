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
    negotiation::{ViewerGrant as Grant, ViewerLinks},
    pacing::PacingDetail,
    viewer::{Current, Proposal, REPLY_LIMIT},
};
mod combinations;
pub(crate) mod controller;
pub(crate) mod controls;
pub(crate) mod fields;
mod launcher;
pub(crate) mod limits;
mod menu;
#[cfg(any(sdl_controllers, test))]
pub(crate) mod navigation;
mod pcm;
pub(crate) use launcher::listen;

// The paired launcher, never the hook, decides whether navigation may
// suspend any gameplay. Keep existing player-one approvals narrow.
#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
enum MenuFocus {
    #[default]
    Actions,
    PlayerOne,
    All,
}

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
    #[cfg(test)]
    test_launcher: Option<Arc<launcher::Launcher>>,
    // Low bit = visible. The whole word is an opaque monotonically advancing
    // revision. A stale menu write never overwrites a newer hotkey event.
    state: AtomicU64,
    // A read-only projection of the launch request. Never expose argv, paths,
    // endpoints, game IDs, certificates or provider-specific launch fields.
    profile: OnceLock<Value>,
    rate: OnceLock<(u64, u64, u64)>,
    horizon: OnceLock<Arc<limits::Horizon>>,
    menu: Mutex<Vec<menu::Row>>,
    pub(crate) controllers: controller::Bus,
    pub(crate) controls: Arc<controls::Controls>,
    #[cfg(any(sdl_controllers, test))]
    pub(crate) navigation: navigation::Navigation,
    audio: Mutex<History<AudioMetrics>>,
    media_hooks: pcm::Media,
    pacing: Mutex<History<PacingDetail>>,
}

impl Viewer {
    pub(crate) fn install_rate(&self, min: u64, max: u64, step: u64) -> Result<()> {
        self.rate
            .set((min, max, step))
            .map_err(|_| "session rate already installed".into())
    }

    fn rate_patch(&self, kbps: u64) -> Option<Value> {
        let &(min, max, step) = self.rate.get()?;
        let current = self.profile.get()?["kbps"].as_u64()?;
        (matches!(step, 500 | 5000)
            && kbps.is_multiple_of(step)
            && (min..=max).contains(&kbps)
            && kbps < current)
            .then(|| json!({"op":"reconnect","patch":{"video":{"kbps":kbps}}}))
    }

    pub(crate) fn install_horizon(&self, horizon: Arc<limits::Horizon>) -> Result<()> {
        self.horizon
            .set(horizon)
            .map_err(|_| "session horizon already installed".into())
    }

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
    confirmation: Option<Value>,
    menu_focus: MenuFocus,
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
    /// The menu partition selected by the validated transport plan.
    /// Legacy menu grants always use the `menu` partition.
    viewer_surface: Option<String>,
    controller: Option<Arc<controller::Lease>>,
    horizon_lease: Option<limits::Lease>,
    read: Option<bool>,
    fields: fields::Fields,
    audio_cursor: u64,
    media_slot: Option<Arc<pcm::Lease>>,
    pacing_cursor: u64,
    pending: Option<Pending>,
    last_action: Option<Instant>,
    launcher: Option<Arc<launcher::Launcher>>,
    automatic_playback: bool,
    links: ViewerLinks,
    unit_review: Option<(launcher::Question, Arc<std::sync::atomic::AtomicBool>)>,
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
            #[cfg(test)]
            launcher: viewer.test_launcher.clone().or_else(launcher::current),
            #[cfg(not(test))]
            launcher: launcher::current(),
            viewer,
            id,
            current: Arc::new(move || alive.strong_count() != 0 && current()),
            lifetime,
            menu_aliases: Vec::new(),
            grants,
            viewer_surface: None,
            controller: None,
            horizon_lease: None,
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
            automatic_playback: false,
            links: ViewerLinks::default(),
            unit_review: None,
        }
    }

    pub fn with_surface(mut self, surface: Option<String>) -> Self {
        self.viewer_surface = surface;
        self
    }

    pub fn with_automatic_playback(mut self, enabled: bool) -> Self {
        self.automatic_playback = enabled;
        self
    }

    pub(crate) fn with_links(mut self, links: ViewerLinks) -> Self {
        self.links = links;
        self
    }

    fn menu_surface(&self) -> Option<&str> {
        use Grant::*;
        if self.grants.iter().any(|g| {
            matches!(
                g,
                SurfaceRead | SurfaceActivate | SurfaceContribute | SurfaceAction
            )
        }) {
            self.viewer_surface.as_deref()
        } else if self
            .grants
            .iter()
            .any(|g| matches!(g, MenuRead | MenuActivate | MenuContribute | MenuAction))
        {
            Some("menu")
        } else {
            None
        }
    }

    pub fn until(mut self, stop: Arc<Cancellation>) -> Self {
        let active = self.current;
        self.current = Arc::new(move || !stop.stopped() && active());
        self
    }

    fn read_grants(&self) -> impl Iterator<Item = Grant> + '_ {
        self.grants.iter().copied().filter(|g| {
            (cfg!(any(sdl_controllers, test))
                && matches!(
                    g,
                    Grant::Navigation | Grant::NavigationCapture | Grant::NavigationButtons
                ))
                || (controller::SUPPORTED && *g == Grant::ControllerActivity)
                || (controller::SUPPORTED && *g == Grant::ControllerPlayers)
                || matches!(
                    g,
                    Grant::Read
                        | Grant::Change
                        | Grant::Pacing
                        | Grant::Audio
                        | Grant::VideoSamples
                        | Grant::FrameRead
                        | Grant::FrameWrite
                        | Grant::FrameTransform
                        | Grant::FrameGenerate
                        | Grant::Monochrome
                        | Grant::AudioSamples
                        | Grant::AudioLevels
                        | Grant::AudioEqualizer
                        | Grant::AudioMix
                        | Grant::FieldRead
                        | Grant::StreamRead
                        | Grant::MenuContribute
                        | Grant::MenuAction
                        | Grant::MenuRead
                        | Grant::MenuActivate
                        | Grant::SurfaceRead
                        | Grant::SurfaceActivate
                        | Grant::SurfaceContribute
                        | Grant::SurfaceAction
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
        if self.read == Some(true) && self.grants.contains(&Grant::ControllerPlayers) {
            if let Some(lease) = &self.controller {
                let players: Vec<_> = (1..16)
                    .filter_map(|slot| {
                        lease
                            .read_at(slot)
                            .and_then(|activity| activity.map(|activity| (slot + 1, activity)))
                    })
                    .collect();
                if !players.is_empty() {
                    state.serialize_entry("players", &players)?;
                }
            }
        }
        if self.read == Some(true)
            && (self.grants.contains(&Grant::MenuRead) || self.grants.contains(&Grant::SurfaceRead))
        {
            let rows = self.menu_list()?;
            if self.grants.contains(&Grant::SurfaceRead) {
                let surface = self.menu_surface().ok_or("menu surface unavailable")?;
                state.serialize_entry("surfaces", &json!({(surface): rows}))?;
            } else {
                state.serialize_entry("menu", &rows)?;
            }
        }
        if self.read == Some(true)
            && (self.grants.contains(&Grant::MenuContribute)
                || self.grants.contains(&Grant::SurfaceContribute))
        {
            let (published, action) = self.menu_poll()?;
            state.serialize_entry("published", &published)?;
            if let Some(id) = action {
                if self.grants.contains(&Grant::SurfaceAction) {
                    state.serialize_entry("surface_action", &id)?;
                } else {
                    state.serialize_entry("menu_action", &id)?;
                }
            }
        }
        #[cfg(any(sdl_controllers, test))]
        if let Some(lease) = &self.navigation
            && let Some(actions) = lease.read()
        {
            state.serialize_entry("navigation", &actions)?;
            if let Some(buttons) = lease.take_buttons() {
                state.serialize_entry("menu_buttons", &buttons)?;
            }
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
        if let Some(levels) = self.levels_snapshot() {
            state.serialize_entry("levels", &levels)?;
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
        self.pending.is_some() || self.unit_review.is_some()
    }

    pub fn request(
        &mut self,
        stop: &Cancellation,
        tag: u32,
        bytes: &[u8],
    ) -> Result<Option<Vec<u8>>> {
        if !self.live(stop) {
            self.horizon_lease.take();
            return Err("viewer unavailable".into());
        }
        if self.waiting() {
            return Err("viewer unavailable".into());
        }
        if bytes.starts_with(b"FRM1") {
            return self.bulk_frame(bytes).map(Some);
        }
        let proposal = Proposal::parse(bytes).ok_or("invalid viewer proposal")?;
        if self.automatic_playback
            && !self.links.send
            && !self.links.receive
            && self.read.is_none()
            && matches!(&proposal, Proposal::Snapshot {})
        {
            // request() checked cancellation, activation and the live launcher
            // above. Recheck immediately before consuming the normal bounded
            // media approval slot, then expose data only after it is granted.
            if !self.live(stop) {
                return Err("viewer unavailable".into());
            }
            let watch = self.grants.contains(&Grant::ControllerActivity);
            if watch && (!controller::SUPPORTED || self.controller_lease().is_none()) {
                return Err("controller unavailable".into());
            }
            if !self.grant_media() || !self.live(stop) {
                return Err("viewer unavailable".into());
            }
            if watch && let Some(lease) = &self.controller {
                lease.watch();
            }
            self.read = Some(true);
            self.fields.refresh();
            return self.snapshot().map(Some);
        }
        let mut confirmation = None;
        let question = match &proposal {
            Proposal::Snapshot {} if self.read_grants().next().is_some() => match self.read {
                Some(true) => return self.snapshot().map(Some),
                Some(false) => return Err("viewer request declined".into()),
                None => {
                    let scopes = self.read_grants().collect::<Vec<_>>();
                    let mut access =
                        json!({"op":"access","scopes":scopes,"fields":self.fields.requests});
                    let risks = combinations::review(&scopes, self.links);
                    if !risks.is_empty() {
                        access["combinations"] = json!(risks);
                        if risks.contains(&"send-fields") {
                            confirmation = Some(
                                json!({"op":"confirm-settings-transfer","fields":self.fields.requests}),
                            );
                        }
                    }
                    if let Some(surface) = self.viewer_surface.as_deref() {
                        access["surface"] = Value::String(surface.to_owned());
                    }
                    access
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
            Proposal::Activity { player }
                if controller::SUPPORTED
                    && self.read == Some(true)
                    && self.grants.contains(&Grant::ControllerPlayers) =>
            {
                let activity = self
                    .controller
                    .as_ref()
                    .and_then(|lease| lease.read_at(usize::from(*player - 1)))
                    .ok_or("player observation unavailable")?;
                return serde_json::to_vec(
                    &json!({"version":1,"player":player,"activity":activity}),
                )
                .map(Some)
                .map_err(Into::into);
            }
            Proposal::Player {
                player,
                observe,
                deadzone,
                rumble,
            } if controller::SUPPORTED && self.read == Some(true) => {
                if !self.grants.contains(&Grant::ControllerPlayers) {
                    return Err("undeclared player control".into());
                }
                if rumble.is_some() && !self.grants.contains(&Grant::FeedbackAttenuate) {
                    return Err("undeclared motor adjustment".into());
                }
                if deadzone.is_some() && !self.grants.contains(&Grant::ControllerDeadzone) {
                    return Err("undeclared stick adjustment".into());
                }
                if self
                    .last_action
                    .is_some_and(|at| at.elapsed() < Duration::from_secs(2))
                {
                    return Err("viewer action unavailable".into());
                }
                self.last_action = Some(Instant::now());
                let mut question = serde_json::Map::new();
                question.insert("op".into(), json!("player"));
                question.insert("player".into(), json!(player));
                question.insert("observe".into(), json!(observe));
                if let Some(deadzone) = deadzone {
                    question.insert("deadzone".into(), json!(deadzone));
                }
                if let Some(rumble) = rumble {
                    question.insert("rumble".into(), json!(rumble));
                }
                Value::Object(question)
            }
            Proposal::Monochrome { enabled } => return self.monochrome(*enabled).map(Some),
            Proposal::FrameInfo {} => return self.frame_info().map(Some),
            Proposal::FrameRead {
                sequence,
                offset,
                length,
            } => {
                return self.frame_read(*sequence, *offset, *length).map(Some);
            }
            Proposal::FrameWrite {
                sequence,
                kind,
                offset,
                data,
                repeat,
                commit,
            } => {
                return self
                    .frame_write(*sequence, kind, *offset, data, *repeat, *commit)
                    .map(Some);
            }
            Proposal::Equalizer {
                bass,
                mid,
                treble,
                crossfeed,
            } => {
                return self.equalizer(*bass, *mid, *treble, *crossfeed).map(Some);
            }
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
                    Proposal::Horizon { horizon_us }
                        if self
                            .viewer
                            .horizon
                            .get()
                            .is_some_and(|h| (h.range().0..=h.range().1).contains(horizon_us)) =>
                    {
                        Grant::Horizon
                    }
                    Proposal::Rate { .. } if self.grants.contains(&Grant::Settings) => {
                        Grant::Reconnect
                    }
                    Proposal::Reconnect { patch }
                        if valid_settings(patch) && self.grants.contains(&Grant::Settings) =>
                    {
                        Grant::Reconnect
                    }
                    Proposal::Set { .. } if self.read == Some(true) => Grant::FieldChange,
                    Proposal::Activate { .. } if self.read == Some(true) => {
                        if self.viewer_surface.is_some() {
                            Grant::SurfaceActivate
                        } else {
                            Grant::MenuActivate
                        }
                    }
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
                let question = match &proposal {
                    Proposal::Set {
                        handle,
                        revision,
                        value,
                    } => self.fields.question(*handle, revision, value)?,
                    Proposal::Activate { revision } => self.menu_question(revision)?,
                    Proposal::Rate { kbps } => self
                        .viewer
                        .rate_patch(*kbps)
                        .ok_or("outside reviewed transport limits")?,
                    Proposal::Horizon { horizon_us } => {
                        let h = self
                            .viewer
                            .horizon
                            .get()
                            .ok_or("no approved pacing range")?;
                        let (min, max) = h.range();
                        json!({"op":"horizon","horizon_us":horizon_us,"approved":{"min":min,"max":max}})
                    }
                    _ => serde_json::to_value(&proposal)?,
                };
                self.last_action = Some(Instant::now());
                question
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
            confirmation,
            menu_focus: MenuFocus::Actions,
        });
        Ok(None) // Continue observations while the trusted user prompt is open.
    }

    pub fn complete(&mut self, stop: &Cancellation) -> Option<(u32, Option<Vec<u8>>)> {
        if !self.live(stop) {
            self.horizon_lease.take();
        }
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
                            | Proposal::Player { .. }
                    ),
            )
        } else {
            Some(false)
        };
        let Some(accepted) = decision else {
            self.pending = Some(pending);
            return None;
        };
        if let Some(focus) = pending.question.menu_focus() {
            pending.menu_focus = focus;
        }
        // A second independent ticket is required before releasing any
        // snapshot. A stale answer to the ordinary prompt cannot satisfy it.
        if accepted && let Some(confirm) = pending.confirmation.take() {
            drop(pending.question);
            if let Some(launcher) = &self.launcher
                && self.live(stop)
                && let Ok(question) =
                    launcher.ask(&self.id, self.digest.map(hex::encode).as_deref(), confirm)
            {
                pending.question = question;
                self.pending = Some(pending);
                return None;
            }
            self.read = Some(false);
            return Some((pending.tag, None));
        }
        let reply = if access {
            let observe = controller::SUPPORTED
                && (self.grants.contains(&Grant::ControllerActivity)
                    || self.grants.contains(&Grant::ControllerPlayers));
            #[cfg(any(sdl_controllers, test))]
            let mut navigation = None;
            #[cfg(any(sdl_controllers, test))]
            let accepted = accepted
                && (!self.grants.contains(&Grant::Navigation) || {
                    navigation = self.viewer.navigation.grant(
                        &self.id,
                        self.digest,
                        self.launcher.as_ref()?.revoked.clone(),
                        self.current.clone(),
                        &self.grants,
                        pending.menu_focus,
                    );
                    navigation.is_some()
                });
            let accepted =
                accepted && (!observe || self.controller_lease().is_some()) && self.grant_media();
            self.read = Some(accepted);
            if accepted {
                if self.grants.contains(&Grant::ControllerActivity)
                    && let Some(lease) = &self.controller
                {
                    lease.watch();
                }
                self.fields.refresh();
                #[cfg(any(sdl_controllers, test))]
                {
                    self.navigation = navigation;
                }
                self.snapshot().ok()
            } else {
                None
            }
        } else if accepted && let Proposal::Controller { deadzone, rumble } = pending.proposal {
            self.controller_lease()
                .is_some_and(|lease| lease.set(deadzone, rumble))
                .then(|| br#"{"version":1,"accepted":true}"#.to_vec())
        } else if accepted && let Proposal::Horizon { horizon_us } = pending.proposal {
            if self.live(stop) {
                self.horizon_lease = self
                    .viewer
                    .horizon
                    .get()
                    .and_then(|h| h.approve(horizon_us));
            }
            self.horizon_lease
                .as_ref()
                .map(|_| br#"{"version":1,"accepted":true}"#.to_vec())
        } else if accepted
            && let Proposal::Player {
                player,
                observe,
                deadzone,
                rumble,
            } = pending.proposal
        {
            self.controller_lease()
                .is_some_and(|lease| {
                    lease.set_at(usize::from(player - 1), observe, deadzone, rumble)
                })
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
