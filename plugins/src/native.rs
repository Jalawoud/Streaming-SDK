//! Trusted media_provider.h adapter. Only a resolved package slot can supply
//! the library path. An instance owns its table, module and native context.
//! Handles stay on one thread. The session adapter alone transfers exclusive
//! ownership of a negotiated session to its worker, as required by its ABI.
mod apis;
mod decoder;
pub use apis::{ApiBindings, install_frame_clock};
pub mod draw;
pub mod extra;
pub mod hooks;
pub mod protocol;

use crate::{
    Manager, Result, Slot,
    manifest::Config,
    packaged::{Arranged, Linked, Provider, Selection, Sharing},
};
use std::{
    collections::BTreeMap,
    ffi::{CStr, CString, c_char, c_void},
    path::Path,
    ptr::{self, NonNull},
};

#[repr(C)]
pub struct KeyValue {
    pub key: *const c_char,
    pub value: *const c_char,
}

/// Keep both the strings and the pointer array alive through the foreign call.
pub fn with_settings<T>(config: &Config, call: impl FnOnce(*const KeyValue) -> T) -> Result<T> {
    let mut strings = Vec::with_capacity(config.len());
    for (key, value) in config {
        let value = match value.as_str() {
            Some(s) => CString::new(s)?,
            None => CString::new(value.to_string())?,
        };
        strings.push((CString::new(key.as_str())?, value));
    }
    let mut pairs: Vec<_> = strings
        .iter()
        .map(|(k, v)| KeyValue {
            key: k.as_ptr(),
            value: v.as_ptr(),
        })
        .collect();
    pairs.push(KeyValue {
        key: ptr::null(),
        value: ptr::null(),
    });
    Ok(call(pairs.as_ptr()))
}

#[derive(Clone, Copy)]
#[repr(C)]
pub struct Open {
    pub size: u32,
    pub flags: u32,
    pub settings: *const KeyValue,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub format: u32,
    pub window: *mut c_void,
    pub channels: u32,
    pub rate: u32,
}

impl Default for Open {
    fn default() -> Self {
        // SAFETY: integers and null pointers.
        unsafe { std::mem::zeroed() }
    }
}

pub const RENDER_DECODE_OUTPUT: u32 = 16;
/// Windowless video-render/1. Submit borrows a StreamingRenderPixelsV1.
pub const RENDER_RGBA: u32 = 65536;
const CONTROLLER_BATTERY: u32 = 32;
const EXTENDED_ROLE: u32 = 64;
const ROLE_V2: u32 = 256;
const LOCAL_FEEDBACK_SOURCE: u32 = 512;
const DATA_VIEW: u32 = 1024;

#[derive(Clone, Copy, Default)]
#[repr(C)]
pub struct FrameMeta {
    pub tags: [u32; 4],
    pub receive_us: u64,
    pub reassembled_us: u64,
    pub decode_submit_us: u64,
    pub lost_packets: u32,
    pub modeled_lead_us: u32,
    pub capture_host_us: u64,
}
impl FrameMeta {
    /// streaming_generated in frame_timing.h: made by a filter's extra or a redraw.
    pub fn generated(&self) -> bool {
        self.tags[..3] == [0; 3] && self.reassembled_us == 0 && self.decode_submit_us == 0
    }
}

pub type Context = *mut c_void;

/// StreamingSupportedV1 in support_provider.h.
#[repr(C)]
pub struct Supported {
    size: u32,
    id: *const c_char,
    contract: *const c_char,
    version: *const c_char,
    table: *const c_void,
    context: Context,
}
type SupportFn = unsafe extern "C" fn(*const c_char, *const Supported, u32) -> i32;
pub type BatteryFn = unsafe extern "C" fn(Context, *mut u8, *mut u8) -> i32;
#[repr(C)]
struct ControllerTable {
    base: Table,
    battery: Option<BatteryFn>,
}

// repair_provider.h. The active presenter constructs the frame argument.
pub type RepairFn = unsafe extern "C" fn(Context, *const c_void, *mut u32) -> i32;
#[repr(C)]
struct RepairTable {
    base: Table,
    repair: Option<RepairFn>,
}
/// StreamingRepairOpenV1 and StreamingDrawOpenV1 share this layout.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct DeviceOpen {
    pub base: Open,
    pub device: Context,
    pub detail: u32, // interval tolerance in us, or the draw backend
}

/// Open request delivered to a registered implementation by `Manager::open_for`
/// when the application supplies a non-null stream pointer. Always check the
/// size on the common `Open` prefix before casting to this type.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct OwnerOpen {
    pub base: DeviceOpen,
    pub owner: Context,
}

