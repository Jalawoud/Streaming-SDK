//! Exercise the stock policy through the embedded dispatcher, including
//! batched events. The native object comes from the same Cargo build.
use super::*;
use crate::plugins::authority;
use std::ffi::{CString, c_char};

type Resolve = unsafe extern "C" fn(*mut c_void, *const c_char) -> *mut c_void;
type Panel = unsafe extern "C" fn(
    *const c_void,
    *mut c_void,
    u64,
    *mut c_char,
    usize,
    i32,
    *mut c_void,
) -> i32;
type Replay = unsafe extern "C" fn(*mut c_void, Resolve, Option<Panel>, *mut u64, usize) -> i32;
#[cfg(windows)]
unsafe extern "C" {
    fn streaming_sdk_start(owner: *const c_char, path: *const c_void) -> *mut c_void;
    fn streaming_sdk_call(
        worker: *mut c_void,
        request: *const c_void,
        len: usize,
        output: *mut c_void,
        cap: usize,
    ) -> i32;
    fn streaming_sdk_stop(worker: *mut c_void);
    fn streaming_pacing_bind_batch(batch: *mut c_void, api: *const c_void, policy: *mut c_void);
    fn streaming_pacing_panel(
        api: *const c_void,
        policy: *mut c_void,
        now: u64,
        text: *mut c_char,
        size: usize,
        graph: i32,
        out: *mut c_void,
    ) -> i32;
}

#[cfg(windows)]
pub(super) fn independent_panel(library: *mut c_void, api: *const c_void) {
    type Bind = unsafe extern "C" fn(*mut c_void, *const c_void, *mut c_void);
    type Run = unsafe extern "C" fn(*const c_void, Panel, Bind) -> i32;
    // SAFETY: the test owns the live pacing stack and its trusted consumer
    // for this synchronous check. Only the policy itself runs in a worker.
    let rc = unsafe {
        let symbol = sdl2::sys::SDL_LoadFunction(library, c"exercise_independent_panel".as_ptr());
        assert!(!symbol.is_null(), "{}", sdl2::get_error());
        let run = std::mem::transmute::<*mut c_void, Run>(symbol);
        run(api, streaming_pacing_panel, streaming_pacing_bind_batch)
    };
    assert_eq!(rc, 0, "independent pacing_host.c panel line {rc}");
    eprintln!(
        "independent panel, timing refresh, graph retention and stock repair pairing denial passed"
    );
}

#[cfg(windows)]
fn batch(library: *mut c_void, module: *mut c_void, root: &Path, paired: bool) -> i32 {
    use std::os::windows::ffi::OsStrExt;
    #[repr(C)]
    struct Calls {
        start: unsafe extern "C" fn(*const c_char, *const c_void) -> *mut c_void,
        call: unsafe extern "C" fn(*mut c_void, *const c_void, usize, *mut c_void, usize) -> i32,
        stop: unsafe extern "C" fn(*mut c_void),
        bind: unsafe extern "C" fn(*mut c_void, *const c_void, *mut c_void),
        expect_pairing: u32,
    }
    type Run =
        unsafe extern "C" fn(*mut c_void, Resolve, *const Calls, *const c_void, *mut u32) -> i32;
    // The embedded stock dispatcher checks the role name and command scope.
    // This path selects the role. No repair DLL or graphics device is opened.
    let role: Vec<u16> = root
        .join("core.video-repair.fsr3.dll")
        .as_os_str()
        .encode_wide()
        .chain([0])
        .collect();
    let calls = Calls {
        start: streaming_sdk_start,
        call: streaming_sdk_call,
        stop: streaming_sdk_stop,
        bind: streaming_pacing_bind_batch,
        expect_pairing: u32::from(paired),
    };
    let mut counts = [0; 3];
    // SAFETY: stock_pacing.c is our own test consumer. The session and
    // both role handles stay live until the last synchronous callback.
    let rc = unsafe {
        let symbol = sdl2::sys::SDL_LoadFunction(library, c"exercise_stock_batch".as_ptr());
        assert!(!symbol.is_null(), "{}", sdl2::get_error());
        let run = std::mem::transmute::<*mut c_void, Run>(symbol);
        run(
            module,
            streaming_pacing_broker_symbol,
            &calls,
            role.as_ptr().cast(),
            counts.as_mut_ptr(),
        )
    };
    if rc == 0 {
        assert_eq!(counts[0], if paired { 142 } else { 0 });
        let path = if paired {
            "stock PlanRepair"
        } else {
            "separate signed-role planning"
        };
        eprintln!(
            "{path} matched separate worker requests for 144 frames, {} paired, {} proposals, {} repairs",
            counts[0], counts[1], counts[2]
        );
    }
    rc
}

