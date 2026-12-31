// Only the AppContainer worker loads the package library. Build its helper
// and SDL adapter separately from the trusted viewer's presentation bridge.
use std::{collections::BTreeSet, fs, path::Path, process::Command};

const SOURCES: [&str; 7] = [
    "media",
    "audio",
    "input",
    "input_sdl",
    "draw",
    "video",
    "stream",
];

// Keep the two worker export lists and SDL2 facades in lockstep. A
// module-definition file avoids changing SDL's declarations in C++.
const AUDIO: [&str; 7] = [
    "SDL_AudioInit",
    "SDL_AudioQuit",
    "SDL_GetCurrentAudioDriver",
    "SDL_OpenAudioDevice",
    "SDL_PauseAudioDevice",
    "SDL_GetAudioDeviceStatus",
    "SDL_CloseAudioDevice",
];

// Only the interactive helper has SDL virtual controller mirrors.
const CONTROLLER: [&str; 9] = [
    "SDL_GameControllerGetNumTouchpads",
    "SDL_GameControllerGetNumTouchpadFingers",
    "SDL_GameControllerGetTouchpadFinger",
    "SDL_GameControllerHasSensor",
    "SDL_GameControllerSetSensorEnabled",
    "SDL_GameControllerIsSensorEnabled",
    "SDL_GameControllerGetSensorData",
    "SDL_GameControllerGetSensorDataWithTimestamp",
    "SDL_JoystickCurrentPowerLevel",
];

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
    let audio_exports = root.join("audio-exports.def");
    fs::write(
        &audio_exports,
        format!("EXPORTS\n  {}\n", AUDIO.join("\n  ")),
    )
    .expect("write virtual audio exports");
    let interactive_exports = root.join("interactive-exports.def");
    fs::write(
        &interactive_exports,
        format!(
            "EXPORTS\n  {}\n  {}\n",
            AUDIO.join("\n  "),
            CONTROLLER.join("\n  ")
        ),
    )
    .expect("write interactive worker exports");
    let status = worker
        .arg(&interactive_exports)
        .arg(&import)
        .args(["-O2", "-static", "-ld3d11", "-ldxguid", "-o"])
        .arg(&image)
        .status()
        .expect("build Windows media worker");
    assert!(status.success(), "could not build Windows media worker");
    println!("cargo:rustc-env=STREAMING_MEDIA_IMAGE={}", image.display());

    // An AppContainer in a noninteractive station may not initialize
    // USER32. Keep pure policies and protocol providers independent of the
    // optional SDL and D3D imports, with the same dispatcher and wire ABI.
    let headless = root.join("media-headless.exe");
    let mut command = tool.to_command();
    for name in SOURCES.into_iter().filter(|name| *name != "input_sdl") {
        command.arg(format!("native/external/{name}_worker.cpp"));
    }
    let status = command
        .arg(&audio_exports)
        .args(["-DSTREAMING_MEDIA_HEADLESS", "-O2", "-static", "-o"])
        .arg(&headless)
        .status()
        .expect("build Windows headless media worker");
    assert!(
        status.success(),
        "could not build Windows headless media worker"
    );
    println!(
        "cargo:rustc-env=STREAMING_HEADLESS_MEDIA_IMAGE={}",
        headless.display()
    );

    // SDL callback-only sinks can run on a noninteractive station. This
    // facade contains only the virtual calls and no SDL export forwarders.
    let audio = root.join("media-sdl-audio.dll");
    let status = tool
        .to_command()
        .args([
            "-O2",
            "-static",
            "-shared",
            "-DSTREAMING_AUDIO_ONLY",
            "native/external/sdl_audio_windows.cpp",
        ])
        .arg(&audio_exports)
        .arg("-o")
        .arg(&audio)
        .status()
        .expect("build Windows headless virtual audio sink");
    assert!(status.success(), "could not build Windows audio facade");
    println!(
        "cargo:rustc-env=STREAMING_SDL_AUDIO_IMAGE={}",
        audio.display()
    );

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
        if AUDIO.contains(&name) || CONTROLLER.contains(&name) {
            def.push_str(&format!("  {name}\n"));
        } else {
            def.push_str(&format!("  {name}=SDL2_real.{name}\n"));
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
