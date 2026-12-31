//! Private timeline for one signed pacing package. The caller owns every
//! length, deadline, clock sample and policy object. No GPU or display grant.
use super::{Budget, Endpoint, Local, Result, exchange, snapshot};
use crate::plugins::{authority, packaged::Slot};
use std::{
    path::Path,
    sync::Mutex,
    time::{Duration, Instant},
};
#[cfg(target_os = "linux")]
use streaming_sandbox::{ClientPlugin, Sandbox, Supervision, WorkerProcess};

const HEADER: usize = 24;
const MAX_BODY: usize = 4 << 20;
const MAX_PENDING: usize = 1024;

struct Channel {
    generation: u64,
    serial: u64,
    socket: Option<Endpoint>,
    #[cfg(target_os = "linux")]
    process: WorkerProcess<Local>,
    #[cfg(target_os = "macos")]
    process: super::apple::Process,
    active: Local,
    reply: Vec<u8>,
}

impl Channel {
    fn open(path: &Path) -> Result<Self> {
        let generation = authority::generation();
        if !authority::isolated() || !authority::active()?.permits(Slot::Pacing) {
            return Err("pacing operation not authorized".into());
        }
        let id = path
            .file_stem()
            .and_then(|id| id.to_str())
            .filter(|id| {
                (*id == "core.vrr" || id.starts_with("core.vrr."))
                    && id.len() <= 64
                    && id
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b".-".contains(&b))
            })
            .ok_or("invalid pacing package name")?;
        let image = snapshot(path)?;
        #[cfg(target_os = "macos")]
        let (socket, process) = super::apple::spawn(id, &image)?;
        // Exercise the identical helper and protocol in an actual User worker
        // on Linux. Only an ignored test build can select a fixture executable.
        #[cfg(all(test, target_os = "linux"))]
        let (socket, process) = {
            let worker = std::fs::read(
                std::env::var_os("STREAMING_TEST_SEALED_PACING")
                    .ok_or("missing pacing test helper")?,
            )?;
            let mut sandbox = Sandbox::new(id, &worker);
            sandbox.resources.client_plugin = Some(ClientPlugin {
                library: &image,
                stock_vrr: None,
                media: false,
                gpu_effect: false,
                stats: false,
            });
            Endpoint::spawn(sandbox)?
        };
        let active = process.activation().ok_or("unmonitored pacing worker")?;
        if generation != authority::generation() || !active.active() {
            return Err("pacing activation expired".into());
        }
        Ok(Self {
            generation,
            serial: 0,
            socket: Some(socket),
            process,
            active,
            reply: Vec::new(),
        })
    }

    fn current(&self) -> bool {
        self.generation == authority::generation() && self.active.active()
    }

    fn request(&mut self, src: &[u8], size: usize, deadline: Instant) -> Result<&[u8]> {
        if !self.current() || src.len() < HEADER || size < HEADER {
            return Err("pacing worker unavailable".into());
        }
        // VrrRpc::Header is six native u32 fields. The last is reserved for
        // the interval returned by a pending commit, not part of the request.
        let field = |i: usize| u32::from_ne_bytes(src[i..i + 4].try_into().unwrap()) as usize;
        if field(8) > MAX_BODY
            || field(12) > MAX_BODY
            || field(16) > MAX_PENDING
            || field(20) != 0
            || HEADER + field(8) + field(16) != src.len()
            || HEADER + field(12) != size
        {
            return Err("invalid pacing request lengths".into());
        }
        self.serial = self
            .serial
            .checked_add(1)
            .ok_or("pacing sequence exhausted")?;
        let token = self.serial.to_le_bytes();
        let n = exchange(
            self.socket.as_mut().ok_or("pacing socket closed")?,
            &token,
            src,
            size + 8,
            deadline,
            &mut self.reply,
        )?;
        if n != size + 8
            || self.reply[..8] != token
            || self.reply[8..28] != src[..20]
            || Instant::now() >= deadline
            || !self.current()
        {
            return Err("invalid or stale pacing reply".into());
        }
        if self.serial == 1 {
            self.process.confirm();
        }
        Ok(&self.reply[8..n])
    }
}

