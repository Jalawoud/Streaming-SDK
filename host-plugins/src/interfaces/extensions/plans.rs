//! Signed plans are authorized independently of ordinary service calls.
//! The operator's hook membership determines which channels may be offered.
use super::{HookConfig, Mode, Run, SessionInterfaces};
use crate::{
    Error, VerifiedModule,
    interfaces::{Backend, Provider, SessionScope},
    permissions::{Activation, ActivationGate},
};
use serde::Deserialize;
use std::sync::Arc;
use streaming_host_sdk::session::{
    FRAME_PLAN, StreamInfo,
    processing::{
        AUDIO_PLAN, CAPTURE_OBSERVE, CaptureObservation, ENCODER_OBSERVE, ENCODER_PLAN,
        EncoderObservation, GAMEPAD_FILTER, GAMEPAD_OBSERVE, GAMEPAD_PLAN, GamepadObservation,
        HAPTICS_OBSERVE, HapticEffect, HapticsObservation, INPUT_PLAN, LAUNCH_PLAN, PCM_FILTER,
        PCM_OBSERVE, PcmObservation,
    },
};
use streaming_security::session::{Play, Subject};

const PLAN_CHANNELS: [(&str, &str); 13] = [
    (PCM_FILTER.name(), "pcm_filter"),
    (GAMEPAD_FILTER.name(), "gamepad_filter"),
    (HAPTICS_OBSERVE.name(), "haptics_observe"),
    (PCM_OBSERVE.name(), "pcm_observe"),
    (GAMEPAD_OBSERVE.name(), "gamepad_observe"),
    (FRAME_PLAN.name(), "frame_plan"),
    (AUDIO_PLAN.name(), "audio_plan"),
    (INPUT_PLAN.name(), "input_plan"),
    (GAMEPAD_PLAN.name(), "gamepad_plan"),
    (LAUNCH_PLAN.name(), "launch_plan"),
    (ENCODER_PLAN.name(), "encoder_plan"),
    (ENCODER_OBSERVE.name(), "encoder_observe"),
    (CAPTURE_OBSERVE.name(), "capture_observe"),
];

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ProcessingScope {
    applications: Option<Vec<u32>>,
    gamepad_slots: Option<u16>,
    #[serde(default)]
    exclusive_pcm_filter: bool,
}

impl ProcessingScope {
    pub(crate) fn check_exclusive(&self, hook: &HookConfig) -> Result<(), Error> {
        if self.exclusive_pcm_filter
            && hook.name == PCM_FILTER.name()
            && hook.participants.len() > 1
        {
            return Err("An exclusive PCM filter needs exactly one participant".into());
        }
        Ok(())
    }

    // The graph digest binds the entire policy. Also show the concrete
    // targets in the operator's existing approval dialog and CLI review.
    pub(crate) fn describe(&self, role: &mut String, channels: &[&str]) {
        if !channels.iter().any(|name| *name != "frame_plan") {
            return;
        }
        let apps = match self.applications.as_deref() {
            None => "all authorized".into(),
            Some([]) => "none".into(),
            Some(ids) if ids.len() <= 16 => format!("{ids:?}"),
            Some(ids) => format!("{:?} and {} more in graph", &ids[..16], ids.len() - 16),
        };
        role.push_str(&format!(" · processing apps {apps}"));
        if self.exclusive_pcm_filter && channels.contains(&"pcm_filter") {
            role.push_str(" · exclusive desktop PCM filter");
        }
        if channels.iter().any(|name| {
            matches!(
                *name,
                "gamepad_plan" | "gamepad_observe" | "gamepad_filter" | "haptics_observe"
            )
        }) {
            let slots = match self.gamepad_slots.unwrap_or(u16::MAX) {
                0 => "none".into(),
                u16::MAX => "all authorized".into(),
                mask => {
                    let slots: Vec<_> = (0..16).filter(|i| mask & (1 << i) != 0).collect();
                    format!("{slots:?}")
                }
            };
            role.push_str(&format!(" · local gamepad slots {slots}"));
        }
    }