/// A linked application's equivalent of `streaming_get_media_v1`.
pub type MediaEntry = unsafe extern "C" fn() -> *const Table;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Table {
    pub version: u32,
    pub size: u32,
    pub id: *const c_char,
    pub contract: *const c_char,
    pub capabilities: u32,
    pub open: Option<unsafe extern "C" fn(*const Open) -> Context>,
    pub close: Option<unsafe extern "C" fn(Context)>,
    pub reset: Option<unsafe extern "C" fn(Context)>,
    pub send: Option<
        unsafe extern "C" fn(
            Context,
            *const u8,
            usize,
            *const FrameMeta,
            u32,
            *const c_void,
            usize,
            u32,
        ) -> i32,
    >,
    pub receive: Option<unsafe extern "C" fn(Context, *mut u8, usize, *mut FrameMeta) -> i32>,
    pub submit:
        Option<unsafe extern "C" fn(Context, *const u8, usize, *const FrameMeta, u64, u32) -> i32>,
    pub filter: Option<unsafe extern "C" fn(Context, *mut u8, usize, *const FrameMeta) -> i32>,
    pub controllers: Option<unsafe extern "C" fn(Context, *mut c_void, u32) -> i32>,
    pub audio: Option<unsafe extern "C" fn(Context, *const i16, u32) -> i32>,
    pub desktop: Option<unsafe extern "C" fn(Context, *const c_void, *mut c_void, u32) -> i32>,
}

impl Table {
    /// Both declarative video operations have a lifecycle and a narrow
    /// extension. Neither can also be a packet, picture, or input consumer.
    fn planning_only(&self) -> bool {
        self.reset.is_none()
            && self.send.is_none()
            && self.receive.is_none()
            && self.submit.is_none()
            && self.filter.is_none()
            && self.controllers.is_none()
            && self.audio.is_none()
            && self.desktop.is_none()
    }

    fn supports(&self, slot: Slot) -> bool {
        self.open.is_some()
            && self.close.is_some()
            && match slot {
                Slot::Host | Slot::Session => {
                    matches!(self.capabilities, 0 | protocol::CONNECTED_PEER)
                }
                Slot::SessionHooks => true,
                Slot::Data => self.capabilities == DATA_VIEW,
                Slot::Decoder => {
                    self.capabilities == decoder::POLICY
                        || self.send.is_some() && self.receive.is_some() && self.reset.is_some()
                }
                Slot::Renderer => {
                    self.submit.is_some()
                        && self.capabilities & 6 != 6
                        && (self.capabilities & RENDER_RGBA == 0
                            || self.capabilities & !(RENDER_RGBA | RENDER_DECODE_OUTPUT) == 0)
                }
                Slot::VideoFilter => self.filter.is_some(),
                Slot::VideoRepair => self.reset.is_some(),
                Slot::VideoDraw | Slot::VideoSource => true, // checked with the tail
                Slot::Controllers => {
                    self.controllers.is_some() || self.capabilities == extra::PAD_SNAPSHOT
                }
                Slot::Desktop => {
                    (self.desktop.is_some() || self.capabilities & EXTENDED_ROLE != 0)
                        && self.reset.is_some()
                }
                Slot::Audio => {
                    (self.audio.is_some() || self.capabilities & DATA_VIEW != 0)
                        && self.reset.is_some()
                }
                _ => false,
            }
    }
}

pub struct Extensions {
    /// The provider's own static table, lent to a plugin that supports it.
    pub table: *const Table,
    support: Option<SupportFn>,
    pub protocol: protocol::Callbacks,
    pub hooks: Option<hooks::Loaded>,
    pub extra: extra::Extra,
    pub local_feedback: Option<extra::FeedbackFn>,
    pub repair: Option<RepairFn>,
    pub draw: draw::Callbacks,
    decoder_plan: Option<decoder::Choose>,
    pub battery: Option<BatteryFn>,
}

