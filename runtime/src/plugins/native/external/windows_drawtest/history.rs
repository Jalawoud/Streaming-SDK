//! Legacy D3D11 borrowed surfaces require a graphics-capable worker. On an
//! invisible station prove that the same library can supply CPU pixels while
//! its graphics-only role is refused. The host never changes window stations.
use super::super::super::{
    Factories, Mode, Profile, Result, Slot, VideoDraw, VideoSource,
    draw::{D3D11, EffectFn, LayerFn, SourceFn},
};
use std::{ffi::c_void, fs, path::Path, process::Command, ptr::NonNull};

type Handle = *mut c_void;
unsafe extern "C" {
    fn streaming_test_callback_device(hardware: i32) -> Handle;
    fn streaming_test_callback_close(device: Handle);
    fn streaming_test_callback_source(source: Handle, read: SourceFn, headless: i32) -> i32;
    fn streaming_test_callback_pixels(
        device: Handle,
        draw: Handle,
        effect: EffectFn,
        layer: LayerFn,
        source: Handle,
        read: SourceFn,
        ten: i32,
    ) -> i32;
}
struct Device(NonNull<c_void>);
impl Drop for Device {
    fn drop(&mut self) {
        // SAFETY: the draw and source instances have already been retired.
        unsafe { streaming_test_callback_close(self.0.as_ptr()) };
    }
}

fn load<R>(root: &Path, slot: Slot, sandbox: bool) -> Result<Factories<R>> {
    if sandbox {
        Factories::isolated_fixture(slot, root)
    } else {
        Factories::load(slot, slot.arranged(root, &[])?)
    }
}

const DRAW: &str = "core.video-draw.dxhistory";
const SOURCE: &str = "core.video-source.dxhistory";

#[test]
#[ignore = "requires a GNU Windows build, D3D11 and explicit hardware or software selection"]
fn isolated_d3d11_callback_history() -> Result<()> {
    let hardware = std::env::var_os("STREAMING_REQUIRE_HARDWARE").is_some();
    let software = std::env::var_os("STREAMING_REQUIRE_SOFTWARE").is_some();
    assert_ne!(hardware, software, "select exactly one driver");
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    let image = root.join(format!("{DRAW}.dll"));
    assert!(
        Command::new(std::env::var_os("CC").unwrap_or_else(|| "gcc".into()))
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .args([
                "-std=c11",
                "-Wall",
                "-Wextra",
                "-Werror",
                "-shared",
                "-static-libgcc",
                "-I../client/include",
                "native/tests/draw_d3d11_history.c",
                "-o"
            ])
            .arg(&image)
            .status()?
            .success()
    );
    fs::copy(&image, root.join(format!("{SOURCE}.dll")))?;
    fs::write(
        root.join("video-draw.dxhistory.json"),
        r#"{"id":"core.video-draw.dxhistory","contract":"video-draw/1","name":"D3D11 history","claims":["picture.effect","picture.view"]}"#,
    )?;
    fs::write(
        root.join("video-source.dxhistory.json"),
        r#"{"id":"core.video-source.dxhistory","contract":"video-source/1","name":"White source"}"#,
    )?;
    let digest = openssl::sha::sha256(&fs::read(&image)?);
    eprintln!(
        "D3D11 draw/source SHA256 {}",
        digest
            .iter()
            .map(|v| format!("{v:02x}"))
            .collect::<String>()
    );
    // SAFETY: this creates only an offscreen D3D11 device. Never retries
    // under a different driver and never opens a window or swap chain.
    let dev = Device(
        NonNull::new(unsafe { streaming_test_callback_device(i32::from(hardware)) })
            .ok_or("requested D3D11 adapter unavailable")?,
    );
    let mode = Mode {
        width: 64,
        height: 64,
        fps: 60,
    };
    for sandbox in [false, true] {
        let headless = sandbox && crate::plugins::external::headless();
        let mut sources = load::<VideoSource>(root, Slot::VideoSource, sandbox)?.source(
            mode,
            Profile::H264,
            dev.0,
            D3D11,
        )?;
        assert_eq!(sources.running().count(), 1);
        let (src, read) = sources[0].callback();
        // Use -1 for the direct SRV, 0 for its worker copy and 1 for CPU-only.
        // SAFETY: the C helper polls this callback on the owning thread
        // while both the source and its device remain alive.
        let source_mode = if sandbox { i32::from(headless) } else { -1 };
        let line = unsafe { streaming_test_callback_source(src, read, source_mode) };
        assert_eq!(line, 0, "source check failed at dxgi_callbacks.h:{line}");
        if headless {
            let error = super::bridge(DRAW, "video-draw/1", &image)
                .err()
                .ok_or("graphics callback accepted by no-UI dispatcher")?;
            assert_eq!(
                error.to_string(),
                format!("isolated media preflight failed for {DRAW} (video-draw/1)")
            );
            eprintln!(
                "SDK User noninteractive station: CPU source verified, raw D3D11 preflight refused. No interactive worker result."
            );
            continue;
        }
        let mut draws = load::<VideoDraw>(root, Slot::VideoDraw, sandbox)?.draw(
            mode,
            Profile::H264,
            dev.0,
            D3D11,
        )?;
        let (i, effect, flags) = draws.effect().ok_or("missing D3D11 picture callback")?;
        let (j, layer) = draws.layers().next().ok_or("missing D3D11 layer")?;
        assert_eq!((i, j, flags, draws[j].wants_picture()), (0, 0, 6144, 2048));
        let view = draws.viewport().expect("valid crop");
        assert_eq!(view.source, [0.25, 0.25, 0.5, 0.5]);
        assert_eq!(view.destination, [0., 0., 1., 1.]);
        assert!(draws[i].can_redraw());
        for (now, expected) in [(33333, false), (33334, true), (33335, false)] {
            assert_eq!(draws[i].redraw(now)?, expected);
        }
        eprintln!(
            "sandbox={sandbox} D3D11 viewport source 0.25,0.25,0.5,0.5 and idle redraw false,true,false"
        );
        for ten in [0, 1] {
            // SAFETY: the production C compositor consumes these two exact
            // tables synchronously. No pointer is retained after the call.
            let line = unsafe {
                streaming_test_callback_pixels(
                    dev.0.as_ptr(),
                    draws[i].context(),
                    effect,
                    layer,
                    src,
                    read,
                    ten,
                )
            };
            assert_eq!(
                line, 0,
                "sandbox={sandbox} compositor failed at dxgi_callbacks.h:{line}"
            );
        }
        eprintln!(
            "sandbox={sandbox} D3D11 callback history and layer flags checked on RGB8 and RGB10"
        );
    }
    Ok(())
}
