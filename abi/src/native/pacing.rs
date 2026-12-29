use super::*;
mod managed;
#[cfg(all(test, target_os = "linux", target_pointer_width = "64"))]
mod tests;
use std::{ffi::c_void, ptr::NonNull};
use streaming_client_plugins::pacing::{PacingDetail, PacingPlugin};
use streaming_client_sdk::timing_feed::GraphFrame;
unsafe extern "C" {
    fn streaming_policy_snapshot(
        table: *const c_void,
        policy: *mut c_void,
        now: u64,
        effective: i32,
        text: *mut u8,
        capacity: usize,
        out: *mut u64,
    );
    fn streaming_policy_effective(
        table: *const c_void,
        policy: *mut c_void,
        values: *mut u64,
    ) -> i32;
    fn streaming_policy_setting(
        table: *const c_void,
        policy: *mut c_void,
        key: *const std::ffi::c_char,
        value: *const std::ffi::c_char,
    ) -> i32;
    fn streaming_policy_capabilities(table: *const c_void, out: *mut u8);
    fn streaming_policy_detail(
        table: *const c_void,
        policy: *mut c_void,
        out: *mut PacingDetail,
    ) -> i32;
    fn streaming_policy_clock(
        table: *const c_void,
        policy: *mut c_void,
        reader: *const c_void,
        len: usize,
    ) -> i32;
    fn streaming_policy_canvas(
        table: *const c_void,
        policy: *mut c_void,
        now: u64,
        canvas: *const c_void,
        len: usize,
    ) -> i32;
    fn streaming_policy_points(
        table: *const c_void,
        policy: *mut c_void,
        now: u64,
        out: *mut GraphFrame,
        limit: u32,
    ) -> u32;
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
    clock: Option<Resource>,
    managed_clock: bool,
}
impl Stack {
    pub(super) fn new(plugin: PacingPlugin) -> Self {
        Self {
            plugin,
            policy: None,
            clock: None,
            managed_clock: false,
        }
    }
    fn close(&mut self) {
        if let Some(policy) = self.policy.take() {
            // SAFETY: paired with successful open on the same thread, prior to unloading.
            // Remove the context-free reader before releasing its owning policy.
            unsafe {
                if self.managed_clock {
                    streaming_policy_clock(
                        self.plugin.table(),
                        policy.as_ptr(),
                        std::ptr::null(),
                        0,
                    );
                }
                streaming_policy_close(self.plugin.table(), policy.as_ptr());
            }
            self.clock = None;
            self.managed_clock = false;
        }
    }
    pub(super) fn call(
        &mut self,
        method: &str,
        input: &[u8],
        peer: Option<&Peer>,
    ) -> Result<Vec<u8>> {
        let clock = self.managed_clock || method == "pacing.clock_peer";
        managed::run(clock, method == "pacing.graph_peer", peer, || {
            self.dispatch(method, input, peer)
        })
    }

