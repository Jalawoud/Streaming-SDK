use crate::{
    control::Result,
    plugins::windows_pipe::{Pipe, pair},
};
use std::{fs::File, io, path::Path, time::Instant};
use vibeshine_sdk_sandbox::{Local, Sandbox, WorkerProcess};

pub(super) const EXTENSION: &str = "dll";
pub(super) const MAGIC: &[u8] = b"MZ";

pub(super) fn open(path: &Path) -> io::Result<File> {
    // Pin local drive parents and reject reparse points, special files and
    // alternate data streams. No handle to the source ever enters the job.
    vibeshine_sdk_sandbox::windows::open_package_file(path)
}

pub(super) struct Endpoint {
    reader: Pipe,
    writer: Pipe,
}

impl Endpoint {
    pub(super) fn spawn(sandbox: Sandbox<'_>) -> Result<(Self, WorkerProcess<Local>)> {
        // Duplicate only the child end. Windows promises independently
        // closable stdin and stdout even in a DETACHED_PROCESS.
        let (reader, writer, child) = pair()?;
        let process = sandbox.spawn(child.try_clone()?.into(), child.into())?;
        Ok((Self { reader, writer }, process))
    }
    pub(super) fn write(&mut self, buf: &[u8], until: Instant) -> io::Result<usize> {
        self.writer.write(buf, until)
    }
    pub(super) fn read(&mut self, buf: &mut [u8], until: Instant) -> io::Result<usize> {
        self.reader.read(buf, until)
    }
}
