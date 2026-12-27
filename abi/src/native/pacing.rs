use super::*;
use std::{ffi::c_void, ptr::NonNull};
use streaming_plugins::pacing::PacingPlugin;
unsafe extern "C" {
    fn streaming_policy_open(table: *const c_void, args: *const i32) -> *mut c_void;
    fn streaming_policy_call(
        table: *const c_void,
        policy: *mut c_void,
        op: u32,
        meta: *const FrameMeta,
        args: *const u64,
        out: *mut u64,
    ) -> i32;
    fn streaming_policy_close(table: *const c_void, policy: *mut c_void);
}
pub(super) struct Stack {
    plugin: PacingPlugin,
    policy: Option<NonNull<c_void>>,
}
impl Stack {
    pub(super) fn new(plugin: PacingPlugin) -> Self {
        Self {
            plugin,
            policy: None,
        }
    }
    fn close(&mut self) {
        if let Some(policy) = self.policy.take() {
            // SAFETY: paired with successful open on the same thread, prior to unloading.
            unsafe { streaming_policy_close(self.plugin.table(), policy.as_ptr()) }
        }
    }
    pub(super) fn call(&mut self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        let (op, n, r) = match method {
            "pacing.open" => {
                if self.policy.is_some() {
                    return Err(Error::invalid("close pacing policy first"));
                }
                let args: [i32; 12] = parse(input)?;
                if !(1..=10000).contains(&args[0])
                    || !(1..=10000).contains(&args[1])
                    || args[2..5].iter().any(|i| !matches!(i, 0 | 1))
                    || args[5] & !29 != 0
                    || !matches!(args[6], 0 | 1)
                    || args[7..11].iter().any(|i| *i < 0)
                    || args[8] > 10000
                {
                    return Err(Error::invalid("invalid policy parameters"));
                }
                // SAFETY: checked table, all twelve fields available synchronously.
                self.policy = NonNull::new(unsafe {
                    streaming_policy_open(self.plugin.table(), args.as_ptr())
                });
                self.plugin.check("");
                if self.policy.is_none() {
                    return Err(Error::failed("policy declined session"));
                }
                return json(());
            }
            "pacing.close" => {
                self.close();
                return json(());
            }
            "pacing.status" => {
                self.plugin.check("");
                return json(
                    obj!({"running":self.plugin.running(),"proposals":self.plugin.supports_proposals(),"open":self.policy.is_some()}),
                );
            }
            "pacing.reset" => (0, 0, 0),
            "pacing.plan" => (1, 2, 2),
            "pacing.prepared" => (2, 2, 0),
            "pacing.commit" => (3, 5, 0),
            "pacing.feedback" => (4, 5, 0),
            "pacing.displayed" => (5, 3, 0),
            "pacing.disjoint" => (6, 0, 0),
            "pacing.gpu_service" => (7, 3, 0),
            "pacing.queue_horizon" => (8, 1, 1),
            "pacing.timed_ready" => (9, 5, 0),
            "pacing.timed_slot" => (10, 0, 1),
            "pacing.intended_interval" => (11, 0, 1),
            "pacing.repair_needed" => (12, 0, 1),
            "pacing.score" => (13, 1, 9),
            "pacing.snapshot" => (14, 2, 18),
            "pacing.capture_stats" => (15, 1, 12),
            "pacing.propose" => (16, 6, 2),
            _ => return Err(Error::unsupported()),
        };
        let policy = self
            .policy
            .ok_or_else(|| Error::invalid("pacing policy required"))?;
        let (meta, args): (Meta, Vec<u64>) = if matches!(op, 1 | 16) {
            parse(input)?
        } else if n == 0 {
            (Meta::default(), vec![])
        } else {
            (Meta::default(), parse(input)?)
        };
        if args.len() != n
            || match op {
                3 => args[2] > i32::MAX as u64 || args[3] > i32::MAX as u64,
                4 => args[2] > u32::MAX.into() || args[3] > u32::MAX.into(),
                16 => args[2] > 3 || args[4] > u32::MAX.into() || args[5] > u32::MAX.into(),
                _ => false,
            }
        {
            return Err(Error::invalid("invalid pacing arguments"));
        }
        let mut a = [0; 6];
        a[..n].copy_from_slice(&args);
        let mut out = [0u64; 18];
        // SAFETY: plugin and policy remain live while native callbacks borrow fixed arrays.
        let available = unsafe {
            streaming_policy_call(
                self.plugin.table(),
                policy.as_ptr(),
                op,
                &meta.into(),
                a.as_ptr(),
                out.as_mut_ptr(),
            )
        };
        if available == 0 {
            return Err(Error::unsupported());
        }
        json(&out[..r])
    }
}
impl Drop for Stack {
    fn drop(&mut self) {
        self.close()
    }
}
