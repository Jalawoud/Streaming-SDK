//! Draw and source tables, plus agreement between declarations and callbacks.
use super::*;
use crate::packaged::{EFFECT, PLACE, VIEW};

/// StreamingLayerV1 is written in place by the plugin and read by draw_stage.h.
pub type LayerFn = unsafe extern "C" fn(Context, *const c_void, *mut c_void) -> i32;
pub type EffectFn = unsafe extern "C" fn(Context, *const c_void) -> i32;
pub type SourceFn = unsafe extern "C" fn(Context, u64, *mut c_void) -> i32;
const PREVIOUS: u32 = 4096; // STREAMING_DRAW_PREVIOUS
const PLAN: u32 = 8192; // STREAMING_DRAW_PLAN
pub(super) const PLANNING: u32 = 6;

/// Bounded values returned on open and approved live changes.
/// The application owns every graphics resource.
#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
#[repr(C)]
pub struct EffectPlan {
    pub size: u32,
    pub scale: u32,
    pub deband: u32,
    pub dither: u32,
}

impl EffectPlan {
    pub fn valid(&self) -> bool {
        self.size == size_of::<Self>() as u32
            && self.scale <= 1
            && self.deband <= 16
            && self.dither <= 2
    }
}

type PlanFn = unsafe extern "C" fn(Context, *mut EffectPlan) -> i32;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Draw {
    pub layer: Option<LayerFn>,
    pub effect: Option<EffectFn>,
    pub viewport: Option<unsafe extern "C" fn(Context, *mut c_void)>,
    pub redraw: Option<unsafe extern "C" fn(Context, u64) -> i32>,
}
#[repr(C)]
struct DrawTable {
    base: Table,
    draw: Draw,
}
#[repr(C)]
struct PlanTable {
    draw: DrawTable,
    plan: Option<PlanFn>,
}
#[repr(C)]
struct SourceTable {
    base: Table,
    read: Option<SourceFn>,
}

#[derive(Default)]
pub struct Callbacks {
    pub draw: Option<Draw>,
    pub source: Option<SourceFn>,
    pub(super) plan: Option<PlanFn>,
}

/// SAFETY: table is the static, size-checked v1 table of a trusted package.
pub(super) unsafe fn load(table: *const Table, slot: Slot) -> Result<Callbacks> {
    let size = unsafe { (*table).size };
    let mut out = Callbacks::default();
    match slot {
        Slot::VideoDraw => {
            if size < size_of::<DrawTable>() as u32 {
                return Err("short draw table".into());
            }
            let draw = unsafe { (*table.cast::<DrawTable>()).draw };
            let capabilities = unsafe { (*table).capabilities };
            if capabilities & PLAN != 0 {
                if capabilities != PLAN
                    || size < size_of::<PlanTable>() as u32
                    || !unsafe { (*table).planning_only() }
                    || draw.layer.is_some()
                    || draw.effect.is_some()
                    || draw.viewport.is_some()
                    || draw.redraw.is_some()
                {
                    return Err("invalid plan-only draw table".into());
                }
                out.plan = Some(
                    unsafe { (*table.cast::<PlanTable>()).plan }
                        .ok_or("missing effect plan callback")?,
                );
            } else if draw.layer.is_none() && draw.effect.is_none() && draw.viewport.is_none() {
                return Err("draws nothing. Set layer, effect or viewport".into());
            }
            if draw.effect.is_none() && capabilities & PREVIOUS != 0 {
                return Err("STREAMING_DRAW_PREVIOUS is for effects".into());
            }
            out.draw = Some(draw);
        }
        Slot::VideoSource => {
            if size < size_of::<SourceTable>() as u32 {
                return Err("short source table".into());
            }
            out.source = Some(
                unsafe { (*table.cast::<SourceTable>()).read }.ok_or("missing read callback")?,
            );
        }
        _ => (),
    }
    Ok(out)
}

