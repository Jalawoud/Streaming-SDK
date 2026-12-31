//! Client-owned ABI adapters. A library only enters a private worker as a
//! bounded snapshot. A failed launch or exchange never falls back to native.
use crate::control::Result;
use std::{
    io::Read,
    path::Path,
    sync::{Mutex, MutexGuard, TryLockError},
    time::{Duration, Instant},
};
#[cfg(not(target_os = "macos"))]
use streaming_sandbox::{ClientPlugin, ClientProfile, Local, Sandbox, WorkerProcess};
#[cfg(target_os = "macos")]
#[path = "external/apple.rs"]
mod apple;
#[cfg(target_os = "macos")]
pub(super) use apple::Local;

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[path = "external/linux.rs"]
mod platform;
#[cfg(windows)]
#[path = "external/windows.rs"]
mod platform;
use platform::Endpoint;
#[cfg(any(target_os = "macos", all(test, target_os = "linux")))]
mod sealed_pacing;
#[cfg(not(target_os = "macos"))]
mod shader_pack;
#[cfg(all(test, windows))]
pub(crate) use platform::headless;

const IMAGE_LIMIT: u64 = 64 << 20;
const MESSAGE_LIMIT: usize = 128 << 20;

// A nested continuation or sink does not acquire a fresh wait budget.
thread_local! {
    static PARENT: std::cell::Cell<Option<(Instant, u8)>> = const { std::cell::Cell::new(None) };
    static TOTALS: std::cell::Cell<Option<(u64, u64, u64)>> = const { std::cell::Cell::new(None) };
}

/// Count frames on this diagnostic thread only, including wrapper and
/// callback exchanges. No per-call logging, payload capture or global lock.
pub(crate) struct WireTotals;
impl WireTotals {
    pub(crate) fn start() -> Self {
        TOTALS.set(Some((0, 0, 0)));
        Self
    }
}
impl Drop for WireTotals {
    fn drop(&mut self) {
        if let Some((calls, tx, rx)) = TOTALS.take() {
            eprintln!("media IPC totals: {calls} exchanges, {tx} sent, {rx} received");
        }
    }
}
pub(super) struct Budget(Option<(Instant, u8)>);
impl Budget {
    pub(super) fn enter(seconds: u64) -> Result<(Self, Instant)> {
        let previous = PARENT.get();
        let now = Instant::now();
        let (parent, depth) = previous.unwrap_or((now + Duration::from_secs(seconds), 0));
        let until = parent.min(now + Duration::from_secs(seconds));
        if depth >= 6 || now >= until {
            return Err("media continuation budget exhausted".into());
        }
        PARENT.set(Some((until, depth + 1)));
        Ok((Self(previous), until))
    }

    /// A callback may enter a *different* selected worker while a sibling
    /// binding is using it. Never wait past the outer operation's deadline
    /// or enqueue a callback for a revoked worker. The uncontended case is
    /// a single try_lock. std's blocking mutex has no deadline facility.
    pub(super) fn acquire<T>(
        channel: &Mutex<T>,
        active: impl Fn() -> bool,
    ) -> Option<MutexGuard<'_, T>> {
        let Some((until, _)) = PARENT.get() else {
            return channel.lock().ok();
        };
        loop {
            if Instant::now() >= until || !active() {
                return None;
            }
            match channel.try_lock() {
                Ok(guard) => return (Instant::now() < until).then_some(guard),
                Err(TryLockError::Poisoned(_)) => return None,
                Err(TryLockError::WouldBlock) => {
                    let remaining = until.saturating_duration_since(Instant::now());
                    std::thread::sleep(remaining.min(Duration::from_micros(100)));
                }
            }
        }
    }
}
impl Drop for Budget {
    fn drop(&mut self) {
        PARENT.set(self.0);
    }
}

