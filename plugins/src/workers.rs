//! Stock SDK User worker images. A pin authorizes exactly one role and
//! wire revision. No path from the store is opened as a native library.
use crate::Result;
use streaming_updates::{Module, TARGET};

pub struct Worker {
    pub owner: &'static str,
    pub module: Module<'static>,
}

macro_rules! worker {
    ($name:literal) => {
        Worker {
            owner: concat!("core.", $name),
            module: Module {
                id: concat!("client.worker.", $name),
                target: TARGET,
                contract: "client-worker/3",
                bundled: "1.0.0",
                limit: 16 << 20,
                validate: |bytes| {
                    let image = bytes
                        .strip_prefix(concat!("STCORE03\ncore.", $name, "\n").as_bytes())
                        .ok_or("worker role or protocol mismatch")?;
                    streaming_updates::library_format(image)
                },
            },
        }
    };
}

pub(crate) static WORKERS: &[Worker] = &[
    worker!("launcher-ui"),
    worker!("launcher-input"),
    worker!("input-policy"),
    worker!("video-decoder"),
    #[cfg(target_os = "linux")]
    worker!("sdl-render"),
    worker!("grayscale"),
    worker!("hud"),
    worker!("vrr"),
    worker!("video-repair.fsr3"),
    worker!("opus-sdl"),
    worker!("common-c"),
    worker!("host-provider.gamestream"),
    worker!("session-provider.gamestream"),
    worker!("sdl-desktop"),
    worker!("sdl-gamepad"),
    worker!("multiseat"),
    #[cfg(windows)]
    worker!("dxgi-render"),
    #[cfg(windows)]
    worker!("xinput"),
    #[cfg(target_os = "linux")]
    worker!("stereo-worker"),
];

impl Worker {
    /// Only verified in-memory bytes cross into Sandbox::new. Reopening
    /// Installed::path here would allow replacement after verification.
    pub fn selected(&self) -> Result<Option<(String, Vec<u8>)>> {
        let Some(mut selection) = streaming_updates::selected(&self.module)? else {
            return Ok(None);
        };
        let header = format!("STCORE03\n{}\n", self.owner);
        if !selection.bytes.starts_with(header.as_bytes()) {
            return Err("selected worker identity mismatch".into());
        }
        selection.bytes.drain(..header.len());
        Ok(Some((selection.version.to_string(), selection.bytes)))
    }
}
