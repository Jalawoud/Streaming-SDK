//! Numeric and named thresholds only, without starting a logger.
use crate::common::*;
use serde_json::Value;

#[cfg(not(feature = "host-managers"))]
#[path = "../../../host-plugins/src/log_level.rs"]
mod log_level;
#[cfg(not(feature = "host-managers"))]
use log_level::parse as parse_log_level;
#[cfg(feature = "host-managers")]
use streaming_host_plugins::parse_log_level;

#[cfg(not(feature = "host-managers"))]
pub fn open(config: &[u8], _peer: Option<Peer>) -> Result<Box<dyn Endpoint>> {
    open_values(config, call)
}

pub(super) fn level(value: &Value) -> Result<u8> {
    parse_log_level(value).ok_or_else(|| Error::invalid("invalid log severity"))
}

pub(super) fn call(method: &str, input: &[u8]) -> Result<Vec<u8>> {
    match method {
        "parse_log_level" => json(level(&parse(input)?)?),
        _ => Err(Error::unsupported()),
    }
}