// Grants for a draw binding in a different library must name both IDs.
// The channel partition supplies the validated overlay suffix. Plans,
// controllers and private hooks have no such partition, even when loaded
// from the same image. A changed mapping requires a new grant.
fn draw_selection<'a>(path: &Path, overlay: Option<&str>, grants: &'a str) -> Option<&'a str> {
    let suffix = overlay.filter(|v| !v.is_empty())?;
    let library = path.file_stem()?.to_str()?;
    if grants.len() > 4096 {
        return None;
    }
    let valid = |id: &str, prefix: &str| {
        id.len() <= 64
            && id.strip_prefix(prefix).is_some_and(|value| {
                value.split('.').all(|part| {
                    part.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
                        && part
                            .bytes()
                            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
                })
            })
    };
    let mut selected = None;
    let mut seen = std::collections::BTreeSet::new();
    for entry in grants.split(',') {
        let (binding, device) = entry.split_once('=')?;
        let (owner, image) = binding.split_once('@').unwrap_or((binding, binding));
        let matches = image == library && owner.strip_prefix("core.video-draw.")? == suffix;
        if !valid(owner, "core.video-draw.")
            || !valid(image, "core.")
            || (binding != owner && image == owner)
            || device.is_empty()
            // The selected entry is resolved (and diagnosed) by the local
            // backend. Malformed sibling entries invalidate the whole list.
            || (!matches && !platform::valid_draw_device(device))
            || !seen.insert(owner)
            || seen.len() > 32
        {
            return None;
        }
        if matches {
            selected = Some(device);
        }
    }
    selected
}

#[cfg(test)]
#[test]
fn only_granted_draw_libraries_get_their_own_adapter() {
    let path = Path::new("core.video-draw.panel.dll");
    fn selected(list: &str) -> Option<&str> {
        draw_selection(Path::new("core.video-draw.panel.dll"), Some("panel"), list)
    }
    let device = if cfg!(any(windows, target_os = "macos")) {
        "hardware"
    } else {
        "0000:01:00.0"
    };
    let other = if cfg!(any(windows, target_os = "macos")) {
        "hardware"
    } else {
        "0000:04:00.0"
    };
    let grants = format!("core.video-draw.effect={other},core.video-draw.panel={device}");
    let list = grants.as_str();
    assert_eq!(selected(list), Some(device));
    assert_eq!(
        draw_selection(Path::new("core.video-draw.effect.so"), Some("effect"), list),
        Some(other)
    );
    assert_eq!(
        selected(&format!("{list},core.video-draw.other=invalid")),
        None
    );
    assert_eq!(draw_selection(path, Some("effect"), list), None);
    assert_eq!(draw_selection(path, None, list), None);
    assert_eq!(selected(&format!("core.video-draw.panel2={device}")), None);
    assert_eq!(
        selected(&format!("{list},core.video-draw.panel={device}")),
        None
    );
    assert_eq!(selected(&format!("{list},")), None);
    assert_eq!(selected(&format!("{list},*={device}")), None);
    let image = Path::new("core.controller-source.pads.dll");
    let alias = format!("core.video-draw.overlay@core.controller-source.pads={device}");
    let both = format!("{list},{alias}");
    assert_eq!(selected(&both), Some(device));
    assert_eq!(draw_selection(image, Some("overlay"), &both), Some(device));
    assert_eq!(draw_selection(image, None, &both), None);
    assert_eq!(draw_selection(image, Some("pads"), &both), None);
    assert_eq!(draw_selection(path, Some("overlay"), &both), None);
    assert_eq!(draw_selection(image, Some("panel"), list), None);
    assert_eq!(
        draw_selection(
            Path::new("core.video-draw.overlay.so"),
            Some("overlay"),
            &alias
        ),
        None
    );
    for binding in [
        "core.video-draw.overlay",
        "core.video-draw.overlay@core.controller-source.other",
        "core.video-draw.other@core.video-draw.other",
        "core.video-draw.other@core..other",
        "core.video-draw.other@core.pads@core.bad",
        "core.video-draw.other@../core.pads",
    ] {
        assert_eq!(selected(&format!("{both},{binding}={device}")), None);
    }
}

