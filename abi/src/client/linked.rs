//! Process-wide player callbacks. Static entry points own no foreign state.
//! Each successful open retains the player's peer until the matching close.
use super::*;
use std::panic::{AssertUnwindSafe, catch_unwind};
use streaming_plugins::native::{Context, FrameMeta, Open, Table};

#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub(super) struct Linked {
    filter: bool,
    renderer: bool,
}

static PEER: OnceLock<Weak<Peer>> = OnceLock::new();
const FILTER: &str = r#"{"id":"core.video-filter.abi","name":"Application filter","contract":"video-filter/1","version":"1.0.0"}"#;
const RENDERER: &str = r#"{"id":"core.video-render.abi","name":"Application renderer","contract":"video-render/1","version":"1.0.0"}"#;

impl Linked {
    pub(super) fn prepare(&self, peer: Option<&Peer>) -> Result<Option<Arc<Peer>>> {
        if !self.filter && !self.renderer {
            return Ok(None);
        }
        let p = peer.ok_or_else(|| Error::invalid("linked media requires a peer"))?;
        Ok(Some(Arc::new(p.clone())))
    }
    pub(super) fn register(
        &self,
        manager: &mut streaming_client::PluginManager,
        peer: Option<&Arc<Peer>>,
    ) -> streaming_client::Result<()> {
        if let Some(p) = peer {
            // SAFETY: immutable process-lifetime tables. On player drop future
            // opens fail, existing contexts keep their own peer alive.
            unsafe {
                if self.filter {
                    manager.register_media(FILTER, filter_entry)?;
                }
                if self.renderer {
                    manager.register_media(RENDERER, render_entry)?;
                }
            }
            PEER.set(Arc::downgrade(p))
                .map_err(|_| "linked player already installed")?;
        }
        Ok(())
    }
}

struct Instance {
    peer: Arc<Peer>,
    close: &'static str,
}

unsafe extern "C" fn start<const FILTER: bool>(options: *const Open) -> Context {
    catch_unwind(AssertUnwindSafe(||{
        // SAFETY: player supplies the common Open prefix until return.
        let request=unsafe{options.as_ref()}?;
        let peer=PEER.get()?.upgrade()?;
        let args=json(object!({"width":request.width,"height":request.height,"fps":request.fps,"format":request.format,"flags":request.flags})).ok()?;
        let (open,close)=if FILTER {("client.filter.open","client.filter.close")}else{("client.renderer.open","client.renderer.close")};
        peer.invoke(open,&args).ok()?;
        Some(Box::into_raw(Box::new(Instance{peer,close})).cast())
    })).ok().flatten().unwrap_or(std::ptr::null_mut())
}

unsafe extern "C" fn close(context: Context) {
    if context.is_null() {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: the player returns each successful start exactly once.
        let instance = unsafe { Box::from_raw(context.cast::<Instance>()) };
        let _ = instance.peer.invoke(instance.close, &[]);
    }));
}

unsafe extern "C" fn filter(
    context: Context,
    data: *mut u8,
    len: usize,
    _: *const FrameMeta,
) -> i32 {
    if context.is_null() || data.is_null() || len > isize::MAX as usize {
        return -1;
    }
    catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: the media contract lends a writable frame and a live instance.
        let (instance, frame) = unsafe {
            (
                &*context.cast::<Instance>(),
                std::slice::from_raw_parts_mut(data, len),
            )
        };
        match instance.peer.invoke("client.filter.frame", frame) {
            Ok(reply) if reply.is_empty() => 0,
            Ok(reply) if reply.len() == len => {
                frame.copy_from_slice(&reply);
                0
            }
            _ => -1,
        }
    }))
    .unwrap_or(-1)
}

unsafe extern "C" fn render(
    context: Context,
    data: *const u8,
    len: usize,
    _: *const FrameMeta,
    _: u64,
    _: u32,
) -> i32 {
    if context.is_null() || data.is_null() || len > isize::MAX as usize {
        return -1;
    }
    catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: the media contract lends a readable frame and a live instance.
        let (instance, frame) = unsafe {
            (
                &*context.cast::<Instance>(),
                std::slice::from_raw_parts(data, len),
            )
        };
        if instance.peer.invoke("client.renderer.frame", frame).is_ok() {
            0
        } else {
            -1
        }
    }))
    .unwrap_or(-1)
}

