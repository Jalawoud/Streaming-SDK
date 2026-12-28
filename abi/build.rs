#[cfg(feature = "compositor")]
#[path = "src/native/build_draw.rs"]
mod build_draw;
fn main() {
    #[cfg(feature = "compositor")]
    build_draw::build();
    println!("cargo:rerun-if-changed=build.rs");
    if cfg!(feature = "client-modules") {
        println!("cargo:rerun-if-changed=src/players/hud.c");
        for header in [
            "hud_format.h",
            "hud_provider.h",
            "stream_stats.h",
            "stream_text.h",
        ] {
            println!("cargo:rerun-if-changed=../modules/client/{header}");
        }
        cc::Build::new()
            .file("src/players/hud.c")
            .compile("streaming_client_hud");
    }
    if std::env::var_os("CARGO_FEATURE_CLIENT_MANAGERS").is_some() {
        println!("cargo:rerun-if-changed=src/native/policy.c");
        println!("cargo:rerun-if-changed=../client/include");
        cc::Build::new()
            .include("../client/include")
            .file("src/native/policy.c")
            .compile("streaming_policy");
    }
}
