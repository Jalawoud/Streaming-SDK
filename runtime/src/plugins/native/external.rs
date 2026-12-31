//! Private processes for independent media providers. A single overlay's
//! companion bindings can share an exact selected library and activation.
//! A role never receives another library's descriptor or channel.
use super::abi;
#[cfg(all(
    test,
    any(
        target_os = "linux",
        target_os = "macos",
        all(windows, target_env = "gnu")
    )
))]
use super::{Arranged, Factories, PhantomData, Slot, isolated};
#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
use super::{Mode, Plugins, Profile, Stream, video_open};
use crate::plugins::authority;
#[cfg(target_os = "macos")]
use crate::plugins::external::Local;
use crate::{
    control::Result,
    plugins::external::{Budget, External},
};
use std::{
    collections::BTreeMap,
    ffi::{CString, c_char, c_void},
    path::{Path, PathBuf},
    ptr,
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
};
#[cfg(not(target_os = "macos"))]
use streaming_sandbox::{Local, Supervision};

#[cfg(all(test, target_os = "macos"))]
mod apple_tests;
#[cfg(all(test, any(target_os = "linux", all(windows, target_env = "gnu"))))]
mod decodertest;
#[cfg(all(test, any(target_os = "linux", all(windows, target_env = "gnu"))))]
mod drawtest;
#[cfg(test)]
mod inputtest;
#[cfg(all(test, any(target_os = "linux", all(windows, target_env = "gnu"))))]
mod parity;
#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
mod queue_test;
#[cfg(all(test, streaming_media, any(target_os = "linux", target_os = "macos")))]
mod repairtest;
#[cfg(all(test, any(target_os = "linux", all(windows, target_env = "gnu"))))]
mod viewertest;
#[cfg(all(test, windows))]
mod windows_drawtest;

#[cfg(all(
    test,
    any(
        target_os = "macos",
        target_os = "linux",
        all(windows, target_env = "gnu")
    )
))]
impl<Role> Factories<Role> {
    pub(crate) fn isolated_fixture(slot: Slot, root: &std::path::Path) -> Result<Self> {
        Self::isolated_selection(slot, slot.arranged(root, &[])?)
    }

