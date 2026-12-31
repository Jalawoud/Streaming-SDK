//! Unsigned admission. The binding identifies a filter, never a path or a
//! host privilege. Store the original bytes separately from signed receipts.
use crate::{
    Result,
    plugins::{
        manifest::{Manifest, Setting},
        packaged,
        protocol::Problem,
        settings,
        store::Installed,
    },
};
use openssl::sha::sha256;
use serde::Deserialize;
use serde_json::json;
use std::path::Path;

pub(crate) const SOURCE: &str = "local:sandbox";
pub(crate) const CONTRACT: &str = "sandbox/video-filter/1";
const MAX_BINDING: usize = 64 * 1024;
pub const MAX_IMAGE: usize = 3 * 1024 * 1024;
#[cfg(target_os = "linux")]
pub const MAX_DATA: usize = 128 * 1024;

/// Read a private snapshot for an admitted native filter. The worker cannot
/// supply a path or change the identity used for subsequent refreshes.
#[cfg(target_os = "linux")]
pub fn filter_data(manager: &crate::Manager, id: &str) -> Result<Vec<u8>> {
    use std::io::Read;
    if !packaged::valid_core_id(id) || !id.starts_with("core.video-filter.") {
        return Err(Problem::InvalidPackage.into());
    }
    let Some(root) = crate::storage::existing_plugin_root(&manager.paths, &manager.id)? else {
        return Ok(Vec::new());
    };
    let Some(file) = super::store::open_regular(&root.join(format!("{id}.data")), false)? else {
        return Ok(Vec::new());
    };
    let mut data = Vec::new();
    file.take(MAX_DATA as u64 + 1).read_to_end(&mut data)?;
    if data.len() > MAX_DATA {
        return Err(Problem::Limit.into());
    }
    Ok(data)
}

pub(crate) const MAX_FILTERS: usize = 4;

