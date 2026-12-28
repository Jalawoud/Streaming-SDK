//! Private settings capability for signed workers whose main channel serves an
//! interface, layer or observer. Stdio state workers can use `WorkerState`.
use super::{Error, Reader, Schema};
use crate::state::worker::{PrivateChannel, StateConnection};
use std::sync::OnceLock;

pub(crate) fn channel() -> Result<&'static StateConnection<PrivateChannel>, Error> {
    static CHANNEL: OnceLock<Result<StateConnection<PrivateChannel>, Error>> = OnceLock::new();
    CHANNEL
        .get_or_init(|| {
            let grant = if std::env::var_os(crate::state::worker::PRIVATE_RPC_ENV).as_deref()
                == Some("1".as_ref())
            {
                crate::state::worker::PRIVATE_RPC_ENV
            } else {
                "STREAMING_SETTINGS_CHANNEL"
            };
            let stream =
                crate::worker_channels::take(b'S', grant).map_err(|_| Error::Unavailable)?;
            Ok(StateConnection::with_logger(
                stream,
                crate::logging::worker::logger(),
            ))
        })
        .as_ref()
        .map_err(|error| *error)
}

pub fn register(schema: Schema) -> Result<(), Error> {
    register_with_peer_edits(schema, super::PeerEdits::default())
}

pub fn register_with_peer_edits(schema: Schema, edits: super::PeerEdits) -> Result<(), Error> {
    channel()?.publish_settings(schema, edits)
}

pub fn reader() -> Reader {
    Reader::new(|| channel()?.settings_snapshot())
}