struct Library(NonNull<c_void>);
impl Library {
    fn open(path: &Path) -> Result<Self> {
        if !path.is_absolute() {
            return Err("media provider path must be absolute".into());
        }
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt;
            let name = CString::new(path.as_os_str().as_bytes())?;
            // SAFETY: absolute package filename, valid through dlopen.
            let raw = unsafe { libc::dlopen(name.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) };
            Ok(Self(NonNull::new(raw).ok_or("cannot load media provider")?))
        }
        #[cfg(windows)]
        {
            use std::os::windows::ffi::OsStrExt;
            use windows_sys::Win32::System::LibraryLoader::*;
            let name: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
            // Do not search CWD or PATH for dependencies.
            let raw = unsafe {
                LoadLibraryExW(
                    name.as_ptr(),
                    ptr::null_mut(),
                    LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR
                        | LOAD_LIBRARY_SEARCH_APPLICATION_DIR
                        | LOAD_LIBRARY_SEARCH_SYSTEM32,
                )
            };
            Ok(Self(
                NonNull::new(raw).ok_or_else(std::io::Error::last_os_error)?,
            ))
        }
    }

    fn symbol(&self, name: &CStr) -> Context {
        // SAFETY: the handle is live and the name is NUL terminated.
        #[cfg(unix)]
        unsafe {
            libc::dlsym(self.0.as_ptr(), name.as_ptr())
        }
        #[cfg(windows)]
        unsafe {
            windows_sys::Win32::System::LibraryLoader::GetProcAddress(
                self.0.as_ptr(),
                name.as_ptr().cast(),
            )
        }
        .map_or(ptr::null_mut(), |f| f as Context)
    }

    fn load(path: &Path, slot: Slot, contract: &str) -> Result<(Self, Table, Extensions)> {
        let lib = Self::open(path)?;
        let get = lib.symbol(c"streaming_get_media_v1");
        let by_contract = lib.symbol(c"streaming_get_provider_v1");
        let support = lib.symbol(c"streaming_support_v1");
        if get.is_null() && by_contract.is_null() {
            return Err("missing streaming_get_media_v1".into());
        }
        // SAFETY: package code is trusted to export this C ABI and provide a
        // static header. Check size before reading any member beyond the prefix.
        let table = unsafe {
            if by_contract.is_null() {
                let get: unsafe extern "C" fn() -> *const Table = std::mem::transmute(get);
                get()
            } else {
                let get: unsafe extern "C" fn(*const c_char) -> *const Table =
                    std::mem::transmute(by_contract);
                let contract = CString::new(contract)?;
                get(contract.as_ptr())
            }
        };
        let (api, extensions) = unsafe { Self::validate(slot, table, support, Some(&lib), None)? };
        Ok((lib, api, extensions))
    }

    // Called only after the selected library advertises the extra callback.
    unsafe fn feedback_entry(&self) -> Result<extra::FeedbackFn> {
        unsafe {
            let entry = self.symbol(c"streaming_poll_local_feedback_v1");
            if entry.is_null() {
                return Err("missing local feedback callback".into());
            }
            Ok(std::mem::transmute::<*mut c_void, extra::FeedbackFn>(entry))
        }
    }

    // Linked callbacks and package libraries must implement exactly the same
    // contract. A linked implementation needs no library handle.
    unsafe fn validate(
        slot: Slot,
        table: *const Table,
        support: *mut c_void,
        library: Option<&Self>,
        feedback: Option<extra::FeedbackFn>,
    ) -> Result<(Table, Extensions)> {
        // SAFETY: the registered entry and package ABI promise static storage
        // through close. Read each optional tail only after its size check.
        unsafe {
            if table.is_null()
                || !table.is_aligned()
                || (*table).version != 1
                || (*table).size < size_of::<Table>() as u32
            {
                return Err("incompatible media provider ABI".into());
            }
            if feedback.is_some() && (*table).capabilities & LOCAL_FEEDBACK_SOURCE == 0 {
                return Err("unadvertised local feedback callback".into());
            }
            // Older v1 media roles end at desktop. Each role has its own
            // tail, read only after checking the advertised size.
            let repair = if slot == Slot::VideoRepair {
                if (*table).size < size_of::<RepairTable>() as u32 {
                    return Err("incompatible media provider repair table".into());
                }
                Some(
                    (*table.cast::<RepairTable>())
                        .repair
                        .ok_or("missing repair callback")?,
                )
            } else {
                None
            };
            let battery =
                if slot == Slot::Controllers && (*table).capabilities & CONTROLLER_BATTERY != 0 {
                    if (*table).size < size_of::<ControllerTable>() as u32 {
                        return Err("incompatible controller battery table".into());
                    }
                    Some(
                        (*table.cast::<ControllerTable>())
                            .battery
                            .ok_or("missing controller battery callback")?,
                    )
                } else {
                    None
                };
            let extensions = Extensions {
                table,
                support: (!support.is_null())
                    .then(|| std::mem::transmute::<*mut c_void, SupportFn>(support)),
                protocol: protocol::load(table, slot)?,
                hooks: if slot == Slot::SessionHooks {
                    Some(hooks::load(table)?)
                } else {
                    None
                },
                extra: extra::Extra::load(table, slot)?,
                local_feedback: if (*table).capabilities & LOCAL_FEEDBACK_SOURCE != 0 {
                    if !matches!(slot, Slot::Desktop | Slot::Audio) {
                        return Err("unsupported local feedback source".into());
                    }
                    Some(match library {
                        Some(lib) => lib.feedback_entry()?,
                        None => feedback.ok_or("missing linked local feedback callback")?,
                    })
                } else {
                    None
                },
                repair,
                draw: draw::load(table, slot)?,
                decoder_plan: decoder::load(table, slot)?,
                battery,
            };
            Ok((*table, extensions))
        }
    }
}
impl Drop for Library {
    fn drop(&mut self) {
        // SAFETY: exactly one owner. Instance::drop has already closed its context.
        unsafe {
            #[cfg(unix)]
            libc::dlclose(self.0.as_ptr());
            #[cfg(windows)]
            windows_sys::Win32::Foundation::FreeLibrary(self.0.as_ptr());
        }
    }
}

/// Every player-selected provider is checked before any package code runs.
/// Standalone callers of the original unsafe API continue to own this decision.
pub type Authorize = fn(Slot, &Provider) -> Result<Dispatch>;

pub struct Dispatch {
    pub grants: streaming_security::Mediator,
    pub repair: Option<RepairBroker>,
    pub external: Option<ExternalBroker>,
}

/// A host-built callback table for an external worker. The player owns the
/// table, strings, IPC channel and context for the complete module lifetime.
/// Package code and package pointers must stay on the other side of IPC.
pub struct ExternalBroker {
    pub table: *const Table,
    pub context: Context,
    pub open: unsafe extern "C" fn(Context, *const Open) -> Context,
    /// Binds selected neighbors to host-owned operation proxies.
    pub support: unsafe extern "C" fn(Context, *const Supported, u32) -> i32,
    /// Host shim for a worker-only optional export, never a provider address.
    pub feedback: Option<extra::FeedbackFn>,
    pub owner: Box<dyn std::any::Any>,
    /// Check this worker's lifetime without keeping the worker alive.
    pub current: crate::viewer::Current,
    pub live: Option<([u8; 32], crate::viewer::Delivery)>,
    /// Optional host shim returning the selected draw role's Open mask.
    /// This reads host memory only, without another IPC or a provider call.
    pub published: Option<unsafe extern "C" fn(Context) -> u32>,
}

