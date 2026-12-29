//! Start a private, offscreen Windows launcher. Nothing in the selected
//! scene, including a QML helper DLL, is loaded by this process.
use crate::control::Result;
#[cfg(windows)]
use std::io::{self, Read};
use std::path::{Path, PathBuf};

const PREFIX: &str = "core.launcher-ui.";

// The host already checked this binding. Check it again against the requested
// ID when taking the snapshot, without accepting a path from the command line.
fn binding(bytes: &[u8], id: &str) -> Result<()> {
    let item: serde_json::Value = serde_json::from_slice(bytes)?;
    let parts = id
        .strip_prefix(PREFIX)
        .ok_or("invalid external launcher ID")?;
    if id.len() > 64
        || parts.split('.').any(|s| {
            !s.starts_with(|c: char| c.is_ascii_lowercase())
                || !s
                    .bytes()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
        })
        || item["id"] != id
        || item["contract"] != "launcher-ui/1"
        || item["name"]
            .as_str()
            .is_none_or(|s| s.trim().is_empty() || s.len() > 128 || s.chars().any(char::is_control))
    {
        return Err("invalid external launcher binding".into());
    }
    if let Some(request) = item.get("privileges") {
        let defaults = serde_json::json!({"level":"user","required":[],"optional":[]});
        if request
            .as_object()
            .is_none_or(|privileges| privileges.iter().any(|(k, v)| defaults.get(k) != Some(v)))
        {
            return Err("unsupported launcher privileges".into());
        }
    }
    Ok(())
}

fn runtime_dll(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    let Some(stem) = name.strip_suffix(".dll") else {
        return false;
    };
    matches!(
        stem,
        "sdl3"
            | "concrt140"
            | "vcruntime140"
            | "vcruntime140_1"
            | "msvcp140"
            | "msvcp140_1"
            | "msvcp140_2"
            | "msvcp140_atomic_wait"
            | "msvcp140_codecvt_ids"
            | "d3dcompiler_47"
    ) || (stem.starts_with("qt6") && stem.bytes().all(|b| b.is_ascii_alphanumeric()))
}

#[cfg(windows)]
fn snapshot(path: &Path, limit: usize) -> io::Result<Vec<u8>> {
    let mut data = Vec::new();
    streaming_sandbox::windows::open_package_file(path)?
        .take(limit as u64 + 1)
        .read_to_end(&mut data)?;
    if data.is_empty() || data.len() > limit {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(data)
}

// Legacy helpers use Publisher/Scene for module Publisher.Scene. Only
// restore capitalization from the manifest after checking the selector.
fn module_path(suffix: &str, qmldir: &[u8]) -> Result<PathBuf> {
    let name = std::str::from_utf8(qmldir)?
        .lines()
        .next()
        .and_then(|l| l.strip_prefix("module "))
        .ok_or("missing QML module")?
        .trim();
    if !name.eq_ignore_ascii_case(suffix) {
        return Err("QML module does not match launcher".into());
    }
    Ok(Path::new("qml").join(name.split('.').collect::<PathBuf>()))
}

#[cfg(windows)]
struct Package<'a> {
    root: &'a Path,
    files: Vec<(PathBuf, Vec<u8>)>,
    remaining: usize,
}

#[cfg(windows)]
impl Package<'_> {
    fn add(&mut self, name: &Path, data: Vec<u8>) -> Result<()> {
        if self.files.len() >= 4096 {
            return Err("too many launcher files".into());
        }
        self.remaining = self
            .remaining
            .checked_sub(data.len())
            .ok_or("launcher too large")?;
        self.files.push((name.into(), data));
        Ok(())
    }

    fn copy(&mut self, name: &Path, optional: bool) -> Result<()> {
        let path = self.root.join(name);
        match snapshot(&path, self.remaining.min(128 << 20)) {
            Err(e) if optional && e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(format!("cannot stage {}: {e}", name.display()).into()),
            Ok(bytes) => self.add(name, bytes),
        }
    }

    fn helper(&mut self, suffix: &str) -> Result<()> {
        if !suffix.contains('.')
            || suffix.contains('-')
            || matches!(
                suffix.split('.').next(),
                Some("qtquick" | "qtqml" | "qtcore" | "qml" | "qt")
            )
        {
            return Ok(());
        }
        let dir = self
            .root
            .join("qml")
            .join(suffix.split('.').collect::<PathBuf>());
        let descriptor = match snapshot(&dir.join("qmldir"), 16384) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            result => result?,
        };
        let dest = module_path(suffix, &descriptor)?;
        let dll = format!("{}.dll", suffix.replace('.', "-"));
        let image = snapshot(&dir.join(&dll), 32 << 20)?;
        self.add(&dest.join("qmldir"), descriptor)?;
        self.add(&dest.join(dll), image)
    }

    // windeployqt lays out DLLs beside the executable and the selected
    // Qt Quick modules under qml/. Do not walk other publishers' trees.
    fn qt(&mut self) -> Result<()> {
        self.add(
            Path::new("qt.conf"),
            b"[Paths]\nPrefix=.\nPlugins=.\nQmlImports=qml\n".to_vec(),
        )?;
        self.copy(Path::new("platforms/qoffscreen.dll"), false)?;
        for name in [
            "imageformats/qsvg.dll",
            "imageformats/qjpeg.dll",
            "imageformats/qgif.dll",
            "imageformats/qwebp.dll",
            "iconengines/qsvgicon.dll",
        ] {
            self.copy(Path::new(name), true)?;
        }
        for dir in [
            "",
            "qml/QML",
            "qml/QtCore",
            "qml/QtQml",
            "qml/QtQml/Models",
            "qml/QtQml/WorkerScript",
            "qml/QtQuick",
            "qml/QtQuick/Window",
            "qml/QtQuick/Controls",
            "qml/QtQuick/Controls/impl",
            "qml/QtQuick/Controls/Basic",
            "qml/QtQuick/Controls/Basic/impl",
            "qml/QtQuick/Templates",
            "qml/QtQuick/Layouts",
            "qml/QtQuick/Dialogs",
            "qml/QtQuick/Dialogs/quickimpl",
            "qml/QtQuick/Effects",
            "qml/QtQuick/Shapes",
        ] {
            let entries = match streaming_sandbox::windows::read_package_dir(&self.root.join(dir)) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                result => result?,
            };
            for filename in entries {
                let Some(name) = filename.to_str() else {
                    continue;
                };
                let include = if dir.is_empty() {
                    runtime_dll(name)
                } else {
                    name == "qmldir"
                        || name.ends_with(".dll")
                        || name.ends_with(".qml")
                        || name.ends_with(".js")
                };
                if include {
                    self.copy(&Path::new(dir).join(name), false)?;
                }
            }
        }
        Ok(())
    }
}