    fn slots(&self, app_id: u32) -> Option<u16> {
        self.applications
            .as_ref()
            .is_none_or(|ids| ids.contains(&app_id))
            .then_some(self.gamepad_slots.unwrap_or(u16::MAX))
    }

    pub(super) fn permits(&self, channel: &str, run: &Run, play: Option<Play<'_>>) -> bool {
        // Frame plans preserve their original independence from the graph's
        // processing mask. Any PLAY binding still requires an exact payload.
        if channel == "frame_plan" && play.is_none() {
            return true;
        }
        let stream =
            match channel {
                "pcm_observe" | "pcm_filter" => {
                    let Ok(r) = serde_json::from_str::<PcmObservation>(&run.payload) else {
                        return false;
                    };
                    return run.mode == Mode::Broadcast
                        && r.stream.audio
                        && (channel != "pcm_filter"
                            || (matches!(r.stream.audio_duration_ms, 5 | 10)
                                && r.samples.len() == PcmObservation::MAX_FRAMES
                                && r.first_frame
                                    .is_multiple_of(PcmObservation::MAX_FRAMES as u64)))
                        && (1..=PcmObservation::MAX_FRAMES).contains(&r.samples.len())
                        && r.first_frame.checked_add(r.samples.len() as u64).is_some()
                        && play.is_some_and(|p| p.stream == &r.stream)
                        && self.slots(r.stream.app_id).is_some();
                }
                "haptics_observe" => {
                    let Ok(r) = serde_json::from_str::<HapticsObservation>(&run.payload) else {
                        return false;
                    };
                    return run.mode == Mode::Broadcast
                        && r.stream.controller
                        && r.sequence != 0
                        && r.slot < 16
                        && play.is_some_and(|p| p.stream == &r.stream)
                        && self
                            .slots(r.stream.app_id)
                            .is_some_and(|mask| mask & (1 << r.slot) != 0)
                        && match r.effect {
                            HapticEffect::Rumble { .. } => true,
                            HapticEffect::Pcm {
                                first_frame,
                                samples,
                            } => {
                                let offset = usize::from(first_frame);
                                r.stream.haptics_pcm
                                    && offset.is_multiple_of(PcmObservation::MAX_FRAMES)
                                    && samples.len() == PcmObservation::MAX_FRAMES
                                    && offset + samples.len()
                                        <= streaming_host_sdk::stream::GAMEPAD_HAPTICS_BYTES / 4
                            }
                        };
                }
                "gamepad_observe" => {
                    let Ok(r) = serde_json::from_str::<GamepadObservation>(&run.payload) else {
                        return false;
                    };
                    return run.mode == Mode::Broadcast
                        && r.stream.controller
                        && r.sequence != 0
                        && r.slot < 16
                        && play.is_some_and(|p| p.stream == &r.stream)
                        && self
                            .slots(r.stream.app_id)
                            .is_some_and(|mask| mask & (1 << r.slot) != 0);
                }
                "encoder_observe" => serde_json::from_str::<EncoderObservation>(&run.payload)
                    .map(|report| report.stream),
                "capture_observe" => serde_json::from_str::<CaptureObservation>(&run.payload)
                    .map(|report| report.stream),
                _ => serde_json::from_str::<StreamInfo>(&run.payload),
            };
        let Ok(info) = stream else {
            return false;
        };
        run.mode == Mode::Broadcast
            && (!matches!(
                channel,
                "encoder_plan" | "encoder_observe" | "capture_observe"
            ) || play.is_some())
            && (channel != "gamepad_filter" || (info.controller && play.is_some()))
            && play.is_none_or(|p| p.stream == &info)
            && (channel == "frame_plan"
                || self.slots(info.app_id).is_some_and(|mask| {
                    !matches!(channel, "gamepad_plan" | "gamepad_filter") || mask != 0
                }))
    }
}

