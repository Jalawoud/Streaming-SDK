//! Private virtual files for plugins. Names are always relative and never
//! resolved against the host filesystem. Data and cache share the plugin's
//! ordinary state quota. Temporary files live only in this worker's memory.
use super::{MAX_VALUE_BYTES, StateError, StateResult, StateStore, validate_key};
use std::collections::BTreeMap;

pub struct PrivateFiles<'a>(Storage<'a>);

enum Storage<'a> {
    Persistent(&'a dyn StateStore, &'static str),
    Temporary(BTreeMap<String, Vec<u8>>),
}

fn validate(name: &str) -> StateResult<()> {
    validate_key(name, false)?;
    if name.contains(['\\', ':']) || name.split('/').any(|part| matches!(part, "" | "." | "..")) {
        return Err(StateError::InvalidKey);
    }
    Ok(())
}

impl<'a> PrivateFiles<'a> {
    /// Durable private files, scoped by the host to the publisher and module.
    pub fn data(store: &'a dyn StateStore) -> Self {
        Self(Storage::Persistent(store, "files/data/"))
    }

    /// Rebuildable files, independent of the data namespace.
    pub fn cache(store: &'a dyn StateStore) -> Self {
        Self(Storage::Persistent(store, "files/cache/"))
    }

    /// Scratch files are discarded when this handle is dropped.
    pub fn temporary() -> Self {
        Self(Storage::Temporary(BTreeMap::new()))
    }

    pub fn read(&self, name: &str) -> StateResult<Option<Vec<u8>>> {
        validate(name)?;
        match &self.0 {
            Storage::Persistent(store, prefix) => store.get(&format!("{prefix}{name}")),
            Storage::Temporary(files) => Ok(files.get(name).cloned()),
        }
    }

    pub fn write(&mut self, name: &str, data: &[u8]) -> StateResult<()> {
        validate(name)?;
        if data.len() > MAX_VALUE_BYTES {
            return Err(StateError::LimitExceeded);
        }
        match &mut self.0 {
            Storage::Persistent(store, prefix) => store.put(&format!("{prefix}{name}"), data),
            Storage::Temporary(files) => {
                files.insert(name.into(), data.to_vec());
                Ok(())
            }
        }
    }

    pub fn remove(&mut self, name: &str) -> StateResult<()> {
        validate(name)?;
        match &mut self.0 {
            Storage::Persistent(store, prefix) => store.delete(&format!("{prefix}{name}")),
            Storage::Temporary(files) => {
                files.remove(name);
                Ok(())
            }
        }
    }

    /// List relative names in this store only.
    pub fn list(&self) -> StateResult<Vec<String>> {
        match &self.0 {
            Storage::Persistent(store, prefix) => Ok(store
                .list(prefix)?
                .into_iter()
                .filter_map(|key| key.strip_prefix(*prefix).map(str::to_owned))
                .filter(|name| validate(name).is_ok())
                .collect()),
            Storage::Temporary(files) => Ok(files.keys().cloned().collect()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn scratch_is_private_and_never_resolves_host_paths() -> StateResult<()> {
        let mut files = PrivateFiles::temporary();
        for invalid in [
            "",
            "/tmp/data",
            "../sibling",
            "x/../file",
            "a//b",
            "a/.",
            "C:/data",
            "a\\b",
            "a\0b",
        ] {
            assert_eq!(files.write(invalid, b"x"), Err(StateError::InvalidKey));
            assert_eq!(files.read(invalid), Err(StateError::InvalidKey));
            assert_eq!(files.remove(invalid), Err(StateError::InvalidKey));
        }
        files.write("local/value", b"one")?;
        assert_eq!(files.list()?, ["local/value"]);
        assert_eq!(files.read("local/value")?.unwrap(), b"one");
        assert_eq!(PrivateFiles::temporary().read("local/value")?, None);
        assert_eq!(
            files.write("large", &vec![0; MAX_VALUE_BYTES + 1]),
            Err(StateError::LimitExceeded)
        );
        files.remove("local/value")?;
        assert!(files.list()?.is_empty());
        Ok(())
    }
}
