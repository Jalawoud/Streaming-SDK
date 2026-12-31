//! Host-owned file slots for sandboxed workers. Only bounded bytes cross
//! the private pipe. Paths, descriptors and directory access stay on the host.
use super::{Error, Supervision};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs::File,
    io::{self, Read, Seek, Write},
    path::{Component, Path, PathBuf},
    sync::{Arc, Mutex},
};
use streaming_host_sdk::{
    privileges::{FileAction, Operation},
    state::{MAX_VALUE_BYTES, StateError, StateResult, worker},
};

#[derive(Deserialize, Serialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum FileMode {
    Read,
    Write,
    ReadWrite,
}

impl FileMode {
    fn permits(self, action: FileAction) -> bool {
        match action {
            FileAction::Read => self != Self::Write,
            FileAction::Write => self != Self::Read,
        }
    }
}

/// Trusted host configuration only. Require a dedicated existing regular
/// file in an operator-controlled directory, never an executable or policy.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FileGrant {
    pub name: String,
    pub path: PathBuf,
    pub access: FileMode,
}

struct Slot {
    mode: FileMode,
    file: Mutex<File>,
    identity: (u64, u64),
    scope: String,
}

#[derive(Default)]
struct Table {
    slots: BTreeMap<String, Slot>,
    paths: BTreeMap<String, PathBuf>,
    operations: Vec<Operation>,
    scope: String,
}

type Authorize = Arc<dyn Fn(&Operation) -> bool + Send + Sync>;

/// Clone a single pinned table across the participants in one session.
/// Include scope() in the host's approval key before issuing grants.
#[derive(Clone, Default)]
pub struct FileSet {
    table: Arc<Table>,
    authorize: Option<Authorize>,
}

impl FileSet {
    pub fn open(grants: &[FileGrant]) -> Result<Self, Error> {
        if grants.len() > 32 {
            return Err("too many sandbox file bindings".into());
        }
        let mut table = Table::default();
        let mut identities = Vec::new();
        for grant in grants {
            let path = &grant.path;
            if !path.is_absolute()
                || path.components().any(|c| c == Component::ParentDir)
                || path
                    .to_str()
                    .is_none_or(|s| s.chars().any(char::is_control))
                || table.slots.contains_key(&grant.name)
            {
                return Err("expected a unique name and an absolute sandbox file path".into());
            }
            for action in [FileAction::Read, FileAction::Write] {
                if grant.access.permits(action) {
                    table.operations.push(action.operation(&grant.name)?);
                }
            }
            let (file, identity) = open(path, grant.access)?;
            if identities.contains(&identity) || file.metadata()?.len() > MAX_VALUE_BYTES as u64 {
                return Err("duplicate or oversized sandbox file".into());
            }
            identities.push(identity);
            table.paths.insert(grant.name.clone(), path.clone());
            table.slots.insert(
                grant.name.clone(),
                Slot {
                    mode: grant.access,
                    file: Mutex::new(file),
                    identity,
                    scope: serde_json::to_string(&(grant, identity))?,
                },
            );
        }
        if !grants.is_empty() {
            table.scope =
                serde_json::to_string(&grants.iter().zip(identities).collect::<Vec<_>>())?;
        }
        Ok(Self {
            table: Arc::new(table),
            authorize: None,
        })
    }

    /// Include the selected paths, modes and file identities in operator review.
    pub fn scope(&self) -> &str {
        &self.table.scope
    }

    pub fn operations(&self) -> &[Operation] {
        &self.table.operations
    }

    #[cfg(any(windows, test))]
    pub(super) fn read_only(&self) -> bool {
        self.table
            .slots
            .values()
            .all(|slot| slot.mode == FileMode::Read)
    }

    /// Host-only resource comparison for every hop of a scoped operation.
    /// Equal operation labels alone do not imply access to the same file.
    /// The scope includes alias, path, mode and the OS identity pinned at open.
    pub fn operation_scope(&self, operation: &Operation) -> Option<&str> {
        if !self.table.operations.contains(operation) {
            return None;
        }
        let (_, name) = FileAction::parse(&operation.operation)?;
        self.table.slots.get(name).map(|slot| slot.scope.as_str())
    }

    /// Compare pinned objects, including different spellings of the same
    /// Windows path. To share a file, clone one table and its per-file lock.
    pub fn overlaps(&self, other: &Self) -> bool {
        self.table.slots.values().any(|slot| {
            other
                .table
                .slots
                .values()
                .any(|peer| slot.identity == peer.identity)
        })
    }

    /// Complete a host-owned queued read through the same gates as an
    /// isolated worker request. Bind the entire caller chain and its exact
    /// resource scope with `with_authorizer` before scheduling the read.
    /// The predicate runs after acquiring the file lock and before release.
    pub fn read_checked(&self, approval: &impl Supervision, name: &str) -> StateResult<Vec<u8>> {
        if !self.scoped() || !matches!(approval.snapshot(), crate::Snapshot::Isolated(_)) {
            return Err(StateError::Unavailable);
        }
        worker::Files::read(
            &Broker {
                files: self,
                approval,
                membership: None,
            },
            name,
        )
    }

