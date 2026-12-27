//! Trusted, private libraries shipped alongside the modular runtime.
use crate::{Module, Result, TARGET, library_format, selected};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    env,
    fs::{self, File},
    io::Write,
    path::Path,
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Component {
    id: String,
    file: String,
    contract: String,
    bundled: String,
    digest: String,
}
impl Component {
    pub fn module(&self) -> Module<'_> {
        Module {
            id: &self.id,
            contract: &self.contract,
            bundled: &self.bundled,
            target: TARGET,
            limit: 256 * 1024 * 1024,
            validate: library_format,
        }
    }
    pub fn prepare(&self, root: &Path) -> Result<()> {
        let file = Path::new(&self.file);
        if file.file_name() != Some(file.as_os_str())
            || file.extension().and_then(|v| v.to_str()) != Some(env::consts::DLL_EXTENSION)
        {
            return Err("invalid component filename".into());
        }
        let module = self.module();
        let update = match selected(&module) {
            Ok(v) => v,
            Err(_) => {
                eprintln!("{} verification failed, using bundled provider", self.id);
                None
            }
        };
        let active = root.join("active").join(&self.file);
        let bytes = if let Some(u) = update {
            u.bytes
        } else {
            let path = root.join("bundled").join(&self.file);
            let bytes = fs::read(path)?;
            if hex::encode(Sha256::digest(&bytes)) != self.digest {
                return Err(format!("damaged bundled {}", self.id).into());
            }
            bytes
        };
        if fs::symlink_metadata(&active).is_ok_and(|m| m.is_file() && m.len() == bytes.len() as u64)
            && fs::read(&active)? == bytes
        {
            return Ok(());
        }
        // Replace by rename, never overwrite a library mapped by a live process.
        let mut tmp = tempfile::NamedTempFile::new_in(root.join("active"))?;
        tmp.write_all(&bytes)?;
        tmp.as_file().sync_all()?;
        tmp.persist(active)?;
        Ok(())
    }
}

pub fn inventory(root: &Path) -> Result<Vec<Component>> {
    Ok(serde_json::from_slice(&crate::read(
        File::open(root.join("components.json"))?,
        1024 * 1024,
    )?)?)
}