/// The presenter owns this static device bridge. The isolated policy never
/// receives a native graphics handle, table pointer, or plugin-library path.
pub struct RepairBroker {
    pub table: MediaEntry,
    pub open: unsafe extern "C" fn(*const c_void, *const Open) -> Context,
    #[cfg(windows)]
    pub path: Vec<u16>,
    #[cfg(not(windows))]
    pub path: CString,
}

type ApplySetting = unsafe extern "C" fn(Context, *const c_char, *const c_char) -> i32;

pub struct Module {
    pub live: Option<std::sync::Arc<crate::viewer::Live>>,
    apply_setting: Option<ApplySetting>,
    grants: Option<streaming_security::Mediator>,
    repair: Option<RepairBroker>,
    external: Option<ExternalBroker>,
    pub slot: Slot,
    pub claims: Vec<String>,
    version: Option<CString>,
    library: Option<Library>,
    _bindings: ApiBindings,
    pub api: Table,
    pub extensions: Extensions,
    pub id: String,
    pub contract: String,
}

impl Module {
    fn load(slot: Slot, provider: Provider, authorize: Option<Authorize>) -> Result<Box<Self>> {
        let (grants, repair, external) = match authorize {
            Some(check) => {
                let decision = check(slot, &provider)?;
                if !decision.grants.allows(slot.interface(), 1, "inspect") {
                    return Err("permission to inspect this media provider is required".into());
                }
                (Some(decision.grants), decision.repair, decision.external)
            }
            None => (None, None, None),
        };
        let d = &provider.descriptor;
        let (library, api, extensions) = if let Some(broker) = &external {
            if repair.is_some() || provider.entry.is_some() || provider.imports_foreign_tables() {
                return Err("isolated providers cannot exchange foreign native API tables".into());
            }
            // SAFETY: the caller owns this table and all callbacks through
            // close. Only the host adapter can supply callback addresses.
            let (api, extensions) = unsafe {
                Library::validate(slot, broker.table, ptr::null_mut(), None, broker.feedback)?
            };
            (None, api, extensions)
        } else if let Some(broker) = &repair {
            if slot != Slot::VideoRepair
                || provider.entry.is_some()
                || provider.requires_native_api()
            {
                return Err("repair broker cannot use a native provider or API".into());
            }
            // SAFETY: the trusted caller supplies a static, host-owned broker table.
            let (api, extensions) =
                unsafe { Library::validate(slot, (broker.table)(), ptr::null_mut(), None, None)? };
            (None, api, extensions)
        } else if let Some(entry) = provider.entry {
            let Linked::Media { get, feedback } = entry else {
                return Err("expected a native media entry".into());
            };
            // SAFETY: register_media requires the same static table ABI as a
            // package. The application retains its code for every open session.
            let (api, extensions) =
                unsafe { Library::validate(slot, get(), ptr::null_mut(), None, feedback)? };
            (None, api, extensions)
        } else {
            let (lib, api, extensions) = Library::load(provider.path(), slot, &d.contract)
                .map_err(|e| format!("cannot load {} ({}): {e}", d.id, d.contract))?;
            (Some(lib), api, extensions)
        };
        // SAFETY: provider identity strings must be static NUL-terminated UTF-8.
        if provider.effect_plan != extensions.draw.plan.is_some()
            || provider.decoder_plan != extensions.decoder_plan.is_some()
            || !api.supports(slot)
            || api.id.is_null()
            || api.contract.is_null()
            || unsafe { CStr::from_ptr(api.id) }.to_bytes() != d.id.as_bytes()
            || unsafe { CStr::from_ptr(api.contract) }.to_bytes() != d.contract.as_bytes()
        {
            return Err(
                format!("incompatible media provider for {} ({})", d.id, d.contract).into(),
            );
        }
        let bindings = match &library {
            Some(lib) => ApiBindings::bind(lib, &provider)?,
            None => ApiBindings::default(),
        };
        let mut apply_setting = None;
        let publishing =
            provider.legacy_publication && external.as_ref().is_some_and(|b| b.published.is_some());
        let live = if provider.live_settings.is_empty() && !publishing {
            None
        } else if let Some(broker) = external.as_ref() {
            let (digest, send) = broker
                .live
                .as_ref()
                .ok_or("live setting callback unavailable")?;
            Some(crate::viewer::Live::new(
                &provider,
                Some(*digest),
                Some((broker.current.clone(), send.clone())),
            )?)
        } else if let Some(lib) = &library {
            let ptr = lib.symbol(c"streaming_apply_setting_v1");
            if ptr.is_null() {
                return Err("missing live setting callback".into());
            }
            // SAFETY: this optional symbol is specified by provider_settings.h.
            apply_setting = Some(unsafe { std::mem::transmute::<Context, ApplySetting>(ptr) });
            Some(crate::viewer::Live::new(&provider, None, None)?)
        } else {
            return Err("live setting callback unavailable".into());
        };
        if let (Some(live), Some(grants)) = (live.as_ref(), grants.as_ref()) {
            live.bind_authority(grants.clone(), slot, extensions.draw.plan.is_some())?;
        }
        Ok(Box::new(Self {
            slot,
            live,
            apply_setting,
            grants,
            repair,
            external,
            _bindings: bindings,
            claims: provider.declared_claims(),
            version: provider.descriptor.version.map(CString::new).transpose()?,
            library,
            api,
            extensions,
            id: provider.descriptor.id,
            contract: provider.descriptor.contract,
        }))
    }
}

