//! Resolve signed endpoint contributions once per PLAY. The hot path
//! reads only bounded host data and atomic generation/grant liveness.
use super::Bindings;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
#[cfg(any(target_os = "linux", windows))]
use streaming_host_module_state::interfaces::PlanLease;
use streaming_host_sdk::session::processing::{
    AudioPlan, EncoderPlan, GamepadPlan, InputPlan, LaunchPlan,
};
#[cfg(any(target_os = "linux", windows))]
mod observations;

// Keep each value tied to its own revocation check. Never materialize
// a merged decision whose lifetime outlasts one of its contributors.
#[derive(Clone)]
pub(crate) struct Leased<T>(Vec<Contribution<T>>);
#[derive(Clone)]
struct Contribution<T> {
    generation: Arc<AtomicBool>,
    source: Authority<T>,
}
#[derive(Clone)]
enum Authority<T> {
    #[cfg(any(target_os = "linux", windows))]
    Broker(PlanLease, T),
    Linked(Arc<dyn Fn() -> Option<T> + Send + Sync>),
    #[cfg(test)]
    Fixture(T),
}
impl<T: Copy> Leased<T> {
    #[cfg(any(target_os = "linux", windows))]
    pub(super) fn approved(grant: PlanLease, value: T, generation: Arc<AtomicBool>) -> Self {
        Self(vec![Contribution {
            generation,
            source: Authority::Broker(grant, value),
        }])
    }
    pub(crate) fn live(&self) -> impl Iterator<Item = T> + '_ {
        self.0.iter().filter_map(|entry| {
            if !entry.generation.load(Ordering::Acquire) {
                return None;
            }
            match &entry.source {
                #[cfg(any(target_os = "linux", windows))]
                Authority::Broker(grant, value) => grant.active().then_some(*value),
                Authority::Linked(resolve) => resolve(),
                #[cfg(test)]
                Authority::Fixture(value) => Some(*value),
            }
        })
    }
    #[cfg(test)]
    pub(crate) fn current(&self) -> Option<T> {
        self.live().next()
    }
    #[cfg(test)]
    pub(crate) fn for_test(value: T) -> (Self, Arc<AtomicBool>) {
        let generation = Arc::new(AtomicBool::new(true));
        (
            Self(vec![Contribution {
                generation: generation.clone(),
                source: Authority::Fixture(value),
            }]),
            generation,
        )
    }
}

impl Plans {
    pub(super) fn add_linked(
        &mut self,
        info: streaming_host_sdk::session::StreamInfo,
        points: Arc<streaming_host_sdk::participation::HostHooks>,
        generation: Arc<AtomicBool>,
    ) {
        let Some(base) = LaunchPlan::for_stream(&info, false, false) else {
            return;
        };
        self.launch = Some(Leased(vec![Contribution {
            generation,
            source: Authority::Linked(Arc::new(move || {
                let mut plan = base;
                points
                    .application_launch_transform
                    .apply(&info.app_id, &mut plan, |_, v| v.matches(&info));
                Some(plan)
            })),
        }]));
    }
}

#[derive(Default)]
pub(super) struct Plans {
    pub(super) preferences: super::preferences::Preferences,
    pub(super) audio: Option<Leased<AudioPlan>>,
    pub(super) input: Option<Leased<InputPlan>>,
    pub(super) gamepad: Option<Leased<GamepadPlan>>,
    pub(super) launch: Option<Leased<LaunchPlan>>,
    pub(super) encoder: Option<Leased<EncoderPlan>>,
    #[cfg(any(target_os = "linux", windows))]
    pub(super) observations: observations::Observers,
    #[cfg(any(target_os = "linux", windows))]
    pub(super) captures: observations::Observers,
    #[cfg(any(target_os = "linux", windows))]
    pub(super) pcm: observations::Observers,
    #[cfg(any(target_os = "linux", windows))]
    pub(super) pcm_filter: observations::PcmFilter,
    #[cfg(any(target_os = "linux", windows))]
    pub(super) pads: observations::Observers,
    #[cfg(any(target_os = "linux", windows))]
    pub(super) haptics: observations::Observers,
    #[cfg(any(target_os = "linux", windows))]
    pub(super) filter: Option<Leased<streaming_host_sdk::session::processing::GamepadFilter>>,
}

impl Bindings {
    #[cfg(any(target_os = "linux", windows))]
    pub(in crate::moonlight) fn pcm_filter(
        &self,
    ) -> Option<impl FnMut(&mut [[i16; 2]]) + Send + use<>> {
        self.bound.as_ref()?.processing.pcm_filter.open()
    }
    #[cfg(any(target_os = "linux", windows))]
    pub(in crate::moonlight) fn pcm_observer(&self) -> Option<impl Fn(&[[i16; 2]]) + Send + use<>> {
        self.bound.as_ref()?.processing.pcm.pcm()
    }
    pub(in crate::moonlight) fn audio_plan(&self) -> Option<Leased<AudioPlan>> {
        self.bound.as_ref()?.processing.audio.clone()
    }
    pub(super) fn input_plan(&self) -> Option<Leased<InputPlan>> {
        self.bound.as_ref()?.processing.input.clone()
    }
    pub(super) fn gamepad_plan(&self) -> Option<Leased<GamepadPlan>> {
        self.bound.as_ref()?.processing.gamepad.clone()
    }
    pub(in crate::moonlight) fn launch_plan(&self) -> Option<Leased<LaunchPlan>> {
        self.bound.as_ref()?.processing.launch.clone()
    }
}

