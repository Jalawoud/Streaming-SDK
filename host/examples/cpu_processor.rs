//! Independent example. Invert each color channel and preserve opacity.
#[cfg(any(target_os = "linux", windows))]
fn main() -> std::io::Result<()> {
    use streaming_host_sdk::{
        cpu_processor::{self, Processor},
        outcome::Decision,
    };
    struct Invert;
    impl Processor for Invert {
        fn process(&mut self, _: u64, _: u64, pixels: &mut [u8], decision: &mut Decision) -> bool {
            for pixel in pixels.as_chunks_mut::<4>().0 {
                for channel in &mut pixel[..3] {
                    *channel = 255 - *channel;
                }
            }
            decision.fulfill(true)
        }
    }
    cpu_processor::serve(|_| Ok(Invert))
}

#[cfg(not(any(target_os = "linux", windows)))]
fn main() {
    panic!("The restricted CPU processor requires Linux or Windows");
}
