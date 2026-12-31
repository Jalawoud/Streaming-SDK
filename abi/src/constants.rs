//! Public values from this build's SDK providers. No handlers, validators,
//! registrations or process environment are consulted during discovery.
use crate::common::{Error, Result, json};
use serde::Serialize;
use serde_json::Value;
use std::collections::BTreeMap;

struct Values<'a> {
    prefix: &'a str,
    entries: BTreeMap<&'static str, Value>,
}

impl Values<'_> {
    fn put(&mut self, key: &'static str, value: impl Serialize) -> Result<()> {
        if key.starts_with(self.prefix)
            && self
                .entries
                .insert(key, serde_json::to_value(value)?)
                .is_some()
        {
            return Err(Error::failed("duplicate SDK constant"));
        }
        Ok(())
    }
}

// Paths in the public inventory can differ from the paths Rust re-exports
// to consumers. Never infer values from the spelling of a symbol.
macro_rules! values {
    ($out:ident, $prefix:literal, $module:path, $($item:ident),+ $(,)?) => {{
        use $module as source;
        $($out.put(concat!($prefix, "::", stringify!($item)), source::$item)?;)+
    }};
}

#[cfg(feature = "host-api")]
mod host_values;
#[cfg(any(
    feature = "host-console",
    feature = "client-modules",
    feature = "host-protocol-values"
))]
mod modules;
#[cfg(feature = "host-api")]
mod portable;
#[cfg(test)]
mod tests;

pub(crate) fn read(input: &[u8]) -> Result<Vec<u8>> {
    let prefix = std::str::from_utf8(input).map_err(Error::invalid)?;
    if !prefix
        .bytes()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b':'))
    {
        return Err(Error::invalid("expected an SDK symbol prefix"));
    }
    let mut out = Values {
        prefix,
        entries: BTreeMap::new(),
    };
    #[cfg(feature = "host-api")]
    host_values::add(&mut out)?;
    #[cfg(feature = "host-api")]
    portable::add(&mut out)?;
    #[cfg(any(
        feature = "host-console",
        feature = "client-modules",
        feature = "host-protocol-values"
    ))]
    modules::add(&mut out)?;
    #[cfg(any(feature = "client-managers", feature = "client"))]
    viewer(&mut out)?;
    #[cfg(any(feature = "client", feature = "client-values"))]
    values!(
        out,
        "streaming_client_runtime",
        crate::client,
        RUNTIME_VERSION
    );
    values!(out, "streaming_updates", streaming_updates, TARGET);
    #[cfg(feature = "client-api")]
    values!(
        out,
        "streaming_client_sdk::timing_feed",
        streaming_client_sdk::timing_feed,
        CONTRACT
    );
    values!(
        out,
        "streaming_compat::controller::HapticsPcm",
        streaming_compat::controller::HapticsPcm,
        CAPABILITY,
        FRAME_BYTES,
        MAX_FRAMES,
        PACKET,
        RATE
    );
    values!(
        out,
        "streaming_compat::offer",
        streaming_compat::offer,
        HERMES,
        PYRO_MASK,
        REVISION
    );
    values!(
        out,
        "streaming_compat::video",
        streaming_compat::video,
        LOST,
        MAX_BYTES,
        MAX_PACKETS,
        RECORD_START
    );
    json(out.entries)
}

#[cfg(any(feature = "client-managers", feature = "client"))]
fn viewer(out: &mut Values<'_>) -> Result<()> {
    use streaming_client_plugins::{FaceMap, Slot};
    values!(
        out,
        "streaming_client_plugins::native",
        streaming_client_plugins::native,
        RENDER_DECODE_OUTPUT,
        RENDER_RGBA
    );
    values!(
        out,
        "streaming_client_plugins::native::extra",
        streaming_client_plugins::native::extra,
        PAD_SNAPSHOT
    );
    values!(
        out,
        "streaming_client_plugins::viewer",
        streaming_client_plugins::viewer,
        REPLY_LIMIT,
        REQUEST_LIMIT
    );
    values!(
        out,
        "streaming_client_plugins::plugins",
        streaming_client_plugins,
        GRAYSCALE_ID
    );
    #[cfg(any(target_os = "linux", windows))]
    values!(
        out,
        "streaming_client_plugins::plugins::local",
        streaming_client_plugins::local,
        MAX_IMAGE
    );
    #[cfg(target_os = "linux")]
    values!(
        out,
        "streaming_client_plugins::plugins::local",
        streaming_client_plugins::local,
        MAX_DATA
    );
    values!(
        out,
        "streaming_client_plugins::plugins::packaged",
        streaming_client_plugins::packaged,
        EFFECT,
        KEYS,
        MOUSE,
        PLACE,
        TOUCH,
        VIEW
    );
    values!(
        out,
        "streaming_client_plugins::plugins::protocol",
        streaming_client_plugins::protocol,
        MAX_ARGUMENTS
    );
    values!(
        out,
        "streaming_client_plugins::plugins::repository",
        streaming_client_plugins::repository,
        OFFICIAL
    );
    values!(
        out,
        "streaming_client_plugins::routes",
        streaming_client_plugins::routes,
        MAX_HTTP
    );
    // Recover each destination by applying the provider's own permutation.
    let swap = [0, 1, 2, 3].map(|bit| FaceMap::SWAP.apply(0x1000 << bit).trailing_zeros() - 12);
    out.put("streaming_client_plugins::plugins::FaceMap::SWAP", swap)?;
    out.put(
        "streaming_client_plugins::plugins::packaged::Slot::MEDIA",
        Slot::MEDIA
            .iter()
            .map(|slot| slot.layout().0)
            .collect::<Vec<_>>(),
    )
}
