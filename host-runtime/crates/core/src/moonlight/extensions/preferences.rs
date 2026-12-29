//! A v1 StreamPlan is merged field by field, with the first valid value
//! winning. Keep the approval that supplied each winning field out of the
//! wire type. The controller path reads only atomic liveness flags.
#[cfg(any(target_os = "linux", windows))]
use {
    std::{
        collections::VecDeque,
        sync::{
            Arc, Mutex,
            atomic::{AtomicBool, Ordering},
        },
    },
    streaming_host_module_state::interfaces::PlanLease,
    streaming_host_sdk::session::{StreamInfo, StreamPlan},
};

#[derive(Clone, Copy)]
pub(super) enum Field {
    Encoder,
    Rumble,
    Haptics,
    Deadzone,
    Left,
    Right,
}

#[derive(Default, Clone)]
pub(super) struct Preferences {
    #[cfg(any(target_os = "linux", windows))]
    state: Option<Arc<Approved>>,
}

impl Preferences {
    pub(super) fn active(&self, field: Field) -> bool {
        #[cfg(any(target_os = "linux", windows))]
        {
            self.state.as_ref().is_none_or(|state| {
                state.fields.0[field as usize]
                    .as_ref()
                    .is_none_or(|gate| state.generation.load(Ordering::Acquire) && gate.active())
            })
        }
        #[cfg(not(any(target_os = "linux", windows)))]
        {
            let _ = field;
            true
        }
    }
}

#[cfg(any(target_os = "linux", windows))]
struct Approved {
    generation: Arc<AtomicBool>,
    fields: Fields,
}

#[cfg(any(target_os = "linux", windows))]
#[derive(Default)]
pub(super) struct Fields([Option<PlanLease>; 6]);

#[cfg(any(target_os = "linux", windows))]
impl Fields {
    fn present(plan: &StreamPlan) -> [bool; 6] {
        [
            plan.prefer_encoder.is_some(),
            plan.rumble_percent.is_some(),
            plan.haptics_percent.is_some(),
            plan.stick_deadzone.is_some(),
            plan.invert_left_y.is_some(),
            plan.invert_right_y.is_some(),
        ]
    }

    pub(super) fn merge(
        &mut self,
        current: &mut StreamPlan,
        next: StreamPlan,
        lease: PlanLease,
        logger: &streaming_host_sdk::logging::Logger,
        audit: Option<u64>,
    ) -> Option<streaming_host_sdk::outcome::Decision> {
        let before = Self::present(current);
        let result = super::events::merge(current, next, logger, audit);
        for (i, present) in Self::present(current).into_iter().enumerate() {
            if !before[i] && present {
                self.0[i] = Some(lease.clone());
            }
        }
        result
    }

    pub(super) fn accept(&mut self, current: &StreamPlan, incoming: Self) {
        for (i, (present, lease)) in Self::present(current)
            .into_iter()
            .zip(incoming.0)
            .enumerate()
        {
            if !present {
                self.0[i] = lease;
            }
        }
    }

    pub(super) fn bind(self, generation: Option<Arc<AtomicBool>>) -> Preferences {
        if self.0.iter().all(Option::is_none) {
            return Preferences::default();
        }
        Preferences {
            state: Some(Arc::new(Approved {
                generation: generation.unwrap_or_else(|| Arc::new(AtomicBool::new(false))),
                fields: self,
            })),
        }
    }
}

// The session layer returns StreamPlan on its original v1 channel. Correlate
// approvals with that exact reply, never with a subsequent session. Abandoned
// or late replies cannot grow the store, missing entries drop the plan.
#[cfg(any(target_os = "linux", windows))]
#[derive(Clone, Default)]
pub(super) struct Receipts(Arc<Mutex<VecDeque<(u64, u64, Fields)>>>);

#[cfg(any(target_os = "linux", windows))]
impl Receipts {
    pub(super) fn finish(&self, info: &StreamInfo, fields: Fields) {
        if let Ok(mut pending) = self.0.lock() {
            if pending.len() == 64 {
                pending.pop_front();
            }
            pending.push_back((info.session_id, info.generation, fields));
        }
    }

    pub(super) fn take(&self, info: &StreamInfo) -> Option<Fields> {
        let mut pending = self.0.lock().ok()?;
        let index = pending.iter().position(|(session, generation, _)| {
            *session == info.session_id && *generation == info.generation
        })?;
        Some(pending.remove(index)?.2)
    }
}
