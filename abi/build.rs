fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var_os("CARGO_FEATURE_MANAGERS").is_some() {
        println!("cargo:rerun-if-changed=src/native/policy.c");
        println!("cargo:rerun-if-changed=../client/include");
        cc::Build::new()
            .include("../client/include")
            .file("src/native/policy.c")
            .compile("streaming_policy");
    }
}
