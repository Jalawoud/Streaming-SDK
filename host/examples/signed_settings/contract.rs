//! The public client contract for a single settings owner.
use crate::sdk::{
    interfaces::Method,
    settings::{PeerEdits, peer::Setting},
};

pub const API: &str = "example.signed.settings";
pub const READ: Method<(), View> = Method::new(API, 1, 0, "read");
pub const DECLARE: Method<PeerEdits, ()> = Method::new(API, 1, 0, "declare");
pub const LEVEL: Setting<u8> = Setting::new(API, 1, "level");
pub const LOCKED: Setting<bool> = Setting::new(API, 1, "locked");

#[derive(Debug, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
pub struct View {
    pub caller: String,
    pub launches: u32,
    pub revision: u64,
    pub level: u8,
    pub locked: bool,
}
