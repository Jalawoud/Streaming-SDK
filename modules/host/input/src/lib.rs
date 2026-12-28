//! Host virtual-key to HID and evdev mappings. Each process uses one snapshot
//! so releases always match the corresponding key presses.
mod host;
pub use host::KEYS as BUNDLED_KEYS;
pub use managed::{HOST, KEYS};

mod managed {
    use super::*;
    use std::sync::LazyLock;
    use streaming_updates::{Module, Result, selected};

    type Host = Vec<(u8, u16, u16)>;
    fn host_map(bytes: &[u8]) -> Result<Host> {
        let rows: Host = serde_json::from_slice(bytes)?;
        if rows.is_empty()
            || rows.len() > 255
            || rows.iter().any(|&(key, hid, ev)| {
                key == 0 || !(1..=255).contains(&hid) || !(1..=255).contains(&ev)
            })
            || rows
                .iter()
                .map(|r| r.0)
                .collect::<std::collections::BTreeSet<_>>()
                .len()
                != rows.len()
        {
            return Err("invalid host keyboard mapping".into());
        }
        Ok(rows)
    }
    pub const HOST: Module = Module {
        id: "host.input.devices",
        contract: "vk-hid-evdev/1",
        target: "any",
        bundled: env!("CARGO_PKG_VERSION"),
        limit: 16384,
        validate: |b| host_map(b).map(drop),
    };
    pub static KEYS: LazyLock<Host> = LazyLock::new(|| {
        selected(&HOST)
            .and_then(|file| file.map(|i| host_map(&i.bytes)).transpose())
            .unwrap_or_else(|_| {
                eprintln!(
                    "{} verification failed, using bundled keyboard mapping",
                    HOST.id
                );
                None
            })
            .unwrap_or_else(|| BUNDLED_KEYS.to_vec())
    });

    #[test]
    fn defaults_round_trip() {
        assert_eq!(
            host_map(&serde_json::to_vec(BUNDLED_KEYS).unwrap()).unwrap(),
            BUNDLED_KEYS
        );
        assert!(host_map(b"[[1,2,999]]").is_err());
    }
}
