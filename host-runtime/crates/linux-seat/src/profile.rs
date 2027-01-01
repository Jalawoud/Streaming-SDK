//! Durable data belongs to the host-issued device UUID. Runtime sockets,
//! session IPC and the Steam command pipe are recreated on every launch.
use super::*;
use sha2::{Digest, Sha256};
use std::os::unix::fs::{DirBuilderExt, MetadataExt};

pub(super) struct Profile {
    path: PathBuf,
    _lease: fs::File,
    workdirs: std::cell::RefCell<Vec<PathBuf>>,
}

fn private(path: &Path) -> io::Result<()> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)?;
    let meta = path.symlink_metadata()?;
    if !meta.is_dir()
        || path.canonicalize()? != path
        || meta.uid() != rustix::process::getuid().as_raw()
        || meta.mode() & 0o077 != 0
    {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(())
}

impl Profile {
    pub(super) fn claim(root: &Path, id: &str) -> io::Result<Self> {
        if id.len() != 36
            || !id.bytes().enumerate().all(|(i, b)| {
                if matches!(i, 8 | 13 | 18 | 23) {
                    b == b'-'
                } else {
                    b.is_ascii_hexdigit()
                }
            })
        {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        private(root)?;
        let path = root.join(id);
        private(&path)?;
        let lease = fs::File::open(&path)?;
        lease.try_lock()?;
        Ok(Self {
            path,
            _lease: lease,
            workdirs: Default::default(),
        })
    }

    pub(super) fn home(&self, cmd: &mut Command, home: &Path) -> io::Result<()> {
        let data = self.path.join("home");
        private(&data)?;
        cmd.arg("--bind").arg(&data).arg(home);
        Ok(())
    }

    pub(super) fn library(&self, cmd: &mut Command, library: &Path) -> io::Result<()> {
        let key = Sha256::digest(library.as_os_str().as_encoded_bytes());
        let storage = self.path.join(format!("library-{key:x}"));
        private(&storage)?;
        let upper = storage.join("upper");
        let work = storage.join("work");
        private(&upper)?;
        private(&work)?;
        self.workdirs.borrow_mut().push(work.join("work"));
        cmd.arg("--overlay").arg(upper).arg(work).arg(library);
        // Pressure Vessel assembles disposable runtime trees using hard
        // links. Avoid copying those trees into durable storage on every boot.
        for runtime in [
            "steamrt64/pv-runtime",
            "steamapps/common/SteamLinuxRuntime_4",
            "steamapps/common/SteamLinuxRuntime_sniper",
            "steamapps/common/SteamLinuxRuntime_soldier",
            "steamapps/common/SteamLinuxRuntime",
        ] {
            let dir = library.join(runtime);
            if dir.is_dir() && dir.canonicalize()? == dir {
                cmd.arg("--overlay-src")
                    .arg(&dir)
                    .arg("--tmp-overlay")
                    .arg(dir);
            }
        }
        Ok(())
    }
}

impl Drop for Profile {
    fn drop(&mut self) {
        // Overlayfs creates a mode-000 scratch directory. Remove it only
        // when empty, while we still own the lease.
        for path in self.workdirs.get_mut() {
            if let Err(error) = fs::remove_dir(&*path)
                && error.kind() == io::ErrorKind::DirectoryNotEmpty
                && let Ok(meta) = path.symlink_metadata()
                && meta.is_dir()
                && meta.mode() & 0o777 == 0
                && meta.uid() == rustix::process::getuid().as_raw()
            {
                // An interrupted copy-up can leave overlay scratch inside.
                // Keep that directory accessible to the owning user.
                use std::os::unix::fs::PermissionsExt;
                let _ = fs::set_permissions(&*path, fs::Permissions::from_mode(0o700));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const A: &str = "11111111-2222-3333-4444-555555555555";
    const B: &str = "11111111-2222-3333-4444-555555555556";
    #[test]
    fn lease_is_exclusive_per_pairing_and_released_on_drop() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("profiles");
        let a = Profile::claim(&root, A).unwrap();
        fs::write(a.path.join("save"), b"first").unwrap();
        assert!(Profile::claim(&root, A).is_err());
        assert!(Profile::claim(&root, "../somewhere").is_err());
        let b = Profile::claim(&root, B).unwrap();
        assert!(!b.path.join("save").exists());
        drop(a);
        let again = Profile::claim(&root, A).unwrap();
        assert_eq!(fs::read(again.path.join("save")).unwrap(), b"first");
    }
}
