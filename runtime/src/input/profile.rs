//! Controller selection belongs to the application. Persistent identities are
//! scoped to one private profile. The UI sees only revision-bound aliases and
//! the media provider sees only attachment tokens and player indices.
use super::Family;
use crate::control::Result;
use openssl::{hash::MessageDigest, pkey::PKey, sign::Signer};
use sdl2::sys;
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    ffi::CStr,
    fs::{self, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    ptr::NonNull,
};
use streaming_client_plugins::{Slot, native, storage};
use streaming_input::sdl::SdlModel;

pub(super) const LIMIT: usize = 16;
const FILE: &str = "controller-layout-v1.json";
const MAX_PROFILES: usize = 128;
const MAX_BYTES: usize = 65536;

#[cfg(test)]
mod tests;
#[cfg(test)]
pub(super) mod virtual_devices;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Approval {
    id: String,
    image: String,
}

impl Approval {
    pub(super) fn display_binding(&self) -> (String, String) {
        (self.id.clone(), self.image.chars().take(16).collect())
    }

    fn new(id: &str, digest: [u8; 32], revision: Option<&str>) -> Self {
        // A binding update can keep the same shared binary. Expire approval
        // when either the declared release or the loaded image changes.
        let mut binding = openssl::sha::Sha256::new();
        binding.update(&digest);
        if let Some(version) = revision {
            binding.update(&[1]);
            binding.update(version.as_bytes());
        }
        Self {
            id: id.to_owned(),
            image: hex::encode(binding.finish()),
        }
    }
    fn selected() -> Result<Option<Self>> {
        // Selection only. Listing or configuring a controller must never load
        // a shared library, run a worker, or open a session.
        let Some(selection) =
            native::playback_selection(&mut crate::plugins::preferences(), Slot::Controllers)?
        else {
            return Ok(None);
        };
        let provider = selection.provider;
        if provider.is_linked() {
            return Ok(None);
        }
        if !storage::valid_id(provider.id()) {
            return Err("invalid controller provider identity".into());
        }
        let bytes = crate::plugins::external::snapshot(provider.path())?;
        Ok(Some(Self::new(
            provider.id(),
            openssl::sha::sha256(&bytes),
            provider.descriptor.version.as_deref(),
        )))
    }

