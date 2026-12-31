"""Run the isolated renderer suite from Cocoa's main thread without changing the checkout."""
from pathlib import Path
import os, subprocess, tempfile
root = Path(__file__).resolve().parents[1]
# Make a temporary harness-free test root with the same modules and build
# settings. Cargo's normal libtest launches the graphics test on a child thread.
with tempfile.TemporaryDirectory(dir=root.parent) as tmp:
    project = Path(tmp)
    for item in root.iterdir():
        if item.name not in ("Cargo.toml", "Cargo.lock", "src", "target", ".git"):
            (project / item.name).symlink_to(item)
    (project / "src").mkdir()
    for item in (root / "src").iterdir():
        (project / "src" / item.name).symlink_to(item)
    manifest = project / "Cargo.toml"
    manifest.write_text((root / "Cargo.toml").read_text().split("[workspace]")[0].replace('path = "', 'path = "../runtime/') + "\n[workspace]\n")
    (project / "Cargo.lock").write_bytes((root / "Cargo.lock").read_bytes())
    entry = project / "src/apple_presenter_test.rs"
    with entry.open("x") as out:
        out.write((root / "src/lib.rs").read_text())
        out.write("""
#[link(name="streaming_media_broker", kind="static")]
#[link(name="streaming_metal", kind="static")]
#[link(name="bsm")]
#[link(name="Metal", kind="framework")]
#[link(name="CoreVideo", kind="framework")]
#[link(name="QuartzCore", kind="framework")]
#[link(name="CoreGraphics", kind="framework")]
#[link(name="IOSurface", kind="framework")]
#[link(name="streaming_native", kind="static")]
#[link(name="moonlight_stream_stats", kind="static")]
#[link(name="moonlight_dualsense", kind="static")]
#[link(name="moonlight-common-c", kind="static")]
#[link(name="enet", kind="static")]
#[link(name="OpenGL", kind="framework")]
#[link(name="VideoToolbox", kind="framework")]
#[link(name="Cocoa", kind="framework")]
#[link(name="c++")]
#[link(name="avcodec")]
#[link(name="avutil")]
#[link(name="swscale")]
#[link(name="opus")]
#[link(name="freetype")]
#[allow(unsafe_code)]
unsafe extern "C" {}
fn main() {
    plugins::authority::test_in_worker(|| {
        let _scope = plugins::authority::playback(true, false).unwrap();
        let scaler = std::env::var_os("STREAMING_TEST_OVERLAYS_ONLY").is_none();
        video::drawing::gl::isolated::draw_fixtures(scaler, true).unwrap();
    });
}
""")
    with manifest.open("a") as out:
        out.write('\n[[test]]\nname = "apple_presenter"\npath = "src/apple_presenter_test.rs"\nharness = false\n')
    subprocess.run(["cargo", "test", "--offline", "--manifest-path", manifest, "--test", "apple_presenter"],
                   env=dict(os.environ, SDL_VIDEODRIVER="cocoa"), check=True)