    /// Host review metadata only. Never transmit these paths to the worker.
    pub fn paths(&self) -> &BTreeMap<String, PathBuf> {
        &self.table.paths
    }

    /// Require the current host-owned caller chain as well as the worker's
    /// own live grant. Mandatory when offering files to scoped RPC handlers.
    pub fn with_authorizer(
        mut self,
        check: impl Fn(&Operation) -> bool + Send + Sync + 'static,
    ) -> Self {
        self.authorize = Some(Arc::new(check));
        self
    }

    pub(super) fn scoped(&self) -> bool {
        self.authorize.is_some()
    }
}

#[cfg(target_os = "linux")]
fn open(path: &Path, mode: FileMode) -> io::Result<(File, (u64, u64))> {
    use rustix::fs::{CWD, Mode, OFlags, ResolveFlags, openat2};
    use std::os::{fd::AsRawFd, unix::fs::MetadataExt};
    // Inspect without opening a device or waiting on a FIFO. Reopen only
    // this pinned inode, even if the configured path is renamed concurrently.
    let pin = File::from(openat2(
        CWD,
        path,
        OFlags::PATH | OFlags::CLOEXEC,
        Mode::empty(),
        ResolveFlags::NO_SYMLINKS,
    )?);
    let meta = pin.metadata()?;
    if !meta.is_file() || meta.nlink() != 1 || meta.mode() & 0o7111 != 0 {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let file = File::options()
        .read(mode.permits(FileAction::Read))
        .write(mode.permits(FileAction::Write))
        .open(format!("/proc/self/fd/{}", pin.as_raw_fd()))?;
    Ok((file, (meta.dev(), meta.ino())))
}

#[cfg(windows)]
fn open(path: &Path, mode: FileMode) -> io::Result<(File, (u64, u64))> {
    streaming_worker_windows::open_data_file(
        path,
        mode.permits(FileAction::Read),
        mode.permits(FileAction::Write),
    )
}

pub(super) struct Broker<'a, A> {
    pub files: &'a FileSet,
    pub approval: &'a A,
    pub membership: Option<&'a super::unit::Membership>,
}

impl<A: Supervision> Broker<'_, A> {
    fn check(&self, op: &Operation) -> StateResult<()> {
        if !self.approval.refresh()
            || self.membership.is_some_and(|unit| !unit.refresh())
            || !self.approval.allows_worker(&op.operation)
            || self
                .files
                .authorize
                .as_ref()
                .is_some_and(|check| !check(op))
            || !self.approval.active()
            || self.membership.is_some_and(|unit| !unit.active())
        {
            return Err(StateError::Unavailable);
        }
        Ok(())
    }

    fn access<T>(
        &self,
        name: &str,
        action: FileAction,
        perform: impl FnOnce(&mut File) -> io::Result<T>,
    ) -> StateResult<T> {
        let op = action.operation(name).map_err(|_| StateError::InvalidKey)?;
        let slot = self
            .files
            .table
            .slots
            .get(name)
            .filter(|slot| slot.mode.permits(action))
            .ok_or(StateError::Unavailable)?;
        let mut file = slot.file.lock().map_err(|_| StateError::Unavailable)?;
        file.rewind().map_err(|_| StateError::Unavailable)?;
        // Recheck after waiting for another worker, immediately before I/O.
        self.check(&op)?;
        let result = perform(&mut file).map_err(|_| StateError::Unavailable)?;
        if action == FileAction::Read {
            self.check(&op)?;
        }
        Ok(result)
    }
}