impl VerifiedModule {
    /// Restrict this verified User provider or layer to signed plan hooks
    /// matching a trusted host connection. Each registration has its own
    /// selector and changing it requires a new approval.
    pub fn with_session_scope(mut self, scope: SessionScope) -> Result<Self, Error> {
        self.set_session_scope(Some(scope))?;
        Ok(self)
    }

    pub(crate) fn set_session_scope(&mut self, scope: Option<SessionScope>) -> Result<(), Error> {
        if let Some(scope) = scope {
            validate_selector(&scope)?;
            if self
                .privilege_request()
                .is_none_or(|r| r.level != streaming_host_sdk::privileges::Level::User)
            {
                return Err("a session scope requires a signed User v2 worker".into());
            }
            self.session_scope = Some(scope);
        }
        Ok(())
    }
}

fn validate_selector(scope: &SessionScope) -> Result<(), Error> {
    if scope.clients.is_none()
        && scope.seats.is_none()
        && scope.applications.is_none()
        && scope.gamepad_slots.is_none()
    {
        return Err("a session scope must specify at least one selector".into());
    }
    for values in [&scope.clients, &scope.seats].into_iter().flatten() {
        if values.len() > 64
            || values.iter().enumerate().any(|(i, id)| {
                id.is_empty()
                    || id.len() > 128
                    || values[..i].contains(id)
                    || !id
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b".:_-".contains(&b))
            })
        {
            return Err("invalid, duplicate or excessive session identity selectors".into());
        }
    }
    if let Some(apps) = &scope.applications
        && (apps.len() > 256
            || apps
                .iter()
                .enumerate()
                .any(|(i, app)| apps[..i].contains(app)))
    {
        return Err("duplicate or excessive session application selectors".into());
    }
    Ok(())
}

impl HookConfig {
    /// A scoped endpoint cannot double as an ordinary service or legacy
    /// listener. These paths have no authenticated PLAY context.
    pub(crate) fn validate_scope(
        scope: &SessionScope,
        hooks: &[Self],
        id: &str,
        major: u16,
        operations: Option<&[String]>,
    ) -> Result<(), Error> {
        validate_selector(scope)?;
        let mut matched = false;
        let mut gamepad = false;
        for hook in hooks
            .iter()
            .filter(|hook| hook.includes(id, major, operations))
        {
            let channel = hook
                .plan_channel()
                .ok_or("a scoped worker can participate only in session plan hooks")?;
            matched = true;
            gamepad |= matches!(
                channel,
                "gamepad_plan" | "gamepad_observe" | "gamepad_filter" | "haptics_observe"
            );
        }
        if !matched || (scope.gamepad_slots.is_some() && !gamepad) {
            return Err("a session scope requires the corresponding plan hook".into());
        }
        Ok(())
    }

    fn includes(&self, id: &str, major: u16, operations: Option<&[String]>) -> bool {
        self.participants.iter().any(|p| {
            p.interface == id
                && p.major == major
                && operations.is_none_or(|ops| ops.contains(&p.operation))
        })
    }

    pub(super) fn plan_channel(&self) -> Option<&'static str> {
        PLAN_CHANNELS
            .iter()
            .find_map(|&(hook, channel)| (hook == self.name).then_some(channel))
    }

    /// Shared by operator review and activation. A layer can replace the
    /// result only when it wraps this participant's specific operation.
    pub(crate) fn plan_channels<'a>(
        hooks: impl IntoIterator<Item = &'a Self>,
        id: &str,
        major: u16,
        operations: Option<&[String]>,
    ) -> Vec<&'static str> {
        hooks
            .into_iter()
            .filter(|hook| hook.includes(id, major, operations))
            .filter_map(Self::plan_channel)
            .collect()
    }
}

/// Validity of one signed plan's original provider and every applicable layer.
/// Reapproval never renews an existing lease.
#[derive(Clone)]
pub struct PlanLease {
    gates: Arc<[Gate]>,
    slots: u16,
}

