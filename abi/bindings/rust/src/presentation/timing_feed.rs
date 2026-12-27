//! Read-only timing observations and HUD layout validation.
pub use super::timing_types::*;
use crate::Endpoint;

/// The compact layout produced by the SDK for the in-surface stats display.
#[derive(Clone, Copy, Debug)]
pub struct StatsLayout([u8; 6]);

impl Default for StatsLayout {
    fn default() -> Self {
        Self::load("timing.layout", &[]).expect("SDK did not provide its default stats layout")
    }
}

impl StatsLayout {
    /// Validate a stats-layout/1 document and obtain its renderer layout.
    pub fn parse(json: &[u8]) -> Result<Self, String> {
        Self::load("timing.layout.parse", json)
    }

    fn load(method: &str, input: &[u8]) -> Result<Self, String> {
        let bytes = Endpoint::open("viewer", b"{}")
            .and_then(|mut viewer| viewer.call(method, input))
            .map_err(|error| error.message)?;
        bytes
            .try_into()
            .map(Self)
            .map_err(|_| "invalid SDK layout size".into())
    }

    #[doc(hidden)]
    pub fn renderer_bytes(&self) -> &[u8; 6] {
        &self.0
    }
}