impl Module {
    /// The implementation release supplied by the verified binding.
    pub fn binding_version(&self) -> Option<&str> {
        self.version.as_ref().and_then(|v| v.to_str().ok())
    }

    /// Host adapter metadata bound to this exact external instance. The
    /// object is supplied by the authorizer, never supplied by the worker.
    pub fn external_owner<T: 'static>(&self) -> Option<&T> {
        self.external.as_ref()?.owner.downcast_ref()
    }

    pub fn allows(&self, operation: &str) -> bool {
        self.grants
            .as_ref()
            .is_none_or(|g| g.allows(self.slot.interface(), 1, operation))
    }

    /// Check an already admitted operation at each delayed effect. No audit
    /// callback, worker mutex or provider call runs on the input thread.
    pub fn activation_guard(&self) -> crate::viewer::Current {
        let grants = self.grants.clone();
        let worker = self.external.as_ref().map(|e| e.current.clone());
        std::sync::Arc::new(move || {
            grants.as_ref().is_none_or(|g| g.active())
                && worker.as_ref().is_none_or(|current| current())
        })
    }

    /// A desktop mapper can leave it to the host to pass on what it returns as
    /// default. Everywhere else the plugin has to run the ones behind it.
    fn check_support(&self, behind: &[String]) -> Result<()> {
        if !behind.is_empty()
            && self.extensions.support.is_none()
            && self.external.is_none()
            && !matches!(self.slot, Slot::Desktop | Slot::VideoFilter)
        {
            return Err(format!(
                "{} supports other plugins but does not export streaming_support_v1",
                self.id
            )
            .into());
        }
        Ok(())
    }
}

/// Whether the rest can carry on after these. Overlays and sources never hold
/// anything up. A filter needs one behind it that does the same job.
fn go_on_without(
    slot: Slot,
    failed: Vec<Box<dyn std::error::Error + Send + Sync>>,
    chain: &BTreeMap<String, Vec<String>>,
    left: impl Fn(&String) -> bool,
) -> Result<()> {
    let covered = slot.sharing() == Sharing::Shared || chain.values().all(|c| c.iter().any(&left));
    for e in failed {
        if !slot.is_extra() || !covered {
            return Err(e);
        }
        crate::incident::warn(
            "plugin.load",
            "Plugin unavailable",
            e,
            "Continuing without this plugin",
        );
    }
    Ok(())
}

pub struct Factory {
    module: Box<Module>,
    config: Config,
    next: Vec<String>,
}

pub struct Instance {
    module: Box<Module>,
    context: NonNull<c_void>,
    effect_plan: Option<draw::EffectPlan>,
    behind: Vec<Supported>, // borrowed by the plugin until it closes
    off: bool,
}

/// Plugins of one contract that run together, each before the ones it calls.
#[derive(Default)]
pub struct Factories {
    list: Vec<Factory>,
    chain: BTreeMap<String, Vec<String>>,
}

/// Dropping the list closes the front first, so nobody holds a closed plugin.
#[derive(Default)]
pub struct Plugins {
    list: Vec<Instance>,
    chain: BTreeMap<String, Vec<String>>,
}

impl Factory {
    pub fn module(&self) -> &Module {
        &self.module
    }

    /// Read the string the selected provider will receive at Open.
    pub fn setting(&self, key: &str) -> Option<&str> {
        self.config.get(key)?.as_str()
    }

    /// # Safety
    /// Only load trusted native packages implementing the SDK ABI.
    pub unsafe fn prepare(slot: Slot, selection: Selection) -> Result<Self> {
        // SAFETY: caller owns the package and its ABI.
        unsafe { Self::prepare_with(slot, selection, None) }
    }

    /// # Safety
    /// As for [Self::prepare]. Each broker must retain its table through
    /// close, match this slot's ABI and accept the supplied open arguments.
    pub unsafe fn prepare_with(
        slot: Slot,
        Selection {
            provider,
            config,
            next,
        }: Selection,
        authorize: Option<Authorize>,
    ) -> Result<Self> {
        let module = Module::load(slot, provider, authorize)?;
        module.check_support(&next)?;
        module.check_claims(!next.is_empty())?;
        Ok(Self {
            module,
            config,
            next,
        })
    }

    /// # Safety
    /// Supply the arguments valid for this contract. Keep borrowed handles
    /// alive on the owner thread until the instance closes.
    pub unsafe fn open_with_device(
        self,
        args: Open,
        device: Context,
        detail: u32,
    ) -> Result<Instance> {
        self.open_before(
            vec![],
            OwnerOpen {
                base: DeviceOpen {
                    base: args,
                    device,
                    detail,
                },
                owner: ptr::null_mut(),
            },
        )
    }

