//! One local resource selection for a standalone GPU picture effect.
//! Only the trusted viewer reads the grant. No paths are taken from a
//! provider manifest, callback, settings schema or worker message.
use super::{IMAGE_LIMIT, platform};
use openssl::sha::sha256;
use serde::Deserialize;
use std::{io::Read, path::Path};
use streaming_sandbox::ShaderPack;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Selection {
    binding: String,
    image: String,
    data: LocalFile,
    #[cfg(target_os = "linux")]
    translator: Option<LocalFile>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LocalFile {
    path: String,
    digest: String,
}

impl LocalFile {
    fn snapshot(&self, prefix: &[u8], limit: u64) -> Option<Vec<u8>> {
        let path = Path::new(&self.path);
        if !path.is_absolute() || self.path.len() > 4096 || self.digest.len() != 64 {
            return None;
        }
        let file = platform::open(path).ok()?;
        let info = file.metadata().ok()?;
        if !info.is_file() || !(64..=limit).contains(&info.len()) {
            return None;
        }
        let mut bytes = Vec::with_capacity(info.len() as usize);
        file.take(limit + 1).read_to_end(&mut bytes).ok()?;
        (bytes.len() == info.len() as usize
            && bytes.starts_with(prefix)
            && hex::encode(sha256(&bytes)) == self.digest)
            .then_some(bytes)
    }
}

pub(super) struct Pack {
    data: Vec<u8>,
    #[cfg(target_os = "linux")]
    translator: Option<Vec<u8>>,
}

impl Pack {
    pub(super) fn view(&self) -> ShaderPack<'_> {
        ShaderPack {
            data: &self.data,
            #[cfg(target_os = "linux")]
            translator: self.translator.as_deref(),
        }
    }
}

pub(super) fn selected(path: &Path, suffix: Option<&str>, library: &[u8]) -> Option<Pack> {
    let grant = std::env::var("STREAMING_DRAW_RESOURCES").ok()?;
    resolve(&grant, path, suffix, library)
}

fn resolve(grant: &str, path: &Path, suffix: Option<&str>, library: &[u8]) -> Option<Pack> {
    if grant.len() > 12_288 {
        return None;
    }
    let selection: Selection = serde_json::from_str(grant).ok()?;
    let binding = path.file_stem()?.to_str()?;
    if selection.binding != binding
        || binding.strip_prefix("core.video-draw.")? != suffix?
        || selection.image != hex::encode(sha256(library))
    {
        return None;
    }
    // A removed file or update invalidates just this optional selection.
    // Continue opening the effect with its normal built-in resources.
    Some(Pack {
        data: selection.data.snapshot(b"MZ", IMAGE_LIMIT)?,
        #[cfg(target_os = "linux")]
        translator: match selection.translator {
            Some(file) => Some(file.snapshot(b"\x7fELF", 32 << 20)?),
            None => None,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::fs;

    #[test]
    fn approval_is_for_exact_image_binding_and_contents() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("core.video-draw.test.scale.dll");
        let resource = dir.path().join("shader data.dll");
        let data = [b"MZ".as_slice(), &[13; 64]].concat();
        fs::write(&resource, &data).unwrap();
        let image = b"linked provider";
        let grant = json!({
            "binding":"core.video-draw.test.scale",
            "image":hex::encode(sha256(image)),
            "data":{"path":resource, "digest":hex::encode(sha256(&data))}
        });
        let text = grant.to_string();
        let valid = Some("test.scale");
        let pack = resolve(&text, &path, valid, image).unwrap();
        assert_eq!(pack.view().data, data.as_slice());
        assert!(resolve(&text, &path, None, image).is_none());
        assert!(resolve(&text, &path, Some("test.panel"), image).is_none());
        assert!(resolve(&text, &path, valid, b"update").is_none());
        assert!(resolve(&text, Path::new("core.video-draw.other.dll"), valid, image).is_none());
        for extra in [json!({"path":"other"}), json!(""), json!(null)] {
            let mut malformed = grant.clone();
            malformed["unrecognized"] = extra;
            assert!(resolve(&malformed.to_string(), &path, valid, image).is_none());
        }
        #[cfg(target_os = "linux")]
        {
            let translator = dir.path().join("translator.so");
            let helper = [b"\x7fELF".as_slice(), &[12; 64]].concat();
            fs::write(&translator, &helper).unwrap();
            let mut linked = grant.clone();
            linked["translator"] = json!({"path":translator,"digest":hex::encode(sha256(&helper))});
            let requested = linked.to_string();
            let pair = resolve(&requested, &path, valid, image).unwrap();
            assert_eq!(pair.view().translator, Some(helper.as_slice()));
            fs::write(&translator, &data).unwrap();
            assert!(resolve(&requested, &path, valid, image).is_none());
            let link = dir.path().join("link");
            std::os::unix::fs::symlink(&resource, &link).unwrap();
            let mut alias = grant.clone();
            alias["data"]["path"] = json!(link);
            assert!(resolve(&alias.to_string(), &path, valid, image).is_none());
        }
        fs::write(&resource, vec![8; data.len()]).unwrap();
        assert!(resolve(&text, &path, valid, image).is_none());
        fs::remove_file(&resource).unwrap();
        assert!(resolve(&text, &path, valid, image).is_none());
        assert_eq!(pack.view().data, data.as_slice());
    }
}
