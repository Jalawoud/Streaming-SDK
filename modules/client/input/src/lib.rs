//! Client keyboard mapping, signed native device packages and playback policy.
mod client;
pub mod package;
pub mod policy;

pub fn bundled_client() -> Vec<(u32, u8)> {
    (0..512)
        .filter_map(|s| client::vk(s).map(|v| (s, v)))
        .collect()
}
pub use managed::{CLIENT, vk, vk_override};

mod managed {
    use super::*;
    use std::{collections::BTreeMap, sync::LazyLock};
    use streaming_updates::{Module, Result, selected};

    pub(super) type Client = BTreeMap<u32, u8>;

    pub(super) fn client_map(bytes: &[u8]) -> Result<Client> {
        let rows: Vec<(u32, u8)> = serde_json::from_slice(bytes)?;
        let map: Client = rows.iter().copied().collect();
        if map.is_empty()
            || map.len() != rows.len()
            || rows.iter().any(|&(s, v)| !(1..512).contains(&s) || v == 0)
        {
            return Err("invalid client keyboard mapping".into());
        }
        Ok(map)
    }
    pub const CLIENT: Module = Module {
        id: "client.input.devices",
        contract: "sdl-vk/1",
        target: "any",
        bundled: env!("CARGO_PKG_VERSION"),
        limit: 16384,
        validate: |b| client_map(b).map(drop),
    };
    /// A signed map replaces the entire keyboard layout. If present, an
    /// unmapped scancode must remain unmapped even when the bundled mapping
    /// comes from a worker in another process.
    pub fn vk_override(s: u32) -> Option<Option<u8>> {
        static MAP: LazyLock<Option<Client>> = LazyLock::new(|| {
            selected(&CLIENT)
                .and_then(|file| file.map(|i| client_map(&i.bytes)).transpose())
                .unwrap_or_else(|_| {
                    eprintln!(
                        "{} verification failed, using bundled keyboard mapping",
                        CLIENT.id
                    );
                    None
                })
        });
        super::package::map()
            .or_else(|| MAP.as_ref())
            .map(|m| m.get(&s).copied())
    }
    pub fn vk(s: u32) -> Option<u8> {
        vk_override(s).unwrap_or_else(|| client::vk(s))
    }
    #[test]
    fn defaults_round_trip() {
        assert_eq!(
            client_map(&serde_json::to_vec(&bundled_client()).unwrap()).unwrap()[&4],
            65
        );
        assert!(client_map(b"[[4,1],[4,2]]").is_err());
    }
}
