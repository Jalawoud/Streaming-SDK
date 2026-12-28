//! One local signed module and repository shared by the library and CLI tests.
use openssl::{pkey::PKey, sha::sha256, sign::Signer};
use serde_json::json;
use std::{env, fs, path::Path};
use streaming_client_plugins::Result;
use streaming_updates::TARGET;

pub const ID: &str = "client.video.pacing";

pub fn fixture(root: &Path) -> Result<()> {
    let package = root.join("package");
    let repo = root.join("repository");
    fs::create_dir(&package)?;
    fs::create_dir(&repo)?;
    let binding = json!({
        "id":"core.vrr", "name":"Pacing", "version":"1.0.0", "contract":"video-pacing/1"
    });
    fs::write(package.join("video-pacing.json"), binding.to_string())?;
    fs::write(
        package.join(format!("core.vrr.{}", env::consts::DLL_EXTENSION)),
        [],
    )?;
    // Only metadata and a platform header are needed. Never load a library.
    let bytes: &[u8] = match env::consts::OS {
        "windows" => b"MZ",
        "macos" => b"\xcf\xfa\xed\xfe",
        _ => b"\x7fELF",
    };
    let digest = hex::encode(sha256(bytes));
    let manifest = json!({
        "id":ID, "contract":"video-pacing/1", "target":TARGET, "version":"2.0.0",
        "sha256":digest, "size":bytes.len()
    })
    .to_string();
    let key = PKey::generate_ed25519()?;
    let signature = Signer::new_without_digest(&key)?.sign_oneshot_to_vec(manifest.as_bytes())?;
    let offer = json!({"manifest":manifest, "signature":hex::encode(signature)});
    let pins = json!({(ID): {"repository":repo, "key":hex::encode(key.raw_public_key()?)}});
    fs::write(repo.join(digest), bytes)?;
    fs::write(repo.join("latest.json"), offer.to_string())?;
    fs::write(root.join("modules.json"), pins.to_string())?;
    Ok(())
}