impl Drop for Channel {
    fn drop(&mut self) {
        drop(self.socket.take());
        self.process.retire(false);
    }
}

#[allow(unsafe_code)]
mod bridge {
    use super::*;
    use std::{
        ffi::{CStr, OsStr, c_char, c_void},
        os::unix::ffi::OsStrExt,
        ptr,
    };
    type Handle = Mutex<Option<Channel>>;

    #[cfg_attr(target_os = "macos", unsafe(no_mangle))]
    pub(super) unsafe extern "C" fn streaming_sdk_start(
        owner: *const c_char,
        path: *const c_void,
    ) -> *mut c_void {
        if owner.is_null() || path.is_null() {
            return ptr::null_mut();
        }
        // SAFETY: only the linked broker supplies these nul-terminated strings.
        let (role, name) = unsafe { (CStr::from_ptr(owner), CStr::from_ptr(path.cast())) };
        if role != c"external.video-pacing" {
            return ptr::null_mut();
        }
        match Channel::open(Path::new(OsStr::from_bytes(name.to_bytes()))) {
            Ok(channel) => Box::into_raw(Box::new(Mutex::new(Some(channel)))).cast(),
            Err(error) => {
                eprintln!("[pacing] private timing worker unavailable: {error}");
                ptr::null_mut()
            }
        }
    }

    #[cfg_attr(target_os = "macos", unsafe(no_mangle))]
    pub(super) unsafe extern "C" fn streaming_sdk_call(
        handle: *mut c_void,
        request: *const c_void,
        request_len: usize,
        reply: *mut c_void,
        reply_len: usize,
    ) -> i32 {
        if handle.is_null()
            || request.is_null()
            || reply.is_null()
            || request_len > HEADER + MAX_PENDING + MAX_BODY
            || reply_len > HEADER + MAX_BODY
        {
            return -1;
        }
        let Ok((_budget, end)) = Budget::enter(5) else {
            return -1;
        };
        // SAFETY: the trusted broker pins the handle and both buffers during a call.
        let channel = unsafe { &*handle.cast::<Handle>() };
        let Some(mut state) = Budget::acquire(channel, || true) else {
            return -1;
        };
        let Some(worker) = state.as_mut() else {
            return -1;
        };
        let until = if worker.serial == 0 {
            end
        } else {
            end.min(Instant::now() + Duration::from_millis(500))
        };
        // SAFETY: the broker supplies an initialized fixed-size protocol record.
        let src = unsafe { std::slice::from_raw_parts(request.cast(), request_len) };
        match worker.request(src, reply_len, until) {
            Ok(bytes) => {
                // SAFETY: only the exact requested size can reach this point. The
                // worker cannot choose a destination, offset, or returned length.
                unsafe { ptr::copy_nonoverlapping(bytes.as_ptr(), reply.cast(), reply_len) };
                0
            }
            Err(error) => {
                state.take();
                eprintln!("[pacing] retiring private timing worker: {error}");
                -1
            }
        }
    }

    #[cfg_attr(target_os = "macos", unsafe(no_mangle))]
    pub(super) unsafe extern "C" fn streaming_sdk_stop(handle: *mut c_void) {
        if !handle.is_null() {
            // SAFETY: last transfer from the broker after all callbacks retire.
            drop(unsafe { Box::from_raw(handle.cast::<Handle>()) });
        }
    }
}

#[cfg(test)]
#[allow(unsafe_code)]
mod tests {
    use super::{bridge::*, *};
    use std::ffi::{CString, c_char, c_void};

    type Start = unsafe extern "C" fn(*const c_char, *const c_void) -> *mut c_void;
    type Call = unsafe extern "C" fn(*mut c_void, *const c_void, usize, *mut c_void, usize) -> i32;
    type Stop = unsafe extern "C" fn(*mut c_void);
    type Run = unsafe extern "C" fn(*const c_char, Start, Call, Stop) -> i32;

