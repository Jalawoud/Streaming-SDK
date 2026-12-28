//! Paired stream_provider.h roles. Keep private authorization inside negotiation.
//! Only a successfully negotiated session may transfer to a worker.
use super::*;
use std::{
    cell::RefCell,
    ffi::{CStr, CString, c_char, c_void},
    panic::{AssertUnwindSafe, catch_unwind},
    ptr,
    sync::Mutex,
};
use streaming_compat::FrameView;
use streaming_client_plugins::native::{
    Context, Factory, Instance,
    extra::{DataView, LocalFeedback},
    hooks::Clock,
    playback_selection,
    protocol::SessionFns,
};

const MIB: usize = 1024 * 1024;
const REPLY_BYTES: usize = 65_536;

struct Destination<'a> {
    bytes: Vec<u8>,
    remaining: u64,
    peer: Option<&'a Peer>,
    failed: bool,
}

unsafe extern "C" fn write(dest: Context, data: *const u8, n: usize) -> i32 {
    // SAFETY: the provider borrows this collector and writes synchronously.
    let out = unsafe { &mut *dest.cast::<Destination<'_>>() };
    if out.failed
        || n > isize::MAX as usize
        || n as u64 > out.remaining
        || (n != 0 && data.is_null())
    {
        out.failed = true;
        return -1;
    }
    if n != 0 {
        // SAFETY: providers lend n initialized bytes for this callback.
        let bytes = unsafe { std::slice::from_raw_parts(data, n) };
        if let Some(peer) = out.peer {
            let accepted = contain(-1, || {
                let reply = peer.invoke_borrowed(
                    "native.host.write",
                    bytes,
                    &[View::bytes("payload", bytes)],
                )?;
                Ok(if parse::<bool>(&reply)? { 0 } else { -1 })
            });
            if accepted != 0 {
                out.failed = true;
                return -1;
            }
        } else {
            out.bytes.extend_from_slice(bytes);
        }
        out.remaining -= n as u64;
    }
    0
}

enum Reply<'a> {
    Collect(usize),
    Forward(&'a Peer),
}

fn collect(reply: Reply<'_>, operation: impl FnOnce(Context) -> i32) -> Result<Vec<u8>> {
    let (remaining, peer) = match reply {
        Reply::Collect(limit) => (limit as u64, None),
        Reply::Forward(peer) => (u64::MAX, Some(peer)),
    };
    let mut dest = Destination {
        bytes: Vec::new(),
        remaining,
        peer,
        failed: false,
    };
    let code = operation(ptr::from_mut(&mut dest).cast());
    if dest.failed || code != 0 {
        // Never return a partial buffer or a failed private handoff.
        return Err(Error::failed("protocol provider call failed"));
    }
    Ok(dest.bytes)
}

// Match runtime/src/session/provider.rs. A caller-supplied command name
// cannot be used to get the host's authorization bytes as a public reply.
fn host_limit(command: &str) -> Result<usize> {
    match command {
        "ui-status-v1" => Ok(2048),
        "discover" | "ui-pair-v1" | "ui-quit-session-v1" => Ok(REPLY_BYTES),
        "probe" | "pair" | "test-network" | "sleep" | "quit" | "list-apps" | "ui-cover-v1"
        | "ui-cover-v2" | "ui-library-v1" | "ui-library-v2" | "ui-library-v3" | "list"
        | "resume-status" | "ui-operation-v1" | "ui-transfer-v1" | "ui-calibration-v1" => {
            Ok(8 * MIB)
        }
        _ => Err(Error::unsupported()),
    }
}

impl Media {
    fn host(&self, command: &CStr, request: &[u8], reply: Reply<'_>) -> Result<Vec<u8>> {
        if self.slot != Slot::Host
            || (command == c"authorize" && matches!(reply, Reply::Forward(_)))
        {
            return Err(Error::unsupported());
        }
        // A single-role provider has no claim chain.
        if self.session.len() != 1 {
            return Err(Error::failed("missing host provider"));
        }
        let index = 0;
        let (_, ctx) = self.session.get(index).ok_or_else(Error::unsupported)?;
        let call = self
            .session
            .extensions(index)
            .and_then(|e| e.protocol.call)
            .ok_or_else(Error::unsupported)?;
        // SAFETY: the validated provider and context remain live through call.
        // Request and destination are borrowed only for this invocation.
        collect(reply, |dest| unsafe {
            call(
                ctx,
                command.as_ptr(),
                request.as_ptr(),
                request.len(),
                write,
                dest,
            )
        })
    }

    pub(super) fn stream(
        &mut self,
        method: &str,
        input: &[u8],
        peer: Option<&Peer>,
    ) -> Result<Vec<u8>> {
        if self.slot != Slot::Host {
            return Err(Error::unsupported());
        }
        if matches!(method, "media.host.call" | "media.host.write") {
            if input.len() > MIB {
                return Err(Error::invalid("host command too large"));
            }
            let (name, args): (String, Vec<String>) = parse(input)?;
            let limit = host_limit(&name)?;
            let reply = if method == "media.host.write" {
                Reply::Forward(device::peer(peer)?)
            } else {
                Reply::Collect(limit)
            };
            return self.host(
                &CString::new(name).map_err(Error::invalid)?,
                &json(args)?,
                reply,
            );
        }
        self.stream.call(method, input, device::peer(peer)?)
    }
}

#[derive(Deserialize, Serialize)]
struct Description {
    video: serde_json::Value,
    #[serde(default)]
    contacts: bool,
}
#[derive(Deserialize, Serialize)]
struct Video {
    width: u32,
    height: u32,
    fps: u32,
    profile: String,
}
#[derive(Clone, Copy, Default)]
struct Picture {
    enabled: bool,
    packet_map: bool,
    hdr: bool,
}
fn description(bytes: &[u8]) -> Result<(Vec<u8>, Picture)> {
    // Serialize only fields in the public playback description. Private
    // provider metadata and diagnostics never become part of this reply.
    let invalid = || Error::failed("invalid session description");
    let mut plan: Description = parse(bytes).map_err(|_| invalid())?;
    let mut picture = Picture::default();
    if !plan.video.is_null() {
        let video: Video = serde_json::from_value(plan.video).map_err(|_| invalid())?;
        if !(256..=8192).contains(&video.width)
            || !(256..=8192).contains(&video.height)
            || !(10..=9999).contains(&video.fps)
            || video.width * video.height > 3840 * 2160
        {
            return Err(invalid());
        }
        // Same profiles and HDR restrictions as runtime/src/video/profile.rs.
        let (profile, hdr) = video
            .profile
            .strip_suffix("-hdr")
            .map_or((video.profile.as_str(), false), |name| (name, true));
        let ten_bit = match profile {
            "h264" | "h264-444" | "hevc" | "hevc-444" | "av1" | "av1-444" | "pyrowave"
            | "pyrowave-444" => false,
            "hevc10" | "hevc10-444" | "av110" | "av110-444" | "pyrowave10" | "pyrowave10-444" => {
                true
            }
            _ => return Err(invalid()),
        };
        if hdr && !ten_bit {
            return Err(invalid());
        }
        picture = Picture {
            enabled: true,
            packet_map: profile.starts_with("pyrowave"),
            hdr,
        };
        plan.video = obj!(video);
    }
    Ok((json(plan)?, picture))
}

impl Native {
    pub(in crate::native) fn authorize_stream(&mut self, request: &[u8]) -> Result<Vec<u8>> {
        let media = self
            .media
            .as_ref()
            .filter(|m| m.slot == Slot::Host && m.session.get(0).is_some())
            .ok_or_else(|| Error::invalid("open a host provider first"))?;
        if !matches!(*media.stream.0.borrow(), Phase::Fresh) {
            return Err(Error::invalid("reopen host before another negotiation"));
        }
        if request.len() > MIB || !parse::<serde_json::Value>(request)?.is_object() {
            return Err(Error::invalid("expected a bounded session request object"));
        }
        // Resolve and validate the matching role before asking the host to
        // issue anything. Both selections belong to this same trusted manager.
        self.authorize("session-provider/1")?;
        let selection = playback_selection(&mut self.manager.preferences(), Slot::Session)
            .map_err(Error::failed)?
            .ok_or_else(|| Error::failed("missing session provider"))?;
        // SAFETY: authorized immutable package, validated single role.
        let factory =
            unsafe { Factory::prepare(Slot::Session, selection) }.map_err(Error::failed)?;
        media.stream.0.replace(Phase::Retired);
        let handoff = media.host(c"authorize", request, Reply::Collect(MIB))?;
        // SAFETY: single package roles accept no linked defaults. This instance
        // owns its module and borrows no owner, window or device.
        let provider = unsafe { factory.open_with_device(Open::default(), ptr::null_mut(), 0) }
            .map_err(Error::failed)?;
        let api = provider
            .module()
            .extensions
            .protocol
            .session
            .ok_or_else(Error::unsupported)?;
        // SAFETY: same request as authorize, one borrowed private handoff,
        // synchronous reply writer and the validated provider context.
        let response = collect(Reply::Collect(REPLY_BYTES), |dest| unsafe {
            (api.negotiate)(
                provider.raw().as_ptr(),
                request.as_ptr(),
                request.len(),
                handoff.as_ptr(),
                handoff.len(),
                write,
                dest,
            )
        })?;
        drop(handoff);
        let (reply, picture) = description(&response)?;
        media.stream.0.replace(Phase::Ready(Negotiated {
            provider,
            api,
            picture,
        }));
        Ok(reply)
    }
}

// Only this specific, successfully negotiated session-provider/1 instance
// may transfer. Its package module moves with it.
struct Negotiated {
    provider: Instance,
    api: SessionFns,
    picture: Picture,
}
struct Transfer(Option<Negotiated>);
// SAFETY: stream_provider.h permits a negotiated session's exclusive transfer
// to one worker. The only access after export is a single take under the lock
// or final drop. No host, window or owner pointer travels with that instance.
unsafe impl Send for Transfer {}

#[derive(Default)]
enum Phase {
    #[default]
    Fresh,
    Ready(Negotiated),
    Running(Running),
    Retired,
}
#[derive(Default)]
pub(in crate::native) struct State(RefCell<Phase>);

struct Worker {
    state: State,
    peer: Peer,
}
pub(in crate::native) fn receive(peer: Option<Peer>) -> Result<Box<dyn Endpoint>> {
    let peer = peer.ok_or_else(|| Error::invalid("stream worker requires a peer"))?;
    let transfer =
        shared::<Mutex<Transfer>>().ok_or_else(|| Error::invalid("missing stream grant"))?;
    let session = transfer
        .lock()
        .map_err(|_| Error::failed("stream transfer failed"))?
        .0
        .take()
        .ok_or_else(|| Error::invalid("stream grant already consumed"))?;
    Ok(Box::new(Worker {
        state: State(RefCell::new(Phase::Ready(session))),
        peer,
    }))
}

impl Endpoint for Worker {
    fn call(&mut self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        if method == "media.close" {
            *self.state.0.get_mut() = Phase::Retired;
            return json(());
        }
        self.state.call(method, input, &self.peer)
    }
}

impl State {
    pub(in crate::native) fn transfer(&self) -> Result<Shared> {
        let mut phase = self.0.borrow_mut();
        if !matches!(*phase, Phase::Ready(_)) {
            return Err(Error::invalid("expected a negotiated, unstarted session"));
        }
        let Phase::Ready(session) = std::mem::replace(&mut *phase, Phase::Retired) else {
            unreachable!()
        };
        Ok(Shared::new(Mutex::new(Transfer(Some(session)))))
    }

    fn call(&mut self, method: &str, input: &[u8], peer: &Peer) -> Result<Vec<u8>> {
        let phase = self.0.get_mut();
        match method {
            "media.stream.now_us" => return json(now()),
            "media.stream.start" if matches!(phase, Phase::Ready(_)) => {
                let Phase::Ready(session) = std::mem::replace(phase, Phase::Retired) else {
                    unreachable!()
                };
                *phase = Phase::Running(Running::start(session, peer.clone())?);
                return json(());
            }
            "media.stream.start" | "media.stream.event" | "media.stream.pump"
            | "media.stream.stop" => (),
            _ => return Err(Error::unsupported()),
        }
        let Phase::Running(run) = phase else {
            return Err(Error::invalid("session not running"));
        };
        match method {
            "media.stream.pump" if !run.ended => {
                let wait: u64 = parse(input)?;
                // SAFETY: synchronous call on the exclusive worker with the
                // validated session context and a call-scoped stream I/O table.
                let code =
                    unsafe { (run.session.api.pump)(run.context(), run.io().as_raw(), wait) };
                if (0..=2).contains(&code) {
                    run.ended = code == 1;
                    return json(code);
                }
            }
            "media.stream.event" => {
                if input.len() > MIB || !parse::<serde_json::Value>(input)?["kind"].is_string() {
                    return Err(Error::invalid("expected a bounded event with kind"));
                }
                // SAFETY: the event and I/O table live through this call.
                if unsafe {
                    (run.session.api.event)(
                        run.context(),
                        run.io().as_raw(),
                        input.as_ptr(),
                        input.len(),
                    )
                } == 0
                {
                    return json(());
                }
            }
            "media.stream.stop" => {
                *phase = Phase::Retired;
                return json(());
            }
            _ => return Err(Error::invalid("invalid stream phase")),
        }
        // A failed provider can no longer accept input. Stop before close.
        *phase = Phase::Retired;
        Err(Error::failed("session provider failed"))
    }
}

struct Running {
    session: Negotiated,
    output: Output,
    ended: bool,
}
impl Running {
    fn start(session: Negotiated, peer: Peer) -> Result<Self> {
        let output = Output {
            peer,
            picture: session.picture,
        };
        if output.stopped()? {
            return Err(Error::failed("stream cancelled before start"));
        }
        // SAFETY: contract checked at preparation. Borrowed table and context
        // are used synchronously only. Failed starts close without stop.
        if unsafe { (session.api.start)(session.provider.raw().as_ptr(), output.table().as_raw()) }
            != 0
        {
            return Err(Error::failed("session start failed"));
        }
        Ok(Self {
            session,
            output,
            ended: false,
        })
    }
    fn context(&self) -> Context {
        self.session.provider.raw().as_ptr()
    }
    fn io(&self) -> Io {
        self.output.table()
    }
}
impl Drop for Running {
    fn drop(&mut self) {
        // SAFETY: Running exists only after one successful start. The instance
        // and output peer remain alive through this single synchronous stop.
        unsafe { (self.session.api.stop)(self.context(), self.io().as_raw()) }
    }
}

// Exact StreamingStreamIoV1 layout from client/include/stream_provider.h.
#[repr(C)]
struct Io {
    version: u32,
    size: u32,
    context: Context,
    now_us: unsafe extern "C" fn() -> u64,
    stopped: unsafe extern "C" fn(Context) -> i32,
    video: unsafe extern "C" fn(Context, *const u8, usize, u32, u64, u32) -> i32,
    submit: unsafe extern "C" fn(Context, *const c_char, *const DataView) -> i32,
    feedback: unsafe extern "C" fn(Context, *const LocalFeedback) -> i32,
    discontinuity: unsafe extern "C" fn(Context),
    audio_clock: unsafe extern "C" fn(Context, *mut Clock) -> i32,
    video_frame: unsafe extern "C" fn(Context, *const FrameView) -> i32,
}

impl Io {
    fn as_raw(&self) -> *const c_void {
        ptr::from_ref(self).cast()
    }
}

struct Output {
    peer: Peer,
    picture: Picture,
}
impl Output {
    fn table(&self) -> Io {
        Io {
            version: 1,
            size: size_of::<Io>() as u32,
            context: ptr::from_ref(self).cast_mut().cast(),
            now_us: now,
            stopped,
            video,
            submit,
            feedback,
            discontinuity,
            audio_clock,
            video_frame,
        }
    }

    fn stopped(&self) -> Result<bool> {
        parse(&self.peer.invoke("native.stream.stopped", &[])?)
    }

    fn deliver(&self, method: &str, header: serde_json::Value, payload: &[u8]) -> Result<i32> {
        let mut message = json(header)?;
        message.push(b'\n');
        message.extend_from_slice(payload);
        let reply =
            self.peer
                .invoke_borrowed(method, &message, &[View::bytes("payload", payload)])?;
        match parse(&reply)? {
            code @ (-1..=1) => Ok(code),
            _ => Err(Error::invalid("invalid stream status")),
        }
    }
}

#[cfg(feature = "client")]
unsafe extern "C" {
    fn ml_frame_clock() -> u64;
}
extern "C" fn now() -> u64 {
    #[cfg(feature = "client")]
    // SAFETY: same argument-free monotonic clock as the viewer. The first
    // process-relative tick can be zero, reserved for an unknown timestamp.
    unsafe {
        ml_frame_clock().max(1)
    }
    #[cfg(not(feature = "client"))]
    {
        use std::{sync::OnceLock, time::Instant};
        static START: OnceLock<Instant> = OnceLock::new();
        // Zero denotes an unknown timestamp.
        1 + START.get_or_init(Instant::now).elapsed().as_micros() as u64
    }
}

// Never unwind through a native provider even if an internal peer panics.
fn contain(failure: i32, action: impl FnOnce() -> Result<i32>) -> i32 {
    match catch_unwind(AssertUnwindSafe(action)) {
        Ok(Ok(value)) => value,
        Ok(Err(_)) => failure,
        Err(payload) => {
            std::mem::forget(payload);
            failure
        }
    }
}

unsafe fn callback(ctx: Context, failure: i32, action: impl FnOnce(&Output) -> Result<i32>) -> i32 {
    if ctx.is_null() {
        return failure;
    }
    // SAFETY: the callback context borrows Output for one synchronous call.
    contain(failure, || action(unsafe { &*ctx.cast::<Output>() }))
}

unsafe extern "C" fn stopped(ctx: Context) -> i32 {
    unsafe { callback(ctx, 1, |out| Ok(i32::from(out.stopped()?))) }
}

unsafe extern "C" fn discontinuity(ctx: Context) {
    unsafe {
        callback(ctx, -1, |out| {
            out.peer.invoke("native.stream.discontinuity", &[])?;
            Ok(0)
        })
    };
}

unsafe extern "C" fn video(
    ctx: Context,
    data: *const u8,
    len: usize,
    sequence: u32,
    source_us: u64,
    independent: u32,
) -> i32 {
    // SAFETY: payload is borrowed for this call. Check its length before reading.
    unsafe {
        callback(ctx, -1, |out| {
            if !out.picture.enabled
                || data.is_null()
                || len == 0
                || len > MIB
                || independent > 1
                || out.stopped()?
            {
                return Ok(-1);
            }
            let header =
                obj!({"sequence":sequence, "source_us":source_us, "independent":independent != 0});
            out.deliver(
                "native.stream.video",
                header,
                std::slice::from_raw_parts(data, len),
            )
        })
    }
}

unsafe extern "C" fn video_frame(ctx: Context, view: *const FrameView) -> i32 {
    // SAFETY: read the version/size prefix before borrowing the remaining fields.
    // FrameView::copy validates the payload and each range of the packet map.
    unsafe {
        callback(ctx, -1, |out| {
            if !out.picture.enabled || view.is_null() || !view.is_aligned() {
                return Ok(-1);
            }
            let [version, size] = view.cast::<[u32; 2]>().read();
            if version != 1 || (size as usize) < size_of::<FrameView>() {
                return Ok(-1);
            }
            let v = &*view;
            if (v.flags & 2 != 0 && !out.picture.hdr)
                || (v.count > 0 && (!out.picture.packet_map || v.flags & 1 == 0))
                || (v.count == 0 && v.bytes > MIB)
                || v.receive_us > v.reassembled_us
                || v.reassembled_us > now()
                || out.stopped()?
            {
                return Ok(-1);
            }
            let Some(frame) = v.copy() else { return Ok(-1) };
            let packets = frame
                .packets
                .iter()
                .map(|p| obj!({"size":p.size,"flags":p.flags}))
                .collect::<Vec<_>>();
            let header = obj!({
                "sequence":frame.sequence,"rtp":frame.rtp,"flags":v.flags,"critical_packets":frame.critical,
                "source_us":v.source_us,"receive_us":frame.receive_us,"reassembled_us":frame.reassembled_us,
                "capture_host_us":frame.capture_host_us,"packets":packets,
            });
            out.deliver("native.stream.frame", header, &frame.data)
        })
    }
}

unsafe extern "C" fn submit(ctx: Context, target: *const c_char, view: *const DataView) -> i32 {
    // SAFETY: all data is borrowed for this synchronous call. The provider
    // supplies terminated target/encoding strings and readable nonempty spans.
    unsafe {
        callback(ctx, -1, |out| {
            if target.is_null()
                || view.is_null()
                || !view.is_aligned()
                || view.cast::<u32>().read() < size_of::<DataView>() as u32
            {
                return Ok(-1);
            }
            let v = &*view;
            if v.encoding.is_null()
                || v.bytes > 16 * MIB
                || v.descriptor_bytes > MIB
                || (v.bytes != 0 && v.data.is_null())
                || (v.descriptor_bytes != 0 && v.descriptor.is_null())
                || v.offset > v.record_bytes
                || v.bytes as u64 > v.record_bytes - v.offset
                || (v.event != 0 && v.record_bytes != 0)
                || (v.frame_bytes != 0 && !v.record_bytes.is_multiple_of(v.frame_bytes as u64))
                || (v.speaker_mask != 0 && v.speaker_mask.count_ones() != v.channels)
                || out.stopped()?
            {
                return Ok(-1);
            }
            let method = match CStr::from_ptr(target).to_bytes() {
                b"audio-output" if v.channels != 0 && v.rate != 0 && v.frame_bytes != 0 => {
                    "native.stream.audio"
                }
                b"data-output" => "native.stream.data",
                _ => return Ok(-1),
            };
            let event = match v.event {
                0 => "chunk",
                1 => "begin",
                2 => "end",
                _ => return Ok(-1),
            };
            let encoding = CStr::from_ptr(v.encoding)
                .to_str()
                .map_err(Error::invalid)?;
            if encoding.is_empty() || !encoding.bytes().all(|b| b.is_ascii_graphic()) {
                return Ok(-1);
            }
            let mut header = obj!({
                "encoding": encoding, "event":event, "channels":v.channels,
                "rate":v.rate,"speaker_mask":v.speaker_mask,"frame_bytes":v.frame_bytes,
                "record_bytes":v.record_bytes,"offset":v.offset,
            });
            if v.descriptor_bytes != 0 {
                let bytes = std::slice::from_raw_parts(v.descriptor, v.descriptor_bytes);
                let _: serde::de::IgnoredAny = parse(bytes)?;
                header["descriptor"] = obj!(std::str::from_utf8(bytes).map_err(Error::invalid)?);
            }
            let payload = if v.bytes == 0 {
                &[]
            } else {
                std::slice::from_raw_parts(v.data, v.bytes)
            };
            out.deliver(method, header, payload)
        })
    }
}

unsafe extern "C" fn feedback(ctx: Context, pulse: *const LocalFeedback) -> i32 {
    // SAFETY: the provider lends one aligned StreamingLocalFeedbackV1 for this call.
    unsafe {
        callback(ctx, -1, |out| {
            if !out.picture.enabled || pulse.is_null() || !pulse.is_aligned() || out.stopped()? {
                return Ok(-1);
            }
            let p = *pulse;
            if !(1..=250).contains(&p.duration_ms) {
                return Ok(-1);
            }
            let bytes = json([p.low, p.high, p.duration_ms])?;
            let accepted = parse::<bool>(&out.peer.invoke("native.stream.feedback", &bytes)?)?;
            Ok(if accepted { 0 } else { -1 })
        })
    }
}

#[derive(Deserialize)]
struct Sample {
    position: u64,
    time_us: u64,
    rate: u32,
    discontinuity: u32,
}
unsafe extern "C" fn audio_clock(ctx: Context, sample: *mut Clock) -> i32 {
    // SAFETY: output points to writable storage for one StreamingAudioClockV1.
    unsafe {
        callback(ctx, 0, |out| {
            if sample.is_null() || !sample.is_aligned() {
                return Ok(0);
            }
            let reply = out
                .peer
                .invoke("native.stream.audio_clock", &json(now())?)?;
            let Some(v) = parse::<Option<Sample>>(&reply)? else {
                return Ok(0);
            };
            if v.rate == 0 || !(1..=now()).contains(&v.time_us) {
                return Ok(0);
            }
            sample.write(Clock {
                position: v.position,
                time_us: v.time_us,
                rate: v.rate,
                discontinuity: v.discontinuity,
            });
            Ok(1)
        })
    }
}

#[cfg(test)]
mod tests;
