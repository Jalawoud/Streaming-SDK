#[path = "../../../examples/render/client.rs"]
mod review;
fn main() -> streaming_client_launch_sdk::Result<()> {
    streaming_client_launch_sdk::actions::serve("core.review", review::DESCRIBE)
}
