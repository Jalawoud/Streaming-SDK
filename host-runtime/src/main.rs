//! Minimal unbranded host for SDK users and standalone testing.
fn main() -> Result<(), streaming_host_runtime::Error> {
    streaming_host_runtime::Application::default().run()
}
