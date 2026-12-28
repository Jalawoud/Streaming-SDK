//! Exercise the normal worker protocol over two single-use test surfaces.
use std::{
    io,
    os::fd::{AsRawFd, FromRawFd, OwnedFd},
};
use streaming_host_sdk::{
    frame_processor::{self, Frame, Processor},
    logging::{FailureAction, Warning},
    outcome::Decision,
};

unsafe extern "C" {
    fn process_test_frame(input: i32, output: i32) -> i32;
}

struct Invert;

impl Processor for Invert {
    fn process(&mut self, frame: Frame<'_>, decision: &mut Decision) -> io::Result<OwnedFd> {
        assert_eq!((frame.sequence, frame.timestamp_ns), (23, 200));
        // SAFETY: The host verified distinct 64x64 XR24 mappings and completed
        // both acquire fences. The helper borrows these descriptors synchronously.
        let fence =
            unsafe { process_test_frame(frame.input.as_raw_fd(), frame.output.as_raw_fd()) };
        if fence < 0 {
            *decision = Decision::with_explanation(
                Warning::new(
                    "Synthetic frame processing failed",
                    "The test surfaces could not be copied or synchronized",
                    "Do not submit the output frame.",
                )
                .for_operation("frame.process", FailureAction::FailOperation),
            );
            return Err(io::Error::last_os_error());
        }
        // SAFETY: export_fence returned an independently owned sync_file.
        Ok(decision.fulfill(unsafe { OwnedFd::from_raw_fd(fence) }))
    }
}

fn main() -> io::Result<()> {
    frame_processor::serve(|format, _| {
        assert_eq!((format.width, format.height), (64, 64));
        Ok(Invert)
    })
}
