//! Exchange a single framed SDK request at a time over the embedding host's
//! pre-authenticated transport. StateConnection owns serialization and loss.
use super::*;
use host::{logging::Logger, state::worker::StateConnection};
use std::io::{self, Cursor, Read, Write};

pub(super) struct Transport {
    peer: Peer,
    request: Vec<u8>,
    reply: Cursor<Vec<u8>>,
}

pub(super) fn open(peer: Peer, diagnostics: bool) -> StateConnection<Transport> {
    let stream = Transport {
        peer: peer.clone(),
        request: Vec::new(),
        reply: Cursor::default(),
    };
    if !diagnostics {
        return StateConnection::new(stream);
    }
    let log = Logger::with_diagnostics(move |event| {
        let payload = serde_json::to_vec(event).map_err(|_| io::ErrorKind::InvalidData)?;
        peer.invoke("connection.diagnostic", &payload)
            .map_err(|_| io::ErrorKind::BrokenPipe)?;
        Ok(())
    });
    StateConnection::with_logger(stream, log)
}

impl Write for Transport {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.request.extend_from_slice(data);
        Ok(data.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        let request = std::mem::take(&mut self.request);
        let reply = self
            .peer
            .invoke("connection.exchange", &request)
            .map_err(|_| io::ErrorKind::BrokenPipe)?;
        let Some((len, body)) = reply.split_first_chunk::<4>() else {
            return Err(io::ErrorKind::InvalidData.into());
        };
        if u32::from_be_bytes(*len) as usize != body.len() {
            return Err(io::ErrorKind::InvalidData.into());
        }
        self.reply = Cursor::new(reply);
        Ok(())
    }
}

impl Read for Transport {
    fn read(&mut self, dst: &mut [u8]) -> io::Result<usize> {
        let count = self.reply.read(dst)?;
        if self.reply.position() as usize == self.reply.get_ref().len() {
            self.reply = Cursor::default();
        }
        Ok(count)
    }
}

pub(super) fn alias<S: Read + Write + Send>(
    connection: &StateConnection<S>,
    method: &str,
    input: &[u8],
) -> Result<Vec<u8>> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Alias {
        name: String,
        data: Option<Vec<u8>>,
    }
    let Alias { name, data } = parse(input)?;
    match (method, data) {
        ("alias.read", None) => json(checked(connection.read_file(&name))?),
        ("alias.write", Some(data)) => json(checked(connection.write_file(&name, &data))?),
        _ => Err(Error::invalid("invalid alias arguments")),
    }
}

pub(super) fn reader(peer: Peer) -> settings::Reader {
    settings::Reader::new(move || {
        let reply = peer
            .invoke("settings.read", b"null")
            .map_err(|_| settings::Error::Unavailable)?;
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Response {
            Snapshot(settings::Snapshot),
            Reported(std::result::Result<settings::Snapshot, settings::Error>),
        }
        match serde_json::from_slice(&reply).map_err(|_| settings::Error::InvalidValue)? {
            Response::Snapshot(snapshot) => Ok(snapshot),
            Response::Reported(outcome) => outcome,
        }
    })
}
