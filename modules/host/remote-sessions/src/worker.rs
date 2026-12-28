//! Install the same session menu from a signed SDK package.
fn main() -> Result<(), Box<dyn std::error::Error>> {
    streaming_host_sdk::client::worker::router(streaming_host_remote_sessions::RemoteSessions)?
        .publish()?;
    Ok(())
}
