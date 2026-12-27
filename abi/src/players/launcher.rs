//! Synchronous launcher-input/1 consumer. GUI focus and key delivery remain with the application.
use super::*;
use libloading::Library;
use std::{
    ffi::c_void,
    ptr::{self, NonNull},
};

// Keep in sync with the descriptor in plugins/src/plugins/packaged.rs.
pub(super) const MODULE: streaming_updates::Module = streaming_updates::Module {
    id: "client.launcher-input",
    contract: "launcher-input/1",
    target: streaming_updates::TARGET,
    bundled: "1.0.0",
    limit: 8 << 20,
    validate: streaming_updates::library_format,
};

type Report = unsafe extern "C" fn(*mut c_void, u32, u32, u32);
type Poll = unsafe extern "C" fn(*mut c_void, Report, *mut c_void) -> i32;
type Suspend = unsafe extern "C" fn(*mut c_void, u32);
type Close = unsafe extern "C" fn(*mut c_void);
type Action = unsafe extern "C" fn(u32, u32) -> u32;

// client/qt/launcher_input.h. Nullable pointers must be checked before activation.
#[repr(C)]
struct Table {
    version: u32,
    size: u32,
    open: Option<unsafe extern "C" fn() -> *mut c_void>,
    poll: Option<Poll>,
    suspend: Option<Suspend>,
    close: Option<Close>,
    action: Option<Action>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Request {
    #[serde(default = "use_selection")]
    selected: bool,
    bundled: Option<String>,
}
fn use_selection() -> bool {
    true
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Press {
    family: u32,
    pressed: u32,
}

#[derive(Serialize)]
struct Sample {
    id: u32,
    family: u32,
    buttons: u32,
}

#[derive(Default)]
struct Batch {
    samples: Vec<Sample>,
    invalid: bool,
}

// See PadDevices::append. Never publish a partial tick or repeated device.
unsafe extern "C" fn report(user: *mut c_void, id: u32, family: u32, buttons: u32) {
    // SAFETY: poll lends the sole batch for synchronous reports on this thread.
    let batch = unsafe { &mut *user.cast::<Batch>() };
    if family > 3
        || buttons >= 1 << 10
        || batch.samples.len() >= 64
        || batch.samples.iter().any(|s| s.id == id)
    {
        batch.invalid = true;
    } else {
        batch.samples.push(Sample {
            id,
            family,
            buttons,
        });
    }
}

struct Active {
    context: NonNull<c_void>,
    poll: Poll,
    suspend: Suspend,
    close: Close,
    action: Action,
    // A selected table belongs to this library. A bundled table is pinned
    // by Launcher::bundled until after the active instance is destroyed.
    library: Option<Library>,
}

impl Drop for Active {
    fn drop(&mut self) {
        // SAFETY: this endpoint is thread-affine and owns exactly one context.
        unsafe {
            (self.suspend)(self.context.as_ptr(), 1);
            (self.close)(self.context.as_ptr());
        }
    }
}

impl Active {
    unsafe fn start(table: *const Table, len: usize, library: Option<Library>) -> Result<Self> {
        let invalid = || Error::failed("incompatible launcher input table");
        if table.is_null() || !table.is_aligned() || len < size_of::<Table>() {
            return Err(invalid());
        }
        // SAFETY: a trusted static entry supplies the prefix even when
        // incompatible. Registered tables additionally carry a checked span.
        unsafe {
            if (*table).version != 1
                || !((size_of::<Table>())..=len).contains(&((*table).size as usize))
            {
                return Err(invalid());
            }
            let t = &*table;
            let (Some(open), Some(poll), Some(suspend), Some(close), Some(action)) =
                (t.open, t.poll, t.suspend, t.close, t.action)
            else {
                return Err(invalid());
            };
            let context = NonNull::new(open())
                .ok_or_else(|| Error::failed("launcher input could not start"))?;
            Ok(Self {
                context,
                poll,
                suspend,
                close,
                action,
                library,
            })
        }
    }

    fn selected() -> Result<Option<Self>> {
        let Some(update) = streaming_updates::selected(&MODULE)
            .map_err(|_| Error::failed("launcher selection verification failed"))?
        else {
            return Ok(None);
        };
        // SAFETY: only a signed SDK selection may provide executable code.
        unsafe {
            let library = Library::new(update.path)
                .map_err(|_| Error::failed("launcher provider unavailable"))?;
            let entry = library
                .get::<unsafe extern "C" fn() -> *const Table>(b"streaming_launcher_input_v1")
                .map_err(|_| Error::failed("launcher provider export missing"))?;
            Self::start(entry(), usize::MAX, Some(library)).map(Some)
        }
    }

    fn bundled(pin: Option<&Resource>) -> Result<Self> {
        let pin = pin.ok_or_else(|| Error::failed("no bundled launcher input registered"))?;
        // SAFETY: trusted registration lends an immutable StreamingLauncherInputV1.
        unsafe {
            Self::start(
                ptr::with_exposed_provenance(pin.address().get()),
                pin.len(),
                None,
            )
        }
    }

    fn source(&self) -> &'static str {
        if self.library.is_some() {
            "selected"
        } else {
            "bundled"
        }
    }
}

pub(super) struct Launcher {
    // Drop in this order so shutdown can call the retained implementation.
    active: Active,
    bundled: Option<Resource>,
}

pub(super) fn call(
    slot: &mut Option<Launcher>,
    peer: Option<&Peer>,
    method: &str,
    input: &[u8],
) -> Result<Vec<u8>> {
    if method == "launcher.open" {
        if slot.is_some() {
            return Err(Error::invalid("close launcher input first"));
        }
        let req: Request = parse(input)?;
        let bundled = req
            .bundled
            .as_deref()
            .map(|name| resource(name, "launcher.input"))
            .transpose()?;
        if !req.selected && bundled.is_none() {
            return Err(Error::invalid("missing bundled launcher input"));
        }
        authorize(peer, &MODULE, method, &req)?;
        let selected = if req.selected {
            Active::selected()
        } else {
            Ok(None)
        };
        let (active, reason) = match selected {
            Ok(Some(active)) => (active, None),
            Err(e) if bundled.is_none() => return Err(e),
            Err(e) => (Active::bundled(bundled.as_ref())?, Some(e.message)),
            Ok(None) => (Active::bundled(bundled.as_ref())?, None),
        };
        let source = active.source();
        *slot = Some(Launcher { active, bundled });
        return json(object!({"source":source, "reason":reason}));
    }
    if method == "launcher.close" {
        empty(input)?;
        *slot = None;
        return json(());
    }
    let active = &slot
        .as_ref()
        .ok_or_else(|| Error::invalid("open launcher input first"))?
        .active;
    match method {
        "launcher.poll" => {
            empty(input)?;
            let mut batch = Batch::default();
            // SAFETY: the pinned table is live and must report synchronously.
            let status = unsafe {
                (active.poll)(
                    active.context.as_ptr(),
                    report,
                    ptr::from_mut(&mut batch).cast(),
                )
            };
            if status == 1 && !batch.invalid {
                return json(
                    object!({"samples":batch.samples, "source":active.source(), "reason":null}),
                );
            }
            let reason = if batch.invalid {
                "invalid launcher input report"
            } else {
                "launcher input poll failed"
            };
            if active.library.is_some() {
                // Drop and unload the failed provider before the fallback takes
                // ownership of polling. A failed switch leaves the slot closed.
                let Some(Launcher { active, bundled }) = slot.take() else {
                    return Err(Error::unsupported());
                };
                drop(active);
                let active = Active::bundled(bundled.as_ref())
                    .map_err(|e| Error::failed(format!("{reason}, {}", e.message)))?;
                *slot = Some(Launcher { active, bundled });
            }
            json(object!({"samples":[], "source":"bundled", "reason":reason}))
        }
        "launcher.suspend" => {
            let playback: bool = parse(input)?;
            // SAFETY: table and sole context are retained by the endpoint.
            unsafe { (active.suspend)(active.context.as_ptr(), playback.into()) };
            json(())
        }
        "launcher.action" => {
            let Press { family, pressed } = parse(input)?;
            if family > 3 || pressed >= 1 << 10 {
                return Err(Error::invalid("invalid pad family or pressed buttons"));
            }
            // SAFETY: action is pinned and the caller supplies only new presses.
            let chosen = unsafe { (active.action)(family, pressed) };
            let fallback = chosen >= 1 << 10 || chosen.count_ones() > 1;
            let action = if fallback {
                pressed.isolate_lowest_one()
            } else {
                chosen
            };
            json(object!({"action":action,"fallback":fallback}))
        }
        _ => Err(Error::unsupported()),
    }
}