/// One revalidated installation. Settings and identity travel with this image.
pub struct SelectedFilter {
    pub exclusive: bool,
    pub id: String,
    pub image: Image,
    pub config: super::manifest::Config,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Binding {
    #[serde(default)]
    claims: Claims,
    id: String,
    name: String,
    contract: String,
    version: String,
    #[serde(default)]
    settings: Vec<Setting>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Claims {
    #[serde(default, rename = "video-filter")]
    filter: FilterMode,
}
#[derive(Default, Deserialize)]
#[serde(rename_all = "lowercase")]
enum FilterMode {
    #[default]
    Stackable,
    Exclusive,
}

/// Immutable image admitted from the local store. Only the player sends
/// these bytes to a worker. A catalog cannot create or replace this object.
pub struct Image {
    id: String,
    bytes: Vec<u8>,
    sdk_owner: Option<String>,
}

impl Image {
    pub fn id(&self) -> &str {
        &self.id
    }
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }
    pub fn sdk_owner(&self) -> Option<&str> {
        self.sdk_owner.as_deref()
    }
}

#[cfg(target_os = "linux")]
fn valid_image(image: &[u8], sdk: bool) -> bool {
    let machine: u16 = match std::env::consts::ARCH {
        "x86_64" => 62,
        "aarch64" => 183,
        _ => return false,
    };
    image.len() >= 64
        && image.starts_with(b"\x7fELF\x02\x01\x01")
        && (image[16..18] == 3u16.to_le_bytes() || (sdk && image[16..18] == 2u16.to_le_bytes()))
        && image[18..20] == machine.to_le_bytes()
}

// Keep import structural. Check signing identity and sandbox entitlement
// on the staged, digest-checked executable before any guest code can run.
#[cfg(any(target_os = "macos", test))]
fn mac_worker(image: &[u8]) -> bool {
    let cpu: u32 = match std::env::consts::ARCH {
        "x86_64" => 0x01000007,
        "aarch64" => 0x0100000c,
        _ => return false,
    };
    image.len() >= 32
        && image[..4] == 0xfeedfacfu32.to_le_bytes()
        && image[4..8] == cpu.to_le_bytes()
        && image[12..16] == 2u32.to_le_bytes() // MH_EXECUTE, never a library
}

#[cfg(target_os = "macos")]
fn valid_image(image: &[u8], sdk: bool) -> bool {
    sdk && mac_worker(image)
}

#[cfg(windows)]
fn valid_image(image: &[u8], sdk: bool) -> bool {
    sdk && windows_worker(image)
}

// Only locally selected, architecture-matched console executables. Never
// substitute a DLL loader for a worker. This checks the file format at import,
// not the trustworthiness of the image. Windows loads it inside AppContainer.
#[cfg(any(windows, test))]
fn windows_worker(image: &[u8]) -> bool {
    let machine: u16 = match std::env::consts::ARCH {
        "x86_64" => 0x8664,
        "aarch64" => 0xaa64,
        _ => return false,
    };
    if image.len() < 64 || !image.starts_with(b"MZ") {
        return false;
    }
    let offset = u32::from_le_bytes(image[60..64].try_into().unwrap()) as usize;
    let Some(pe) = image.get(offset..) else {
        return false;
    };
    if offset < 64 || pe.len() < 24 + 70 || !pe.starts_with(b"PE\0\0") {
        return false;
    }
    let word = |i: usize| u16::from_le_bytes([pe[i], pe[i + 1]]);
    let sections = usize::from(word(6));
    let optional = usize::from(word(20));
    word(4) == machine
        && (1..=96).contains(&sections)
        && optional >= 70
        && 24 + optional + 40 * sections <= pe.len()
        && word(22) & 0x2002 == 0x0002 // executable, not a DLL
        && word(24) == 0x20b // PE32+
        && word(24 + 68) == 3 // console
}

fn parse(binding: &[u8], image: &[u8]) -> Result<(Manifest, String, bool)> {
    let b: Binding = serde_json::from_slice(binding).map_err(|_| Problem::InvalidPackage)?;
    let sdk = b.contract == "video-filter-worker/1";
    if !packaged::valid_core_id(&b.id)
        || !b.id.starts_with("core.video-filter.")
        || (!sdk && b.contract != "video-filter/1")
        || !settings::supported(&b.settings)
        || !valid_image(image, sdk)
    {
        return Err(Problem::InvalidPackage.into());
    }
    let description = if sdk {
        "Local SDK filter. Receives decoded pictures and frame timing in its own User sandbox."
    } else {
        "Local native filter. Receives decoded pictures and frame timing."
    };
    let manifest: Manifest = serde_json::from_value(json!({
        "id": format!("local.{}", &b.id[5..]), "name": b.name, "version": b.version,
        "description": description, "exclusive_filter": matches!(b.claims.filter,FilterMode::Exclusive),
        "publisher": "Unsigned local plugin", "category": "Video", "contract": CONTRACT,
        "platforms": [std::env::consts::OS], "settings": b.settings, "sha256": hex::encode(sha256(image))
    }))?;
    manifest.validate().map_err(|_| Problem::InvalidPackage)?;
    Ok((manifest, b.id, sdk))
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
use crate::plugins::bounded_file as read;

#[cfg(windows)]
fn read(path: &Path, limit: usize) -> Result<Vec<u8>> {
    use std::io::Read;
    // The supervisor pins the local drive and ancestors while opening a
    // regular file. Read the checked handle once. No plugin path survives.
    let file = streaming_worker_windows::open_package_file(&std::path::absolute(path)?)?;
    let len = file.metadata()?.len();
    if len > limit as u64 {
        return Err(Problem::InvalidPackage.into());
    }
    let mut data = Vec::with_capacity(len as usize);
    file.take(len + 1).read_to_end(&mut data)?;
    if data.len() as u64 != len {
        return Err(Problem::InvalidPackage.into());
    }
    Ok(data)
}

pub(crate) fn import(binding: &Path, library: &Path) -> Result<Installed> {
    let declaration = read(binding, MAX_BINDING).map_err(|_| Problem::InvalidPackage)?;
    let image = read(library, MAX_IMAGE).map_err(|_| Problem::InvalidPackage)?;
    let (manifest, _, sdk) = parse(&declaration, &image)?;
    if sdk != (library.extension().is_some_and(|ext| ext == "worker")) {
        return Err(Problem::InvalidPackage.into());
    }
    Ok(Installed {
        manifest,
        repo: SOURCE.to_owned(),
        bytes: hex::encode(image),
        local_binding: Some(String::from_utf8(declaration)?),
        enabled: false,
        key: String::new(),
        signature: String::new(),
        receipt: String::new(),
        config: Default::default(),
    })
}

pub(crate) fn checked(item: &Installed) -> Result<Image> {
    let binding = item
        .local_binding
        .as_deref()
        .ok_or(Problem::DamagedPackage)?;
    if item.repo != SOURCE
        || !item.key.is_empty()
        || !item.signature.is_empty()
        || !item.receipt.is_empty()
        || item.bytes.len() > MAX_IMAGE * 2
        || binding.len() > MAX_BINDING
    {
        return Err(Problem::DamagedPackage.into());
    }
    let bytes = hex::decode(&item.bytes).map_err(|_| Problem::DamagedPackage)?;
    let (manifest, id, sdk) =
        parse(binding.as_bytes(), &bytes).map_err(|_| Problem::DamagedPackage)?;
    if item.manifest != manifest {
        return Err(Problem::DamagedPackage.into());
    }
    Ok(Image {
        id,
        bytes,
        sdk_owner: sdk.then_some(manifest.id),
    })
}

#[cfg(all(test, any(target_arch = "x86_64", target_arch = "aarch64")))]
mod tests {
    use super::*;

    #[cfg(target_os = "linux")]
    #[test]
    fn snapshots_are_bounded_and_scoped_to_the_native_id() -> Result<()> {
        use std::{fs, os::unix::fs::symlink};
        let dir = tempfile::tempdir()?;
        let manager = crate::Manager::new(
            "probe",
            "1.0.0",
            crate::Paths {
                private_data: Some(dir.path().to_owned()),
                bundled_plugins: None,
            },
        )?;
        let root = crate::storage::ensure_plugin_root(&manager.paths, &manager.id)?;
        let id = "core.video-filter.test";
        let path = root.join(format!("{id}.data"));
        assert!(filter_data(&manager, id)?.is_empty());
        assert!(filter_data(&manager, "core.video-filter../other").is_err());
        fs::write(&path, vec![1; MAX_DATA])?;
        assert_eq!(filter_data(&manager, id)?.len(), MAX_DATA);
        assert!(filter_data(&manager, "core.video-filter.other")?.is_empty());
        fs::write(&path, vec![2; MAX_DATA + 1])?;
        assert!(filter_data(&manager, id).is_err());
        fs::rename(&path, root.join("other"))?;
        symlink("other", &path)?;
        assert!(filter_data(&manager, id).is_err());
        Ok(())
    }

    fn console() -> Vec<u8> {
        let mut image = vec![0; 64 + 24 + 240 + 40];
        image[..2].copy_from_slice(b"MZ");
        image[60] = 64;
        let pe = &mut image[64..];
        pe[..4].copy_from_slice(b"PE\0\0");
        pe[4..6].copy_from_slice(
            &if cfg!(target_arch = "x86_64") {
                0x8664u16
            } else {
                0xaa64u16
            }
            .to_le_bytes(),
        );
        pe[6] = 1;
        pe[20] = 240;
        pe[22] = 2;
        pe[24..26].copy_from_slice(&0x20bu16.to_le_bytes());
        pe[24 + 68] = 3;
        image
    }

    #[test]
    fn local_windows_header_requires_a_matching_console_executable() {
        let image = console();
        assert!(windows_worker(&image));
        for len in 0..image.len() {
            assert!(!windows_worker(&image[..len]));
        }
        for (offset, value) in [
            (0, 0),
            (60, 20),
            (63, 255),
            (64, 0),
            (68, 0),
            (70, 0),
            (84, 68),
            (86, 0),
            (87, 0x20),
            (89, 1),
            (156, 2),
        ] {
            let mut invalid = image.clone();
            invalid[offset] = value;
            assert!(!windows_worker(&invalid), "offset {offset}");
        }
    }

    #[test]
    fn local_stack_is_bounded_and_reports_each_verified_owner() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let binding = dir.path().join("probe.json");
        let worker = dir.path().join("probe.worker");
        std::fs::write(&worker, header())?;
        let mut state = super::super::store::State::default();
        for n in 0..=MAX_FILTERS {
            let b = json!({"id": format!("core.video-filter.probe{n}"), "name": "Probe",
                "version": "1.0.0", "contract": "video-filter-worker/1"});
            std::fs::write(&binding, serde_json::to_vec(&b)?)?;
            state.install_native(&binding, &worker)?;
            let id = format!("local.video-filter.probe{n}");
            let blocked = n == MAX_FILTERS;
            assert_eq!(
                state.issue_detail(&state.installed[&id].manifest).is_some(),
                blocked
            );
            assert_eq!(state.enable(&id, true).is_err(), blocked);
        }
        let (selected, active) = super::super::Selected::default().with_state(&state, true)?;
        let ids = selected.ids().collect::<Vec<_>>();
        assert_eq!(active.len(), MAX_FILTERS);
        assert_eq!(ids.len(), MAX_FILTERS);
        assert_eq!(ids[0], "local.video-filter.probe0");
        assert_eq!(ids[3], "local.video-filter.probe3");
        let id = "local.video-filter.probe2";
        state.installed.get_mut(id).unwrap().bytes.clear();
        assert!(state.selected(true).is_err());
        Ok(())
    }

    fn macho() -> Vec<u8> {
        let mut image = vec![0; 32];
        image[..4].copy_from_slice(&0xfeedfacfu32.to_le_bytes());
        image[4] = if cfg!(target_arch = "aarch64") { 12 } else { 7 };
        image[7] = 1;
        image[12] = 2;
        image
    }

    #[test]
    fn mac_filter_requires_native_executable() {
        let image = macho();
        assert!(mac_worker(&image));
        for n in 0..image.len() {
            assert!(!mac_worker(&image[..n]));
        }
        for i in [0, 4, 12] {
            let mut invalid = image.clone();
            invalid[i] ^= 4;
            assert!(!mac_worker(&invalid));
        }
    }

    fn header() -> Vec<u8> {
        #[cfg(target_os = "macos")]
        let image = macho();
        // A header suffices for admission. No executable code is needed here.
        #[cfg(windows)]
        let image = console();
        #[cfg(target_os = "linux")]
        let image = {
            let mut image = [0_u8; 64];
            image[..7].copy_from_slice(b"\x7fELF\x02\x01\x01");
            image[16] = 3;
            image[18] = if cfg!(target_arch = "x86_64") {
                62
            } else {
                183
            };
            image.to_vec()
        };
        image
    }

    #[test]
    fn local_images_start_disabled_and_are_rechecked_before_use() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let binding = dir.path().join("levels.json");
        let library = dir.path().join("levels.so");
        let executable = dir.path().join("levels.worker");
        let image = header();
        for path in [&library, &executable] {
            std::fs::write(path, &image)?;
        }
        for (contract, file, other, owner) in [
            ("video-filter/1", &library, &executable, None),
            (
                "video-filter-worker/1",
                &executable,
                &library,
                Some("local.video-filter.levels"),
            ),
        ] {
            let descriptor = json!({
                "id": "core.video-filter.levels", "name": "Levels",
                "version": "1.0.0", "contract": contract,
                "settings": [{ "key":"invert", "label":"Invert", "kind":"boolean", "default":false }]
            });
            std::fs::write(&binding, serde_json::to_vec(&descriptor)?)?;
            assert!(import(&binding, other).is_err());
            if cfg!(any(windows, target_os = "macos")) && owner.is_none() {
                assert!(import(&binding, file).is_err());
                continue;
            }
            let mut item = import(&binding, file)?;
            assert!(!item.enabled);
            assert!(item.manifest.platform_detail("1.0.0").is_none());
            let admitted = checked(&item)?;
            assert_eq!(admitted.id(), "core.video-filter.levels");
            assert_eq!(admitted.bytes(), image);
            assert_eq!(admitted.sdk_owner(), owner);
            item.receipt = "repository".into();
            assert!(checked(&item).is_err());
            item.receipt.clear();
            item.bytes.push_str("00");
            assert!(checked(&item).is_err());
        }
        Ok(())
    }
}