#[cfg(any(target_os = "linux", windows))]
pub(super) use broker::Source;

#[cfg(any(target_os = "linux", windows))]
mod broker {
    use super::super::graph::{CALLER, SessionPlugins};
    use super::*;
    use std::time::Instant;
    use streaming_host_module_state::interfaces::{Grant, SessionInterfaces};
    use streaming_host_sdk::{
        interfaces::{InterfaceError, extensions::Hook},
        logging::{FailureAction, Warning},
        outcome::Decision,
        session::{
            StreamInfo,
            processing::{
                AUDIO_PLAN, CAPTURE_OBSERVE, ENCODER_OBSERVE, ENCODER_PLAN, GAMEPAD_FILTER,
                GAMEPAD_OBSERVE, GAMEPAD_PLAN, HAPTICS_OBSERVE, INPUT_PLAN, LAUNCH_PLAN,
                PCM_FILTER, PCM_OBSERVE,
            },
        },
    };
    use streaming_security::session::Subject;
    #[derive(Clone)]
    pub(in crate::moonlight::extensions) struct Source {
        graph: Arc<SessionInterfaces>,
        plans: [Option<Vec<Grant>>; PLANS.len()],
        observers: [Option<Vec<Grant>>; OBSERVERS.len()],
    }

    const PLANS: [&str; 7] = [
        AUDIO_PLAN.name(),
        INPUT_PLAN.name(),
        GAMEPAD_PLAN.name(),
        LAUNCH_PLAN.name(),
        ENCODER_PLAN.name(),
        PCM_FILTER.name(),
        GAMEPAD_FILTER.name(),
    ];
    const OBSERVERS: [&str; 5] = [
        ENCODER_OBSERVE.name(),
        CAPTURE_OBSERVE.name(),
        PCM_OBSERVE.name(),
        GAMEPAD_OBSERVE.name(),
        HAPTICS_OBSERVE.name(),
    ];

    impl Source {
        pub(in crate::moonlight::extensions) fn configured(graph: &SessionInterfaces) -> bool {
            PLANS
                .iter()
                .chain(&OBSERVERS)
                .any(|name| graph.hook_grants(name).is_some())
        }

        pub(in crate::moonlight::extensions) fn bind(
            graph: &Arc<SessionInterfaces>,
        ) -> Result<Option<Self>, crate::Error> {
            let plans = PLANS.map(|name| graph.hook_grants(name));
            let observers = OBSERVERS.map(|name| graph.hook_grants(name));
            let grants = plans.iter().chain(&observers);
            if grants.clone().all(Option::is_none) {
                return Ok(None);
            }
            for methods in grants.flatten() {
                graph.builtin(CALLER, methods)?;
            }
            Ok(Some(Self {
                graph: graph.clone(),
                plans,
                observers,
            }))
        }

        pub(in crate::moonlight::extensions) fn register_observers(
            &self,
            plans: &mut Plans,
            info: &StreamInfo,
            subject: &Subject,
        ) {
            let Some(mask) = self.graph.processing_slots(info.app_id) else {
                return;
            };
            let [observe, capture, pcm, pads, haptics] = &self.observers;
            if info.audio
                && let Some(grants) = pcm
            {
                plans
                    .pcm
                    .register(PCM_OBSERVE.name(), &self.graph, grants, info, subject);
            }
            if info.controller
                && mask != 0
                && let Some(grants) = pads
            {
                plans
                    .pads
                    .register(GAMEPAD_OBSERVE.name(), &self.graph, grants, info, subject);
            }
            if info.controller
                && mask != 0
                && let Some(grants) = haptics
            {
                plans
                    .haptics
                    .register(HAPTICS_OBSERVE.name(), &self.graph, grants, info, subject);
            }
            if let Some(grants) = observe {
                plans.observations.register(
                    ENCODER_OBSERVE.name(),
                    &self.graph,
                    grants,
                    info,
                    subject,
                );
            }
            if let Some(grants) = capture {
                plans
                    .captures
                    .register(CAPTURE_OBSERVE.name(), &self.graph, grants, info, subject);
            }
        }