// Match the public presentation namespace, never an authority or an
// executable path. A package name cannot confer a permission.
fn companion_launcher<'a>(overlay: Option<&str>, selected: &'a str) -> Option<&'a str> {
    let (family, _) = overlay?.split_once('.')?;
    let (owner, scene) = selected
        .strip_prefix("core.launcher-ui.")?
        .split_once('.')?;
    (selected.len() <= 64
        && owner == family
        && std::iter::once(owner).chain(scene.split('.')).all(|part| {
            part.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
                && part
                    .bytes()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
        }))
    .then_some(selected)
}

#[cfg(test)]
#[test]
fn only_sibling_overlays_get_a_public_launcher_hint() {
    let selected = "core.launcher-ui.example.gamepad";
    assert_eq!(
        companion_launcher(Some("example.chart"), selected),
        Some(selected)
    );
    for overlay in [
        None,
        Some("example"),
        Some("exam.chart"),
        Some("other.panel"),
    ] {
        assert_eq!(companion_launcher(overlay, selected), None);
    }
    for name in [
        "core.launcher-ui",
        "core.launcher-ui.example..gamepad",
        "core.launcher-ui.example.foo/bar",
        "core.launcher-ui.example.test\n",
        "core.video-draw.example.gamepad",
    ] {
        assert_eq!(companion_launcher(Some("example.panel"), name), None);
    }
}

// The caller resolves an installed library. The worker never reopens a
// supplied path or sees a directory containing another package.
pub(crate) fn snapshot(path: &Path) -> Result<Vec<u8>> {
    if !path.is_absolute()
        || path
            .extension()
            .is_none_or(|ext| !ext.eq_ignore_ascii_case(platform::EXTENSION))
    {
        return Err("expected a resolved plugin library".into());
    }
    let file = platform::open(path)?;
    let info = file.metadata()?;
    if !info.is_file() || !(4..=IMAGE_LIMIT).contains(&info.len()) {
        return Err("invalid client plugin image size or file type".into());
    }
    let mut bytes = Vec::with_capacity(info.len() as usize);
    file.take(IMAGE_LIMIT + 1).read_to_end(&mut bytes)?;
    if bytes.len() != info.len() as usize || !bytes.starts_with(platform::MAGIC) {
        return Err("invalid or changing client plugin image".into());
    }
    Ok(bytes)
}

// One independent, input-free overlay may render concurrently with the
// picture effect. Keep only its exact fixed-size request and a separate
// bounded response. A sibling binding can use this channel in the interim:
// drain the overlay first, never hand its response to the sibling.
pub(super) const LAYER_REQUEST: usize = 8 + 144 + 24;
struct PendingLayer {
    request: [u8; LAYER_REQUEST],
    until: Instant,
    limit: usize,
    length: Option<usize>,
}

impl PendingLayer {
    // The first callback on this channel after submission has to drain
    // the reply, which still belongs to the scheduled layer.
    fn drain(&mut self, socket: &mut Endpoint, until: Instant, reply: &mut Vec<u8>) -> Result<()> {
        if self.length.is_none() {
            let n = receive(
                socket,
                self.limit,
                until.min(self.until),
                reply,
                LAYER_REQUEST,
            )?;
            if n < 9 || reply[..8] != self.request[..8] {
                return Err("invalid early layer response".into());
            }
            self.length = Some(n);
        }
        Ok(())
    }

    fn response(&self, request: &[u8], payload: &[u8], limit: usize) -> Result<Option<usize>> {
        if request != &self.request[..8] {
            return Ok(None);
        }
        // Only the scheduled instance and identical frame metadata
        // may consume this reply through the normal validation path.
        if payload != &self.request[8..] || limit != self.limit {
            return Err("overlay frame changed before composition".into());
        }
        Ok(Some(self.length.ok_or("missing overlay reply")?))
    }
}

pub(crate) struct External {
    pub(super) draw_gpu: bool,
    #[cfg(not(target_os = "macos"))]
    process: WorkerProcess<Local>,
    #[cfg(target_os = "macos")]
    process: apple::Process,
    socket: Option<Endpoint>,
    starting: bool,
    // Reuse storage across frames, even with small metadata calls in between.
    reply: Vec<u8>,
    peer_reply: Vec<u8>,
    layer: Option<PendingLayer>,
    layer_reply: Vec<u8>,
}

