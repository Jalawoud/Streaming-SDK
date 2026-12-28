//! Signed presentation policy for built-in renderers. The provider sees
//! completed samples only, never the timing collector or the graphics device.
use libloading::Library;
use std::ffi::c_void;
use streaming_client_sdk::timing_feed::StatsLayout;
use streaming_updates::{Module, Result, TARGET};

pub const MODULE: Module = Module {
    id: "client.video.hud",
    contract: "hud-presentation/1",
    target: TARGET,
    bundled: env!("CARGO_PKG_VERSION"),
    limit: 8 << 20,
    validate: streaming_updates::library_format,
};

/// Inputs and outputs are the borrowed C structures in hud_provider.h.
pub type Format = unsafe extern "C" fn(*const c_void, *mut c_void) -> i32;
type Layout = unsafe extern "C" fn(*mut u8, usize) -> usize;

pub struct Presentation {
    pub layout: StatsLayout,
    format: Format,
    _library: Library,
}

impl Presentation {
    /// The caller must retain this presentation until the renderer (including
    /// its raster thread) has shut down.
    pub fn formatter(&self) -> Format {
        self.format
    }

    fn load() -> Result<Option<Self>> {
        let Some(update) = streaming_updates::selected(&MODULE)? else {
            return Ok(None);
        };
        let mut bytes = [0; 4096];
        // SAFETY: the operator-pinned native publisher supplies this target's
        // hud-presentation/1 ABI. Validate the entire layout and both exports
        // before allowing any callback into a renderer. No buffer is retained.
        let (library, format, len) = unsafe {
            let library = Library::new(&update.path)?;
            let format = *library.get::<Format>(b"ml_hud_format_v1")?;
            let layout = library.get::<Layout>(b"ml_hud_layout_v1")?;
            let len = layout(bytes.as_mut_ptr(), bytes.len());
            (library, format, len)
        };
        let layout = StatsLayout::parse(bytes.get(..len).ok_or("oversized HUD layout")?)?;
        Ok(Some(Self {
            layout,
            format,
            _library: library,
        }))
    }

    /// Custom user layouts take precedence. A damaged selection must never
    /// prevent starting a stream or change timing-feed availability.
    pub fn for_layout(requested: StatsLayout) -> Option<Self> {
        if requested.renderer_bytes() != StatsLayout::default().renderer_bytes() {
            return None;
        }
        Self::load().unwrap_or_else(|error| {
            eprintln!("[stats] HUD update unavailable ({error}), using bundled presentation");
            None
        })
    }
}