impl Module {
    /// Claims are how the launcher and other authors know what a plugin does,
    /// so they have to match the code.
    pub(super) fn check_claims(&self, supports_others: bool) -> Result<()> {
        let Some(draw) = &self.extensions.draw.draw else {
            return Ok(());
        };
        for (claimed, has, what) in [
            (
                self.claims.iter().any(|c| c == EFFECT),
                draw.effect.is_some() || self.extensions.draw.plan.is_some(),
                "effect",
            ),
            (
                self.claims.iter().any(|c| c == VIEW || c == PLACE),
                draw.viewport.is_some(),
                "viewport",
            ),
        ] {
            if has && !claimed {
                return Err(format!(
                    "{} has {what} but its binding claims no part of the picture for it",
                    self.id
                )
                .into());
            }
            if claimed && !has && !supports_others {
                return Err(
                    format!("{} claims part of the picture but has no {what}", self.id).into(),
                );
            }
        }
        Ok(())
    }
}

impl Plugins {
    /// The first contributing index and the validated sampling plan. Only
    /// explicitly stackable plans can share the effect claim. Maxima keep
    /// the operation bounded, idempotent and independent of package order.
    /// An embedding with external workers also checks its activation lease.
    pub fn selected_effect_plan(
        &self,
        active: impl Fn(&Module) -> bool,
    ) -> Option<(usize, EffectPlan)> {
        let mut selected: Option<(usize, EffectPlan)> = None;
        for index in self.chain(EFFECT) {
            let instance = &self[index];
            instance.module.extensions.draw.plan?;
            if !active(&instance.module) {
                continue;
            }
            let Some(plan) = instance.effect_plan() else {
                continue;
            };
            if let Some((_, combined)) = &mut selected {
                combined.scale = combined.scale.max(plan.scale);
                combined.deband = combined.deband.max(plan.deband);
                combined.dither = combined.dither.max(plan.dither);
            } else {
                selected = Some((index, plan));
            }
        }
        selected
    }
}

impl Instance {
    fn checked_plan(&self, plan: PlanFn) -> Result<EffectPlan> {
        if !self.plan_active("effect-plan") {
            return Err("effect plan not approved".into());
        }
        let mut value = EffectPlan {
            size: size_of::<EffectPlan>() as u32,
            ..Default::default()
        };
        // SAFETY: the table was checked at load. Both the native provider
        // and the broker receive only a writable, initialized scalar record.
        if unsafe { plan(self.raw().as_ptr(), &mut value) } != 0
            || !value.valid()
            || !self.plan_active("effect-plan")
        {
            return Err("invalid GPU effect plan".into());
        }
        Ok(value)
    }

    pub(super) fn negotiate_effect(&mut self) -> Result<()> {
        if let Some(plan) = self.module.extensions.draw.plan {
            self.effect_plan = Some(self.checked_plan(plan)?);
        }
        Ok(())
    }

    pub(super) fn refresh_effect(&self) -> bool {
        let Some(plan) = self.module.extensions.draw.plan else {
            return true;
        };
        // The worker already replied with a validated record on its control
        // channel. This branch applies only to a locally owned context.
        if self.module.external.is_some() {
            return false;
        }
        let Some(live) = self.module.live.as_ref() else {
            return false;
        };
        let Ok(next) = self.checked_plan(plan) else {
            return false;
        };
        live.set_effect_plan(next);
        true
    }

    /// Recheck live permission before each new frame, including delayed
    /// submissions. Never wait for the worker on the presentation path.
    pub fn effect_plan(&self) -> Option<EffectPlan> {
        let initial = self.effect_plan?;
        if !self.plan_active("effect-plan") {
            return None;
        }
        let Some(live) = self.module.live.as_ref() else {
            return Some(initial);
        };
        if !live.active() {
            return None;
        }
        // In isolated mode delivery already refreshed the plan off the
        // presenter thread. A trusted provider owns its context on this
        // thread and can recompute only after a successful local update.
        if self.module.external.is_none() && self.module.allows("settings") {
            self.consume_setting();
        }
        Some(
            live.effect_plan()
                .filter(EffectPlan::valid)
                .unwrap_or(initial),
        )
    }
}
