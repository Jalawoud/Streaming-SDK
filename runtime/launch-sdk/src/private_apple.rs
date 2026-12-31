//! Common private Apple process boundary for approved executable images.
use super::Result;
use std::{
    fs::{File, OpenOptions},
    io::Write,
    os::{
        fd::OwnedFd,
        unix::{fs::OpenOptionsExt, net::UnixStream},
    },
    path::Path,
    process::{Child, Command, Stdio},
};
// The caller supplies the approved bytes and role. Require a valid
// signed primary architecture and only App Sandbox, no network or file grants.
pub(super) fn verify(path: &Path, identity: &str) -> Result<()> {
    let requirement = format!("=identifier \"{identity}\"");
    if !Command::new("/usr/bin/codesign")
        .env_clear()
        .args(["--verify", "--strict", "-R", &requirement])
        .arg(path)
        .output()?
        .status
        .success()
    {
        return Err("worker signature or identity rejected".into());
    }
    let ent = Command::new("/usr/bin/codesign")
        .env_clear()
        .args(["-d", "--entitlements", ":-"])
        .arg(path)
        .output()?;
    if !ent.status.success() || ent.stdout.is_empty() || ent.stdout.len() > 16384 {
        return Err("missing worker sandbox entitlements".into());
    }
    let mut check = Command::new("/usr/bin/plutil")
        .env_clear()
        .args(["-convert", "json", "-o", "-", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    check.stdin.take().unwrap().write_all(&ent.stdout)?;
    let out = check.wait_with_output()?;
    if !out.status.success()
        || serde_json::from_slice::<serde_json::Value>(&out.stdout)?
            != serde_json::json!({"com.apple.security.app-sandbox":true})
    {
        return Err("worker must request only App Sandbox".into());
    }
    Ok(())
}

pub(super) fn start(identity: &str, image: &[u8], directory: &Path) -> Result<(UnixStream, Child)> {
    if identity.is_empty()
        || !identity
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
    {
        return Err("invalid Apple worker identity".into());
    }
    let path = directory.join("approved-worker");
    {
        let mut file: File = OpenOptions::new()
            .write(true)
            .mode(0o700)
            .create_new(true)
            .open(&path)?;
        file.write_all(image)?;
    }
    verify(&path, identity)?;
    let (socket, remote) = UnixStream::pair()?;
    let child = Command::new(&path)
        .env_clear()
        .current_dir("/")
        .stdin(Stdio::from(OwnedFd::from(remote.try_clone()?)))
        .stdout(Stdio::from(OwnedFd::from(remote)))
        .stderr(Stdio::null())
        .spawn()?;

    Ok((socket, child))
}