#[cfg(windows)]
pub(super) fn run(id: &str, smoke: bool) -> Result<()> {
    use std::os::windows::io::AsHandle;
    if !crate::plugins::authority::isolated() {
        return Err("launcher sandbox disabled".into());
    }
    let exe = std::env::current_exe()?;
    let launcher = exe.parent().ok_or("missing executable directory")?.join(
        crate::application()
            .launcher
            .ok_or("no launcher configured")?,
    );
    let root = launcher.parent().ok_or("missing launcher directory")?;
    let core = root.join("core-plugins");
    let scene = if id == "core.launcher-ui" {
        crate::plugins::manager()
            .isolated_scene()?
            .ok_or("no signed launcher selection")?
    } else {
        binding(&snapshot(&core.join("launcher-ui.json"), 4096)?, id)?;
        snapshot(&core.join(format!("{id}.rcc")), 64 << 20)?
    };
    let worker = snapshot(&launcher, 128 << 20)?;
    let mut package = Package {
        root,
        files: Vec::new(),
        remaining: 512 << 20,
    };
    package.add(Path::new("scene.rcc"), scene)?;
    if let Some(suffix) = id.strip_prefix(PREFIX) {
        package.helper(suffix)?;
    }
    package.qt()?;

    let mut child = streaming_sandbox::windows::spawn_scene_checked(
        &worker,
        &package.files,
        smoke,
        io::stdin().as_handle().try_clone_to_owned()?,
        io::stdout().as_handle().try_clone_to_owned()?,
        io::stderr().as_handle().try_clone_to_owned()?,
    )?;
    drop(package);
    drop(worker);
    loop {
        if let Some(status) = child.try_wait()? {
            return if status.success() {
                Ok(())
            } else {
                Err(format!("launcher worker exited: {status}").into())
            };
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_selected_external_launcher() {
        let id = "core.launcher-ui.vendor.gamepad";
        let mut item = serde_json::json!({"name":"Gamepad", "contract":"launcher-ui/1", "id":id});
        assert!(binding(item.to_string().as_bytes(), id).is_ok());
        assert!(binding(item.to_string().as_bytes(), "core.launcher-ui.vendor.other").is_err());
        for invalid in [
            "core.launcher-ui",
            "core.launcher-ui..vendor",
            "core.launcher-ui.vendor/scene",
            "core.launcher-ui.Vendor",
        ] {
            item["id"] = invalid.into();
            assert!(binding(item.to_string().as_bytes(), invalid).is_err());
        }
        item["id"] = id.into();
        item["privileges"] = serde_json::json!({"level":"user", "required":[]});
        assert!(binding(item.to_string().as_bytes(), id).is_ok());
        item["privileges"]["required"] = serde_json::json!(["network"]);
        assert!(binding(item.to_string().as_bytes(), id).is_err());
    }

    #[test]
    fn limits_runtime_and_helper_names() {
        assert!(runtime_dll("Qt6QuickControls2Basic.dll"));
        assert!(!runtime_dll("vendor.dll"));
        assert!(!runtime_dll("Qt6Core.ini"));
        assert_eq!(
            module_path(
                "vendor.scene",
                b"module Vendor.Scene\nplugin vendor-scene\n"
            )
            .unwrap(),
            Path::new("qml/Vendor/Scene")
        );
        assert!(module_path("vendor.scene", b"module QtQuick.Controls\n").is_err());
    }
}
