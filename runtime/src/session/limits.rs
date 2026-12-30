//! One-shot, operator-approved stream constraints. The peer receives only
//! the names of the selected axes. It exits before any host authorization.
//! The validated value is copied into the current attempt's local hooks.
use super::{Options, Result};
use crate::{
    cooperative::{Binding, Limits},
    participation::ViewerHooks,
};
use serde::{Deserialize, Serialize};
use std::{path::Path, sync::Arc, time::Duration};
use streaming_plugin_groups::{Method, inspect};

const PROPOSE: Method<Axes, Advice> = Method::new("streaming.limits", 1, 0, "propose");

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
enum Axes {
    Transport,
    Pacing,
    Both,
}

#[derive(Clone, Copy)]
pub(crate) struct Review<'a> {
    file: &'a Path,
    receipt: &'a str,
    axes: Axes,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Range {
    min: u64,
    max: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    preferred: Option<u64>,
}

impl Range {
    fn limits(self, floor: u64, ceiling: u64) -> Result<Limits<u64>> {
        if self.min < floor
            || self.min > self.max
            || self.max > ceiling
            || self
                .preferred
                .is_some_and(|v| !(self.min..=self.max).contains(&v))
        {
            return Err("invalid stream constraint range".into());
        }
        Ok(Limits {
            min: self.min,
            max: self.max,
            preferred: self.preferred,
        })
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Advice {
    #[serde(skip_serializing_if = "Option::is_none")]
    kbps: Option<Range>,
    #[serde(skip_serializing_if = "Option::is_none")]
    horizon_us: Option<Range>,
}

impl Advice {
    // Human-readable, canonical and bounded. Bind both the exact values and
    // the approved axes. The deployment digest is checked separately.
    fn confirmation(self, axes: Axes) -> String {
        fn field(value: Option<Range>) -> String {
            value.map_or_else(
                || "-".into(),
                |v| {
                    let choose = v.preferred.map_or_else(|| "-".into(), |n| n.to_string());
                    format!("{}..{}@{}", v.min, v.max, choose)
                },
            )
        }
        format!(
            "{axes:?},kbps={},horizon_us={}",
            field(self.kbps),
            field(self.horizon_us)
        )
    }

    fn append(
        self,
        axes: Axes,
        hooks: &mut ViewerHooks,
        index: usize,
        horizon: Option<Arc<crate::viewer::limits::Horizon>>,
    ) -> Result<()> {
        if self.kbps.is_some() != (axes != Axes::Pacing)
            || self.horizon_us.is_some() != (axes != Axes::Transport)
        {
            return Err("constraint reply did not match the approved axes".into());
        }

        if let Some(rate) = self.kbps {
            let limit = rate.limits(500, 3_000_000)?;
            hooks
                .transport_constraints
                .constrain(
                    Binding::new(format!("approved-rate-{index}")),
                    move |_, _| Some(limit),
                )
                .map_err(|_| "could not bind transport constraint")?;
        }
        if let Some(queue) = self.horizon_us {
            let limit = queue.limits(0, 25_000)?;
            let live = horizon;
            hooks
                .pacing_constraints
                .constrain(
                    Binding::new(format!("approved-horizon-{index}")),
                    move |_, _| {
                        let mut effective = limit;
                        if let Some(preferred) = live.as_ref().and_then(|h| h.preferred()) {
                            effective.preferred = Some(preferred);
                        }
                        Some(effective)
                    },
                )
                .map_err(|_| "could not bind pacing constraint")?;
        }
        Ok(())
    }
}

#[derive(Default)]
struct Plan {
    hooks: Box<ViewerHooks>,
    proposals: Vec<Advice>,
    confirmation: String,
    horizon: Option<Arc<crate::viewer::limits::Horizon>>,
}

impl Plan {
    fn collect(items: impl IntoIterator<Item = Result<(Axes, Advice)>>) -> Result<Self> {
        let mut selected = Vec::new();
        for item in items {
            selected.push(item?);
        }
        let mut live_range = Limits {
            min: 0,
            max: 25_000,
            preferred: None,
        };
        let mut has_horizon = false;
        for (axes, advice) in &selected {
            if *axes != Axes::Transport {
                if let Some(range) = advice.horizon_us {
                    let candidate = range.limits(0, 25_000)?;
                    if !live_range.include(candidate) {
                        has_horizon = false;
                        break;
                    }
                    has_horizon = true;
                }
            }
        }
        let horizon = has_horizon.then(|| {
            Arc::new(
                crate::viewer::limits::Horizon::new(
                    live_range.min,
                    live_range.max,
                    live_range.preferred,
                )
                .expect("validated intersected horizon"),
            )
        });
        let mut plan = Self {
            horizon: horizon.clone(),
            ..Self::default()
        };
        for (index, (axes, advice)) in selected.into_iter().enumerate() {
            advice.append(axes, &mut plan.hooks, index, horizon.clone())?;
            plan.proposals.push(advice);
            if index != 0 {
                plan.confirmation.push('+');
            }
            plan.confirmation.push_str(&advice.confirmation(axes));
        }
        Ok(plan)
    }

    fn activate(self, confirmed: &str, options: &mut Options) -> Result<()> {
        if confirmed != self.confirmation {
            return Err("stream constraints changed or were not confirmed".into());
        }
        // The new ceiling must satisfy every selected transport reviewer.
        // Missing and disjoint intervals leave no permitted rate revision.
        options.reviewed_rate = self
            .proposals
            .iter()
            .filter_map(|p| p.kbps)
            .map(|r| (r.min, r.max))
            .reduce(|(lo, hi), (a, b)| (lo.max(a), hi.min(b)))
            .filter(|(lo, hi)| lo <= hi);
        options.constraints = Some(self.hooks);
        options.live_horizon = self.horizon;
        Ok(())
    }
}

impl<'a> Review<'a> {
    pub(crate) fn new(file: &'a str, receipt: &'a str, scope: &str) -> Result<Self> {
        let axes = match scope {
            "transport" => Axes::Transport,
            "pacing" => Axes::Pacing,
            "both" => Axes::Both,
            _ => return Err("choose transport, pacing or both".into()),
        };
        Ok(Self {
            file: Path::new(file),
            receipt,
            axes,
        })
    }

    fn fetch(self) -> Result<Advice> {
        inspect(crate::application().id, self.file)?.call_isolated(
            self.receipt,
            PROPOSE,
            &self.axes,
            Duration::from_millis(750),
        )
    }
}

// Each review runs in a separate, short-lived process. The operator chooses
// precedence. No peer learns the number, identity or proposals of the others.
pub(crate) struct Reviews<'a>(Vec<Review<'a>>);
impl<'a> Reviews<'a> {
    pub(crate) fn parse<'b>(args: &'b [&'a str]) -> Result<(Self, &'b [&'a str])> {
        let mut reviews = Vec::new();
        let mut next = args;
        loop {
            let [file, receipt, scope, rest @ ..] = next else {
                return Err("expected FILE APPROVED_RECEIPT AXES".into());
            };
            if reviews.len() >= 8 {
                return Err("at most eight constraint workers per attempt".into());
            }
            reviews.push(Review::new(file, receipt, scope)?);
            match rest {
                ["and", more @ ..] => next = more,
                _ => return Ok((Self(reviews), rest)),
            }
        }
    }

    fn collect(&self) -> Result<Plan> {
        Plan::collect(
            self.0
                .iter()
                .map(|review| Ok((review.axes, review.fetch()?))),
        )
    }

    pub(crate) fn approve(&self, confirmed: &str, options: &mut Options) -> Result<()> {
        self.collect()?.activate(confirmed, options)
    }

    pub(crate) fn preview(self, kbps: &str, step: &str, horizon: &str) -> Result<()> {
        let (kbps, step, horizon) = (
            kbps.parse::<u64>()?,
            step.parse::<u64>()?,
            horizon.parse::<u64>()?,
        );
        let ceiling = match step {
            500 => 500_000,
            5000 => 3_000_000,
            _ => return Err("expected rate step of 500 or 5000".into()),
        };
        if !(step..=ceiling).contains(&kbps) || !kbps.is_multiple_of(step) || horizon > 25_000 {
            return Err("invalid stream constraint preview inputs".into());
        }
        let Plan {
            hooks,
            proposals,
            confirmation,
            ..
        } = self.collect()?;
        // Preserve the single-worker preview wire format.
        let proposed = if proposals.len() == 1 {
            serde_json::to_value(proposals[0])?
        } else {
            serde_json::to_value(proposals)?
        };
        let preview = serde_json::json!({
            "proposed": proposed,
            "confirmation": confirmation,
            "effective_kbps": hooks.bitrate_kbps(0, step, kbps),
            "effective_horizon_us": hooks.horizon_us(horizon),
        });
        println!("{preview}");
        Ok(())
    }
}

#[cfg(test)]
pub(crate) fn queue_fixture() -> Result<Box<ViewerHooks>> {
    use std::env::var;
    let mut options = Options::default();
    Reviews(vec![Review::new(
        &var("LIMITS_TEST_PATH")?,
        &var("LIMITS_TEST_RECEIPT")?,
        "pacing",
    )?])
    .approve(&var("LIMITS_TEST_CONFIRMATION")?, &mut options)?;
    options
        .constraints
        .ok_or_else(|| "missing reviewed queue plan".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn proposal() -> Advice {
        Advice {
            kbps: Some(Range {
                min: 500,
                max: 40_000,
                preferred: Some(23_750),
            }),
            horizon_us: Some(Range {
                min: 0,
                max: 25_000,
                preferred: Some(20_000),
            }),
        }
    }

    #[test]
    fn axes_receipts_and_selected_values_do_not_transfer() -> Result<()> {
        let mut options = Options::default();
        let advice = proposal();
        let confirmed = advice.confirmation(Axes::Both);
        assert!(
            Plan::collect([Ok((Axes::Transport, advice))])
                .and_then(|p| p.activate(&confirmed, &mut options))
                .is_err()
        );
        let mut changed = advice;
        changed.kbps.as_mut().unwrap().preferred = Some(21_000);
        assert!(
            Plan::collect([Ok((Axes::Both, changed))])
                .and_then(|p| p.activate(&confirmed, &mut options))
                .is_err()
        );
        assert!(options.constraints.is_none());
        for axes in [Axes::Transport, Axes::Pacing] {
            assert!(Plan::collect([Ok((axes, advice))]).is_err());
        }
        Plan::collect([Ok((Axes::Both, advice))])?.activate(&confirmed, &mut options)?;
        let hooks = options.constraints.as_ref().unwrap();
        for (step, rate, want) in [
            (500, 80_000, 23_500),
            (5000, 80_000, 20_000),
            (500, 8_000, 8_000),
        ] {
            assert_eq!(hooks.bitrate_kbps(1, step, rate), want);
        }
        assert_eq!(hooks.horizon_us(3000), 20_000);
        assert!(Options::default().constraints.is_none());
        Ok(())
    }

    #[test]
    fn independent_constraints_intersect_and_activate_atomically() -> Result<()> {
        let mut options = Options::default();
        let first = proposal();
        let rate = |min, max| Advice {
            kbps: Some(Range {
                min,
                max,
                preferred: None,
            }),
            horizon_us: None,
        };
        let second = rate(10_000, 15_000);
        let conflict = rate(30_000, 35_000);
        let collect = || {
            Plan::collect([
                Ok((Axes::Both, first)),
                Ok((Axes::Transport, second)),
                Ok((Axes::Transport, conflict)),
            ])
        };
        assert!(
            collect()?
                .activate(&first.confirmation(Axes::Both), &mut options)
                .is_err()
        );
        assert!(options.constraints.is_none());
        assert!(Plan::collect([Ok((Axes::Both, first)), Err("worker lost".into())]).is_err());
        let confirmed = collect()?.confirmation;
        collect()?.activate(&confirmed, &mut options)?;
        let hooks = options.constraints.unwrap();
        assert_eq!(hooks.bitrate_kbps(1, 500, 80_000), 15_000);
        assert_eq!(hooks.horizon_us(3000), 20_000);
        Ok(())
    }

    #[test]
    fn approved_horizon_updates_change_the_selected_queue_within_bounds() -> Result<()> {
        let advice = proposal();
        let mut options = Options::default();
        let confirmation = advice.confirmation(Axes::Both);
        let plan = Plan::collect([Ok((Axes::Both, advice))])?;
        plan.activate(&confirmation, &mut options)?;
        let hooks = options.constraints.as_ref().unwrap();
        assert_eq!(options.reviewed_rate, Some((500, 40_000)));
        let horizon = options.live_horizon.as_ref().unwrap();
        assert_eq!(hooks.horizon_us(3_000), 20_000);
        assert!(horizon.clone().approve(25_001).is_none());
        assert_eq!(hooks.horizon_us(3_000), 20_000);
        let lease = horizon.clone().approve(12_000).unwrap();
        assert_eq!(hooks.horizon_us(3_000), 12_000);
        assert_eq!(hooks.bitrate_kbps(1, 500, 80_000), 23_500);
        drop(lease);
        assert_eq!(hooks.horizon_us(3_000), 20_000);
        Ok(())
    }

    #[test]
    fn bad_or_unrequested_data_cannot_partially_install() {
        for value in [
            r#"{"kbps":{"min":0,"max":4000},"horizon_us":{"min":0,"max":500}}"#,
            r#"{"kbps":{"min":4000,"max":3000001},"horizon_us":{"min":0,"max":500}}"#,
            r#"{"kbps":{"min":500,"max":4000},"horizon_us":{"min":0,"max":25001}}"#,
            r#"{"kbps":{"min":500,"max":4000},"horizon_us":{"min":10,"max":1}}"#,
            r#"{"kbps":{"min":500,"max":4000,"preferred":4001},"horizon_us":{"min":0,"max":500}}"#,
            r#"{"kbps":{"min":500,"max":500},"horizon_us":{"min":0,"max":500},"op":"end"}"#,
            r#"{"kbps":{"min":500,"max":500,"host":"a"},"horizon_us":{"min":0,"max":500}}"#,
            r#"{}"#,
        ] {
            if let Ok(advice) = serde_json::from_str::<Advice>(value) {
                assert!(
                    Plan::collect([Ok((Axes::Both, advice))]).is_err(),
                    "{value}"
                );
            }
        }
    }
}
