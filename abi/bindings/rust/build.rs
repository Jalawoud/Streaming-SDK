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
    }
    println!("cargo::rustc-link-lib=dylib=streaming_abi");
}
