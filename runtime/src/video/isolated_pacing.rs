//! Resolve a static pacing continuation before playback, using the very
//! same two package libraries in both modes. No display or timing hardware.
use super::*;
use crate::plugins::packaged::Slot;
use std::{fs, path::Path, ptr, time::Instant};

const BASE: &str = "core.vrr.example";
const FRONT: &str = "core.vrr.cushion";
const EXT: &str = if cfg!(windows) { "dll" } else { "so" };

#[cfg(any(target_os = "linux", all(windows, target_env = "gnu")))]
#[path = "stock_pacing.rs"]
mod stock;

fn compile(root: &Path, file: &str, id: &str) -> Result<()> {
    let mut build = crate::fixture_compiler()?;
    build.current_dir(env!("CARGO_MANIFEST_DIR")).args([
        "-std=c11",
        "-Wall",
        "-Wextra",
        "-Werror",
        "-shared",
        "-Inative",
        "-I../client/include",
        "-DSTREAMING_TEST_PROPOSALS",
    ]);
    if cfg!(windows) {
        build.arg("-static-libgcc");
    } else {
        build.arg("-fPIC");
    }
    assert!(
        build
            .arg(file)
            .arg("-o")
            .arg(root.join(format!("{id}.{EXT}")))
            .status()?
            .success()
    );
    Ok(())
}

#[repr(C)]
struct Proposal {
    size: u32,
    flags: u32,
    target: u64,
    period: u32,
    intended: u32,
}
type Open = extern "C" fn(i32, i32, i32, i32, i32, i32, *const i32) -> *mut c_void;
type Plan = extern "C" fn(*mut c_void, *const c_void, u64, u64, *mut i32) -> u64;
type With = extern "C" fn(*mut c_void, *const c_void, u64, u64, *mut i32, *const Proposal) -> u64;
type Close = extern "C" fn(*mut c_void);

#[test]
#[ignore = "requires a C compiler and real SDK User isolation; run alone"]
fn isolated_pacing_callbacks() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    let src = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut binding: serde_json::Value = serde_json::from_slice(&fs::read(
        src.join("../modules/client/core-vrr/video-pacing.json"),
    )?)?;
    binding["id"] = BASE.into();
    fs::write(
        root.join("video-pacing.json"),
        serde_json::to_vec(&binding)?,
    )?;
    #[cfg(target_os = "linux")]
    compile(root, "native/tests/pacing_playout.c", BASE)?;
    #[cfg(not(target_os = "linux"))]
    compile(root, "native/tests/pacing_callbacks.c", BASE)?;
    compile(root, "native/tests/pacing_host.c", "harness")?;
    let selection = Slot::Pacing.arranged(root, &[])?;
    let file = root.join(format!("harness.{EXT}"));
    let name = std::ffi::CString::new(file.as_os_str().as_encoded_bytes())?;
    type Run = unsafe extern "C" fn(*const c_void, i32) -> i32;
    // SAFETY: only the test consumer built from pacing_host.c is loaded
    // here. Pass the public table and the expected broker mode.
    let (library, run) = unsafe {
        let library = sdl2::sys::SDL_LoadObject(name.as_ptr());
        assert!(!library.is_null(), "{}", sdl2::get_error());
        let symbol = sdl2::sys::SDL_LoadFunction(library, c"exercise_pacing".as_ptr());
        assert!(!symbol.is_null(), "{}", sdl2::get_error());
        (library, std::mem::transmute::<*mut c_void, Run>(symbol))
    };
    for isolated in [true, false] {
        // SAFETY: native mode loads our own independent C fixture. The
        // driver closes both instances while the stack is still pinned.
        let result = unsafe {
            let stack = Stack::load_adjusted(
                &selection,
                isolated.then_some(&EXTERNAL_BROKER),
                isolated.then_some(&ADJUSTMENTS),
            )?;
            assert_eq!(stack.running(), [BASE]);
            #[cfg(target_os = "linux")]
            {
                use std::ffi::c_char;
                unsafe extern "C" {
                    fn ml_pacing_lookup(stack: *mut c_void, name: *const c_char) -> *mut c_void;
                }
                type Lookup = unsafe extern "C" fn(*mut c_void, *const c_char) -> *mut c_void;
                type Playout = unsafe extern "C" fn(*mut c_void, Lookup, i32) -> i32;
                let symbol = sdl2::sys::SDL_LoadFunction(library, c"exercise_playout".as_ptr());
                assert!(!symbol.is_null(), "{}", sdl2::get_error());
                let playout = std::mem::transmute::<*mut c_void, Playout>(symbol);
                let rc = playout(stack.stack(), ml_pacing_lookup, i32::from(isolated));
                assert_eq!(
                    rc, 0,
                    "pacing_host.c playout line {rc}, isolated={isolated}"
                );
                eprintln!(
                    "isolated={isolated}: 8 independent playout variants through RTP wrap and bounded release passed"
                );
            }
            let rc = run(stack.table(), i32::from(isolated));
            #[cfg(all(windows, target_env = "gnu"))]
            if rc == 0 && isolated {
                stock::independent_panel(library, stack.table());
            }
            rc
        };
        assert_eq!(
            result, 0,
            "pacing_host.c line {result}, isolated={isolated}"
        );
        eprintln!(
            "isolated={isolated}: all 28 pacing callbacks, clock sample, label and line passed, 8 capture endpoints, 5 open flags, 10 detail flags, wrap and API clock checked"
        );
    }
    // SAFETY: no callbacks from the test consumer remain.
    unsafe { sdl2::sys::SDL_UnloadObject(library) };
    Ok(())
}

