//! Private, CPU-only encoder records. The host supplies deadline-aware pipe
//! pumps. The sandboxed process receives no native texture or device handles.
use serde::{Serialize, de::DeserializeOwned};
use std::{
    io::{self, Read, Write},
    sync::Mutex,
    time::Instant,
};

#[cfg(windows)]
pub const MEDIA_READ_ENV: &str = "STREAMING_ENCODER_READ";
#[cfg(windows)]
pub const MEDIA_WRITE_ENV: &str = "STREAMING_ENCODER_WRITE";
pub(super) const MAX_CPU_BYTES: usize = 128 * 1024 * 1024;
pub(super) const MAX_ACCESS_UNIT_BYTES: usize = 64 * 1024 * 1024;
const MAX_METADATA: usize = 16 * 1024;

/// Host implementations must interrupt both directions at the absolute
/// deadline and discard late results. This is a single-transaction channel.
pub trait EncoderPipe: Read + Write + Send {
    fn set_deadline(&mut self, deadline: Instant);
}

#[cfg(windows)]
impl EncoderPipe for crate::worker_channels::PrivateChannel {
    fn set_deadline(&mut self, _: Instant) {
        // This is the sandbox end. Its host owns both pumps and the job,
        // terminating the worker on a stalled or withdrawn exchange.
    }
}

pub(super) struct Packet<T> {
    pub metadata: T,
    pub bytes: Vec<u8>,
    pub fds: Vec<()>,
}

pub(super) struct Media(Mutex<Option<Box<dyn EncoderPipe>>>);

impl Media {
    pub(super) fn new(pipe: impl EncoderPipe + 'static) -> io::Result<Self> {
        Ok(Self(Mutex::new(Some(Box::new(pipe)))))
    }

    pub(super) fn shutdown(&self) {
        if let Ok(mut link) = self.0.try_lock() {
            *link = None;
        }
    }

    fn transfer<T>(
        &self,
        deadline: Instant,
        operation: impl FnOnce(&mut dyn EncoderPipe) -> io::Result<T>,
    ) -> io::Result<T> {
        let mut link = self.0.try_lock().map_err(|_| io::ErrorKind::WouldBlock)?;
        let mut pipe = link.take().ok_or(io::ErrorKind::BrokenPipe)?;
        if Instant::now() >= deadline {
            return Err(io::ErrorKind::TimedOut.into());
        }
        pipe.set_deadline(deadline);
        let result = operation(&mut *pipe)?;
        if Instant::now() >= deadline {
            return Err(io::ErrorKind::TimedOut.into());
        }
        *link = Some(pipe);
        Ok(result)
    }

    pub(super) fn send<T: Serialize>(
        &self,
        metadata: &T,
        bytes: &[u8],
        fds: &[()],
        limit: usize,
        deadline: Instant,
    ) -> io::Result<()> {
        let header = serde_json::to_vec(metadata)?;
        if !fds.is_empty() || header.len() > MAX_METADATA || bytes.len() > limit.min(MAX_CPU_BYTES)
        {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let mut record = Vec::with_capacity(header.len() + 9);
        record.push(b'M');
        record.extend_from_slice(&(header.len() as u32).to_be_bytes());
        record.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
        record.extend_from_slice(&header);
        self.transfer(deadline, |pipe| {
            pipe.write_all(&record)?;
            pipe.write_all(bytes)
        })
    }

    pub(super) fn receive<T: DeserializeOwned>(
        &self,
        limit: usize,
        max_fds: usize,
        deadline: Instant,
    ) -> io::Result<Packet<T>> {
        self.receive_with_limit(limit, max_fds, deadline, |_| limit)
    }

    pub(super) fn receive_with_limit<T: DeserializeOwned>(
        &self,
        limit: usize,
        max_fds: usize,
        deadline: Instant,
        payload_limit: impl FnOnce(&T) -> usize,
    ) -> io::Result<Packet<T>> {
        self.transfer(deadline, |pipe| {
            let mut lengths = [0; 9];
            pipe.read_exact(&mut lengths)?;
            let size =
                |i: usize| u32::from_be_bytes(lengths[i..i + 4].try_into().unwrap()) as usize;
            let (header_len, bytes_len) = (size(1), size(5));
            if max_fds != 0
                || lengths[0] != b'M'
                || !(1..=MAX_METADATA).contains(&header_len)
                || bytes_len > limit.min(MAX_CPU_BYTES)
            {
                return Err(io::ErrorKind::InvalidData.into());
            }
            let mut header = vec![0; header_len];
            pipe.read_exact(&mut header)?;
            let metadata = serde_json::from_slice(&header)?;
            if bytes_len > payload_limit(&metadata) {
                return Err(io::ErrorKind::InvalidData.into());
            }
            let mut bytes = vec![0; bytes_len];
            pipe.read_exact(&mut bytes)?;
            Ok(Packet {
                metadata,
                bytes,
                fds: Vec::new(),
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{io::Cursor, sync::Arc, time::Duration};

    #[derive(Clone, Default)]
    struct TestPipe(Arc<Mutex<Cursor<Vec<u8>>>>);
    impl Read for TestPipe {
        fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
            self.0.lock().unwrap().read(bytes)
        }
    }
    impl Write for TestPipe {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().write(bytes)
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    impl EncoderPipe for TestPipe {
        fn set_deadline(&mut self, _: Instant) {}
    }

    fn deadline() -> Instant {
        Instant::now() + Duration::from_secs(1)
    }
    fn channel(record: Vec<u8>) -> Media {
        Media::new(TestPipe(Arc::new(Mutex::new(Cursor::new(record))))).unwrap()
    }

    #[test]
    fn cpu_and_access_units_round_trip_without_descriptors() {
        let pipe = TestPipe::default();
        let media = Media::new(pipe.clone()).unwrap();
        assert!(media.send(&1u8, &[], &[()], 1, deadline()).is_err());
        assert!(media.send(&1u8, &[1, 2], &[], 1, deadline()).is_err());
        for i in 1..=2u8 {
            media
                .send(&i, &[i, i + 1], &[], MAX_CPU_BYTES, deadline())
                .unwrap();
        }
        pipe.0.lock().unwrap().set_position(0);
        for i in 1..=2u8 {
            let record = media
                .receive::<u8>(MAX_ACCESS_UNIT_BYTES, 0, deadline())
                .unwrap();
            assert_eq!((record.metadata, record.bytes), (i, vec![i, i + 1]));
            assert!(record.fds.is_empty());
        }
        media.shutdown();
        assert!(media.receive::<u8>(8, 0, deadline()).is_err());
    }

    #[test]
    fn malformed_oversized_truncated_or_stale_records_retire_the_channel() {
        let valid = b"M\0\0\0\x01\0\0\0\x011x";
        for (offset, value) in [(0, b'Z'), (1, 1), (5, 1), (9, b'?')] {
            let mut bytes = valid.to_vec();
            bytes[offset] = value;
            let media = channel(bytes);
            assert!(media.receive::<u8>(8, 0, deadline()).is_err());
            assert_eq!(
                media.receive::<u8>(8, 0, deadline()).err().unwrap().kind(),
                io::ErrorKind::BrokenPipe
            );
        }
        assert!(
            channel(valid[..10].to_vec())
                .receive::<u8>(8, 0, deadline())
                .is_err()
        );
        assert!(
            channel(valid.to_vec())
                .receive_with_limit::<u8>(8, 0, deadline(), |_| 0)
                .is_err()
        );
        assert!(
            channel(valid.to_vec())
                .receive::<u8>(8, 0, Instant::now())
                .is_err()
        );
    }
}
