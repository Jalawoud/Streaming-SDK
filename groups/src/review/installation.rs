//! A snapshot is launched only from the bytes verified during inspection.
//! Check it again at activation. While running, watch the identities and
//! metadata of those files to retire stale installations. The installer
//! must still revoke before an update, even a metadata-preserving rewrite.
use super::*;

#[derive(PartialEq, Eq)]
struct Stamp {
    file_id: (u64, u64),
    length: u64,
    modified: std::time::SystemTime,
    #[cfg(target_os = "linux")]
    changed: (i64, i64),
    #[cfg(windows)]
    created: u64,
}

#[cfg(target_os = "linux")]
fn stamp(file: &File, _: (u64, u64)) -> std::io::Result<Stamp> {
    use std::os::unix::fs::MetadataExt;
    let info = file.metadata()?;
    Ok(Stamp {
        file_id: (info.dev(), info.ino()),
        length: info.len(),
        modified: info.modified()?,
        changed: (info.ctime(), info.ctime_nsec()),
    })
}

#[cfg(windows)]
fn stamp(file: &File, file_id: (u64, u64)) -> std::io::Result<Stamp> {
    use std::os::windows::fs::MetadataExt;
    let info = file.metadata()?;
    Ok(Stamp {
        file_id,
        length: info.len(),
        modified: info.modified()?,
        created: info.creation_time(),
    })
}

fn open_artifact(path: &Path) -> std::io::Result<(File, (u64, u64))> {
    #[cfg(target_os = "linux")]
    {
        open(path).map(|file| (file, (0, 0)))
    }
    #[cfg(windows)]
    {
        streaming_sandbox::windows::open_package_file_with_id(path)
    }
}

pub(super) struct Installed {
    path: PathBuf,
    expected: Stamp,
    digest: String,
}

impl Installed {
    pub(super) fn current(&self) -> bool {
        open_artifact(&self.path)
            .and_then(|(file, id)| stamp(&file, id))
            .is_ok_and(|s| s == self.expected)
    }
    pub(super) fn matches(&self) -> bool {
        load(&self.path, self.expected.length as usize)
            .is_ok_and(|bytes| fingerprint(&bytes) == self.digest)
            && self.current()
    }
}

impl Artifact {
    pub(super) fn verified(
        &self,
        max: usize,
        files: &mut Vec<Installed>,
    ) -> Result<Vec<u8>, Error> {
        validate_path(&self.path)?;
        let (file, id) = open_artifact(&self.path)?;
        let expected = stamp(&file, id)?;
        let bytes = read(&file, max)?;
        if expected != stamp(&file, id)? || fingerprint(&bytes) != self.sha256 {
            return Err("installed artifact differs from the operator pin".into());
        }
        files.push(Installed {
            path: self.path.clone(),
            expected,
            digest: self.sha256.clone(),
        });
        Ok(bytes)
    }
}

impl ReviewGuard {
    #[cfg(target_os = "linux")]
    pub(super) fn matches_installation(&self) -> bool {
        load(&self.path, MAX_REVIEW).is_ok_and(|b| fingerprint(&b) == self.digest)
            && self.files.iter().all(Installed::current)
    }

    #[cfg(windows)]
    pub(super) fn matches_installation(&self) -> bool {
        let paths: Vec<_> = std::iter::once(self.path.as_path())
            .chain(self.files.iter().map(|file| file.path.as_path()))
            .collect();
        let Ok(batch) = streaming_sandbox::windows::open_package_files(&paths) else {
            return false;
        };
        let Some(((review, _), artifacts)) = batch.split_first() else {
            return false;
        };
        artifacts.len() == self.files.len()
            && read(review, MAX_REVIEW).is_ok_and(|b| fingerprint(&b) == self.digest)
            && self
                .files
                .iter()
                .zip(artifacts)
                .all(|(entry, (file, id))| stamp(file, *id).is_ok_and(|s| s == entry.expected))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, time::Instant};

    // Use the real stale-installation check separately from worker launch
    // and dispatch. The fixed synthetic review has no plugin or user state.
    #[test]
    fn refresh_checks_every_file_and_retires_the_group() -> Result<(), Error> {
        for members in [1, 2, 8] {
            let directory = tempfile::tempdir()?;
            let review = directory.path().join("review.json");
            let data = serde_json::to_vec(&serde_json::json!({"fixture": "x".repeat(2048)}))?;
            fs::write(&review, &data)?;
            let mut files = Vec::new();
            // One adapter, then an image and a manifest per member.
            for i in 0..=members * 2 {
                let path = directory.path().join(format!("member-{i}"));
                let bytes = vec![i as u8; 4096];
                fs::write(&path, &bytes)?;
                Artifact {
                    path,
                    sha256: fingerprint(&bytes),
                }
                .verified(MAX_IMAGE, &mut files)?;
            }
            let guard = ReviewGuard {
                path: review,
                digest: fingerprint(&data),
                files,
                live: AtomicBool::new(true),
            };
            let mut elapsed = [0u128; 96];
            for _ in 0..4 {
                assert!(guard.current());
            }
            for sample in &mut elapsed {
                let before = Instant::now();
                assert!(guard.current());
                *sample = before.elapsed().as_nanos();
            }
            elapsed.sort_unstable();
            println!(
                "review_metric {}",
                serde_json::json!({
                    "members":members,"artifacts":guard.files.len(),"review_bytes":data.len(),
                    "debug_assertions":cfg!(debug_assertions),"checks":elapsed.len(),
                    "p50_ns":elapsed[47],"p95_ns":elapsed[91],"max_ns":elapsed[95],
                })
            );
            let last = guard.files.last().unwrap();
            let original = directory.path().join("old");
            fs::rename(&last.path, &original)?;
            fs::copy(&original, &last.path)?;
            assert!(!guard.current(), "a replaced file must end this deployment");
            fs::remove_file(&last.path)?;
            fs::rename(&original, &last.path)?;
            assert!(!guard.current(), "a retired deployment cannot revive");
        }
        Ok(())
    }
}