impl External {
    #[cfg(target_os = "macos")]
    pub(super) fn permits_binding(&self, id: &str) -> bool {
        self.process.bindings.iter().any(|role| role == id)
    }

    /// The supervisor clears this lease on shutdown and on worker exit.
    /// A presenter can inspect the same atomic flag without touching IPC.
    pub(super) fn activation(&self) -> Result<Local> {
        self.process
            .activation()
            .ok_or_else(|| "unsupervised media worker".into())
    }

    pub(crate) fn media(
        id: &str,
        path: &Path,
        library: &[u8],
        audio_output: bool,
        _overlay: Option<&str>,
        picture: bool,
    ) -> Result<Self> {
        // The library of a multi-role package may be named for a different
        // role. Launch under the selected binding, never an alias supplied
        // by the package's returned callback table.
        let valid = |s: &str| {
            s.starts_with("core.")
                && s.len() <= 64
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b".-_".contains(&b))
        };
        if !valid(id) || !path.file_stem().and_then(|s| s.to_str()).is_some_and(valid) {
            return Err("invalid external media binding or library name".into());
        }
        #[cfg(target_os = "macos")]
        let (socket, process, gpu, gpu_effect) = {
            let owner = path
                .file_stem()
                .and_then(|s| s.to_str())
                .ok_or("missing media owner")?;
            let gpu = draw_selection(
                path,
                _overlay,
                &std::env::var("STREAMING_DRAW_GPU").unwrap_or_default(),
            ) == Some("hardware");
            let launcher = std::env::var("STREAMING_LAUNCHER_UI").unwrap_or_default();
            let scene = if picture {
                None
            } else {
                companion_launcher(_overlay, &launcher)
            };
            let (socket, process) =
                apple::spawn_media(id, owner, library, gpu, gpu && picture, scene)?;
            (socket, process, gpu, gpu && picture)
        };
        #[cfg(not(target_os = "macos"))]
        let (socket, process, gpu, gpu_effect) = {
            let image: &[u8] = include_bytes!(env!("STREAMING_MEDIA_IMAGE"));
            #[cfg(windows)]
            let headless = platform::headless();
            #[cfg(not(windows))]
            let headless = false;
            let launcher = std::env::var("STREAMING_LAUNCHER_UI").unwrap_or_default();
            #[cfg(windows)]
            let image: &[u8] = if headless {
                include_bytes!(env!("STREAMING_HEADLESS_MEDIA_IMAGE"))
            } else {
                image
            };
            #[cfg(target_os = "linux")]
            let node = platform::draw_node(
                path,
                _overlay,
                std::env::var("STREAMING_DRAW_GPU")
                    .as_deref()
                    .unwrap_or_default(),
            )
            .unwrap_or_else(|e| {
                eprintln!(
                    "[plugins] {id}: selected draw GPU unavailable ({e}), using software rendering"
                );
                None
            });
            #[cfg(target_os = "linux")]
            let mut sandbox = match &node {
                Some(node) => Sandbox::for_draw(id, image, node)?,
                None => Sandbox::new(id, image),
            };
            #[cfg(target_os = "linux")]
            let gpu = sandbox.resources.gpu.is_some();
            #[cfg(windows)]
            let gpu = !headless
                && draw_selection(
                    path,
                    _overlay,
                    &std::env::var("STREAMING_DRAW_GPU").unwrap_or_default(),
                ) == Some("hardware");
            #[cfg(windows)]
            let mut sandbox = if gpu {
                Sandbox::for_draw(id, image)?
            } else {
                Sandbox::new(id, image)
            };
            let gpu_effect = picture && gpu;
            sandbox.resources.client_profile = if audio_output {
                ClientProfile::AudioOutput
            } else if gpu_effect {
                ClientProfile::GpuEffect
            } else {
                ClientProfile::General
            };
            let pack = gpu_effect
                .then(|| shader_pack::selected(path, _overlay, library))
                .flatten();
            sandbox.resources.shader_pack = pack.as_ref().map(shader_pack::Pack::view);
            if !headless && !picture {
                sandbox.resources.overlay_launcher = companion_launcher(_overlay, &launcher);
            }
            sandbox.resources.client_plugin = Some(ClientPlugin {
                library,
                stock_vrr: None,
                media: !headless,
                stats: !audio_output && std::env::args_os().any(|arg| arg == "--stats"),
                #[cfg(windows)]
                sdl_proxy: if !headless {
                    Some(include_bytes!(env!("STREAMING_SDL_PROXY_IMAGE")))
                } else if audio_output {
                    Some(include_bytes!(env!("STREAMING_SDL_AUDIO_IMAGE")))
                } else {
                    None
                },
            });
            let (socket, process) = Endpoint::spawn(sandbox)?;
            if headless {
                eprintln!("[plugins] {id}: noninteractive station, headless media dispatcher");
            }
            (socket, process, gpu, gpu_effect)
        };
        let access = if gpu_effect {
            "selected draw GPU, isolated picture effect"
        } else if audio_output && !cfg!(target_os = "macos") {
            "isolated audio output, virtual playback only"
        } else if gpu {
            "selected draw GPU"
        } else {
            "no additional grants"
        };
        eprintln!("[plugins] {id}: independent SDK User media worker, {access}");
        Ok(Self {
            process,
            socket: Some(socket),
            starting: true,
            draw_gpu: gpu,
            reply: Vec::new(),
            peer_reply: Vec::new(),
            layer: None,
            layer_reply: Vec::new(),
        })
    }

    pub(super) fn submit_layer(
        &mut self,
        request: &[u8; LAYER_REQUEST],
        limit: usize,
    ) -> Result<()> {
        if self.starting
            || self.layer.is_some()
            || limit > MESSAGE_LIMIT
            || request[4..8] != 10_u32.to_le_bytes()
        {
            return Err("invalid early layer request".into());
        }
        let (_budget, until) = Budget::enter(2)?;
        let socket = self.socket.as_mut().ok_or("draw worker retired")?;
        send(socket, request, &[], until)?;
        self.layer = Some(PendingLayer {
            request: *request,
            until,
            limit,
            length: None,
        });
        Ok(())
    }

    fn drain_layer(&mut self, until: Instant) -> Result<()> {
        let Some(layer) = &mut self.layer else {
            return Ok(());
        };
        let socket = self.socket.as_mut().ok_or("draw worker retired")?;
        layer.drain(socket, until, &mut self.layer_reply)
    }

    // Host-created, dedicated textures only. The child cannot name a
    // resource, request duplication or return a descriptor to the player.
    pub(super) fn share_draw(&mut self, request: &[u8], handles: &[usize]) -> Result<bool> {
        if !self.draw_gpu
            || self.starting
            || request.len() != 48
            || !(1..=2).contains(&handles.len())
        {
            return Err("unapproved draw transfer".into());
        }
        self.share_surfaces(request, handles)
    }

    // Fixed storage for the pixel tail of a filter request (read-only)
    // or layer response (writeable). It conveys no graphics device.
    pub(super) fn share_pixels(&mut self, request: &[u8], handle: usize) -> Result<bool> {
        if self.starting || request.len() != 12 {
            return Err("invalid pixel transfer".into());
        }
        self.share_surfaces(request, &[handle])
    }

    fn share_surfaces(&mut self, request: &[u8], handles: &[usize]) -> Result<bool> {
        #[cfg(target_os = "macos")]
        if !self.process.port.available()
            || request.len() != 48
            || handles.len() != 1
            || !self.draw_gpu
        {
            return Ok(false);
        }
        let (_budget, until) = Budget::enter(2)?;
        self.drain_layer(until)?;
        let socket = self.socket.as_mut().ok_or("media worker retired")?;
        #[cfg(target_os = "macos")]
        self.process
            .port
            .offer(handles[0], u32::from_ne_bytes(request[20..24].try_into()?))?;
        send(socket, request, &[], until)?;
        #[cfg(target_os = "linux")]
        socket.send_surfaces(handles, until)?;
        #[cfg(windows)]
        for &handle in handles {
            use std::os::windows::io::BorrowedHandle;
            // SAFETY: the trusted adapter retains the DXGI texture or
            // reduced-access pixel section until this call returns.
            #[allow(unsafe_code)]
            let surface = unsafe { BorrowedHandle::borrow_raw(handle as _) };
            let value = self.process.duplicate_media_surface(surface)?;
            let bytes = (value as u64).to_le_bytes();
            let mut left = &bytes[..];
            while !left.is_empty() {
                let written = socket.write(left, until)?;
                if written == 0 {
                    return Err("surface channel closed".into());
                }
                left = &left[written..];
            }
        }
        let n = receive(socket, 10, until, &mut self.reply, request.len())?;
        if n != 10 || self.reply[..8] != request[..8] || self.reply[8] != 1 || self.reply[9] > 1 {
            return Err("invalid surface acknowledgement".into());
        }
        Ok(self.reply[9] == 1)
    }

    pub(crate) fn call(&mut self, request: &[u8], max_reply: usize) -> Result<&[u8]> {
        self.call_parts(request, &[], max_reply)
    }

    /// Keep the original picture or sample block borrowed until the final
    /// short write. The reply has independent storage and remains private.
    pub(super) fn call_parts(
        &mut self,
        request: &[u8],
        payload: &[u8],
        max_reply: usize,
    ) -> Result<&[u8]> {
        if request.len().saturating_add(payload.len()) > MESSAGE_LIMIT || max_reply > MESSAGE_LIMIT
        {
            return Err("invalid media worker request".into());
        }
        let budget = if self.starting { 5 } else { 2 };
        let (_budget, until) = Budget::enter(budget)?;
        if self.layer.is_some() {
            self.drain_layer(until)?;
            if let Some(layer) = &self.layer
                && let Some(n) = layer.response(request, payload, max_reply)?
            {
                self.layer = None;
                return Ok(&self.layer_reply[..n]);
            }
        }
        let socket = self.socket.as_mut().ok_or("media worker retired")?;
        match exchange(socket, request, payload, max_reply, until, &mut self.reply) {
            Ok(reply) => {
                if self.starting {
                    self.process.confirm();
                    self.starting = false;
                }
                Ok(&self.reply[..reply])
            }
            Err(e) => {
                self.retire();
                Err(e)
            }
        }
    }

    /// Only start, pump, event and stop can lend stream-io/1. A connected
    /// host command or negotiation can borrow only its approved peer. A
    /// single deadline and count/byte budgets span every callback.
    pub(super) fn stream(
        &mut self,
        request: &[u8],
        peer: bool,
        limit: usize,
        collect: impl FnOnce(&[u8]) -> bool,
        mut dispatch: impl FnMut(&[u8], &mut [u8]) -> Option<usize>,
    ) -> Result<i32> {
        const HEADER: usize = 8;
        const MAX_CALLBACK: usize = 5 << 20;
        const MAX_CALLBACKS: usize = 128;
        const MAX_BYTES: usize = 16 << 20;
        if self.starting
            || !(HEADER..=HEADER + 4 + (2 << 20)).contains(&request.len())
            || limit > 8 << 20
        {
            return Err("invalid isolated session request".into());
        }
        let (_budget, until) = Budget::enter(2)?;
        self.drain_layer(until)?;
        let socket = self.socket.as_mut().ok_or("session worker retired")?;
        let mut short = [0u8; HEADER + 1 + 64];
        let output = if peer {
            self.peer_reply.resize(
                HEADER + 1 + 4 + super::native::protocol::peer::MAX_CONNECTED_CHUNK,
                0,
            );
            self.peer_reply.as_mut_slice()
        } else {
            short.as_mut_slice()
        };
        output[..HEADER].copy_from_slice(&request[..HEADER]);
        output[HEADER] = 3;
        let mut size = 0;
        let mut remaining = MAX_BYTES;
        for i in 0..=MAX_CALLBACKS {
            let message = if i == 0 { request } else { &output[..size] };
            let len = exchange(
                socket,
                message,
                &[],
                MAX_CALLBACK.max(HEADER + 5 + limit),
                until,
                &mut self.reply,
            )?;
            let reply = &self.reply[..len];
            if len <= HEADER || reply[..HEADER] != request[..HEADER] || Instant::now() >= until {
                return Err("invalid isolated session response".into());
            }
            let body = &reply[HEADER + 1..];
            match reply[HEADER] {
                1 if (4..=4 + limit).contains(&body.len()) => {
                    let status = i32::from_le_bytes(body[..4].try_into().unwrap());
                    if body.len() > 4 && (status != 0 || !collect(&body[4..])) {
                        return Err("invalid connected protocol reply".into());
                    }
                    return Ok(status);
                }
                2 if i < MAX_CALLBACKS && len <= remaining && len <= MAX_CALLBACK => {
                    remaining -= len;
                    let destination = &mut output[HEADER + 1..];
                    let space = destination.len().min(remaining);
                    let n = dispatch(body, &mut destination[..space])
                        .filter(|n| *n > 0 && *n <= space && Instant::now() < until)
                        .ok_or("invalid stream-io callback")?;
                    remaining = remaining
                        .checked_sub(n)
                        .ok_or("over budget session reply")?;
                    size = HEADER + 1 + n;
                }
                _ => return Err("invalid session callback sequence or budget".into()),
            }
        }
        Err("isolated session budget exhausted".into())
    }

    /// A synchronous legacy wrapper can call only its selected continuation,
    /// at most once per neighbor and within this one frame. A zero status is
    /// an ordinary provider rejection. Framing failures retire the process.
    pub(super) fn wrapped(
        &mut self,
        request: &[u8],
        payload: &[u8],
        max_reply: usize,
        until: Instant,
        mut dispatch: impl FnMut(&mut [u8], usize) -> Option<usize>,
    ) -> Result<&[u8]> {
        const HEADER: usize = 8;
        const LIMIT: usize = 64 << 20;
        if self.starting
            || !(HEADER..=HEADER + LIMIT).contains(&request.len())
            || payload.len() > HEADER + LIMIT - request.len()
            || max_reply > LIMIT
        {
            return Err("invalid wrapper request".into());
        }
        self.drain_layer(until)?;
        let socket = self.socket.as_mut().ok_or("wrapper retired")?;
        let mut n = 0;
        let mut remaining = LIMIT + 512;
        for i in 0..=8 {
            // The callback consumes the current response in place. Finish
            // sending it before reusing that private channel buffer for the
            // next response. No borrowed worker or plugin pointer crosses IPC.
            let sent = if i == 0 {
                send(socket, request, payload, until)?;
                request.len() + payload.len()
            } else {
                send(socket, &self.reply[..n], &[], until)?;
                n
            };
            let len = receive(socket, max_reply + 13, until, &mut self.reply, sent)?;
            if len <= HEADER || self.reply[..HEADER] != request[..HEADER] || Instant::now() >= until
            {
                return Err("invalid wrapper response".into());
            }
            match self.reply[HEADER] {
                0 | 1 if len <= max_reply + 9 => return Ok(&self.reply[HEADER..len]),
                4 if i < 8 && len <= remaining => {
                    remaining -= len;
                    if self.reply.len() < max_reply + 13 {
                        self.reply.resize(max_reply + 13, 0);
                    }
                    self.reply[HEADER] = 5;
                    let dest = &mut self.reply[HEADER + 1..max_reply + 13];
                    n = 9 + dispatch(dest, len - HEADER - 1)
                        .filter(|size| *size > 0 && *size <= dest.len() && Instant::now() < until)
                        .ok_or("invalid wrapper continuation")?;
                }
                _ => return Err("invalid wrapper sequence or budget".into()),
            }
        }
        Err("wrapper budget exhausted".into())
    }

    fn retire(&mut self) {
        drop(self.socket.take());
        // Software graphics teardown may need more than a single frame.
        // Use the same bounded cleanup budget as the other SDK workers.
        self.process.retire(false);
    }
}