    #[test]
    #[ignore = "run with test-sealed-pacing.py, SDK isolation and a C++ compiler"]
    fn isolated_framed_pacing() -> Result<()> {
        let root =
            std::env::var_os("STREAMING_TEST_PACING_FIXTURES").ok_or("missing pacing fixtures")?;
        let root = Path::new(&root);
        let fixture = |file: &str| CString::new(root.join(file).as_os_str().as_encoded_bytes());
        let policy = fixture(if cfg!(target_os = "macos") {
            "core.vrr.example.media"
        } else {
            "core.vrr.example.so"
        })?;
        let harness = fixture(if cfg!(target_os = "macos") {
            "harness.dylib"
        } else {
            "harness.so"
        })?;
        let path = policy.as_ptr().cast();
        authority::test_in_worker(|| -> Result<()> {
            let forbidden = authority::enter(&["plugins", "check-media"])?;
            // SAFETY: NUL-terminated test role and package names outlive the call.
            unsafe {
                assert!(streaming_sdk_start(c"external.video-pacing".as_ptr(), path).is_null());
            }
            drop(forbidden);
            let _scope = authority::playback(false, false)?;
            // SAFETY: the broker made from SDK test sources uses the ordinary
            // ABI. Only it is loaded in this process. Pacing stays in the worker.
            unsafe {
                assert!(streaming_sdk_start(c"core.vrr".as_ptr(), path).is_null());
                let role = c"external.video-pacing".as_ptr();
                let other = fixture("core.audio-output.example.so")?;
                assert!(streaming_sdk_start(role, other.as_ptr().cast()).is_null());
                if std::env::var_os("STREAMING_TEST_PACING_FAULT").is_none() {
                    let library = sdl2::sys::SDL_LoadObject(harness.as_ptr());
                    assert!(!library.is_null(), "{}", sdl2::get_error());
                    let symbol =
                        sdl2::sys::SDL_LoadFunction(library, c"test_sealed_pacing".as_ptr());
                    assert!(!symbol.is_null(), "{}", sdl2::get_error());
                    let run = std::mem::transmute::<*mut c_void, Run>(symbol);
                    let result = run(
                        policy.as_ptr(),
                        streaming_sdk_start,
                        streaming_sdk_call,
                        streaming_sdk_stop,
                    );
                    sdl2::sys::SDL_UnloadObject(library);
                    assert_eq!(result, 0, "pacing_host.c line or setup error");
                    eprintln!(
                        "PASS private callback table, proposals, graph, settings, reset and reopen"
                    );
                }
                let mut hello = [0x5652_5205u32, 0, 4, 4, 0, 0, 0x5652_5205];
                let call = |worker, src: &[u32; 7], dst: &mut [u32; 7]| {
                    streaming_sdk_call(
                        worker,
                        src.as_ptr().cast(),
                        size_of_val(src),
                        dst.as_mut_ptr().cast(),
                        size_of_val(dst),
                    )
                };
                let worker = streaming_sdk_start(role, path);
                assert!(!worker.is_null());
                let mut dst = [0; 7];
                assert_eq!(call(worker, &hello, &mut dst), 0);
                assert_eq!(dst, hello);
                if std::env::var_os("STREAMING_TEST_PACING_FAULT").is_none() {
                    authority::rotate();
                }
                let mut untouched = [77; 7];
                let began = Instant::now();
                assert_eq!(call(worker, &hello, &mut untouched), -1);
                let elapsed = began.elapsed();
                assert!(elapsed < Duration::from_secs(2));
                if std::env::var("STREAMING_TEST_PACING_FAULT").as_deref() == Ok("TIMEOUT") {
                    assert!(elapsed >= Duration::from_millis(450));
                    eprintln!("PASS stalled provider retired in {elapsed:?}");
                }
                assert_eq!(call(worker, &hello, &mut untouched), -1);
                assert_eq!(untouched, [77; 7]);
                streaming_sdk_stop(worker);
                let next = streaming_sdk_start(role, path);
                assert!(!next.is_null());
                assert_eq!(call(next, &hello, &mut dst), 0);
                hello[4] = 1024 + 1;
                assert_eq!(call(next, &hello, &mut untouched), -1);
                assert_eq!(untouched, [77; 7]);
                streaming_sdk_stop(next);
            }
            eprintln!(
                "PASS denied role, discarded stale or faulty reply, fresh activation and bounded request"
            );
            Ok(())
        })
    }
}
