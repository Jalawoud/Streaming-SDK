#[cfg(feature = "compositor")]
#[path = "src/native/build_draw.rs"]
mod build_draw;
// Keep mixed-domain discovery in sync with the linked operations. Each row
// must declare its role, including new operations added in a future release.
fn role_contract(domain: &str) {
    let source = format!("contracts/{domain}.tsv");
    let roles = format!("contracts/roles/{domain}.tsv");
    println!("cargo:rerun-if-changed={source}");
    println!("cargo:rerun-if-changed={roles}");
    let contract = std::fs::read_to_string(&source).unwrap();
    let roles = std::fs::read_to_string(&roles).unwrap();
    let mut entries = roles.lines();
    let mut linked = String::new();
    for row in contract.split_inclusive('\n') {
        let (method, role) = entries.next().unwrap().split_once('\t').unwrap();
        assert_eq!(
            Some(method),
            row.split('\t').next(),
            "{source} role mismatch"
        );
        let enabled = match role {
            "shared" => true,
            "client" => cfg!(feature = "client"),
            "host-protocol-values" => cfg!(feature = "host-protocol-values"),
            "host-modules" => cfg!(feature = "host-modules"),
            "client-modules" => cfg!(feature = "client-modules"),
            "host-managers" => cfg!(feature = "host-managers"),
            "client-managers" => cfg!(feature = "client-managers"),
            _ => panic!("unknown role {role} in {source}"),
        };
        if enabled {
            linked.push_str(row);
        }
    }
    assert!(entries.next().is_none(), "extra roles for {source}");
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    std::fs::write(out.join(format!("{domain}.tsv")), linked).unwrap();
}

// The model compiles the player's decision sources without building the
// native playback crate. Read its checked-in package version from the same
// manifest Cargo uses for the player's CARGO_PKG_VERSION. Fail on a change
// to the declaration format instead of reporting the bridge package version.
fn model_version() {
    const PATH: &str = "../runtime/Cargo.toml";
    println!("cargo:rerun-if-changed={PATH}");
    let manifest = std::fs::read_to_string(PATH).unwrap();
    let mut package = manifest
        .lines()
        .map(str::trim)
        .skip_while(|line| *line != "[package]")
        .skip(1)
        .take_while(|line| !line.starts_with('['));
    let version = package
        .find_map(|line| {
            let (name, literal) = line.split_once('=')?;
            if name.trim() != "version" {
                return None;
            }
            literal.trim().strip_prefix('"')?.strip_suffix('"')
        })
        .expect("expected a literal package.version in runtime/Cargo.toml");
    assert!(
        !version.is_empty()
            && version
                .bytes()
                .all(|ch| ch.is_ascii_alphanumeric() || b".-+".contains(&ch))
    );
    println!("cargo:rustc-env=STREAMING_CLIENT_MODEL_VERSION={version}");
}

fn main() {
    role_contract("client");
    role_contract("logs");
    if cfg!(feature = "client-values") {
        model_version();
    }
    role_contract("keymap");
    role_contract("libraries");
    role_contract("managers");
    role_contract("codecs");
    role_contract("devices");
    role_contract("display");
    role_contract("output");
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
