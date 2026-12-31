//! Publish the same read-only offer as the linked studio example.
#[allow(dead_code)]
#[path = "../../examples/render/host.rs"]
mod review;

#[cfg(any(target_os = "linux", windows))]
fn main() -> std::io::Result<()> {
    streaming_host_sdk::isolated::publish_target(|| review::TARGET.current().map(str::to_owned))
}

#[cfg(not(any(target_os = "linux", windows)))]
fn main() {
    panic!("Signed target resolution requires Linux or Windows");
}
