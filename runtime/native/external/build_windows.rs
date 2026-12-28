// Only the AppContainer worker loads the package library. Build its helper
// and SDL adapter separately from the trusted viewer's presentation bridge.
use std::{collections::BTreeSet, fs, path::Path, process::Command};

const SOURCES: [&str; 5] = ["media", "audio", "input", "input_sdl", "draw"];

pub fn build(root: &Path) {
    let sdl = pkg_config::probe_library("sdl2").expect("SDL2 development files");
    let mut cpp = cc::Build::new();
    cpp.cpp(true)
        .std("c++17")
        .define("NOMINMAX", None)
        .define("SDL_MAIN_HANDLED", None)
        .define("_WIN32_WINNT", "0x0A00")
        .define("WINVER", "0x0A00")
        .includes(sdl.include_paths)
        .include("../client/include")
        .include("native");
    let tool = cpp.get_compiler();
    for name in SOURCES {
        cpp.file(format!("native/external/{name}_host.cpp"));
    }
    // A separate archive member pulled only by the Windows draw tests.
    cpp.file("native/tests/external_draw_warp.cpp");
    cpp.compile("streaming_external_media");
    println!("cargo:rustc-link-lib=d3d11");
    println!("cargo:rustc-link-lib=dxguid");

    let mut worker = tool.to_command();
    for name in SOURCES {
        worker.arg(format!("native/external/{name}_worker.cpp"));
    }
    for path in &sdl.link_paths {
        worker.arg("-L").arg(path);
    }
    let import = sdl
        .link_paths
        .iter()
        .map(|p| p.join("libSDL2.dll.a"))
        .find(|p| p.is_file())
        .unwrap_or_else(|| query(&tool, "-print-file-name=libSDL2.dll.a").into());
    assert!(import.is_file(), "SDL2 import library required");
    println!("cargo:rerun-if-changed={}", import.display());
    let image = root.join("media-worker.exe");
    let status = worker
        .arg(&import)
        .args(["-O2", "-static", "-ld3d11", "-ldxguid", "-o"])
        .arg(&image)
        .status()
        .expect("build Windows media worker");
    assert!(status.success(), "could not build Windows media worker");
    println!("cargo:rustc-env=STREAMING_MEDIA_IMAGE={}", image.display());

    // Generate forwarders from the same SDK import library used for the
    // worker, without executing a tool or DLL from the plugin package.
    let symbols = Command::new(query(&tool, "-print-prog-name=nm"))
        .arg("-g")
        .arg(&import)
        .output()
        .expect("read SDL2 import names");
    assert!(symbols.status.success(), "could not read SDL2 import names");
    let text = String::from_utf8(symbols.stdout).expect("SDL2 symbols");
    let exports: BTreeSet<_> = text
        .lines()
        .filter_map(|line| line.split_whitespace().last()?.strip_prefix("__imp_"))
        .filter(|name| {
            name.starts_with("SDL_") && name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
        })
        .collect();
    assert!(
        exports.contains("SDL_JoystickAttachVirtualEx"),
        "SDL 2.24+ required"
    );
    let mut def = String::from("LIBRARY SDL2.dll\nEXPORTS\n");
    for name in exports {
        match name {
            "SDL_AudioInit"
            | "SDL_AudioQuit"
            | "SDL_GetCurrentAudioDriver"
            | "SDL_OpenAudioDevice"
            | "SDL_PauseAudioDevice"
            | "SDL_GetAudioDeviceStatus"
            | "SDL_CloseAudioDevice" => (),
            _ => def.push_str(&format!("  {name}=SDL2_real.{name}\n")),
        }
    }
    let forwarders = root.join("sdl-forwarders.def");
    fs::write(&forwarders, def).expect("write SDL2 forwarders");
    let proxy = root.join("media-sdl.dll");
    let status = tool
        .to_command()
        .args([
            "-O2",
            "-static",
            "-shared",
            "native/external/sdl_audio_windows.cpp",
        ])
        .arg(forwarders)
        .arg("-o")
        .arg(&proxy)
        .status()
        .expect("build Windows virtual audio sink");
    assert!(status.success(), "could not build Windows SDL2 adapter");
    println!(
        "cargo:rustc-env=STREAMING_SDL_PROXY_IMAGE={}",
        proxy.display()
    );
}

fn query(tool: &cc::Tool, arg: &str) -> String {
    let answer = tool.to_command().arg(arg).output().expect("query MinGW");
    assert!(answer.status.success(), "MinGW query failed for {arg}");
    String::from_utf8(answer.stdout)
        .expect("MinGW path")
        .trim()
        .to_owned()
}