    fn open_before(self, mut behind: Vec<Supported>, args: OwnerOpen) -> Result<Instance> {
        let context = self.module.open(&self.config, &mut behind, args)?;
        let mut instance = Instance {
            module: self.module,
            context,
            effect_plan: None,
            behind,
            off: false,
        };
        if let Some(broker) = &instance.module.external
            && let Some(published) = broker.published
            && let Some(live) = &mut instance.module.live
        {
            // SAFETY: the host broker holds the reply for this exact Open.
            // A stale reference must never acquire newly discovered keys.
            let mask = unsafe { published(broker.context) };
            if !std::sync::Arc::get_mut(live)
                .is_some_and(|l| l.restrict_to_open(&self.config, mask))
            {
                live.retire();
                instance.module.live = None;
            }
        }
        instance.negotiate_effect()?;
        Ok(instance)
    }
}

impl Factories {
    /// # Safety
    /// Every selection must come from a trusted package for this contract.
    pub unsafe fn load(slot: Slot, arranged: Arranged) -> Result<Self> {
        // SAFETY: caller owns the package and its ABI.
        unsafe { Self::load_with(slot, arranged, None) }
    }

    /// # Safety
    /// Every provider must meet [Factory::prepare_with] requirements.
    pub unsafe fn load_with(
        slot: Slot,
        Arranged { plugins, chain }: Arranged,
        authorize: Option<Authorize>,
    ) -> Result<Self> {
        let mut list: Vec<Factory> = Vec::new();
        let mut failed = Vec::new();
        for selection in plugins {
            match unsafe { Factory::prepare_with(slot, selection, authorize) } {
                Ok(f) => list.push(f),
                Err(e) => failed.push(e),
            }
        }
        go_on_without(slot, failed, &chain, |id| {
            list.iter().any(|f| f.module.id == *id)
        })?;
        Ok(Self { list, chain })
    }

    pub fn is_empty(&self) -> bool {
        self.list.is_empty()
    }

    /// Inspect a string setting on the exact prepared selection that will
    /// receive it at Open. A launcher preference can change after selection.
    pub fn setting<'a>(&'a self, key: &'a str) -> impl Iterator<Item = (&'a Module, &'a str)> {
        self.list
            .iter()
            .filter_map(move |f| Some((f.module(), f.setting(key)?)))
    }

    /// A same-suffix video filter supplied by its draw library can copy
    /// frames to a private effect. Resolve simple pairs before choosing a
    /// decoder. Never alter a continuation chain or open an unapproved role.
    pub fn prepare_frame_copy(
        &mut self,
        draws: &mut Self,
        mut info: Open,
        companion: impl Fn(&Module) -> Option<&str>,
        paired: impl Fn(&Module, &Module) -> bool,
        prepare: impl Fn(&Module, &Open) -> bool,
    ) -> Result<()> {
        let [filter] = self.list.as_slice() else {
            return Ok(());
        };
        if filter.module.slot != Slot::VideoFilter || !filter.next.is_empty() {
            return Ok(());
        }
        let Some(id) = companion(&filter.module) else {
            return Ok(());
        };
        let reason = if let Some(i) = draws.list.iter().position(|d| d.module.id == id) {
            let draw = &draws.list[i];
            if draw.module.slot != Slot::VideoDraw
                || !draw.next.is_empty()
                || draws
                    .list
                    .iter()
                    .any(|other| other.next.contains(&draw.module.id))
                || draw.module.claims != ["picture.effect"]
                || draw.module.extensions.draw.plan.is_some()
                || !paired(&filter.module, &draw.module)
            {
                return Ok(());
            }
            let allowed = draw.module.allows("open")
                && draw.module.allows("device")
                && (draw.config.is_empty() || draw.module.allows("settings"));
            if allowed
                && with_settings(&draw.config, |settings| {
                    info.settings = settings;
                    prepare(&draw.module, &info)
                })?
            {
                return Ok(());
            }
            draws.list.remove(i);
            draws.chain.retain(|_, chain| {
                chain.retain(|name| name != id);
                !chain.is_empty()
            });
            if allowed {
                "could not open on the private canvas"
            } else {
                "lacks permission for its drawing callbacks"
            }
        } else {
            "is inactive"
        };
        crate::incident::warn(
            "video.filter.pair",
            "Frame copy disabled",
            format!("{id} {reason}"),
            "Continuing without the paired video filter",
        );
        *self = Self::default();
        Ok(())
    }

    /// # Safety
    /// Use arguments appropriate to this contract and keep any device and
    /// window on this thread until the returned collection closes.
    pub unsafe fn open(self, args: Open, device: Context, detail: u32) -> Result<Plugins> {
        self.open_for(OwnerOpen {
            base: DeviceOpen {
                base: args,
                device,
                detail,
            },
            owner: ptr::null_mut(),
        })
    }

    fn open_for(self, args: OwnerOpen) -> Result<Plugins> {
        let Some(slot) = self.list.first().map(|f| f.module.slot) else {
            return Ok(Plugins::default());
        };
        let mut list: Vec<Instance> = Vec::new();
        let mut failed = Vec::new();
        // The ones behind first, since the front may call them from its open.
        for f in self.list.into_iter().rev() {
            let behind = f
                .next
                .iter()
                .filter_map(|id| list.iter().find(|i| i.module.id == *id))
                .map(Instance::lend)
                .collect();
            match f.open_before(behind, args) {
                Ok(i) => list.push(i),
                Err(e) => failed.push(e),
            }
        }
        list.reverse();
        go_on_without(slot, failed, &self.chain, |id| {
            list.iter().any(|i| i.module.id == *id)
        })?;
        Ok(Plugins {
            list,
            chain: self.chain,
        })
    }
}
impl Plugins {
    pub fn iter(&self) -> impl Iterator<Item = &Instance> {
        self.list.iter()
    }

