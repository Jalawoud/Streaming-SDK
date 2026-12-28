//! Stock video and audio use two independent duplex streams.
use super::Stream;
pub(super) use crate::plugins::windows_pipe::Pipe;
use crate::plugins::windows_pipe::pair;
use std::io::{self, PipeReader, PipeWriter};

pub(super) const STREAMS: usize = 2;

pub(super) fn pipes() -> io::Result<([Stream; STREAMS], PipeReader, PipeWriter)> {
    let (reader, writer, stdin) = pair()?;
    let video = Stream::new(reader, writer);
    let (reader, writer, stdout) = pair()?;
    let audio = Stream::new(reader, writer);
    Ok(([video, audio], stdin.into(), stdout.into()))
}