enum Gate {
    Approved(ActivationGate),
    Session(Activation),
}

impl PlanLease {
    /// Lock-free validity check for the media path. No worker or database call.
    pub fn active(&self) -> bool {
        self.gates.iter().all(|gate| match gate {
            Gate::Approved(lease) => lease.active(),
            Gate::Session(approval) => approval.active(),
        })
    }

    /// Effective mask for gamepad contributions on this attempt.
    pub fn slots(&self) -> u16 {
        self.slots
    }
}

impl Provider {
    pub(in crate::interfaces) fn session_scoped(&self, operation: &str) -> bool {
        matches!(&self.endpoint, Backend::Signed(e) if e.session_scope.is_some())
            || self.layers.iter().any(|layer| {
                layer.operations.iter().any(|op| op == operation)
                    && layer
                        .endpoint
                        .as_ref()
                        .is_some_and(|e| e.session_scope.is_some())
            })
    }

    pub(in crate::interfaces) fn plan_lease(
        &self,
        operation: &str,
        channel: &str,
        play: Option<Play<'_>>,
        processing: &ProcessingScope,
    ) -> Option<PlanLease> {
        let Backend::Signed(endpoint) = &self.endpoint else {
            return None;
        };
        let mut slots = match play {
            Some(play) if channel != "frame_plan" => processing.slots(play.stream.app_id)?,
            _ => u16::MAX,
        };
        let mut gates = Vec::with_capacity(1 + self.layers.len());
        let mut add = |endpoint: &crate::interfaces::Endpoint| {
            if matches!(
                channel,
                "pcm_filter"
                    | "pcm_observe"
                    | "gamepad_observe"
                    | "gamepad_filter"
                    | "haptics_observe"
            ) {
                let scope = endpoint.session_scope.as_ref()?;
                if scope.clients.is_none()
                    || scope.seats.is_none()
                    || scope.applications.is_none()
                    || (!matches!(channel, "pcm_observe" | "pcm_filter")
                        && scope.gamepad_slots.is_none())
                {
                    return None;
                }
            }
            if let Some(scope) = &endpoint.session_scope {
                slots = scope.narrow(play?, slots)?;
            }
            gates.push(Gate::Approved(
                endpoint.activation.as_ref()?.user_gate(channel)?,
            ));
            Some(())
        };
        add(endpoint)?;
        for layer in &self.layers {
            if layer.operations.iter().any(|op| op == operation) {
                add(layer.endpoint.as_ref()?)?;
            }
        }
        let lease = PlanLease {
            gates: gates.into(),
            slots,
        };
        (lease.active()
            && (!matches!(
                channel,
                "gamepad_plan" | "gamepad_observe" | "gamepad_filter" | "haptics_observe"
            ) || slots != 0))
            .then_some(lease)
    }
}