    fn dispatch(&mut self, method: &str, input: &[u8], peer: Option<&Peer>) -> Result<Vec<u8>> {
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
            "pacing.capabilities" => {
                let mut b = [0; 15];
                // SAFETY: loaded table and fifteen writable capability bytes.
                unsafe { streaming_policy_capabilities(self.plugin.table(), b.as_mut_ptr()) };
                let [
                    compatible,
                    capture_window,
                    recovery,
                    proposal,
                    repaint_stats,
                    comparison,
                    timed_ready,
                    intended_interval,
                    timed_slot,
                    score,
                    effective_plan,
                    gpu_service,
                    queue_horizon,
                    detail,
                    apply_setting,
                ] = b.map(|i| i != 0);
                return json(
                    obj!({"compatible":compatible,"capture_window":capture_window,"recovery":recovery,
                        "proposal":proposal,"repaint_stats":repaint_stats,"comparison":comparison,
                        "timed_ready":timed_ready,"intended_interval":intended_interval,"timed_slot":timed_slot,
                        "score":score,"effective_plan":effective_plan,"gpu_service":gpu_service,"queue_horizon":queue_horizon,
                        "detail":detail,"apply_setting":apply_setting}),
                );
            }
            "pacing.apply_setting" => {
                let (key, value): (String, serde_json::Value) = parse(input)?;
                let policy = self
                    .policy
                    .ok_or_else(|| Error::invalid("missing policy"))?;
                let live = self.plugin.live().ok_or_else(Error::unsupported)?;
                live.apply(&key, &value, Default::default())
                    .map_err(Error::invalid)?;
                let (name, text) = live.take().ok_or_else(Error::unsupported)?;
                let name = std::ffi::CString::new(name).map_err(Error::invalid)?;
                let text = std::ffi::CString::new(text).map_err(Error::invalid)?;
                // SAFETY: checked selected policy and bounded, terminated field strings.
                return json(
                    unsafe {
                        streaming_policy_setting(
                            self.plugin.table(),
                            policy.as_ptr(),
                            name.as_ptr(),
                            text.as_ptr(),
                        )
                    } == 1,
                );
            }
            "pacing.detail" => {
                let policy = self
                    .policy
                    .ok_or_else(|| Error::invalid("missing policy"))?;
                let mut sample = PacingDetail::default();
                // SAFETY: the C shim checks table size and the caller owns the record.
                let got = unsafe {
                    streaming_policy_detail(self.plugin.table(), policy.as_ptr(), &mut sample)
                };
                return json((got == 1 && sample.valid()).then_some(sample));
            }
            "pacing.status" => {
                self.plugin.check("");
                return json(
                    obj!({"running":self.plugin.running(),"proposals":self.plugin.supports_proposals(),"open":self.policy.is_some()}),
                );
            }
            "pacing.borrow" => {
                let mut views = vec![View::new(
                    "table",
                    "native.pacing.table",
                    device::address(self.plugin.table())?,
                    0,
                )];
                if let Some(p) = self.policy {
                    views.push(View::new(
                        "policy",
                        "native.pacing.policy",
                        device::address(p.as_ptr())?,
                        0,
                    ));
                }
                return device::peer(peer)?.invoke_borrowed("native.pacing", input, &views);
            }
            #[cfg(not(windows))]
            "pacing.planner" => {
                let p = self.plugin.planner();
                if p.is_null() {
                    return json(());
                }
                // SAFETY: plugin owns this NUL-terminated path until the stack drops.
                let bytes = unsafe { std::ffi::CStr::from_ptr(p) }.to_bytes();
                return json(bytes);
            }
            "pacing.clock_peer" => return managed::set_clock(self, parse(input)?),
            "pacing.graph_peer" => return managed::graph(self, parse(input)?),
            "pacing.clock" => {
                let policy = self
                    .policy
                    .ok_or_else(|| Error::invalid("missing policy"))?;
                let clock = parse::<Option<String>>(input)?
                    .map(|name| resource(&name, "pacing.clock"))
                    .transpose()?;
                let (ptr, len) = clock
                    .as_ref()
                    .map_or((std::ptr::null_mut(), 0), |c| (device::pointer(c), c.len()));
                // SAFETY: the host registers aligned StreamingCaptureClockReader storage and
                // keeps the function and code valid while pinned, including close.
                if unsafe { streaming_policy_clock(self.plugin.table(), policy.as_ptr(), ptr, len) }
                    == 0
                {
                    return Err(Error::invalid("invalid clock registration"));
                }
                self.clock = clock;
                self.managed_clock = false;
                return json(());
            }
            "pacing.graph" => {
                let policy = self
                    .policy
                    .ok_or_else(|| Error::invalid("missing policy"))?;
                let (name, now): (String, u64) = parse(input)?;
                let canvas = resource(&name, "pacing.canvas")?;
                // SAFETY: the embedding code registers a complete aligned StreamingGraphCanvas.
                // Capture and draw complete synchronously on the owner thread.
                let code = unsafe {
                    streaming_policy_canvas(
                        self.plugin.table(),
                        policy.as_ptr(),
                        now,
                        device::pointer(&canvas),
                        canvas.len(),
                    )
                };
                if code < 0 {
                    return Err(Error::failed("graph drawing failed"));
                }
                return json(code);
            }
            "pacing.points" => {
                let policy = self
                    .policy
                    .ok_or_else(|| Error::invalid("missing policy"))?;
                let (now, limit): (u64, u32) = parse(input)?;
                if !(1..=4096).contains(&limit) {
                    return Err(Error::invalid("invalid graph point limit"));
                }
                let mut points = vec![GraphFrame::default(); limit as usize];
                // SAFETY: the SDK's repr(C) GraphFrame mirrors StreamingGraphFrame. The
                // presenter borrows the output array only for this call.
                let used = unsafe {
                    streaming_policy_points(
                        self.plugin.table(),
                        policy.as_ptr(),
                        now,
                        points.as_mut_ptr(),
                        limit,
                    )
                };
                return json(
                    points
                        .get(..used as usize)
                        .ok_or_else(|| Error::failed("invalid graph point count"))?,
                );
            }
            "pacing.repaint_stats" => (17, 0, 4),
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
            "pacing.hud" | "pacing.snapshot" => {
                let policy = self
                    .policy
                    .ok_or_else(|| Error::invalid("missing policy"))?;
                let args: Vec<u64> = parse(input)?;
                let (now, effective, capacity) = match args.as_slice() {
                    [now, effective] => (*now, *effective, 1024),
                    [now, effective, capacity @ 1..=65536] if method == "pacing.hud" => {
                        (*now, *effective, *capacity as usize)
                    }
                    _ => return Err(Error::invalid("invalid snapshot parameters")),
                };
                let mut stats = [0u64; 18];
                let mut text = vec![0u8; capacity];
                // SAFETY: both writable buffers outlive this single snapshot.
                unsafe {
                    streaming_policy_snapshot(
                        self.plugin.table(),
                        policy.as_ptr(),
                        now,
                        (effective != 0).into(),
                        text.as_mut_ptr(),
                        text.len(),
                        stats.as_mut_ptr(),
                    )
                };
                if method == "pacing.snapshot" {
                    return json(stats);
                }
                let text = std::ffi::CStr::from_bytes_until_nul(&text)
                    .map_err(Error::failed)?
                    .to_str()
                    .map_err(Error::failed)?;
                return json(obj!({"stats":stats,"text":text}));
            }
            "pacing.effective_plan" => {
                let policy = self
                    .policy
                    .ok_or_else(|| Error::invalid("missing policy"))?;
                let mut stats: [u64; 18] = parse(input)?;
                u32::try_from(stats[16]).map_err(Error::invalid)?;
                u32::try_from(stats[17]).map_err(Error::invalid)?;
                // SAFETY: the header shim accepts exactly 18 stats fields.
                if unsafe {
                    streaming_policy_effective(
                        self.plugin.table(),
                        policy.as_ptr(),
                        stats.as_mut_ptr(),
                    )
                } == 0
                {
                    return Err(Error::unsupported());
                }
                return json(stats);
            }
            "pacing.capture_base" => (18, 1, 7),
            "pacing.capture_window" => (19, 1, 12),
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
        if op == 17 {
            return json((out[0], out[1], out[2] as i32, out[3]));
        }
        json(&out[..r])
    }
}
impl Drop for Stack {
    fn drop(&mut self) {
        self.close()
    }
}
