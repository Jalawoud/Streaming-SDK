//! Read static settings declarations without creating a display runtime.
use crate::common::*;

#[cfg(not(feature = "host-modules"))]
pub fn open(config: &[u8], _peer: Option<Peer>) -> Result<Box<dyn Endpoint>> {
    open_values(config, call)
}

pub(super) fn empty(input: &[u8]) -> Result<()> {
    if !input.is_empty() {
        return Err(Error::invalid("expected empty display input"));
    }
    Ok(())
}

pub(super) fn call(method: &str, input: &[u8]) -> Result<Vec<u8>> {
    match method {
        "schema" => {
            empty(input)?;
            json(streaming_host_display_engine::schema())
        }
        "capture.schema" => {
            empty(input)?;
            json(streaming_host_virtual_screen::settings::schema())
        }
        _ => Err(Error::unsupported()),
    }
}