    /// # Safety
    /// Never replace, move out, or swap instances. Their callers may borrow
    /// the native contexts until this collection drops in dependency order.
    pub unsafe fn item_mut(&mut self, index: usize) -> &mut Instance {
        &mut self.list[index]
    }

    /// The first one that can answer for a claim. What a plugin leaves out
    /// falls through to the one it supports.
    pub fn answer(&self, claim: &str, can: impl Fn(&Instance) -> bool) -> Option<usize> {
        self.chain(claim).find(|i| can(&self.list[*i]))
    }

    /// Everyone who may answer for a claim, front first.
    pub fn chain(&self, claim: &str) -> impl Iterator<Item = usize> {
        self.chain
            .get(claim)
            .into_iter()
            .flatten()
            .filter_map(|id| self.list.iter().position(|i| i.module.id == *id))
    }

    pub fn running(&self) -> impl Iterator<Item = usize> {
        (0..self.list.len()).filter(|i| !self.list[*i].off)
    }

    /// Invoke independent filters in dependency order. A continuation
    /// belongs to its live wrapper and must never be dispatched twice.
    pub fn filter_stages(&self) -> Vec<usize> {
        self.list
            .iter()
            .enumerate()
            .rev()
            .filter_map(|(index, entry)| {
                (!entry.off
                    && entry.module.slot == Slot::VideoFilter
                    && !self.list.iter().any(|other| {
                        !other.off
                            && other.behind.iter().any(|b| {
                                b.table == entry.module.extensions.table.cast()
                                    && b.context == entry.context.as_ptr()
                            })
                    }))
                .then_some(index)
            })
            .collect()
    }

    /// Stop calling one. False if nobody else can do what it was there for.
    pub fn turn_off(&mut self, index: usize) -> bool {
        self.disable(index, false)
    }

    fn disable(&mut self, index: usize, keep_indices: bool) -> bool {
        let id = &self.list[index].module.id;
        let mut covered = true;
        for chain in self.chain.values_mut() {
            let had = chain.len();
            chain.retain(|i| i != id);
            covered &= chain.len() == had
                || chain
                    .iter()
                    .any(|who| self.list.iter().any(|i| !i.off && i.module.id == *who));
        }
        let context = self.list[index].context.as_ptr();
        // A plugin in front may still call it, so it has to stay open.
        if keep_indices
            || self
                .list
                .iter()
                .any(|i| i.behind.iter().any(|b| b.context == context))
        {
            if let Some(live) = self.list[index].module.live.as_ref() {
                live.retire();
            }
            self.list[index].off = true;
        } else {
            self.list.remove(index);
        }
        covered
    }

    pub fn reset(&mut self) {
        self.list
            .iter_mut()
            .filter(|p| !p.off)
            .for_each(Instance::reset);
    }
}

impl Module {
    fn open(
        &self,
        config: &Config,
        behind: &mut Vec<Supported>,
        mut info: OwnerOpen,
    ) -> Result<NonNull<c_void>> {
        if self.slot == Slot::Renderer {
            let rgba = self.api.capabilities & RENDER_RGBA != 0;
            if rgba != (info.base.base.flags & RENDER_RGBA != 0) {
                return Err("renderer target was not negotiated".into());
            }
            if rgba {
                let (w, h) = (info.base.base.width, info.base.base.height);
                if !info.base.base.window.is_null()
                    || !info.base.device.is_null()
                    || !info.owner.is_null()
                    || w == 0
                    || h == 0
                    || w > 8192
                    || h > 8192
                    || w * h > 3840 * 2160
                {
                    return Err("invalid windowless renderer target".into());
                }
            }
        }
        if self.extensions.decoder_plan.is_some() {
            if !self.allows("decoder-plan") {
                return Err("decoder plan not approved".into());
            }
            info.base.base.window = ptr::null_mut();
            info.base.device = ptr::null_mut();
            info.owner = ptr::null_mut();
        }
        if self.extensions.draw.plan.is_some() {
            if !self.allows("effect-plan") {
                return Err("effect plan not approved".into());
            }
            info.base.device = ptr::null_mut();
            info.base.base.window = ptr::null_mut();
            info.base.detail = draw::PLANNING;
            info.owner = ptr::null_mut();
        }
        if !self.allows("open")
            || (!info.base.base.window.is_null() && !self.allows("window"))
            || (!info.base.device.is_null() && !self.allows("device"))
            || (!config.is_empty() && !self.allows("settings"))
        {
            return Err(format!("{} cannot open with the requested resources", self.id).into());
        }
        if !behind.is_empty() {
            // SAFETY: checked export. The list and what it names outlive the context.
            let code = unsafe {
                if let Some(broker) = &self.external {
                    (broker.support)(broker.context, behind.as_ptr(), behind.len() as u32)
                } else if let Some(support) = self.extensions.support {
                    support(self.api.contract, behind.as_ptr(), behind.len() as u32)
                } else {
                    0
                }
            };
            if self.slot == Slot::VideoFilter
                && ((self.external.is_some() && code == 1)
                    || (self.external.is_none() && self.extensions.support.is_none()))
            {
                behind.clear();
            } else if code != 0 {
                return Err(
                    format!("{} declined the plugins it supports ({code})", self.id).into(),
                );
            }
        }
        // Never append the application's stream pointer to an external
        // provider's open request, even when it decorates the linked owner.
        if self.library.is_some() || self.repair.is_some() || self.external.is_some() {
            info.owner = ptr::null_mut();
        }
        let lends = matches!(
            self.contract.as_str(),
            "video-repair/1" | "video-draw/1" | "video-source/1"
        );
        info.base.base.size = if !info.owner.is_null() {
            size_of::<OwnerOpen>()
        } else if lends {
            size_of::<DeviceOpen>()
        } else {
            size_of::<Open>()
        } as u32;
        let context = with_settings(config, |pairs| {
            info.base.base.settings = pairs;
            // SAFETY: validated entry point, settings and info borrowed for this call only.
            // Derive the pointer from the whole allocation. A provider that
            // borrows the device reads it after the common prefix when size permits it.
            let args = ptr::addr_of!(info).cast();
            NonNull::new(unsafe {
                if let Some(broker) = &self.external {
                    (broker.open)(broker.context, args)
                } else if let Some(broker) = &self.repair {
                    (broker.open)(broker.path.as_ptr().cast(), args)
                } else {
                    self.api.open.unwrap()(args)
                }
            })
        })?
        .ok_or_else(|| format!("{} refused the requested session", self.id))?;
        eprintln!("[provider] opened {} ({})", self.id, self.contract);
        Ok(context)
    }
}