impl Drop for External {
    fn drop(&mut self) {
        if self.socket.is_some() {
            self.retire();
        }
    }
}

// One absolute deadline covers short transfers, headers and payloads. The
// caller supplies a tighter per-operation limit before any allocation.
fn exchange(
    socket: &mut Endpoint,
    request: &[u8],
    payload: &[u8],
    max_reply: usize,
    until: Instant,
    bytes: &mut Vec<u8>,
) -> Result<usize> {
    send(socket, request, payload, until)?;
    receive(
        socket,
        max_reply,
        until,
        bytes,
        request.len() + payload.len(),
    )
}

fn send(
    socket: &mut Endpoint,
    mut request: &[u8],
    mut payload: &[u8],
    until: Instant,
) -> Result<()> {
    // Fold short requests into one write, including the length. For a full
    // frame, send its header and its bytes without a second planar copy.
    let total = request.len() + payload.len();
    let mut prefix = [0; 260];
    prefix[..4].copy_from_slice(&(total as u32).to_le_bytes());
    let mut used = 4;
    if request.len() <= prefix.len() - used {
        prefix[used..used + request.len()].copy_from_slice(request);
        used += request.len();
        request = &[];
        if payload.len() <= prefix.len() - used {
            prefix[used..used + payload.len()].copy_from_slice(payload);
            used += payload.len();
            payload = &[];
        }
    }
    for mut part in [&prefix[..used], request, payload] {
        while !part.is_empty() {
            let n = socket.write(part, until)?;
            if n == 0 {
                return Err("media worker closed during request".into());
            }
            part = &part[n..];
        }
    }
    Ok(())
}