fn replay(selection: &Arranged, isolated: bool, wrapper: bool, expected_delay: u64) -> Result<()> {
    // SAFETY: only this test's own C fixtures enter native mode.
    let mut stack = unsafe {
        Stack::load_adjusted(
            selection,
            isolated.then_some(&EXTERNAL_BROKER),
            isolated.then_some(&ADJUSTMENTS),
        )?
    };
    let api: *const *const c_void = stack.table().cast();
    assert!(stack.supports_proposals());
    // SAFETY: StreamingPacingV1 starts with one header word; its required
    // callbacks and plan_with_proposal have just been checked by the loader.
    let (open, close, plan, proposal) = unsafe {
        (
            std::mem::transmute::<*const c_void, Open>(*api.add(1)),
            std::mem::transmute::<*const c_void, Close>(*api.add(2)),
            std::mem::transmute::<*const c_void, Plan>(*api.add(4)),
            std::mem::transmute::<*const c_void, With>(*api.add(17)),
        )
    };
    let policy = open(60, 60, 1, 1, 1, 0, ptr::null());
    assert!(!policy.is_null());
    stack.check("");
    assert_eq!(
        stack.running(),
        if expected_delay > 0 {
            vec![FRONT, BASE]
        } else {
            vec![BASE]
        }
    );
    let plan = |decoded, now| plan(policy, ptr::null(), decoded, now, &mut 0);
    let t = Proposal {
        size: size_of::<Proposal>() as u32,
        flags: 1,
        target: 122,
        period: 16667,
        intended: 0,
    };
    assert_eq!(proposal(policy, ptr::null(), 90, 100, &mut 0, &t), 122);
    assert_eq!(plan(0, 100), 0);
    if isolated {
        assert_eq!(plan(1, 100), 40099);
    }
    let mut elapsed = Vec::new();
    for i in 1..=400 {
        let now = 100 + i * 16667;
        let start = Instant::now();
        let due = plan(now - 10, now);
        elapsed.push(start.elapsed().as_nanos());
        assert_eq!(due, now + 5 + expected_delay);
    }
    elapsed.sort_unstable();
    eprintln!(
        "isolated={isolated}, wrapper={wrapper}, delay={expected_delay}us: 400 plans p50={}ns p95={}ns",
        elapsed[200], elapsed[380]
    );
    close(policy);
    Ok(())
}

#[test]
#[ignore = "requires a C compiler and real SDK User isolation; run alone"]
fn isolated_pacing_adjustment() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    let src = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut binding: serde_json::Value = serde_json::from_slice(&fs::read(
        src.join("../modules/client/core-vrr/video-pacing.json"),
    )?)?;
    binding["id"] = BASE.into();
    binding["claims"]["video-pacing"] = "stackable".into();
    fs::write(
        root.join("video-pacing.json"),
        serde_json::to_vec(&binding)?,
    )?;
    compile(root, "native/tests/pacing_behind.c", BASE)?;
    let single = Slot::Pacing.arranged(root, &[])?;
    assert_eq!(single.plugins.len(), 1);
    for isolated in [false, true] {
        replay(&single, isolated, false, 0)?;
    }
    compile(root, "../client/examples/pacing/cushion.c", FRONT)?;
    fs::copy(
        src.join("../client/examples/pacing/video-pacing.cushion.json"),
        root.join("video-pacing.cushion.json"),
    )?;
    let mut joint = Slot::Pacing.arranged(root, &[])?;
    assert_eq!(joint.plugins.len(), 2);
    assert_eq!(joint.plugins[0].provider.id(), FRONT);
    for isolated in [false, true] {
        replay(&joint, isolated, true, 1000)?;
    }
    joint.plugins[0]
        .config
        .insert("cushion_us".into(), 2375.into());
    for isolated in [false, true] {
        replay(&joint, isolated, true, 2375)?;
    }
    // A broken optional layer drops out. Its base retains the original timing.
    fs::write(root.join(format!("{FRONT}.{EXT}")), b"invalid")?;
    replay(&joint, true, true, 0)?;
    Ok(())
}