#[test]
#[ignore = "requires real stock SDK User workers and a C compiler; run alone"]
fn isolated_stock_pacing() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    let path = root.join(format!("core.vrr.{EXT}"));
    fs::write(&path, include_bytes!(env!("STREAMING_VRR_BRIDGE")))?;
    compile(&root, "native/tests/stock_pacing.c", "consumer")?;
    let harness = root.join(format!("consumer.{EXT}"));
    let consumer = CString::new(harness.as_os_str().as_encoded_bytes())?;
    let native = CString::new(path.as_os_str().as_encoded_bytes())?;
    let mut reference = [0; 1074];
    let mut observed = [0; 1074];

    // SAFETY: both libraries were built from the SDK's own sources. Only
    // the test consumer is kept across the two executions.
    let (library, run) = unsafe {
        let library = sdl2::sys::SDL_LoadObject(consumer.as_ptr());
        assert!(!library.is_null(), "{}", sdl2::get_error());
        let symbol = sdl2::sys::SDL_LoadFunction(library, c"exercise_stock".as_ptr());
        assert!(!symbol.is_null(), "{}", sdl2::get_error());
        let replay = std::mem::transmute::<*mut c_void, Replay>(symbol);
        let module = sdl2::sys::SDL_LoadObject(native.as_ptr());
        assert!(!module.is_null(), "{}", sdl2::get_error());
        let rc = replay(
            module,
            sdl2::sys::SDL_LoadFunction,
            None,
            reference.as_mut_ptr(),
            reference.len(),
        );
        sdl2::sys::SDL_UnloadObject(module);
        assert_eq!(rc, 0, "native stock_pacing.c line {rc}");
        (library, replay)
    };
    authority::test_in_worker(|| -> Result<()> {
        let _scope = authority::playback(false, false)?;
        assert!(authority::isolated());
        // Determine the expected policy topology independently of the
        // broker result. Either signed role requires two processes, even
        // when the two verified images and version numbers are identical.
        #[cfg(windows)]
        let paired = {
            let selected = |owner: &str| -> Result<Option<String>> {
                let pin = crate::plugins::manager()
                    .workers()
                    .find(|role| role.owner == owner)
                    .ok_or("unregistered stock planning role")?
                    .selected()?;
                Ok(pin.map(|(version, _)| version))
            };
            let pacing = selected("core.vrr")?;
            let repair = selected("core.video-repair.fsr3")?;
            eprintln!(
                "stock selection core.vrr={} core.video-repair.fsr3={}",
                pacing.as_deref().unwrap_or("embedded"),
                repair.as_deref().unwrap_or("embedded")
            );
            pacing.is_none() && repair.is_none()
        };
        #[cfg(target_os = "linux")]
        let name = native.as_ptr().cast();
        #[cfg(windows)]
        let wide = {
            use std::os::windows::ffi::OsStrExt;
            path.as_os_str()
                .encode_wide()
                .chain([0])
                .collect::<Vec<_>>()
        };
        #[cfg(windows)]
        let name = wide.as_ptr().cast();
        #[cfg(windows)]
        let panel = Some(streaming_pacing_panel as Panel);
        #[cfg(target_os = "linux")]
        let panel = None;
        // SAFETY: use the viewer's real broker, no native fallback. The
        // active playback scope encloses every borrowed symbol and session.
        unsafe {
            let module = streaming_pacing_broker_load(name);
            assert!(!module.is_null(), "stock pacing worker did not start");
            let rc = run(
                module,
                streaming_pacing_broker_symbol,
                panel,
                observed.as_mut_ptr(),
                observed.len(),
            );
            #[cfg(windows)]
            let rc = if rc == 0 {
                batch(library, module, &root, paired)
            } else {
                rc
            };
            streaming_pacing_broker_unload(module);
            assert_eq!(rc, 0, "isolated stock_pacing.c line {rc}");
        }
        Ok(())
    })?;
    // SAFETY: the consumer has closed both test sessions.
    unsafe { sdl2::sys::SDL_UnloadObject(library) };
    for (i, (&expected, &actual)) in reference.iter().zip(&observed).enumerate() {
        assert_eq!(actual, expected, "stock pacing result {i}");
    }
    eprintln!(
        "stock native and isolated matched 240 frames, {} plans, {} measured intervals, {} displays, {} us median capture, {} graph labels, {} lines, {} px stroke",
        observed[960],
        observed[965],
        observed[973],
        observed[972],
        observed[974],
        observed[975],
        observed[976]
    );
    eprintln!(
        "all eight capture endpoints, presentation bounds, repair comparison and GPU service recovery checked"
    );
    #[cfg(target_os = "linux")]
    eprintln!("all eight playout variants matched 12 steps through RTP wrap");
    #[cfg(windows)]
    eprintln!("batched panel matched native counters, capture and graph");
    Ok(())
}
