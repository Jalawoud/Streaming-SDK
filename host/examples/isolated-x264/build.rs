use std::{env, path::PathBuf};

fn main() {
    println!("cargo:rerun-if-env-changed=X264_ROOT");
    println!("cargo:rerun-if-changed=src/codec.c");
    let root = env::var_os("X264_ROOT").map(PathBuf::from);
    let mut bridge = cc::Build::new();
    if let Some(root) = &root {
        bridge.include(root.join("include"));
        println!(
            "cargo:rustc-link-search=native={}",
            root.join("lib").display()
        );
    }
    bridge.file("src/codec.c").compile("cpu_encoder");
    if env::var("CARGO_CFG_TARGET_OS").unwrap() == "windows" {
        assert_eq!(env::var("CARGO_CFG_TARGET_ENV").unwrap(), "gnu");
        let lib = root
            .expect("set X264_ROOT to the UCRT64 prefix")
            .join("lib");
        for name in ["x264", "winpthread"] {
            assert!(lib.join(format!("lib{name}.a")).is_file());
            println!("cargo:rustc-link-lib=static={name}");
        }
    } else {
        println!("cargo:rustc-link-lib=x264");
    }
}
