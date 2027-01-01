fn main() {
    println!("cargo:rerun-if-changed=src/seat.c");
    println!("cargo:rerun-if-changed=src/padfs.c");
    println!("cargo:rustc-check-cfg=cfg(seat_fuse)");
    println!("cargo:rustc-check-cfg=cfg(seat_native)");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("linux") {
        return;
    }
    let packages = ["xcb", "xcb-xtest", "gbm", "egl", "glesv2"];
    let mut build = cc::Build::new();
    for name in packages {
        let Ok(lib) = pkg_config::Config::new().cargo_metadata(false).probe(name) else {
            println!("cargo:warning=Linux multiseat disabled: missing {name} development files");
            return;
        };
        build.includes(lib.include_paths);
    }
    println!("cargo:rerun-if-changed=src/allocator.c");
    let library =
        std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap()).join("seat-allocator.so");
    println!("cargo:rerun-if-changed=src/kwin-seat.cpp");
    let Ok(qt) = pkg_config::Config::new()
        .cargo_metadata(false)
        .probe("Qt6Gui")
    else {
        println!("cargo:warning=Linux multiseat disabled: missing Qt6Gui");
        return;
    };
    if !std::path::Path::new("/usr/include/kwin/core/session.h").exists() {
        println!("cargo:warning=Linux multiseat disabled: missing KWin development headers");
        return;
    }
    let object = library.with_extension("o");
    assert!(
        build
            .get_compiler()
            .to_command()
            .args(["-fPIC", "-c", "src/allocator.c", "-o"])
            .arg(&object)
            .status()
            .unwrap()
            .success()
    );
    let mut cpp = cc::Build::new();
    cpp.cpp(true)
        .includes(qt.include_paths)
        .include("/usr/include/kwin");
    let status = cpp
        .get_compiler()
        .to_command()
        .args(["-std=c++23", "-fPIC", "-shared", "src/kwin-seat.cpp"])
        .arg(object)
        .args(["-lkwin", "-lQt6Gui", "-lQt6Core", "-ldl", "-o"])
        .arg(library)
        .status()
        .expect("building KWin private session");
    assert!(status.success(), "private GBM allocator failed to build");
    build.file("src/seat.c").compile("seat");
    for name in packages {
        pkg_config::probe_library(name).unwrap();
    }
    println!("cargo:rustc-cfg=seat_native");
    if let Ok(lib) = pkg_config::Config::new()
        .cargo_metadata(false)
        .atleast_version("3.5")
        .probe("fuse3")
    {
        cc::Build::new()
            .includes(lib.include_paths)
            .flag_if_supported("-Wno-unused-parameter")
            .file("src/padfs.c")
            .compile("padfs");
        pkg_config::probe_library("fuse3").unwrap();
        println!("cargo:rustc-cfg=seat_fuse");
    } else {
        println!("cargo:warning=Private controllers disabled: missing FUSE 3 development files");
    }
}