impl<A: Supervision> worker::Files for Broker<'_, A> {
    fn read(&self, name: &str) -> StateResult<Vec<u8>> {
        let bytes = self.access(name, FileAction::Read, |file| {
            let mut bytes = Vec::new();
            file.take(MAX_VALUE_BYTES as u64 + 1)
                .read_to_end(&mut bytes)?;
            Ok(bytes)
        })?;
        if bytes.len() > MAX_VALUE_BYTES {
            return Err(StateError::LimitExceeded);
        }
        Ok(bytes)
    }

    fn write(&self, name: &str, data: &[u8]) -> StateResult<()> {
        if data.len() > MAX_VALUE_BYTES {
            return Err(StateError::LimitExceeded);
        }
        self.access(name, FileAction::Write, |file| {
            file.write_all(data)?;
            file.set_len(data.len() as u64)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Local, Resources};
    use streaming_host_sdk::{
        privileges::{EffectiveGrants, Level},
        state::worker::Files,
    };

    #[test]
    fn pinned_names_reject_ambiguous_targets_and_check_each_effect() -> Result<(), Error> {
        let dir = std::env::temp_dir().join(format!("sdk-files-{}", std::process::id()));
        std::fs::create_dir(&dir)?;
        let result = exercise(&dir);
        std::fs::remove_dir_all(dir)?;
        result
    }

    fn exercise(dir: &Path) -> Result<(), Error> {
        let path = dir.join("data");
        std::fs::write(&path, b"untouched")?;
        let bind = |name: &str, path: &Path| FileGrant {
            name: name.into(),
            path: path.into(),
            access: FileMode::ReadWrite,
        };
        let grant = || bind("data", &path);
        assert!(FileSet::open(&[bind("data", dir)]).is_err());
        assert!(FileSet::open(&[bind("data", Path::new("relative"))]).is_err());
        assert!(FileSet::open(&[bind("../path", &path)]).is_err());
        assert!(FileSet::open(&[grant(), grant()]).is_err());
        assert!(FileSet::open(&[grant(), bind("alias", &path)]).is_err());
        let link = dir.join("link");
        std::fs::hard_link(&path, &link)?;
        assert!(FileSet::open(&[grant()]).is_err());
        std::fs::remove_file(link)?;
        #[cfg(target_os = "linux")]
        {
            let other = dir.join("other");
            std::os::unix::fs::symlink(dir, &other)?;
            assert!(FileSet::open(&[bind("data", &other.join("data"))]).is_err());
            assert!(FileSet::open(&[bind("data", Path::new("/dev/null"))]).is_err());
        }
        let files = FileSet::open(&[grant()])?;
        assert!(!files.read_only());
        assert!(
            !FileSet::open(&[FileGrant {
                access: FileMode::Write,
                ..grant()
            }])?
            .read_only()
        );
        let approval = Local::new(EffectiveGrants::new(
            Level::User,
            1,
            files.operations().to_vec(),
        )?);
        let mut resources = Resources {
            files: Some(files.clone()),
            scoped_calls: true,
            ..Default::default()
        };
        assert!(resources.prepare::<Local>(None).is_err());
        assert!(resources.prepare(Some(&approval)).is_err());
        let empty = Local::new(EffectiveGrants::new(Level::Admin, 1, vec![])?);
        resources.prepare(Some(&empty))?;
        assert!(resources.files.is_none());

        let broker = Broker {
            files: &files,
            approval: &approval,
            membership: None,
        };
        let read = FileAction::Read.operation("data")?;
        let again = FileSet::open(&[grant()])?;
        assert!(files.overlaps(&again));
        assert!(files.operation_scope(&read).is_some());
        assert_eq!(files.operation_scope(&read), again.operation_scope(&read));
        let readonly = FileSet::open(&[FileGrant {
            access: FileMode::Read,
            ..grant()
        }])?;
        assert!(readonly.read_only());
        assert!(files.overlaps(&readonly));
        assert_ne!(
            files.operation_scope(&read),
            readonly.operation_scope(&read)
        );
        assert!(
            readonly
                .operation_scope(&FileAction::Write.operation("data")?)
                .is_none()
        );
        let mut unrelated = read.clone();
        unrelated.interface = "another.service".into();
        assert!(files.operation_scope(&unrelated).is_none());
        assert_eq!(
            files.read_checked(&approval, "data"),
            Err(StateError::Unavailable)
        );
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let scoped = files.clone().with_authorizer({
            let calls = calls.clone();
            let expected = read.clone();
            move |op| {
                assert_eq!(*op, expected);
                calls.fetch_add(1, std::sync::atomic::Ordering::Relaxed) == 0
            }
        });
        // Withdraw authority between I/O and delivery. No data leaves the broker.
        assert_eq!(
            scoped.read_checked(&approval, "data"),
            Err(StateError::Unavailable)
        );
        assert_eq!(calls.load(std::sync::atomic::Ordering::Relaxed), 2);
        let scoped = files.clone().with_authorizer(|_| true);
        assert_eq!(scoped.read_checked(&approval, "data")?, b"untouched");
        assert_eq!(broker.read("data")?, b"untouched");
        let large = vec![0; MAX_VALUE_BYTES + 1];
        assert_eq!(broker.write("data", &large), Err(StateError::LimitExceeded));
        assert_eq!(broker.read("data")?, b"untouched");
        broker.write("data", b"ok")?;
        assert_eq!(broker.read("data")?, b"ok");
        #[cfg(target_os = "linux")]
        {
            std::fs::rename(&path, dir.join("previous"))?;
            std::fs::write(&path, b"replacement")?;
            let replacement = FileSet::open(&[grant()])?;
            assert_ne!(files.scope(), replacement.scope());
            assert!(!files.overlaps(&replacement));
            assert_ne!(
                files.operation_scope(&read),
                replacement.operation_scope(&read)
            );
            broker.write("data", b"pinned")?;
            assert_eq!(std::fs::read(&path)?, b"replacement");
            assert_eq!(std::fs::read(dir.join("previous"))?, b"pinned");
        }
        approval.stop();
        assert_eq!(
            scoped.read_checked(&approval, "data"),
            Err(StateError::Unavailable)
        );
        assert_eq!(
            broker.write("data", b"withdrawn"),
            Err(StateError::Unavailable)
        );
        assert_eq!(broker.read("data"), Err(StateError::Unavailable));
        Ok(())
    }
}
