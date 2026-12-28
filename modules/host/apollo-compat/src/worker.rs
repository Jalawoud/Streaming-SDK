//! Independently packaged client protocol provider.
fn main() -> Result<(), Box<dyn std::error::Error>> {
    streaming_host_sdk::client::worker::router(streaming_host_apollo::Apollo)?.publish()?;
    Ok(())
}