struct Static(Table);
// SAFETY: all pointers refer to immutable static strings or functions.
unsafe impl Sync for Static {}
unsafe extern "C" fn filter_entry() -> *const Table {
    static TABLE: Static = Static(Table {
        version: 1,
        size: size_of::<Table>() as u32,
        id: c"core.video-filter.abi".as_ptr(),
        contract: c"video-filter/1".as_ptr(),
        open: Some(start::<true>),
        close: Some(close),
        filter: Some(filter),
        // SAFETY: remaining fields are flags or optional function pointers.
        ..unsafe { std::mem::zeroed() }
    });
    &TABLE.0
}
unsafe extern "C" fn render_entry() -> *const Table {
    static TABLE: Static = Static(Table {
        version: 1,
        size: size_of::<Table>() as u32,
        id: c"core.video-render.abi".as_ptr(),
        contract: c"video-render/1".as_ptr(),
        open: Some(start::<false>),
        close: Some(close),
        submit: Some(render),
        // SAFETY: remaining fields are flags or optional function pointers.
        ..unsafe { std::mem::zeroed() }
    });
    &TABLE.0
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos", windows)))]
#[test]
fn linked_frame_round_trip() {
    use std::sync::atomic::AtomicUsize;
    const WORKER: &str = "STREAMING_ABI_LINKED_FRAME_TEST";
    if std::env::var_os(WORKER).is_none() {
        let result = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "client::linked::linked_frame_round_trip",
                "--nocapture",
            ])
            .env(WORKER, "1")
            .env("SDL_VIDEODRIVER", "dummy")
            .env_remove("STREAMING_MODULES")
            .env_remove("STREAMING_MODULAR_CLIENT")
            .status()
            .unwrap();
        assert!(result.success());
        return;
    }
    let root = std::env::temp_dir().join(format!(
        "streaming-client-frame-test-{}",
        std::process::id()
    ));
    std::fs::create_dir(&root).unwrap();
    let config=json(object!({"name":"ABI viewer","id":"org.example.abi","private_data":root,"bundled_plugins":root,
        "linked":{"filter":true,"renderer":true}})).unwrap();
    let counts = Arc::new([const { AtomicUsize::new(0) }; 4]);
    let track = Arc::clone(&counts);
    let peer = Peer::new(move |method, input| {
        let bump = |i: usize| track[i].fetch_add(1, Ordering::Relaxed);
        match method {
            "client.filter.open" | "client.renderer.open" => {
                bump(0);
            }
            "client.filter.frame" if input.len() == 1280 * 720 * 3 / 2 => {
                let mut frame = input.to_vec();
                frame[0] = 128 + bump(1) as u8;
                return Ok(frame);
            }
            "client.renderer.frame" if input.len() == 1280 * 720 * 3 / 2 => {
                if input[0] != 128 + bump(2) as u8 {
                    return Err(Error::failed("missing filtered pixel"));
                }
            }
            "client.filter.close" | "client.renderer.close" => {
                bump(3);
            }
            _ => return Err(Error::unsupported()),
        }
        Ok(Vec::new())
    });
    let mut player = open(&config, Some(peer)).unwrap();
    player
        .call(
            "fixture_options",
            br#"{"decoder":"software","managed_plugins":true}"#,
        )
        .unwrap();
    player
        .call(
            "play_fixture_bytes",
            include_bytes!("../../../runtime/assets/sweep-720p.h264au"),
        )
        .unwrap();
    drop(player);
    assert_eq!(
        counts
            .each_ref()
            .map(|counter| counter.load(Ordering::Relaxed)),
        [2, 60, 60, 2]
    );
    assert_eq!(Arc::strong_count(&counts), 1);
    std::fs::remove_dir_all(root).unwrap();
}