        pub(in crate::moonlight::extensions) fn prepare(
            &self,
            plans: &mut Plans,
            info: &StreamInfo,
            subject: &Subject,
            generation: &Arc<AtomicBool>,
            deadline: Instant,
        ) {
            let Some(mask) = self.graph.processing_slots(info.app_id) else {
                return;
            };
            let request = Request {
                graph: &self.graph,
                info,
                subject,
                generation,
                deadline,
            };
            let [audio, input, gamepad, launch, encoder, pcm_filter, filter] = &self.plans;
            if info.audio
                && let Some(grants) = pcm_filter
            {
                plans
                    .pcm_filter
                    .register(&self.graph, grants, info, subject);
            }
            if info.audio {
                request.append(&mut plans.audio, audio, &AUDIO_PLAN, |_, _| true);
            }
            request.append(&mut plans.input, input, &INPUT_PLAN, |_, _| true);
            if info.controller && mask != 0 {
                request.append(&mut plans.gamepad, gamepad, &GAMEPAD_PLAN, |plan, slots| {
                    plan.slots() & !slots == 0
                });
                request.append(&mut plans.filter, filter, &GAMEPAD_FILTER, |plan, slots| {
                    plan.slots != 0
                        && plan.slots & !slots == 0
                        && (plan.state_buttons != 0 || plan.button_usages != 0)
                });
            }
            if !info.resuming && info.app_id > 1 {
                request.append(&mut plans.launch, launch, &LAUNCH_PLAN, |plan, _| {
                    plan.matches(info)
                });
            }
            request.append(&mut plans.encoder, encoder, &ENCODER_PLAN, |plan, _| {
                plan.matches(info)
            });
        }
    }

    struct Request<'a> {
        graph: &'a SessionInterfaces,
        info: &'a StreamInfo,
        subject: &'a Subject,
        generation: &'a Arc<AtomicBool>,
        deadline: Instant,
    }

    impl Request<'_> {
        fn append<T: serde::de::DeserializeOwned>(
            &self,
            target: &mut Option<Leased<T>>,
            grants: &Option<Vec<Grant>>,
            hook: &Hook<StreamInfo, Option<T>>,
            allowed: impl Fn(&T, u16) -> bool,
        ) {
            let Some(grants) = grants.as_deref() else {
                return;
            };
            let logger = streaming_host_module_state::diagnostic_logger(crate::log_owner::SESSION);
            let skip = |reason: &str, audit| {
                let mut warning = Warning::new(
                    "Skipped a session processing plan",
                    reason,
                    "The host keeps the endpoint and can use another approved plan",
                )
                .for_operation(hook.name(), FailureAction::Degrade);
                warning.audit_id = audit;
                Decision::explained(&logger, warning)
            };
            if Instant::now() >= self.deadline {
                skip("Optional processing exhausted the shared PLAY budget", None);
                return;
            }
            let replies = self
                .graph
                .builtin_for_live_play(
                    grants,
                    self.info,
                    self.subject,
                    self.generation,
                    self.deadline,
                )
                .map_err(|_| InterfaceError::Unavailable)
                .and_then(|host| hook.broadcast(&host, self.info));
            let mut selected = Vec::new();
            let mut outcome = Decision::fulfilled();
            SessionPlugins::report(
                &logger,
                hook.name(),
                &mut outcome,
                replies,
                |value, audit, (interface, major, operation)| {
                    let value = value?;
                    let Some(grant) = self.graph.plan_lease_for_play(
                        hook.name(),
                        interface,
                        major,
                        operation,
                        self.info,
                        self.subject,
                    ) else {
                        return Some(skip(
                            "The exact provider or layer no longer has this grant",
                            audit,
                        ));
                    };
                    if !allowed(&value, grant.slots()) {
                        return Some(skip(
                            "The reply targets an unassigned slot, application or launch generation",
                            audit,
                        ));
                    }
                    selected.push(Contribution {
                        generation: self.generation.clone(),
                        source: Authority::Broker(grant, value),
                    });
                    None
                },
            );
            if !selected.is_empty() && Instant::now() >= self.deadline {
                skip("The processing plan arrived after the PLAY deadline", None);
                return;
            }
            if !selected.is_empty() {
                target
                    .get_or_insert_with(|| Leased(Vec::new()))
                    .0
                    .extend(selected);
            }
        }
    }
}

#[cfg(test)]
mod stacking {
    use super::super::{Extensions, fixture::bind};
    use super::*;
    use streaming_host_sdk::logging::Logger;

    #[test]
    fn withdrawing_one_capture_plan_preserves_the_other_channel_cap() {
        let mut extensions = Extensions::default();
        extensions.listeners.cooperative = Some(Default::default());
        let (mut bindings, _watch) = bind(&extensions, None);
        let bound = Arc::get_mut(bindings.bound.as_mut().unwrap()).unwrap();
        let (mut first, a) = Leased::for_test(AudioPlan::new(50, 80).unwrap());
        let (second, b) = Leased::for_test(AudioPlan::new(90, 25).unwrap());
        first.0.extend(second.0);
        bound.processing.audio = Some(first);
        let mut processing = bindings.audio_processing(&Logger::stderr("test")).unwrap();
        let mut sample = || {
            let mut pcm = [[100, 100]];
            processing.apply(&mut pcm);
            pcm[0]
        };
        assert_eq!(sample(), [50, 25]);
        a.store(false, Ordering::Release);
        assert_eq!(sample(), [90, 25]);
        b.store(false, Ordering::Release);
        assert_eq!(sample(), [100, 100]);
    }
}