fn receive(
    socket: &mut Endpoint,
    max_reply: usize,
    until: Instant,
    bytes: &mut Vec<u8>,
    total: usize,
) -> Result<usize> {
    let mut receive = |mut buf: &mut [u8]| -> Result<()> {
        while !buf.is_empty() {
            let n = socket.read(buf, until)?;
            if n == 0 {
                return Err("media worker closed during reply".into());
            }
            buf = &mut buf[n..];
        }
        Ok(())
    };
    let mut header = [0u8; 4];
    receive(&mut header)?;
    let n = u32::from_le_bytes(header) as usize;
    if n > max_reply {
        return Err("oversized media worker reply".into());
    }
    if n > bytes.len() {
        bytes.resize(n, 0);
    }
    receive(&mut bytes[..n])?;
    if let Some((calls, tx, rx)) = TOTALS.get() {
        TOTALS.set(Some((calls + 1, tx + total as u64 + 4, rx + n as u64 + 4)));
    }
    Ok(n)
}

#[cfg(test)]
mod deadline_tests {
    use super::*;

    #[test]
    fn nested_admission_obeys_shared_deadline_and_revocation() {
        let channel = Mutex::new(());
        let held = channel.lock().unwrap();
        let deadline = Instant::now() + Duration::from_millis(20);
        let parent = Budget(PARENT.replace(Some((deadline, 1))));
        {
            let (_nested, until) = Budget::enter(2).unwrap();
            assert_eq!(until, deadline);
            // A revoked callback does not wait on a sibling's channel.
            assert!(Budget::acquire(&channel, || false).is_none());
            // A held channel cannot extend the parent or receive a late call.
            assert!(Budget::acquire(&channel, || true).is_none());
            assert!(Instant::now() >= until);
        }
        drop(held);
        assert!(Budget::acquire(&channel, || true).is_none());
        assert!(Budget::enter(2).is_err());
        drop(parent);
        assert!(Budget::acquire(&channel, || true).is_some());
    }

    #[test]
    fn nested_admission_can_recover_before_deadline() {
        let channel = Mutex::new(());
        let (_outer, deadline) = Budget::enter(2).unwrap();
        std::thread::scope(|scope| {
            let (ready, start) = std::sync::mpsc::sync_channel(0);
            let shared = &channel;
            scope.spawn(move || {
                let _held = shared.lock().unwrap();
                ready.send(()).unwrap();
                std::thread::sleep(Duration::from_millis(5));
            });
            start.recv().unwrap();
            assert!(Budget::acquire(&channel, || true).is_some());
            assert!(Instant::now() < deadline);
        });
        assert!(Budget::acquire(&channel, || false).is_none());
    }
}
