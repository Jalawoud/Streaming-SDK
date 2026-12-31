pub(super) use crate::plugins::windows_pipe::Endpoint;
use std::{fs::File, io, path::Path};

pub(super) const EXTENSION: &str = "dll";
pub(super) const MAGIC: &[u8] = b"MZ";

pub(super) fn valid_draw_device(value: &str) -> bool {
    value == "hardware"
}

#[allow(unsafe_code)]
pub(crate) fn headless() -> bool {
    unsafe extern "C" {
        fn streaming_media_headless() -> bool;
    }
    // SAFETY: this linked player entry only reads its own station flags.
    unsafe { streaming_media_headless() }
}

pub(super) fn open(path: &Path) -> io::Result<File> {
    // Pin local drive parents and reject reparse points, special files and
    // alternate data streams. No handle to the source ever enters the job.
    streaming_sandbox::windows::open_package_file(path)
}
