//! Optional, untrusted download cache for distribution-pinned payloads.
//! Never load code from here. Callers first authenticate their own manifest,
//! then verify and install the returned bytes into their private store.
use sha2::{Digest, Sha256};
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::path::Path;

fn directory() -> Option<&'static Path> {
    super::channels::registered()?.0.download_cache.as_deref()
}

fn matches(bytes: &[u8], digest: &str) -> bool {
    hex::encode(Sha256::digest(bytes)) == digest
}

#[cfg(windows)]
fn regular(meta: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    meta.file_attributes() & 0x400 == 0 // FILE_ATTRIBUTE_REPARSE_POINT
}
#[cfg(not(windows))]
fn regular(meta: &std::fs::Metadata) -> bool {
    !meta.is_symlink()
}

// The distribution supplies one flat directory below a trusted parent. Hold
// it without delete sharing while opening a leaf. Never follow junctions.
fn guard(root: &Path, digest: &str) -> Option<File> {
    if !root.is_absolute() || digest.len() != 64 || !digest.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    if !regular(&root.symlink_metadata().ok()?) {
        return None;
    }
    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        opts.share_mode(1).custom_flags(0x02200000); // BACKUP_SEMANTICS | OPEN_REPARSE_POINT
    }
    let handle = opts.open(root).ok()?;
    let meta = handle.metadata().ok()?;
    (regular(&meta) && meta.is_dir()).then_some(handle)
}

fn lookup(root: &Path, digest: &str, limit: usize) -> Option<Vec<u8>> {
    let _guard = guard(root, digest)?;
    let path = root.join(digest);
    let leaf = path.symlink_metadata().ok()?;
    if !regular(&leaf) || !leaf.is_file() {
        return None;
    }
    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        opts.share_mode(1).custom_flags(0x00200000); // OPEN_REPARSE_POINT
    }
    let file = opts.open(path).ok()?;
    let meta = file.metadata().ok()?;
    if !regular(&meta) || !meta.is_file() || meta.len() > limit as u64 {
        return None;
    }
    let mut bytes = Vec::new();
    file.take((limit as u64).saturating_add(1))
        .read_to_end(&mut bytes)
        .ok()?;
    (bytes.len() <= limit && matches(&bytes, digest)).then_some(bytes)
}

fn publish(root: &Path, digest: &str, data: &[u8]) -> Option<()> {
    let _guard = guard(root, digest)?;
    // Inspect the leaf itself, never the target of a pre-existing link.
    let path = root.join(digest);
    if path.symlink_metadata().err()?.kind() != std::io::ErrorKind::NotFound
        || !matches(data, digest)
    {
        return None;
    }
    // Never modify a pre-existing object, including a link or another
    // account's partial write. A truncated entry is just a cache miss.
    let mut file = File::create_new(path).ok()?;
    file.write_all(data).ok()
}

pub fn get(digest: &str, limit: usize) -> Option<Vec<u8>> {
    lookup(directory()?, digest, limit)
}

pub fn put(digest: &str, data: &[u8]) {
    if let Some(root) = directory() {
        let _ = publish(root, digest, data);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn immutable_bounded_and_verified() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let data = b"verified";
        let digest = hex::encode(Sha256::digest(data));
        assert!(publish(root, &digest, b"other").is_none());
        assert!(lookup(root, "../bad", 32).is_none());
        assert!(publish(root, &digest, data).is_some());
        assert_eq!(lookup(root, &digest, data.len()).unwrap(), data);
        assert!(lookup(root, &digest, 2).is_none());
        std::fs::write(root.join(&digest), b"tampered").unwrap();
        assert!(lookup(root, &digest, 64).is_none());
        assert!(publish(root, &digest, data).is_none());
        assert_eq!(std::fs::read(root.join(&digest)).unwrap(), b"tampered");
        #[cfg(unix)]
        {
            let link = root.join("redirect");
            std::os::unix::fs::symlink(root, &link).unwrap();
            assert!(guard(&link, &digest).is_none());
            std::fs::remove_file(root.join(&digest)).unwrap();
            std::fs::write(root.join("other"), data).unwrap();
            std::os::unix::fs::symlink(root.join("other"), root.join(&digest)).unwrap();
            assert!(lookup(root, &digest, 64).is_none());
            assert!(publish(root, &digest, data).is_none());
        }
    }
}