impl std::ops::Index<usize> for Plugins {
    type Output = Instance;
    fn index(&self, i: usize) -> &Instance {
        &self.list[i]
    }
}

impl Drop for Instance {
    fn drop(&mut self) {
        if let Some(live) = self.module.live.as_ref() {
            live.retire();
        }
        // SAFETY: the context had one successful open and the module is still loaded.
        unsafe { self.module.api.close.unwrap()(self.context.as_ptr()) }
    }
}

impl Instance {
    fn plan_active(&self, operation: &str) -> bool {
        !self.off
            && self.module.allows(operation)
            && self.module.external.as_ref().is_none_or(|b| (b.current)())
    }

    /// Called on the context thread. An isolated setting has already been
    /// delivered on the controlling hook thread and never enters this path.
    pub fn consume_setting(&self) -> bool {
        let Some(apply) = self.module.apply_setting else {
            return false;
        };
        if self.off || !self.module.allows("settings") {
            return false;
        }
        let Some((key, value)) = self.module.live.as_ref().and_then(|live| live.take()) else {
            return false;
        };
        let (Ok(key), Ok(value)) = (CString::new(key), CString::new(value)) else {
            return false;
        };
        // SAFETY: selected export and context are live through this call.
        (unsafe { apply(self.context.as_ptr(), key.as_ptr(), value.as_ptr()) == 1 })
            && self.refresh_effect()
    }

    // SAFETY for callbacks below: the loader checked the slot-specific table,
    // the context is exclusive, and every slice is borrowed only until return.
    pub fn reset(&mut self) {
        if let Some(reset) = self.module.api.reset {
            unsafe { reset(self.context.as_ptr()) }
        }
    }

    /// Poll once after focused input or an accepted audio block. The caller
    /// decides whether a pulse is appropriate for the active controller.
    pub fn poll_local_feedback(&mut self, now_us: u64) -> Option<extra::LocalFeedback> {
        let poll = self.module.extensions.local_feedback?;
        let mut pulse = extra::LocalFeedback::default();
        let status = unsafe { poll(self.context.as_ptr(), now_us, &mut pulse) };
        (status == 1 && (1..=250).contains(&pulse.duration_ms)).then_some(pulse)
    }

    fn lend(&self) -> Supported {
        Supported {
            size: size_of::<Supported>() as u32,
            id: self.module.api.id,
            contract: self.module.api.contract,
            version: self
                .module
                .version
                .as_ref()
                .map_or(ptr::null(), |v| v.as_ptr()),
            table: self.module.extensions.table.cast(),
            context: self.context.as_ptr(),
        }
    }

    pub fn module(&self) -> &Module {
        &self.module
    }
    pub fn raw(&self) -> NonNull<c_void> {
        self.context
    }

    pub fn check(&self, code: i32) -> Result<()> {
        if code == 0 {
            Ok(())
        } else {
            Err(format!("{} returned {code}", self.module.id).into())
        }
    }
}

// Playback must honor Off before executing even the provider entry point.
// Package preflight deliberately checks the ABI of every shipped module.
pub fn playback_selection(prefs: &mut crate::Preferences, slot: Slot) -> Result<Option<Selection>> {
    let selection = prefs.select(slot)?;
    if slot == Slot::VideoRepair && selection.as_ref().is_some_and(repair_off) {
        eprintln!("[judder] off, bypassing repair provider");
        return Ok(None);
    }
    Ok(selection)
}

fn repair_off(repair: &Selection) -> bool {
    repair.config.get("enabled").and_then(|v| v.as_bool()) != Some(true)
}

mod session;
pub use session::{CheckedProvider, Session};
