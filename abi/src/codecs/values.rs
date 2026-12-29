//! Framing and size validation. No library lookup, provider or adapter selection.
use crate::common::*;
#[cfg(target_os = "linux")]
use serde::Deserialize;
#[cfg(target_os = "linux")]
use streaming_host_encode_pyrowave::PyroWaveProvider;

#[cfg(not(feature = "host-modules"))]
pub fn open(config: &[u8], _peer: Option<Peer>) -> Result<Box<dyn Endpoint>> {
    open_values(config, call)
}

pub(super) fn call(method: &str, input: &[u8]) -> Result<Vec<u8>> {
    match method {
        "av1_access_unit_is_framed" => {
            let Some((&keyframe @ (0 | 1), bytes)) = input.split_first() else {
                return Err(Error::invalid(
                    "Expected a binary keyframe flag of zero or one",
                ));
            };
            json(streaming_host_encode::av1_access_unit_is_framed(
                bytes,
                keyframe == 1,
            ))
        }
        #[cfg(target_os = "linux")]
        "pyrowave.supports_dmabuf_size" => {
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct Sizes {
                capture: (u32, u32),
                output: (u32, u32),
            }
            let Sizes { capture, output } = parse(input)?;
            json(PyroWaveProvider::supports_dmabuf_size(capture, output))
        }
        _ => Err(Error::unsupported()),
    }
}
