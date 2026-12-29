//! Load a single host-staged portable ABI library after OS isolation.
//! No native switch, path, broker, device or filesystem capability is accepted.
mod staged;
use std::{io, process::ExitCode};
use streaming_host_sdk::{
    privileges::{WORKER_INTERFACE, WORKER_MAJOR},
    session::media_copy::{self, Source},
};
use streaming_portable_session::isolated;

fn launch() -> Option<()> {
    let grants = staged::grants()?;
    if grants.operations().len() != 1 {
        return None;
    }
    let source = [Source::RawVideo, Source::CodedVideo, Source::Opus]
        .into_iter()
        .find(|source| grants.allows(WORKER_INTERFACE, WORKER_MAJOR, source.operation()))?;
    let mut host = staged::load()?;
    if !host.capabilities().observe() {
        return None;
    }
    let result = media_copy::serve(
        source,
        io::stdin().lock(),
        io::stdout().lock(),
        |info, sample, bytes| isolated::observe(&mut host, info, sample, bytes),
    );
    if !matches!(
        host.close().ok()?.outcome,
        streaming_portable_session::bindings::Outcome::Fulfilled
    ) {
        return None;
    }
    result.ok()
}

fn main() -> ExitCode {
    if launch().is_some() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}