impl SessionInterfaces {
    pub(in crate::interfaces) fn plan_channels(
        &self,
        id: &str,
        major: u16,
        operations: Option<&[String]>,
    ) -> Vec<&'static str> {
        HookConfig::plan_channels(self.routes.extensions.hooks.values(), id, major, operations)
    }

    pub(crate) fn set_processing_scope(&mut self, scope: ProcessingScope) -> Result<(), Error> {
        let extensions = &mut self.configuring()?.extensions;
        for hook in extensions.hooks.values() {
            scope.check_exclusive(hook)?;
        }
        extensions.processing = scope;
        Ok(())
    }

    /// Whether this graph's approved PCM stage explicitly requires sole access.
    pub fn exclusive_pcm_filter(&self) -> bool {
        self.routes.extensions.processing.exclusive_pcm_filter
    }

    /// Application scope for audio, input, gamepad and launch plans.
    /// None excludes this application. A zero mask disables only gamepads.
    pub fn processing_slots(&self, app_id: u32) -> Option<u16> {
        self.routes.extensions.processing.slots(app_id)
    }

    /// Resolve the exact participant identified by a broker answer. The
    /// immutable registry keeps these endpoints fixed for the whole session.
    pub fn plan_lease(
        &self,
        hook: &str,
        interface: &str,
        major: u16,
        operation: &str,
    ) -> Option<PlanLease> {
        self.lease_for(hook, interface, major, operation, None)
    }

    /// Resolve a plan for the original PLAY. A scoped endpoint requires
    /// the same trusted context for dispatch and for accepting the reply.
    pub fn plan_lease_for_play(
        &self,
        hook: &str,
        interface: &str,
        major: u16,
        operation: &str,
        stream: &StreamInfo,
        subject: &Subject,
    ) -> Option<PlanLease> {
        self.lease_for(
            hook,
            interface,
            major,
            operation,
            Some(Play { stream, subject }),
        )
    }

    fn lease_for(
        &self,
        hook: &str,
        interface: &str,
        major: u16,
        operation: &str,
        play: Option<Play<'_>>,
    ) -> Option<PlanLease> {
        let config = self.routes.extensions.hooks.get(hook)?;
        let target = config
            .participants
            .iter()
            .find(|p| p.interface == interface && p.major == major && p.operation == operation)?;
        let grants = self.hook_grants(hook)?;
        let builtin = self.scoped_builtin("moonlight", &grants, None).ok()?;
        let access = builtin.access();
        let provider = access
            .provider(&target.requirement(), Some(operation))
            .ok()?;
        if hook == streaming_host_sdk::session::PREPARE.name() {
            // The original v1 hook is selected by the operator instead of a
            // plan-specific grant. Retain the live identity of every signed
            // endpoint and layer that could have supplied this preference.
            let mut gates = Vec::new();
            let mut collect = |endpoint: &crate::interfaces::Endpoint| {
                if let Some(approval) = &endpoint.activation {
                    gates.push(if endpoint.portable.is_some() {
                        Gate::Approved(approval.user_gate("portable.prepare")?)
                    } else {
                        Gate::Session(approval.clone())
                    });
                }
                Some(())
            };
            if let Backend::Signed(endpoint) = &provider.endpoint {
                collect(endpoint)?;
            }
            for layer in &provider.layers {
                if layer.operations.iter().any(|op| op == operation) {
                    collect(layer.endpoint.as_ref()?)?;
                }
            }
            let lease = PlanLease {
                gates: gates.into(),
                slots: u16::MAX,
            };
            return lease.active().then_some(lease);
        }
        provider.plan_lease(
            operation,
            config.plan_channel()?,
            play,
            &self.routes.extensions.processing,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::interfaces::{Participant, WorkerAccount};

    #[test]
    fn session_selector_must_bind_a_dedicated_plan_registration() {
        use serde_json::json;
        let scope = |value| serde_json::from_value::<SessionScope>(value);
        let hook = |name: &str, op: &str| HookConfig {
            name: name.into(),
            participants: vec![Participant {
                interface: "test.profile".into(),
                major: 1,
                min_minor: 0,
                operation: op.into(),
            }],
            timeout_ms: 100,
        };
        let hooks = [
            hook(AUDIO_PLAN.name(), "mix"),
            hook(GAMEPAD_PLAN.name(), "limit"),
            hook(streaming_host_sdk::session::PREPARE.name(), "legacy"),
        ];
        let check = |scope: &SessionScope, operations: Option<&[String]>| {
            HookConfig::validate_scope(scope, &hooks, "test.profile", 1, operations)
        };
        let targeted = scope(json!({"seats":["primary"], "gamepad_slots":3})).unwrap();
        assert!(check(&targeted, None).is_err());
        for operation in ["legacy", "mix", "missing"] {
            assert!(check(&targeted, Some(&[operation.into()])).is_err());
        }
        assert!(check(&targeted, Some(&["limit".into()])).is_ok());
        for malformed in [
            json!({}),
            json!({"clients":[""]}),
            json!({"seats":["*"]}),
            json!({"clients":["a","a"]}),
            json!({"applications":[1,1]}),
            json!({"clients":["a".repeat(129)]}),
            json!({"clients":null}),
            json!({"applications":null}),
            json!({"gamepad_slots":null}),
            json!({"seats":null}),
            json!({"client":["a"]}),
            json!({"gamepad_slots":65536}),
        ] {
            if let Ok(selector) = scope(malformed) {
                assert!(validate_selector(&selector).is_err());
            }
        }
        for selection in [
            json!({"clients":[]}),
            json!({"seats":[]}),
            json!({"applications":[]}),
            json!({"gamepad_slots":0}),
        ] {
            let selector = scope(selection).unwrap();
            assert!(check(&selector, Some(&["limit".into()])).is_ok());
        }
    }

    #[test]
    fn pcm_filters_compose_unless_the_operator_claims_exclusive_access() {
        let mut registry = SessionInterfaces::new(WorkerAccount::for_test()).unwrap();
        let participants = |name: &str| HookConfig {
            name: name.to_owned(),
            participants: ["test.one", "test.two"]
                .into_iter()
                .map(|id| Participant {
                    interface: id.to_owned(),
                    major: 1,
                    min_minor: 0,
                    operation: "mix".to_owned(),
                })
                .collect(),
            timeout_ms: 25,
        };
        let exclusive = || ProcessingScope {
            exclusive_pcm_filter: true,
            ..Default::default()
        };
        assert!(!registry.exclusive_pcm_filter());
        registry
            .register_hook(participants(PCM_FILTER.name()))
            .unwrap();
        assert!(registry.set_processing_scope(exclusive()).is_err());
        assert!(!registry.exclusive_pcm_filter());
        let mut registry = SessionInterfaces::new(WorkerAccount::for_test()).unwrap();
        registry.set_processing_scope(exclusive()).unwrap();
        assert!(registry.exclusive_pcm_filter());
        let error = registry
            .register_hook(participants(PCM_FILTER.name()))
            .unwrap_err();
        assert!(error.to_string().contains("exactly one participant"));
        registry
            .register_hook(participants(PCM_OBSERVE.name()))
            .unwrap();
        let mut single = participants(PCM_FILTER.name());
        single.participants.pop();
        registry.register_hook(single).unwrap();
    }

    #[test]
    fn offered_channels_match_exact_provider_and_layer_operations() {
        let mut registry = SessionInterfaces::new(WorkerAccount::for_test()).unwrap();
        let hooks = PLAN_CHANNELS
            .into_iter()
            .chain([("session.custom.v1", "custom")])
            .map(|(name, operation)| HookConfig {
                name: name.into(),
                participants: vec![Participant {
                    interface: "test.mix".into(),
                    major: 3,
                    min_minor: 0,
                    operation: format!("provide_{operation}"),
                }],
                timeout_ms: 100,
            })
            .collect::<Vec<_>>();
        let mut offered = HookConfig::plan_channels(&hooks, "test.mix", 3, None);
        offered.sort_unstable();
        assert_eq!(
            offered,
            [
                "audio_plan",
                "capture_observe",
                "encoder_observe",
                "encoder_plan",
                "frame_plan",
                "gamepad_filter",
                "gamepad_observe",
                "gamepad_plan",
                "haptics_observe",
                "input_plan",
                "launch_plan",
                "pcm_filter",
                "pcm_observe"
            ]
        );
        for hook in hooks {
            registry.register_hook(hook).unwrap();
        }
        let mut live = registry.plan_channels("test.mix", 3, None);
        live.sort_unstable();
        assert_eq!(live, offered);
        for channel in offered {
            let operations = [format!("provide_{channel}")];
            assert_eq!(
                registry.plan_channels("test.mix", 3, Some(&operations)),
                [channel]
            );
        }
        for (id, major, operations) in [
            ("test.other", 3, None),
            ("test.mix", 2, None),
            ("test.mix", 3, Some(&["provide_custom".into()][..])),
        ] {
            assert!(registry.plan_channels(id, major, operations).is_empty());
        }
    }

    fn test_run() -> Run {
        Run {
            mode: Mode::Broadcast,
            payload: serde_json::json!({
                "session_id":1,"generation":2,"resuming":false,"app_id":41,
                "width":1280,"height":720,"fps":60,"bitrate_bps":2000000,
                "codec":"H264","bit_depth":"Eight","chroma":"Yuv420",
                "hdr_requested":false,"audio":true,"audio_duration_ms":5,
                "controller":true,"haptics_pcm":false
            })
            .to_string(),
        }
    }

    #[test]
    fn pcm_stages_require_hook_membership_and_the_full_operator_grant_set() {
        use std::{
            sync::atomic::AtomicBool,
            time::{Duration, Instant},
        };
        use streaming_host_sdk::interfaces::InterfaceError;
        let mut registry = SessionInterfaces::new(WorkerAccount::for_test()).unwrap();
        for hook in [PCM_FILTER.name(), PCM_OBSERVE.name()] {
            registry
                .register_hook(HookConfig {
                    name: hook.to_string(),
                    participants: ["left", "right"]
                        .into_iter()
                        .map(|operation| Participant {
                            interface: "test.pcm".into(),
                            major: 1,
                            min_minor: 0,
                            operation: operation.into(),
                        })
                        .collect(),
                    timeout_ms: 25,
                })
                .unwrap();
        }
        let stream: StreamInfo = serde_json::from_str(&test_run().payload).unwrap();
        let subject = Subject::default();
        let play = Play {
            stream: &stream,
            subject: &subject,
        };
        let block = PcmObservation {
            stream,
            first_frame: 0,
            samples: vec![[1, -2]; 80],
        };
        let live = AtomicBool::new(true);
        let deadline = Instant::now() + Duration::from_secs(1);
        let grants = registry.hook_grants(PCM_FILTER.name()).unwrap();
        let unbound = registry
            .builtin_for_observation(&grants, &stream, &subject, &live, &|| true, deadline)
            .unwrap();
        assert!(matches!(
            PCM_FILTER.broadcast(&unbound, &block),
            Err(InterfaceError::Denied)
        ));
        // The invocation grant is not a participant. A valid participant
        // cannot be used to avoid checking its sibling's grant either.
        for (stage, allowed) in [(&grants[0], &grants[..]), (&grants[1], &grants[..2])] {
            let host = registry
                .builtin_for_pcm_stage(allowed, stage, play, &live, &|| true, deadline)
                .unwrap();
            assert!(matches!(
                PCM_FILTER.broadcast(&host, &block),
                Err(InterfaceError::Denied)
            ));
        }
        let grants = registry.hook_grants(PCM_OBSERVE.name()).unwrap();
        let wrong = registry
            .builtin_for_pcm_stage(&grants, &grants[1], play, &live, &|| true, deadline)
            .unwrap();
        assert!(matches!(
            PCM_OBSERVE.broadcast(&wrong, &block),
            Err(InterfaceError::Denied)
        ));
    }

    #[test]
    fn application_and_slot_restrictions_are_independent_and_exclude_frame_plans() {
        use serde_json::json;
        let mut registry = SessionInterfaces::new(WorkerAccount::for_test()).unwrap();
        assert_eq!(registry.processing_slots(41), Some(u16::MAX));
        let scope = |json| serde_json::from_value::<ProcessingScope>(json);
        assert!(scope(json!({"application": [41]})).is_err());
        assert!(scope(json!({"gamepad_slots":65536})).is_err());
        registry
            .set_processing_scope(scope(json!({"applications":[41],"gamepad_slots":5})).unwrap())
            .unwrap();
        assert_eq!(registry.processing_slots(41), Some(5));
        assert_eq!(registry.processing_slots(43), None);
        let mut run = test_run();
        let disabled = scope(json!({"applications":[]})).unwrap();
        let no_pads = scope(json!({"gamepad_slots":0})).unwrap();
        let info = serde_json::from_str::<StreamInfo>(&run.payload).unwrap();
        let subject = Subject::default();
        let play = Some(Play {
            stream: &info,
            subject: &subject,
        });
        let restricted = scope(json!({"gamepad_slots":1,"applications":[41]})).unwrap();
        assert!(!restricted.permits("gamepad_filter", &run, None));
        assert!(restricted.permits("gamepad_filter", &run, play));
        assert!(!no_pads.permits("gamepad_filter", &run, play));
        let packet = |n, first_frame| Run {
            mode: Mode::Broadcast,
            payload: serde_json::to_string(&PcmObservation {
                stream: info,
                first_frame,
                samples: vec![[i16::MIN, i16::MIN]; n],
            })
            .unwrap(),
        };
        assert!(
            packet(80, 0).payload.len()
                <= streaming_host_sdk::interfaces::extensions::MAX_CONTRIBUTION
        );
        assert!(no_pads.permits("pcm_filter", &packet(80, 0), play));
        assert!(!no_pads.permits("pcm_filter", &packet(80, 0), None));
        assert!(!no_pads.permits("pcm_filter", &packet(79, 0), play));
        assert!(!no_pads.permits("pcm_filter", &packet(80, 1), play));
        assert!(!no_pads.permits("pcm_filter", &packet(80, u64::MAX), play));
        assert!(!disabled.permits("pcm_filter", &packet(80, 0), play));
        let feedback = |slot, effect| Run {
            mode: Mode::Broadcast,
            payload: serde_json::to_string(&HapticsObservation {
                stream: info,
                sequence: 1,
                slot,
                effect,
            })
            .unwrap(),
        };
        let rumble = || HapticEffect::Rumble { low: 1, high: 2 };
        assert!(restricted.permits("haptics_observe", &feedback(0, rumble()), play));
        assert!(!restricted.permits("haptics_observe", &feedback(1, rumble()), play));
        assert!(!restricted.permits("haptics_observe", &feedback(16, rumble()), play));
        let waveform = feedback(
            0,
            HapticEffect::Pcm {
                first_frame: 0,
                samples: vec![[i16::MIN, i16::MIN]; 80],
            },
        );
        assert!(
            waveform.payload.len() <= streaming_host_sdk::interfaces::extensions::MAX_CONTRIBUTION
        );
        assert!(!restricted.permits("haptics_observe", &waveform, play));
        assert!(!no_pads.permits("encoder_plan", &run, None));
        assert!(no_pads.permits("encoder_plan", &run, play));
        assert!(!disabled.permits("encoder_plan", &run, play));
        assert!(!no_pads.permits("encoder_observe", &run, play));
        let report = |generation| Run {
            mode: Mode::Broadcast,
            payload: json!({
                "stream": StreamInfo { generation, ..info },
                "unit": {"sequence":1,"timestamp_ns":1,"bytes":32,"keyframe":true}
            })
            .to_string(),
        };
        assert!(!no_pads.permits("encoder_observe", &report(2), None));
        assert!(!no_pads.permits("encoder_observe", &report(3), play));
        assert!(!disabled.permits("encoder_observe", &report(2), play));
        assert!(no_pads.permits("encoder_observe", &report(2), play));
        for channel in ["audio_plan", "input_plan", "gamepad_plan", "launch_plan"] {
            assert!(!disabled.permits(channel, &run, None));
            assert_eq!(
                no_pads.permits(channel, &run, None),
                channel != "gamepad_plan"
            );
            assert!(
                registry
                    .routes
                    .extensions
                    .processing
                    .permits(channel, &run, None)
            );
        }
        run.mode = Mode::Chain;
        assert!(!no_pads.permits("launch_plan", &run, None));
        run.mode = Mode::Broadcast;
        run.payload = "{}".into();
        assert!(!no_pads.permits("input_plan", &run, None));
        assert!(disabled.permits("frame_plan", &run, None));
    }
}
