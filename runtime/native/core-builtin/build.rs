// Link the stock timing policies into the only executable admitted to the
// shared sandbox. No package-supplied library or executable joins this image.
fn main() {
    if std::env::var_os("CARGO_FEATURE_WORKER_IMAGE").is_none() {
        return;
    }
    for source in [
        "../../../modules/client/core-vrr",
        "../../../modules/client/core-repair",
        "../../../modules/client/qt-vrr",
        "../../../modules/client/pacing.cpp",
    ] {
        println!("cargo:rerun-if-changed={source}");
    }
    for entry in std::fs::read_dir("../../../modules/client")
        .unwrap()
        .flatten()
    {
        if entry.path().extension().is_some_and(|ext| ext == "h") {
            println!("cargo:rerun-if-changed={}", entry.path().display());
        }
    }
    let mut timing = cc::Build::new();
    timing
        .flag_if_supported("-Wno-missing-field-initializers")
        .cpp(true)
        .std("c++17")
        .define("STREAMING_EMBEDDED", None)
        .file("../../../modules/client/core-vrr/worker.cpp")
        .file("../../../modules/client/core-vrr/plugin.cpp")
        .file("../../../modules/client/pacing.cpp")
        .file("../../../modules/client/qt-vrr/app/streaming/video/ffmpeg-renderers/pacer/vrr/vrrtimingcontroller.cpp");
    for pkg in ["libavutil", "sdl2"] {
        timing.includes(
            pkg_config::Config::new()
                .cargo_metadata(false)
                .probe(pkg)
                .expect("timing headers")
                .include_paths,
        );
    }
    let windows_gnu = std::env::var("TARGET").unwrap().contains("windows-gnu");
    if windows_gnu {
        // The SDK launches the single embedded image without the viewer's
        // DLL search path. Bind the C++ runtime before the system libraries.
        timing
            .cpp_link_stdlib("stdc++")
            .cpp_link_stdlib_static(true);
    }
    timing.compile("core_vrr");
    cc::Build::new()
        .define("STREAMING_EMBEDDED", None)
        .file("../../../modules/client/core-repair/worker.c")
        .compile("core_repair");
    if std::env::var("CARGO_CFG_TARGET_OS").unwrap() == "linux" || windows_gnu {
        // A wrapper can use the ordinary sibling core.vrr.so ABI in its own
        // sandbox. Build the same policy with the worker's timestamp-only
        // frame deleter, so no FFmpeg, SDL, device or display grants are needed.
        let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
        // Cargo may put the hash beside or below the crate name in build/.
        let release = out
            .ancestors()
            .find(|path| path.ends_with("build"))
            .and_then(|path| path.parent())
            .expect("Cargo profile output directory");
        let mut link = timing.get_compiler().to_command();
        link.args(["-shared", "-Wl,-u,streaming_get_pacing_v1", "-o"])
            .arg(release.join(if windows_gnu {
                "core.vrr.dll"
            } else {
                "core.vrr.so"
            }))
            .arg(out.join("libcore_vrr.a"));
        if windows_gnu {
            link.arg(out.join("libcore_repair.a")).args([
                "-static",
                "-static-libgcc",
                "-static-libstdc++",
                "-lwinpthread",
            ]);
        } else {
            link.args(["-Wl,-z,defs", "-ldl"]);
            println!("cargo:rustc-link-lib=dl");
            println!("cargo:rustc-link-arg=-Wl,--export-dynamic-symbol=SDL_GetCurrentVideoDriver");
        }
        let status = link.status().expect("build sandbox pacing dependency");
        assert!(status.success(), "could not build sandbox core.vrr");
    }
    if windows_gnu {
        println!("cargo:rustc-link-lib=static:-bundle=winpthread");
    }
}
