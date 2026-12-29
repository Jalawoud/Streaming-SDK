//! Shared severity parser for the plugin manager and the standalone ABI.
//! Keep this module independent of all storage and diagnostic services.
pub(super) fn parse(value: &serde_json::Value) -> Option<u8> {
    if let Some(level) = value.as_u64().and_then(|level| u8::try_from(level).ok()) {
        return (level <= 6).then_some(level);
    }
    let text = value.as_str()?;
    let level = match text.to_ascii_lowercase().as_str() {
        "trace" | "verbose" => 0,
        "debug" => 1,
        "info" => 2,
        "warn" | "warning" => 3,
        "error" => 4,
        "fatal" => 5,
        "off" | "none" => 6,
        _ => text.parse::<u8>().ok()?,
    };
    (level <= 6).then_some(level)
}
