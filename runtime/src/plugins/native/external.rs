//! One sandbox process per external media library. Bindings in the same
//! library can share state (e.g. a video filter and its draw callbacks).
//! A role never receives another library's descriptor or channel.
use super::abi;
use crate::{control::Result, plugins::external::External};
use std::{
    collections::BTreeMap,
    ffi::{CString, c_char, c_void},
    path::{Path, PathBuf},
    ptr,
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicU32, Ordering},
    },
};

#[cfg(all(test, target_os = "linux"))]
mod drawtest;
#[cfg(test)]
mod inputtest;
#[cfg(all(test, windows))]
mod windows_drawtest;

struct Channel {
    process: Mutex<Option<External>>,
    next: AtomicU32,
}

impl Channel {
    fn acquire(path: &Path) -> Result<Arc<Self>> {
        static LIVE: Mutex<BTreeMap<PathBuf, Weak<Channel>>> = Mutex::new(BTreeMap::new());
        let mut live = LIVE.lock().map_err(|_| "media registry unavailable")?;
        live.retain(|_, worker| worker.strong_count() != 0);
        if let Some(channel) = live.get(path).and_then(Weak::upgrade) {
            return Ok(channel);
        }
        let channel = Arc::new(Self {
            process: Mutex::new(Some(External::media(path)?)),
            next: AtomicU32::new(1),
        });
        live.insert(path.into(), Arc::downgrade(&channel));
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
    fn streaming_external_open(broker: abi::Context, info: *const abi::Open) -> abi::Context;
}

struct Owner {
    _channel: Arc<Channel>,
    broker: abi::Context,
}

impl Drop for Owner {
    fn drop(&mut self) {
        // SAFETY: the host-created broker has no open instances at this
        // point and the channel remains owned through this call.
        unsafe { streaming_external_release(self.broker) }
    }
}

pub(super) fn bridge(id: &str, contract: &str, path: &Path) -> Result<abi::ExternalBroker> {
    let channel = Channel::acquire(path)?;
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
        return Err(format!("isolated media preflight failed for {id} ({contract})").into());
    }
    Ok(abi::ExternalBroker {
        table,
        context: broker,
        open: streaming_external_open,
        owner: Box::new(Owner {
            _channel: channel,
            broker,
        }),
    })
}

// The IPC response can only fill a bounded byte vector in the trusted
// adapter. Each typed callback checks the byte count and contents before
// returning to the player. Retire the library on a transport/framing fault.
#[unsafe(no_mangle)]
unsafe extern "C" fn streaming_external_exchange(
    channel: *const c_void,
    request: *const u8,
    size: usize,
    max_reply: usize,
    output: *mut c_void,
    receive: unsafe extern "C" fn(*mut c_void, *const u8, usize) -> bool,
) -> bool {
    const HEADER: usize = 8;
    const LIMIT: usize = 64 << 20;
    if !(HEADER..=LIMIT + HEADER).contains(&size) || max_reply > LIMIT {
        return false;
    }
    // SAFETY: the trusted host adapter holds a live Owner and borrows its
    // request buffer for this synchronous call, including audio callbacks.
    let channel = unsafe { &*channel.cast::<Channel>() };
    let request = unsafe { std::slice::from_raw_parts(request, size) };
    let Ok(mut guard) = channel.process.lock() else {
        return false;
    };
    let Some(process) = guard.as_mut() else {
        return false;
    };
    let reply = match process.call(request, max_reply + HEADER + 1) {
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
    if reply[HEADER] != 1 {
        return false;
    }
    let body = &reply[HEADER + 1..];
    // SAFETY: the host adapter supplied both this handler and its destination.
    unsafe { receive(output, body.as_ptr(), body.len()) }
}

#[cfg(all(test, target_os = "linux"))]
#[test]
#[ignore = "requires Linux SDK User isolation and a C compiler"]
fn isolated_filter_adjusts_luma_and_rejects_incorrect_identity() -> Result<()> {
    use super::{Factories, FrameMeta, Mode, Profile, Slot, VideoFilter};
    let root = tempfile::tempdir()?;
    let image = root.path().join("core.video-filter.levels.so");
    let build = std::process::Command::new("cc")
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .args([
            "-std=c11",
            "-fPIC",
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
    let mut pixels = vec![48u8; Profile::H264.size(mode)];
    filters[0].filter(&mut pixels, &FrameMeta::default())?;
    let (luma, chroma) = pixels.split_at(mode.pixels());
    assert!(luma.iter().all(|v| *v == 61));
    assert!(chroma.iter().all(|v| *v == 48));
    // Already saturated. A successful no-change reply must preserve both planes.
    pixels.fill(255);
    filters[0].filter(&mut pixels, &FrameMeta::default())?;
    assert!(pixels.iter().all(|v| *v == 255));
    Ok(())
}