    pub(super) fn for_source(
        source: &crate::plugins::native::Instance<crate::plugins::native::Controllers>,
    ) -> Option<Self> {
        if !source.module().allows("telemetry") {
            return None;
        }
        let id = &source.module().id;
        if let Some(digest) = source.image_digest() {
            Some(Self::new(id, digest, source.module().binding_version()))
        } else {
            // Explicit native execution is trusted. Never fall back to a
            // pathname when checking a sandboxed worker's identity.
            (!crate::plugins::authority::isolated())
                .then(|| Self::selected().ok().flatten())
                .flatten()
                .filter(|selected| &selected.id == id)
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Route {
    id: String,
    visible: bool,
    approval: Option<Approval>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Profile {
    salt: String,
    revision: u64,
    controllers: Vec<Route>,
}

/// A management save and a telemetry dispatch cannot overlap. The file lock
/// is held only on the callback thread. An update queued during a callback
/// takes precedence over any later batch using the outdated layout.
pub(super) struct Lease {
    root: PathBuf,
    lock: fs::File,
    expected: Vec<u8>,
}

fn control_lock(root: &Path) -> Result<fs::File> {
    let mut opts = OpenOptions::new();
    opts.create(true).read(true).write(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        opts.custom_flags(windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let lock = opts.open(root.join("controller-layout-v1.lock"))?;
    check_private(&lock.metadata()?)?;
    Ok(lock)
}

fn check_private(meta: &fs::Metadata) -> Result<()> {
    if !meta.is_file() || meta.len() > MAX_BYTES as u64 {
        return Err("invalid controller layout file".into());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.mode() & 0o077 != 0
            || meta.uid() != rustix::process::geteuid().as_raw()
            || meta.nlink() != 1
        {
            return Err("controller layout must be private".into());
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return Err("invalid controller layout file".into());
        }
    }
    Ok(())
}

impl Lease {
    pub(super) fn new(profile: Option<&Profile>) -> Result<Option<Self>> {
        let Some(profile) = profile.filter(|p| p.controllers.iter().any(|r| r.approval.is_some()))
        else {
            return Ok(None);
        };
        let root =
            storage::existing_plugin_root(crate::application::paths(), crate::application().id)?
                .ok_or("controller profile unavailable")?;
        Ok(Some(Self::at(root, profile)?))
    }

    pub(super) fn at(root: PathBuf, profile: &Profile) -> Result<Self> {
        let lock = control_lock(&root)?;
        Ok(Self {
            root,
            lock,
            expected: serde_json::to_vec(profile)?,
        })
    }

    pub(super) fn dispatch(&self, work: impl FnOnce() -> Result<()>) -> Result<()> {
        self.lock.lock_shared()?;
        let result = self.validate().and_then(|_| work());
        self.lock.unlock()?;
        result
    }

    fn validate(&self) -> Result<()> {
        let current = Profile::read(&self.root)?.ok_or("controller profile removed")?;
        if self.expected != serde_json::to_vec(&current)? {
            return Err("controller approval changed, reconnect to use the new layout".into());
        }
        Ok(())
    }

    fn notification(&self) -> Result<fs::File> {
        let guard = control_lock(&self.root)?;
        // Legacy notifications use the viewer thread. If an update is in
        // progress, drop the optional notification instead of waiting.
        guard.try_lock_shared()?;
        self.validate()?;
        Ok(guard)
    }
}

/// A raw serial/path never enters settings, worker messages, UI output or logs.
pub(super) struct Hardware {
    identity: Vec<u8>,
    family: Family,
    stable: bool,
    ordinal: Option<u32>,
}
impl Hardware {
    pub(super) fn read(handle: NonNull<sys::SDL_GameController>) -> Self {
        let hid = handle.as_ptr();
        let field = |p: *const std::ffi::c_char| {
            if p.is_null() {
                Vec::new()
            } else {
                // SAFETY: SDL owns this NUL-terminated string while the device
                // is open and we hold the joystick lock.
                unsafe { CStr::from_ptr(p).to_bytes().to_vec() }
            }
        };
        // SAFETY: the trusted enumerator holds the open gamepad reference.
        unsafe {
            let vendor = sys::SDL_GameControllerGetVendor(hid);
            let product = sys::SDL_GameControllerGetProduct(hid);
            let model =
                SdlModel::from_sdl2(sys::SDL_GameControllerGetType(hid) as i32, vendor, product);
            Self::new(
                vendor,
                product,
                super::sdl::identity(model).0,
                &field(sys::SDL_GameControllerGetSerial(hid)),
                &field(sys::SDL_GameControllerPath(hid)),
            )
        }
    }
    fn new(vendor: u16, product: u16, family: Family, serial: &[u8], path: &[u8]) -> Self {
        let mut identity = b"Streaming/controller/v1:".to_vec();
        identity.extend(vendor.to_le_bytes());
        identity.extend(product.to_le_bytes());
        if !serial.is_empty() {
            identity.push(b's');
            identity.extend(serial);
        } else {
            identity.push(b'p');
            identity.extend(path);
        }
        // A path can represent a USB port, a recycled event node, or an
        // enumeration slot. It can remember ordering but is insufficient to
        // transfer a sensor approval to a new physical device.
        Self {
            identity,
            family,
            stable: !serial.is_empty(),
            ordinal: None,
        }
    }
}

/// Retain an anonymous pad's discriminator for its entire attachment. If two
/// devices report identical IDs, unplugging the first must not give the second
/// its visibility or telemetry. Never persist the temporary SDL handles.
#[derive(Default)]
pub(super) struct Attachments {
    live: HashMap<sys::SDL_JoystickID, (Vec<u8>, u32, bool)>,
}

impl Attachments {
    pub(super) fn resolve(
        &mut self,
        mut devices: Vec<(sys::SDL_JoystickID, Hardware)>,
    ) -> Vec<Hardware> {
        self.live.retain(|id, (key, _, _)| {
            devices
                .iter()
                .any(|(active, hardware)| id == active && &hardware.identity == key)
        });
        let mut counts = HashMap::new();
        for (_, device) in &devices {
            *counts.entry(device.identity.clone()).or_insert(0) += 1;
        }
        let mut resolved = Vec::with_capacity(devices.len());
        for (id, mut device) in devices.drain(..) {
            if !self.live.contains_key(&id) {
                let mut n = 0;
                while self
                    .live
                    .values()
                    .any(|(key, ordinal, _)| *key == device.identity && *ordinal == n)
                {
                    n += 1;
                }
                self.live.insert(id, (device.identity.clone(), n, false));
            }
            let (_, ordinal, ambiguous) = self.live.get_mut(&id).expect("live controller");
            *ambiguous |= counts[&device.identity] > 1;
            device.stable &= !*ambiguous;
            device.ordinal = Some(*ordinal);
            resolved.push(device);
        }
        resolved
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Plan {
    pub(super) rank: usize,
    pub(super) visible: bool,
    pub(super) telemetry: bool,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct View {
    id: String,
    family: &'static str,
    visible: bool,
    telemetry: bool,
    telemetry_available: bool,
}
#[derive(Serialize)]
struct Devices {
    controllers: Vec<View>,
    #[serde(skip_serializing_if = "Option::is_none")]
    provider: Option<String>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Edit {
    id: String,
    visible: bool,
    #[serde(default)]
    telemetry: bool,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    controllers: Vec<Edit>,
}
struct Entry {
    key: String,
    plan: Plan,
    durable: bool,
}

fn valid_hex(text: &str, bytes: usize) -> bool {
    text.len() == 2 * bytes && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

impl Profile {
    #[cfg(test)]
    pub(super) fn test_layout(pads: &[Hardware], order: &[(usize, bool)]) -> Result<Self> {
        let mut profile = Self::fresh()?;
        let devices = profile.views(pads, None)?;
        let controllers = order
            .iter()
            .map(|&(index, visible)| Edit {
                id: devices[index].0.id.clone(),
                visible,
                telemetry: false,
            })
            .collect();
        profile.apply(Request { controllers }, pads, None)?;
        Ok(profile)
    }

    fn fresh() -> Result<Self> {
        let mut salt = [0; 32];
        openssl::rand::rand_bytes(&mut salt)?;
        Ok(Self {
            salt: hex::encode(salt),
            revision: 0,
            controllers: Vec::new(),
        })
    }

    fn read(root: &Path) -> Result<Option<Self>> {
        let path = root.join(FILE);
        let mut opts = OpenOptions::new();
        opts.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            opts.custom_flags(
                windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT,
            );
        }
        let file = match opts.open(&path) {
            Ok(f) => f,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        check_private(&file.metadata()?)?;
        let mut bytes = Vec::new();
        file.take(MAX_BYTES as u64 + 1).read_to_end(&mut bytes)?;
        let p: Self = serde_json::from_slice(&bytes)?;
        let mut seen = HashSet::new();
        if bytes.len() > MAX_BYTES
            || !valid_hex(&p.salt, 32)
            || p.controllers.len() > MAX_PROFILES
            || p.controllers.iter().any(|entry| {
                !valid_hex(&entry.id, 16)
                    || !seen.insert(entry.id.as_str())
                    || entry.approval.as_ref().is_some_and(|a| {
                        !entry.visible || !storage::valid_id(&a.id) || !valid_hex(&a.image, 32)
                    })
            })
        {
            return Err("invalid controller layout".into());
        }
        Ok(Some(p))
    }

    pub(super) fn existing() -> Result<Option<Self>> {
        let root =
            storage::existing_plugin_root(crate::application::paths(), crate::application().id)?;
        match root {
            None => Ok(None),
            Some(dir) => Self::read(&dir),
        }
    }

    pub(super) fn write(&self, root: &Path) -> Result<()> {
        let data = serde_json::to_vec(self)?;
        if data.len() > MAX_BYTES {
            return Err("controller layout is too large".into());
        }
        let mut f = tempfile::NamedTempFile::new_in(root)?;
        f.write_all(&data)?;
        f.as_file().sync_all()?;
        f.persist(root.join(FILE))?;
        Ok(())
    }

    fn digest(&self, bytes: &[u8]) -> Result<String> {
        let key = PKey::hmac(&hex::decode(&self.salt)?)?;
        let mut mac = Signer::new(MessageDigest::sha256(), &key)?;
        mac.update(bytes)?;
        Ok(hex::encode(&mac.sign_to_vec()?[..16]))
    }

    fn entries(&self, pads: &[Hardware], selected: Option<&Approval>) -> Result<Vec<Entry>> {
        // This is also the Qt launcher's ordering algorithm. A duplicate
        // reported serial never confers a grant to either indistinguishable pad.
        let mut duplicate = HashMap::new();
        let mut entries = Vec::with_capacity(pads.len());
        for (index, pad) in pads.iter().enumerate() {
            let ordinal = duplicate.entry(&pad.identity).or_insert(0u32);
            let mut data = pad.identity.clone();
            data.push(0);
            data.extend(pad.ordinal.unwrap_or(*ordinal).to_le_bytes());
            *ordinal += 1;
            let key = self.digest(&data)?;
            let durable =
                pad.stable && pads.iter().filter(|p| p.identity == pad.identity).count() == 1;
            let saved = self
                .controllers
                .iter()
                .enumerate()
                .find(|(_, r)| r.id == key);
            let plan = match saved {
                Some((rank, route)) => Plan {
                    rank,
                    visible: route.visible,
                    telemetry: route.visible
                        && durable
                        && selected.is_some()
                        && route.approval.as_ref() == selected,
                },
                None => Plan {
                    rank: MAX_PROFILES + index,
                    visible: true,
                    telemetry: false,
                },
            };
            entries.push(Entry { key, plan, durable });
        }
        Ok(entries)
    }

    pub(super) fn plan(&self, pads: &[Hardware], selected: Option<&Approval>) -> Result<Vec<Plan>> {
        let mut entries = self.entries(pads, selected)?;
        // Saved positions include missing devices and unknown pads sort after
        // every saved position. The SDL bridge needs a permutation of the
        // attached set, including hidden pads. Keep flags on their identities.
        let mut order: Vec<_> = (0..entries.len()).collect();
        order.sort_unstable_by_key(|&i| entries[i].plan.rank);
        for (rank, index) in order.into_iter().enumerate() {
            entries[index].plan.rank = rank;
        }
        Ok(entries.into_iter().map(|entry| entry.plan).collect())
    }

    pub(super) fn customized(&self) -> bool {
        !self.controllers.is_empty()
    }

    fn views(&self, pads: &[Hardware], selected: Option<&Approval>) -> Result<Vec<(View, Entry)>> {
        let entries = self.entries(pads, selected)?;
        let mut result = Vec::with_capacity(entries.len());
        // Aliases expire on a write, selection or topology change. The
        // launcher issues separate, shorter-lived aliases to the UI worker.
        let mut context = self.revision.to_le_bytes().to_vec();
        context.extend(serde_json::to_vec(&selected)?);
        for entry in &entries {
            context.extend(entry.key.as_bytes());
        }
        for (entry, pad) in entries.into_iter().zip(pads) {
            let mut message = context.clone();
            message.extend(entry.key.as_bytes());
            result.push((
                View {
                    id: self.digest(&message)?,
                    family: match pad.family {
                        Family::Xbox => "xbox",
                        Family::PlayStation => "playstation",
                        Family::Nintendo => "nintendo",
                        Family::Steam => "steam",
                        Family::Unknown => "standard",
                    },
                    visible: entry.plan.visible,
                    telemetry: entry.plan.telemetry,
                    telemetry_available: entry.durable && selected.is_some(),
                },
                entry,
            ));
        }
        result.sort_by_key(|(_, entry)| entry.plan.rank);
        Ok(result)
    }

    fn apply(
        &mut self,
        request: Request,
        pads: &[Hardware],
        selected: Option<&Approval>,
    ) -> Result<()> {
        let mut known = self.views(pads, selected)?;
        if request.controllers.len() != known.len() || known.len() > LIMIT {
            return Err("controller list changed".into());
        }
        let mut next = Vec::new();
        for edit in request.controllers {
            let index = known
                .iter()
                .position(|(view, _)| view.id == edit.id)
                .ok_or("unknown, stale or duplicate controller")?;
            let (view, entry) = known.swap_remove(index);
            if edit.telemetry && (!view.telemetry_available || !edit.visible) {
                return Err("sensor approval requires a visible, identifiable controller and a selected provider".into());
            }
            next.push(Route {
                id: entry.key,
                visible: edit.visible,
                approval: selected.filter(|_| edit.telemetry).cloned(),
            });
        }
        // Keep disconnected devices and their visibility. Never silently
        // evict a hidden device to make room for a new one.
        for old in &self.controllers {
            if next.iter().all(|r| r.id != old.id) {
                next.push(old.clone());
            }
        }
        if next.len() > MAX_PROFILES {
            return Err("too many saved controllers".into());
        }
        self.revision = self
            .revision
            .checked_add(1)
            .ok_or("controller revision exhausted")?;
        self.controllers = next;
        Ok(())
    }

    fn policy(&self) -> serde_json::Value {
        // Trusted launcher only. No package approval or revision is exposed.
        serde_json::json!({
            "salt": self.salt,
            "controllers": self.controllers.iter().map(|entry|
                serde_json::json!({"id":entry.id, "visible":entry.visible})
            ).collect::<Vec<_>>()
        })
    }
}

// Open only trusted SDL handles. This path does not ask the selected plugin
// to run just to populate the management UI.
fn enumerate() -> Result<Vec<Hardware>> {
    let mut devices = Vec::new();
    // SAFETY: init/quit and open/close are paired within this CLI command.
    // No fallible early return while the joystick lock is held.
    unsafe {
        if sys::SDL_InitSubSystem(sys::SDL_INIT_GAMECONTROLLER) != 0 {
            return Err("unable to enumerate controllers".into());
        }
        sys::SDL_GameControllerUpdate();
        sys::SDL_LockJoysticks();
        let count = sys::SDL_NumJoysticks();
        let mut failed = count < 0;
        for index in 0..count {
            if sys::SDL_IsGameController(index) != sys::SDL_bool::SDL_TRUE {
                continue;
            }
            if let Some(controller) = NonNull::new(sys::SDL_GameControllerOpen(index)) {
                devices.push(Hardware::read(controller));
                sys::SDL_GameControllerClose(controller.as_ptr());
            } else {
                failed = true;
            }
            if devices.len() > LIMIT {
                break;
            }
        }
        sys::SDL_UnlockJoysticks();
        sys::SDL_QuitSubSystem(sys::SDL_INIT_GAMECONTROLLER);
        if failed || devices.len() > LIMIT {
            return Err("controller list unavailable or exceeds 16 devices".into());
        }
    }
    Ok(devices)
}

pub(crate) fn command(cmd: &str) -> Result<()> {
    if cmd == "ui-controller-policy-v1" {
        let policy = Profile::existing()?
            .filter(Profile::customized)
            .map(|p| p.policy());
        return output(&policy);
    }
    let request = if cmd == "ui-controllers-set-v1" {
        let mut bytes = Vec::new();
        io::stdin().take(4097).read_to_end(&mut bytes)?;
        if bytes.len() > 4096 {
            return Err("controller layout request is too large".into());
        }
        Some(serde_json::from_slice::<Request>(&bytes)?)
    } else {
        None
    };
    let root = storage::ensure_plugin_root(crate::application::paths(), crate::application().id)?;
    let lock = control_lock(&root)?;
    lock.lock()?;
    let mut profile = match Profile::read(&root)? {
        Some(value) => value,
        None => {
            let value = Profile::fresh()?;
            value.write(&root)?;
            value
        }
    };
    let pads = enumerate()?;
    let selected = Approval::selected()?;
    if let Some(request) = request {
        profile.apply(request, &pads, selected.as_ref())?;
        profile.write(&root)?;
    }
    let controllers = profile
        .views(&pads, selected.as_ref())?
        .into_iter()
        .map(|(view, _)| view)
        .collect();
    let provider = selected.map(|a| a.id);
    output(&Devices {
        controllers,
        provider,
    })
}

fn output(value: &impl Serialize) -> Result<()> {
    // A C host that embeds the client ABI may return from its own main
    // without running Rust's process-level stdout cleanup.
    let mut stream = io::stdout().lock();
    serde_json::to_writer(&mut stream, value)?;
    stream.flush()?;
    Ok(())
}

// The legacy mirror owns real SDL2 handles in C++. Keep the same profile
// resolver for every playback path. The opaque pointer is local to this
// trusted adapter and is never serialized into the worker's input stream.
struct LegacyPolicy {
    profile: Profile,
    approval: Option<Approval>,
    lease: Option<Lease>,
    attachments: std::sync::Mutex<Attachments>,
    #[cfg(test)]
    virtual_ids: Option<[sys::SDL_JoystickID; 2]>,
}

#[cfg(test)]
pub(crate) fn install_test_order(
    source: &mut crate::plugins::native::Instance<crate::plugins::native::Controllers>,
    order: &[(usize, bool)],
) -> Result<()> {
    let pads = enumerate()?;
    assert_eq!(pads.len(), order.len());
    assert!(
        source.image_digest().is_some() && source.module().extensions.extra.snapshots.map.is_none()
    );
    attach_legacy(source, Profile::test_layout(&pads, order)?, None);
    Ok(())
}

pub(crate) fn install_legacy(
    source: &mut crate::plugins::native::Instance<crate::plugins::native::Controllers>,
) -> Result<()> {
    if source.image_digest().is_none() || source.module().extensions.extra.snapshots.map.is_some() {
        return Ok(());
    }
    if let Some(profile) = Profile::existing()?.filter(Profile::customized) {
        let lease = Lease::new(Some(&profile))?;
        attach_legacy(source, profile, lease);
    }
    Ok(())
}

fn attach_legacy(
    source: &mut crate::plugins::native::Instance<crate::plugins::native::Controllers>,
    profile: Profile,
    lease: Option<Lease>,
) {
    use std::ffi::c_void;
    unsafe extern "C" {
        fn streaming_external_pad_policy(context: *mut c_void, policy: *mut c_void);
    }
    let policy = Box::new(LegacyPolicy {
        profile,
        approval: Approval::for_source(source),
        lease,
        attachments: std::sync::Mutex::default(),
        #[cfg(test)]
        virtual_ids: None,
    });
    // SAFETY: a live legacy controller instance with a verified external
    // owner always has an input broker. Close frees the policy exactly once.
    unsafe { streaming_external_pad_policy(source.raw().as_ptr(), Box::into_raw(policy).cast()) };
}

#[unsafe(no_mangle)]
unsafe extern "C" fn streaming_pad_policy_free(policy: *mut LegacyPolicy) {
    if !policy.is_null() {
        // SAFETY: the host-side SDL broker owns the Box from install_legacy.
        unsafe {
            drop(Box::from_raw(policy));
        }
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn streaming_pad_payload_hold(policy: *const LegacyPolicy) -> *mut fs::File {
    if policy.is_null() {
        return std::ptr::null_mut();
    }
    // SAFETY: the C++ device owner retains the installed controller policy
    // until all its synchronous notifications complete.
    let policy = unsafe { &*policy };
    policy
        .lease
        .as_ref()
        .and_then(|lease| lease.notification().ok())
        .map_or(std::ptr::null_mut(), |guard| Box::into_raw(Box::new(guard)))
}

#[unsafe(no_mangle)]
unsafe extern "C" fn streaming_pad_payload_release(guard: *mut fs::File) {
    if !guard.is_null() {
        // SAFETY: the host's unique_ptr owns exactly one file returned above.
        unsafe { drop(Box::from_raw(guard)) };
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn streaming_pad_policy_apply(
    policy: *const LegacyPolicy,
    handles: *const *mut sys::SDL_GameController,
    count: u32,
    order: *mut u16,
) -> bool {
    if policy.is_null() || handles.is_null() || order.is_null() || count > LIMIT as u32 {
        return false;
    }
    // SAFETY: the trusted C++ enumerator lends count open SDL handles and
    // writable rank words while holding the SDL joystick lock.
    let policy = unsafe { &*policy };
    let handles = unsafe { std::slice::from_raw_parts(handles, count as usize) };
    let order = unsafe { std::slice::from_raw_parts_mut(order, count as usize) };
    let mut hardware = Vec::with_capacity(handles.len());
    for &handle in handles {
        let Some(handle) = NonNull::new(handle) else {
            return false;
        };
        // SAFETY: SDL owns an open reference for this device while the caller
        // holds the joystick lock.
        let id = unsafe {
            sys::SDL_JoystickInstanceID(sys::SDL_GameControllerGetJoystick(handle.as_ptr()))
        };
        if id < 0 {
            return false;
        }
        hardware.push((id, Hardware::read(handle)));
    }
    #[cfg(test)]
    if let Some(ids) = policy.virtual_ids
        && !virtual_devices::identify(ids, &mut hardware)
    {
        return false;
    }
    let Ok(mut attachments) = policy.attachments.lock() else {
        return false;
    };
    let hardware = attachments.resolve(hardware);
    let Ok(plan) = policy.profile.plan(&hardware, policy.approval.as_ref()) else {
        return false;
    };
    for (entry, value) in plan.iter().zip(order) {
        *value = entry.rank as u16
            | (u16::from(entry.visible) << 14)
            | (u16::from(entry.telemetry) << 15);
    }
    true
}
