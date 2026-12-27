fn main() {
    if cfg!(feature = "embedded") {
        return;
    }
    println!("cargo::rerun-if-env-changed=STREAMING_ABI_LIB_DIR");
    if let Some(dir) = std::env::var_os("STREAMING_ABI_LIB_DIR") {
        let path = std::path::Path::new(&dir)
            .canonicalize()
            .expect("STREAMING_ABI_LIB_DIR must name the SDK library directory");
        println!("cargo::rustc-link-search=native={}", path.display());
        if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows")
            && std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc")
        {
            // Cargo also emits streaming_abi.lib for the static runtime.
            let import = path.join("streaming_abi.dll.lib");
            if import.is_file() {
                println!("cargo::rerun-if-changed={}", import.display());
                println!("cargo::rustc-link-lib=dylib:+verbatim=streaming_abi.dll.lib");
                return;
            }
            // Notice a newly added import library without tracking a missing file.
            println!("cargo::rerun-if-changed={}", path.display());
        }
    }
    println!("cargo::rustc-link-lib=dylib=streaming_abi");
}
