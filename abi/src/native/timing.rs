//! Arithmetic stays in capture_clock.h, pacing_metric.h and policy_stats.h.
use super::*;

#[derive(Deserialize, Serialize)]
#[repr(C)]
struct Severity(f64, u64);
impl Severity {
    fn validate(&self) -> Result<()> {
        if !(0.0..=self.1 as f64).contains(&self.0) {
            return Err(Error::invalid("invalid severity loss or duration"));
        }
        Ok(())
    }
}
#[derive(Default, Serialize)]
#[repr(C)]
struct Clock(i64, u64, u64);
unsafe extern "C" {
    fn streaming_bridge_capture_correlate(
        before: u64,
        relative: u64,
        after: u64,
        offset: i64,
        uncertainty: u64,
        generation: u64,
        out: *mut Clock,
    ) -> i32;
    fn streaming_bridge_interval_error(a: u64, b: u64) -> u64;
    fn streaming_bridge_interval_miss(a: u64, b: u64, t: u64) -> i32;
    fn streaming_bridge_severity(a: u64, b: u64, t: u64) -> Severity;
    fn streaming_bridge_add_severity(a: Severity, b: Severity) -> Severity;
    fn streaming_bridge_remove_severity(a: Severity, b: Severity) -> Severity;
    fn streaming_bridge_loss_fraction(s: Severity) -> f64;
    fn streaming_bridge_severity_met(s: Severity, goal: u64) -> i32;
    fn streaming_bridge_publish_score(goal: u64, score: *const u64, s: Severity, out: *mut u64);
}
fn valid_goal(goal: u64) -> Result<()> {
    if goal > 1_000_000 {
        return Err(Error::invalid("goal must be in parts per million"));
    }
    Ok(())
}
pub(super) fn call(method: &str, input: &[u8]) -> Result<Vec<u8>> {
    // SAFETY: C helpers use scalars or repr(C) records. All array lengths are
    // fixed and match policy.c. The capture helper writes only on success.
    match method {
        "capture_correlate" => {
            let (b, r, a, o, u, g) = parse(input)?;
            let mut clock = Clock::default();
            let ok = unsafe { streaming_bridge_capture_correlate(b, r, a, o, u, g, &mut clock) };
            json((ok != 0).then_some(clock))
        }
        "interval_error" => {
            let [a, b] = parse(input)?;
            json(unsafe { streaming_bridge_interval_error(a, b) })
        }
        "interval_miss" => {
            let [a, b, t] = parse(input)?;
            json(unsafe { streaming_bridge_interval_miss(a, b, t) } != 0)
        }
        "severity" => {
            let [a, b, t] = parse(input)?;
            json(unsafe { streaming_bridge_severity(a, b, t) })
        }
        "add_severity" | "remove_severity" => {
            let [a, b]: [Severity; 2] = parse(input)?;
            a.validate()?;
            b.validate()?;
            if method == "add_severity" {
                a.1.checked_add(b.1)
                    .ok_or_else(|| Error::invalid("duration overflow"))?;
                json(unsafe { streaming_bridge_add_severity(a, b) })
            } else {
                a.1.checked_sub(b.1)
                    .ok_or_else(|| Error::invalid("duration underflow"))?;
                let result = unsafe { streaming_bridge_remove_severity(a, b) };
                result.validate()?;
                json(result)
            }
        }
        "loss_fraction" => {
            let s: Severity = parse(input)?;
            s.validate()?;
            json(unsafe { streaming_bridge_loss_fraction(s) })
        }
        "severity_met" => {
            let (s, goal): (Severity, u64) = parse(input)?;
            valid_goal(goal)?;
            s.validate()?;
            json(unsafe { streaming_bridge_severity_met(s, goal) } != 0)
        }
        "publish_score" => {
            let (goal, score, s): (u64, [u64; 9], Severity) = parse(input)?;
            valid_goal(goal)?;
            s.validate()?;
            u32::try_from(score[8]).map_err(Error::invalid)?;
            let mut out = [0; 2];
            unsafe { streaming_bridge_publish_score(goal, score.as_ptr(), s, out.as_mut_ptr()) };
            json(out)
        }
        _ => Err(Error::unsupported()),
    }
}