    pub(crate) fn isolated_selection(slot: Slot, arranged: Arranged) -> Result<Self> {
        // SAFETY: isolated supplies only host-owned callback tables.
        let factories = unsafe { abi::Factories::load_with(slot, arranged, Some(isolated))? };
        assert!(
            !factories.is_empty(),
            "no {} worker loaded",
            slot.interface()
        );
        Ok(Self(factories, PhantomData))
    }
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
impl Plugins<Stream> {
    pub(crate) fn isolated_hooks(root: &std::path::Path, mode: Mode) -> Result<Self> {
        Factories::<Stream>::isolated_fixture(Slot::SessionHooks, root)?.open(
            video_open(mode, Profile::H264),
            ptr::null_mut(),
            0,
        )
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Domain {
    Private,
    Standard,
    Picture,
}

#[cfg(all(sdl_controllers, any(target_os = "linux", windows)))]
mod menu;
#[cfg(all(sdl_controllers, any(target_os = "linux", windows)))]
pub(super) use menu::{
    bind_controller_shortcut, bind_menus, controller_shortcut, paired_menu, retire_menu,
};

struct Channel {
    #[cfg(all(sdl_controllers, any(target_os = "linux", windows)))]
    menu: menu::Overlay,
    draw_gpu: bool,
    process: Mutex<Option<External>>,
    activation: Local,
    next: AtomicU32,
    #[cfg(test)]
    latest_bytes: AtomicU32,
    digest: [u8; 32],
    generation: u64,
}

impl Channel {
    fn acquire(path: &Path, id: &str, contract: &str, domain: Domain) -> Result<Arc<Self>> {
        // Digest the exact bounded image passed to the supervisor. An update
        // at the same path must not inherit an existing channel. A session
        // provider can dispatch callbacks into another role during a call,
        // so it always needs a separate dispatch thread and process.
        type Key = (PathBuf, [u8; 32], u64, String);
        static LIVE: Mutex<BTreeMap<Key, Weak<Channel>>> = Mutex::new(BTreeMap::new());
        let generation = authority::generation();
        let image = crate::plugins::external::snapshot(path)?;
        let digest = openssl::sha::sha256(&image);
        let private = domain == Domain::Private;
        let partition = match contract {
            // The host never lends a GPU effect's channel to input or
            // session code. Only this image's matching frame copy joins it.
            "video-draw/1" | "video-filter/1" if domain == Domain::Picture => {
                format!("picture/{}", id.splitn(3, '.').nth(2).unwrap_or(""))
            }
            _ if domain == Domain::Picture => return Err("invalid picture worker role".into()),
            // A plan binding cannot receive pixels or focused input even
            // through a companion binding resolving to the same library.
            "video-draw/1" if private => format!("plan/{id}"),
            // A control hook and a hook handling sensitive local data never
            // share an overlay process, including roles in the same image.
            "session-hooks/1" if private => format!("control/{id}"),
            // Only halves of the *same* selected library and ID suffix
            // share overlay state. Distinct wrapper IDs, session callbacks,
            // controller sensors and sink roles get private dispatchers.
            "video-draw/1" | "video-filter/1" | "desktop-input/1" | "session-hooks/1" => {
                format!("overlay/{}", id.splitn(3, '.').nth(2).unwrap_or(""))
            }
            _ => id.to_owned(),
        };
        let key = (path.to_owned(), digest, generation, partition);
        let mut live = LIVE.lock().map_err(|_| "media registry unavailable")?;
        live.retain(|_, worker| worker.strong_count() != 0);
        if let Some(channel) = live.get(&key).and_then(Weak::upgrade)
            && active(&channel)
        {
            // Sharing a process never extends the package's signed role list.
            #[cfg(target_os = "macos")]
            if !channel
                .process
                .lock()
                .map_err(|_| "media worker unavailable")?
                .as_ref()
                .is_some_and(|worker| worker.permits_binding(id))
            {
                return Err("undeclared Apple media role".into());
            }
            return Ok(channel);
        }
        let worker = External::media(
            id,
            path,
            &image,
            contract == "audio-output/1",
            key.3
                .strip_prefix("overlay/")
                .or_else(|| key.3.strip_prefix("picture/")),
            domain == Domain::Picture,
        )?;
        let channel = Arc::new(Self {
            #[cfg(all(sdl_controllers, any(target_os = "linux", windows)))]
            menu: menu::Overlay::new(path),
            draw_gpu: worker.draw_gpu,
            activation: worker.activation()?,
            process: Mutex::new(Some(worker)),
            next: AtomicU32::new(1),
            #[cfg(test)]
            latest_bytes: AtomicU32::new(0),
            digest,
            generation,
        });
        live.insert(key, Arc::downgrade(&channel));
        Ok(channel)
    }
}

unsafe extern "C" {
    fn streaming_external_media(
        channel: *const c_void,
        instance: u32,
        id: *const c_char,
        contract: *const c_char,
        table: *mut *const abi::Table,
    ) -> abi::Context;
    fn streaming_external_release(broker: abi::Context);
    fn streaming_external_has_settings(broker: abi::Context) -> bool;
    fn streaming_external_publishes_settings(broker: abi::Context) -> bool;
    fn streaming_external_published_keys(broker: abi::Context) -> u32;
    fn streaming_external_bind(broker: abi::Context, bindings: *const u8, len: usize) -> bool;
    fn streaming_external_support(
        broker: abi::Context,
        next: *const abi::Supported,
        count: u32,
    ) -> i32;
    fn streaming_external_feedback(
        context: abi::Context,
        now_us: u64,
        pulse: *mut abi::extra::LocalFeedback,
    ) -> i32;
    fn streaming_external_open(broker: abi::Context, info: *const abi::Open) -> abi::Context;
    fn streaming_external_audio_reports(context: abi::Context);
    fn streaming_external_prepare_draw(broker: abi::Context, info: *const abi::Open) -> bool;
}

#[unsafe(no_mangle)]
extern "C" fn streaming_external_sample_clock() -> u64 {
    crate::local_audio::shared_clock()
}

impl super::Instance<super::Audio> {
    pub(crate) fn batch_playback_reports(&mut self) {
        if self.module().external_owner::<Owner>().is_some() {
            // SAFETY: only the host's isolated audio table uses this context.
            // The playback sink owns it on the submission thread.
            unsafe { streaming_external_audio_reports(self.raw().as_ptr()) };
        }
    }
}

struct Owner {
    _channel: Arc<Channel>,
    broker: abi::Context,
    alive: Arc<AtomicBool>,
    private_session_hooks: bool,
    frame_copy_for: Option<String>,
}

#[cfg(streaming_media)]
impl super::Factories<super::VideoFilter> {
    pub(crate) fn prepare_frame_copy(
        &mut self,
        draws: &mut super::Factories<super::VideoDraw>,
        mode: super::Mode,
        profile: super::Profile,
    ) -> Result<()> {
        self.0.prepare_frame_copy(
            &mut draws.0,
            super::video_open(mode, profile),
            |filter| filter.external_owner::<Owner>()?.frame_copy_for.as_deref(),
            |filter, module| {
                let Some(copy) = filter.external_owner::<Owner>() else {
                    return false;
                };
                let Some(owner) = module.external_owner::<Owner>() else {
                    return false;
                };
                Arc::ptr_eq(&copy._channel, &owner._channel)
            },
            |module, info| {
                let Some(owner) = module.external_owner::<Owner>() else {
                    return false;
                };
                // SAFETY: Only the validated broker and borrowed scalar settings
                // enter this synchronous request. No presenter device is passed.
                active(&owner._channel)
                    && unsafe { streaming_external_prepare_draw(owner.broker, info) }
            },
        )
    }
}

pub(super) fn image_digest(module: &abi::Module) -> Option<[u8; 32]> {
    module.external_owner::<Owner>().map(|o| o._channel.digest)
}

// A cached presenter instruction cannot rely on the generation check in
// streaming_external_exchange because it never enters the worker again.
pub(super) fn current_activation(module: &abi::Module) -> bool {
    let Some(owner) = module.external_owner::<Owner>() else {
        return true;
    };
    active(&owner._channel)
}

pub(super) fn private_session_hooks(module: &abi::Module) -> bool {
    let Some(owner) = module.external_owner::<Owner>() else {
        return false;
    };
    owner.private_session_hooks && owner.alive.load(Ordering::Acquire) && active(&owner._channel)
}

#[unsafe(no_mangle)]
unsafe extern "C" fn streaming_external_active(channel: *const Channel) -> bool {
    // SAFETY: the broker owner holds the channel until after all callbacks
    // and its asynchronous source and audio threads have been joined.
    unsafe { channel.as_ref() }.is_some_and(active)
}

fn active(channel: &Channel) -> bool {
    // The lease is stopped on a transport fault, worker retirement or
    // supervisor-observed exit. A concurrent settings edit can keep the
    // worker mutex while the presenter uses the previous checked plan.
    channel.generation == authority::generation()
        && channel.activation.active()
        && !channel.process.is_poisoned()
}

impl Drop for Owner {
    fn drop(&mut self) {
        self.alive.store(false, Ordering::Release);
        // SAFETY: the host-created broker has no open instances at this
        // point and the channel remains owned through this call.
        unsafe { streaming_external_release(self.broker) }
    }
}

pub(super) fn bridge_provider(p: &super::Provider) -> Result<abi::ExternalBroker> {
    let mut bindings = Vec::new();
    // These bits are consumed in the host only. A support edge on one
    // claim cannot lend an unrelated callback in the same draw table.
    let claims = p.claims(false).iter().fold(0u32, |mask, claim| {
        mask | match claim.as_str() {
            "picture.effect" => 1,
            "picture.view" => 2,
            "picture.place" => 4,
            _ => 0,
        }
    });
    bindings.extend_from_slice(&claims.to_le_bytes());
    bindings.extend_from_slice(&p.isolated_bindings()?);
    bridge_with(
        p.id(),
        &p.descriptor.contract,
        p.path(),
        &bindings,
        if p.effect_plan || p.control_peer.is_some() || p.private_hook {
            Domain::Private
        } else if p.standalone_picture() {
            Domain::Picture
        } else {
            Domain::Standard
        },
    )
}

#[cfg(test)]
fn bridge(id: &str, contract: &str, path: &Path) -> Result<abi::ExternalBroker> {
    bridge_with(id, contract, path, &[0; 12], Domain::Standard)
}

fn bridge_with(
    id: &str,
    contract: &str,
    path: &Path,
    bindings: &[u8],
    domain: Domain,
) -> Result<abi::ExternalBroker> {
    let channel = Channel::acquire(path, id, contract, domain)?;
    let instance = channel
        .next
        .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
        .map_err(|_| "too many media instances")?;
    let name = CString::new(id)?;
    let role = CString::new(contract)?;
    let mut table = ptr::null();
    // SAFETY: C++ copies the strings. The returned table and identity
    // point only into host-owned storage kept alive by Owner.
    let broker = unsafe {
        streaming_external_media(
            Arc::as_ptr(&channel).cast(),
            instance,
            name.as_ptr(),
            role.as_ptr(),
            &mut table,
        )
    };
    if broker.is_null() {
        #[cfg(target_os = "macos")]
        let reason = match contract {
            "controller-source/1" => {
                "Apple workers require controller snapshots or an interactive virtual SDL adapter"
            }
            "video-render/1" => "Apple workers require a host-owned RGBA surface",
            "video-draw/1" => {
                "Apple workers require a numerical effect plan or an interactive draw adapter"
            }
            "video-repair/1" => "Apple workers require a metadata-only repair planner",
            _ => "check the App Sandbox package and callback table",
        };
        #[cfg(target_os = "macos")]
        return Err(
            format!("isolated media preflight failed for {id} ({contract}), {reason}").into(),
        );
        #[cfg(not(target_os = "macos"))]
        return Err(format!("isolated media preflight failed for {id} ({contract})").into());
    }
    #[cfg(all(sdl_controllers, any(target_os = "linux", windows)))]
    if contract == "session-hooks/1" {
        // Never silently fall back to keyboard emulation when a modern
        // navigation hook is present, including after a denied request.
        channel.menu.hook.store(true, Ordering::Release);
    }
    let owner = Box::new(Owner {
        _channel: channel,
        broker,
        alive: Arc::new(AtomicBool::new(true)),
        private_session_hooks: contract == "session-hooks/1" && domain == Domain::Private,
        frame_copy_for: id.strip_prefix("core.video-filter.").and_then(|suffix| {
            let draw = format!("core.video-draw.{suffix}");
            (path.file_stem()?.to_str()? == draw).then_some(draw)
        }),
    });
    // SAFETY: the metadata and broker live through the synchronous bind.
    if !unsafe { streaming_external_bind(broker, bindings.as_ptr(), bindings.len()) } {
        return Err(format!("isolated API binding failed for {id}").into());
    }
    // SAFETY: inspection produced this host-owned broker. Only a selected
    // worker instance receives the control message. No worker pointer escapes.
    let live = unsafe { streaming_external_has_settings(broker) }.then(|| {
        let weak = Arc::downgrade(&owner._channel);
        // SAFETY: the trusted proxy table stays valid for the owner lifetime.
        let expect_plan =
            contract == "video-draw/1" && unsafe { (*table).capabilities } == super::draw::PLAN;
        let send: streaming_client_plugins::viewer::Delivery = Arc::new(move |key, text| {
            let channel = weak.upgrade().ok_or("retired media worker")?;
            let result = setting(&channel, instance, key, text)?;
            if result.is_some() != expect_plan {
                return Err("live setting returned the wrong plan type".into());
            }
            Ok(result)
        });
        (owner._channel.digest, send)
    });
    // Never upgrade the weak worker on the input path. Releasing the last
    // worker reference there could block on process retirement.
    let alive = owner.alive.clone();
    let activation = owner._channel.activation.clone();
    let generation = owner._channel.generation;
    Ok(abi::ExternalBroker {
        current: Arc::new(move || {
            alive.load(Ordering::Acquire)
                && activation.active()
                && generation == authority::generation()
        }),
        live,
        // SAFETY: the host validated the flag against the draw role.
        published: unsafe { streaming_external_publishes_settings(broker) }
            .then_some(streaming_external_published_keys),
        table,
        context: broker,
        open: streaming_external_open,
        support: streaming_external_support,
        // SAFETY: the host adapter supplied a checked table and validated
        // that the worker resolved this optional export for the right role.
        feedback: (unsafe { (*table).capabilities } & 512 != 0)
            .then_some(streaming_external_feedback),
        owner,
    })
}

// A user-approved edit runs only on the control thread, serialized by the
// existing worker channel. Plans are read back in the same bounded response.
fn setting(
    channel: &Channel,
    instance: u32,
    key: &str,
    text: &str,
) -> Result<Option<abi::draw::EffectPlan>> {
    let mut bytes = Vec::with_capacity(208);
    bytes.extend_from_slice(&instance.to_le_bytes());
    bytes.extend_from_slice(&9_u32.to_le_bytes());
    for value in [key, text] {
        bytes.extend_from_slice(&(value.len() as u32).to_le_bytes());
        bytes.extend_from_slice(value.as_bytes());
    }
    let mut slot = channel.process.lock().map_err(|_| "media unavailable")?;
    if !active(channel) {
        return Err("activation changed".into());
    }
    let process = slot.as_mut().ok_or("closed media worker")?;
    #[cfg(all(test, any(target_os = "linux", all(windows, target_env = "gnu"))))]
    drawtest::record_request(bytes.len());
    let reply = match process.call(&bytes, 26) {
        Ok(v) if v.len() >= 10 && v[..8] == bytes[..8] => v,
        _ => {
            *slot = None;
            return Err("invalid setting response".into());
        }
    };
    #[cfg(all(test, any(target_os = "linux", all(windows, target_env = "gnu"))))]
    drawtest::record_response(reply.len());
    if !active(channel) || reply[8..10] != [1, 1] {
        return Err("setting not accepted".into());
    }
    if reply.len() == 10 {
        return Ok(None);
    }
    if reply.len() != 26 {
        return Err("invalid plan response".into());
    }
    let word = |offset: usize| u32::from_le_bytes(reply[offset..offset + 4].try_into().unwrap());
    let plan = abi::draw::EffectPlan {
        size: word(10),
        scale: word(14),
        deband: word(18),
        dither: word(22),
    };
    if !plan.valid() {
        return Err("invalid plan".into());
    }
    Ok(Some(plan))
}

#[unsafe(no_mangle)]
unsafe extern "C" fn streaming_draw_authorized(channel: *const c_void) -> bool {
    // SAFETY: the presenter borrows a live channel from the host broker.
    let channel = unsafe { &*channel.cast::<Channel>() };
    channel.draw_gpu && active(channel)
}

#[unsafe(no_mangle)]
unsafe extern "C" fn streaming_draw_share(
    channel: *const c_void,
    packet: *const u8,
    a: usize,
    b: usize,
) -> i32 {
    // SAFETY: the trusted presenter lends a fixed 48-byte setup record
    // and either one dedicated layer or the effect input/output pair.
    // usize::MAX is the absent input, never a native handle.
    let channel = unsafe { &*channel.cast::<Channel>() };
    let request = unsafe { std::slice::from_raw_parts(packet, 48) };
    let Some(mut guard) = Budget::acquire(&channel.process, || active(channel)) else {
        return -1;
    };
    if !channel.draw_gpu || !active(channel) {
        return -1;
    }
    let Some(worker) = guard.as_mut() else {
        return -1;
    };
    let handles = [a, b];
    let start = usize::from(a == usize::MAX);
    match worker.share_draw(request, &handles[start..]) {
        Ok(accepted) if active(channel) => {
            #[cfg(all(test, target_os = "linux"))]
            if accepted {
                drawtest::record_shared(start == 1);
            }
            i32::from(accepted)
        }
        _ => {
            *guard = None;
            -1
        }
    }
}

// The native pixel adapter supplies a dedicated, fixed-size section
// used by this role. Worker messages can never request a handle transfer.
#[unsafe(no_mangle)]
unsafe extern "C" fn streaming_pixel_share(
    channel: *const c_void,
    packet: *const u8,
    handle: usize,
) -> i32 {
    // SAFETY: the host lends the current channel, three u32s and a sealed
    // pixel descriptor (or reduced-access section) for this exchange.
    let channel = unsafe { &*channel.cast::<Channel>() };
    let request = unsafe { std::slice::from_raw_parts(packet, 12) };
    let Some(mut guard) = Budget::acquire(&channel.process, || active(channel)) else {
        return -1;
    };
    let Some(worker) = guard.as_mut().filter(|_| active(channel)) else {
        return -1;
    };
    match worker.share_pixels(request, handle) {
        Ok(accepted) if active(channel) => i32::from(accepted),
        _ => {
            *guard = None;
            -1
        }
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn streaming_draw_submit_layer(
    channel: *const c_void,
    request: *const u8,
    size: usize,
    max_reply: usize,
) {
    use crate::plugins::external::LAYER_REQUEST;
    if size != LAYER_REQUEST || max_reply > 64 << 20 {
        return;
    }
    // SAFETY: the presenter supplies the live channel and fixed-size
    // request, both borrowed only for the duration of this call.
    let channel = unsafe { &*channel.cast::<Channel>() };
    let packet = unsafe { &*request.cast::<[u8; LAYER_REQUEST]>() };
    let Some(mut guard) = Budget::acquire(&channel.process, || active(channel)) else {
        return;
    };
    if let Some(worker) = guard.as_mut().filter(|_| active(channel))
        && let Err(e) = worker.submit_layer(packet, max_reply + 9)
    {
        eprintln!("[plugins] isolated layer submit failed: {e}");
        *guard = None;
    }
}

// The IPC response can only fill a bounded byte vector in the trusted
// adapter. Each typed callback checks the byte count and contents before
// returning to the player. Retire the library on a transport/framing fault.
#[unsafe(no_mangle)]
unsafe extern "C" fn streaming_external_exchange(
    channel: *const c_void,
    request: *const u8,
    size: usize,
    payload: *const u8,
    bytes: usize,
    max_reply: usize,
    output: *mut c_void,
    receive: unsafe extern "C" fn(*mut c_void, *const u8, usize) -> bool,
) -> bool {
    const HEADER: usize = 8;
    const LIMIT: usize = 64 << 20;
    if !(HEADER..=LIMIT + HEADER).contains(&size)
        || bytes > LIMIT + HEADER - size
        || (bytes != 0 && payload.is_null())
        || max_reply > LIMIT
    {
        return false;
    }
    #[cfg(all(test, any(target_os = "linux", all(windows, target_env = "gnu"))))]
    drawtest::record_request(size + bytes);
    // SAFETY: the trusted host adapter holds a live Owner and borrows its
    // request buffer for this synchronous call, including audio callbacks.
    let channel = unsafe { &*channel.cast::<Channel>() };
    let request = unsafe { std::slice::from_raw_parts(request, size) };
    let Some(mut guard) = Budget::acquire(&channel.process, || active(channel)) else {
        return false;
    };
    if !active(channel) {
        *guard = None;
        return false;
    }
    let Some(process) = guard.as_mut() else {
        return false;
    };
    // The optional input tail can point into the caller's output buffer.
    // Finish borrowing it before the trusted receiver writes any result.
    let result = {
        let payload = if bytes == 0 {
            &[]
        } else {
            // SAFETY: the adapter lends exactly this many live bytes for
            // the duration of the request and only the receiver writes.
            unsafe { std::slice::from_raw_parts(payload, bytes) }
        };
        process.call_parts(request, payload, max_reply + HEADER + 1)
    };
    let reply = match result {
        Ok(bytes)
            if bytes.len() > HEADER
                && bytes.len() <= max_reply + HEADER + 1
                && bytes[..HEADER] == request[..HEADER] =>
        {
            bytes
        }
        failure => {
            if let Err(e) = failure {
                eprintln!("[plugins] isolated media exchange failed: {e}");
            }
            *guard = None;
            return false;
        }
    };
    // The trusted receiver copies the checked bytes synchronously. Keep
    // the channel locked until it has finished borrowing the reply buffer.
    if reply[HEADER] != 1 || !active(channel) {
        return false;
    }
    let body = &reply[HEADER + 1..];
    #[cfg(test)]
    channel
        .latest_bytes
        .store(body.len() as u32, Ordering::Release);
    #[cfg(all(test, any(target_os = "linux", all(windows, target_env = "gnu"))))]
    drawtest::record_response(reply.len());
    // SAFETY: the host adapter supplied both this handler and its destination.
    unsafe { receive(output, body.as_ptr(), body.len()) }
}

// The host selects continuations before open. A reverse request identifies
// only an index in that immutable list. No arbitrary callback service is
// installed for ordinary calls or for unwrapped media providers.
#[unsafe(no_mangle)]
unsafe extern "C" fn streaming_external_wrapped(
    channel: *const c_void,
    request: *const u8,
    size: usize,
    payload: *const u8,
    bytes: usize,
    max_reply: usize,
    output: *mut c_void,
    receive: unsafe extern "C" fn(*mut c_void, *const u8, usize) -> bool,
    scope: *mut c_void,
    dispatch: unsafe extern "C" fn(*mut c_void, *mut u8, usize, usize) -> usize,
) -> bool {
    const LIMIT: usize = 64 << 20;
    if !(8..=8 + LIMIT).contains(&size)
        || bytes > 8 + LIMIT - size
        || (bytes != 0 && payload.is_null())
        || max_reply > LIMIT
        || scope.is_null()
    {
        return false;
    }
    // SAFETY: Owner and the host's operation scope stay live for the call.
    let channel = unsafe { &*channel.cast::<Channel>() };
    let request = unsafe { std::slice::from_raw_parts(request, size) };
    let Ok((_budget, until)) = Budget::enter(2) else {
        return false;
    };
    let Some(mut guard) = Budget::acquire(&channel.process, || active(channel)) else {
        return false;
    };
    if !active(channel) {
        *guard = None;
        return false;
    }
    let Some(process) = guard.as_mut() else {
        return false;
    };
    // Do not keep the immutable pixel borrow through the receiver. Passing
    // an inner callback only lends the channel's separate reply storage.
    let payload = if bytes == 0 {
        &[]
    } else {
        // SAFETY: the host lends a validated, immutable span for this call.
        unsafe { std::slice::from_raw_parts(payload, bytes) }
    };
    let result = process.wrapped(request, payload, max_reply, until, |dest, len| {
        if !active(channel) {
            return None;
        }
        // SAFETY: the adapter owns the immutable neighbor list. It consumes
        // only the first len bytes then writes a checked response in place.
        let written = unsafe { dispatch(scope, dest.as_mut_ptr(), len, dest.len()) };
        // A sibling can outlive the originating activation while executing.
        active(channel).then_some(written)
    });
    match result {
        Ok(reply) if active(channel) => {
            // SAFETY: receiver copies the fully checked response synchronously.
            reply[0] == 1 && unsafe { receive(output, reply[1..].as_ptr(), reply.len() - 1) }
        }
        _ => {
            *guard = None;
            false
        }
    }
}

// The host (never the plugin) supplies the live stream table and handler.
// A session has a private channel so a synchronous sink can safely enter its
// own worker. Revocation invalidates every reverse call, not just the result.
#[unsafe(no_mangle)]
unsafe extern "C" fn streaming_external_stream(
    channel: *const c_void,
    request: *const u8,
    size: usize,
    io: *const c_void,
    dispatch: unsafe extern "C" fn(*const c_void, *const u8, usize, *mut u8, usize) -> usize,
    connected: bool,
    write: Option<unsafe extern "C" fn(*mut c_void, *const u8, usize) -> i32>,
    destination: *mut c_void,
    limit: usize,
) -> i32 {
    if io.is_null() || !(8..=12 + (2 << 20)).contains(&size) || limit > 8 << 20 {
        return -1;
    }
    // SAFETY: the host borrows the request and table through this call, and
    // the owning module holds its channel for the full session lifetime.
    let channel = unsafe { &*channel.cast::<Channel>() };
    let request = unsafe { std::slice::from_raw_parts(request, size) };
    let Ok(mut guard) = channel.process.lock() else {
        return -1;
    };
    if !active(channel) {
        *guard = None;
        return -1;
    }
    let Some(process) = guard.as_mut() else {
        return -1;
    };
    let result = process.stream(
        request,
        connected,
        limit,
        |bytes| {
            // SAFETY: the selected host/session operation lends its collector
            // during the call. A streaming pump supplies neither collector nor limit.
            active(channel)
                && write.is_some_and(|write| unsafe {
                    write(destination, bytes.as_ptr(), bytes.len()) == 0
                })
        },
        |body, output| {
            if !active(channel) {
                return None;
            }
            // SAFETY: the adapter consumes only this borrowed message and writes
            // no more than output.len() bytes to the host-owned response.
            let written = unsafe {
                dispatch(
                    io,
                    body.as_ptr(),
                    body.len(),
                    output.as_mut_ptr(),
                    output.len(),
                )
            };
            active(channel).then_some(written)
        },
    );
    match result {
        Ok(code) if active(channel) => code,
        failure => {
            if let Err(e) = failure {
                eprintln!("[plugins] isolated session exchange failed: {e}");
            }
            *guard = None;
            -1
        }
    }
}

#[cfg(all(test, any(target_os = "linux", all(windows, target_env = "gnu"))))]
#[test]
#[ignore = "requires SDK User isolation and a C compiler"]
fn isolated_filter_adjusts_luma_and_rejects_incorrect_identity() -> Result<()> {
    use super::{Factories, FrameMeta, Mode, Profile, Slot, VideoDraw, VideoFilter};
    let root = tempfile::tempdir()?;
    let image = root.path().join(format!(
        "core.video-filter.levels.{}",
        std::env::consts::DLL_EXTENSION
    ));
    let mut cc = std::process::Command::new(if cfg!(windows) { "gcc" } else { "cc" });
    if cfg!(windows) {
        cc.arg("-static-libgcc");
    } else {
        cc.arg("-fPIC");
    }
    let build = cc
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .args([
            "-std=c11",
            "-shared",
            "-I../client/include",
            "../client/examples/levels.c",
            "-o",
        ])
        .arg(&image)
        .status()?;
    assert!(build.success());
    std::fs::write(
        root.path().join("video-filter.json"),
        include_bytes!("../../../../client/examples/video-filter.json"),
    )?;
    let mode = Mode::default();
    let mut filters = Factories::<VideoFilter>::isolated_fixture(Slot::VideoFilter, root.path())?
        .filter(mode, Profile::H264)?;
    assert_eq!(filters.running().count(), 1);
    // A mismatched second binding fails its own inspection without changing
    // the first role's effective settings or interrupting its next callback.
    assert!(bridge("core.video-filter.other", "video-filter/1", &image).is_err());
    // Levels writes every luma byte even if already saturated. The next
    // call must not see any private pages retained from this frame.
    let mut pixels = vec![255u8; Profile::H264.size(mode)];
    assert!(pixels.len() >= 256 * 1024);
    Factories::<VideoDraw>::take_draw_traffic();
    filters[0].filter(&mut pixels, &FrameMeta::default())?;
    assert!(pixels.iter().all(|v| *v == 255));
    pixels.fill(48);
    filters[0].filter(&mut pixels, &FrameMeta::default())?;
    let (luma, chroma) = pixels.split_at(mode.pixels());
    assert!(luma.iter().all(|v| *v == 61));
    assert!(chroma.iter().all(|v| *v == 48));
    // Already saturated. A successful no-change reply must preserve both planes.
    pixels.fill(255);
    filters[0].filter(&mut pixels, &FrameMeta::default())?;
    assert!(pixels.iter().all(|v| *v == 255));
    let (calls, sent, _) = Factories::<VideoDraw>::take_draw_traffic();
    assert_eq!(calls, 3);
    if std::env::var_os("STREAMING_REQUIRE_MAPPED_FILTER").is_some() {
        assert!(
            sent < 4096,
            "planar data sent over the control pipe: {sent}"
        );
    }
    Ok(())
}
