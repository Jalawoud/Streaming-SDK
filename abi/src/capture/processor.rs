//! Linux v1 frame worker transport. Never take ownership of a caller's descriptor.
use super::*;
use host::{
    frame_processor::{self, Client, Format, Frame, Processor},
    logging::Logger,
    stream::dmabuf::{DmaBufFrame, DmaBufPlane, FrameColor},
};
use std::{
    io,
    os::{
        fd::{AsRawFd, FromRawFd, OwnedFd},
        unix::net::UnixStream,
    },
    time::{Duration, Instant},
};
fn duplicate(fd: i32) -> io::Result<OwnedFd> {
    // SAFETY: fcntl with F_DUPFD_CLOEXEC takes an integer lower bound. A nonnegative
    // return is a new descriptor owned solely by this function, even if fd is stale.
    let copy = unsafe { libc::fcntl(fd, libc::F_DUPFD_CLOEXEC, 3) };
    if copy < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: Successful duplication above transferred ownership.
    Ok(unsafe { OwnedFd::from_raw_fd(copy) })
}

struct Worker(Peer);
impl Processor for Worker {
    fn process(&mut self, f: Frame<'_>, d: &mut Decision) -> io::Result<OwnedFd> {
        let exchange = || -> Result<OwnedFd> {
            let request = json(
                serde_json::json!({"input":f.input.as_raw_fd(),"output":f.output.as_raw_fd(),"sequence":f.sequence,"timestamp_ns":f.timestamp_ns}),
            )?;
            let view = |name, fd: std::os::fd::BorrowedFd<'_>| {
                let address = std::num::NonZeroUsize::new(fd.as_raw_fd() as usize + 1)
                    .expect("nonnegative descriptor");
                View::new(name, "dmabuf.fd", address, 0)
            };
            let views = [view("input", f.input), view("output", f.output)];
            let fd = parse(
                &self
                    .0
                    .invoke_borrowed("processor.frame", &request, &views)?,
            )?;
            Ok(duplicate(fd)?)
        };
        match exchange() {
            Ok(fence) => d.fulfill(Ok(fence)),
            Err(error) => {
                failure("frame.process", d);
                Err(io::Error::other(error))
            }
        }
    }
    fn cleanup(&mut self) -> CleanupResult {
        self.0
            .invoke("processor.cleanup", &[])
            .map(|_| ())
            .map_err(|_| CleanupFailure::new("Processor cleanup callback failed"))
    }
}
pub(super) fn serve(peer: Peer) -> Result<Vec<u8>> {
    frame_processor::serve(move |format, _| {
        peer.invoke("processor.start", &json(format).map_err(io::Error::other)?)
            .map_err(io::Error::other)?;
        Ok(Worker(peer))
    })?;
    Ok(vec![])
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Open {
    socket: i32,
    format: Format,
    timeout_ms: u32,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Surface {
    fd: i32,
    fence: i32,
}
impl Surface {
    fn frame(self, format: Format, sequence: u64, timestamp_ns: u64) -> io::Result<DmaBufFrame> {
        Ok(DmaBufFrame {
            width: format.width,
            height: format.height,
            fourcc: u32::from_le_bytes(*b"XR24"),
            modifier: 0,
            sequence,
            timestamp_ns,
            color: FrameColor::Srgb,
            gamma_lut: None,
            planes: vec![DmaBufPlane {
                dma_buf: duplicate(self.fd)?,
                acquire_fence: Some(duplicate(self.fence)?),
                pitch: format.width * 4,
                offset: 0,
            }],
        })
    }
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Process {
    input: Surface,
    output: Surface,
    sequence: u64,
    timestamp_ns: u64,
    timeout_ms: u32,
}

pub(super) struct Channel {
    client: Client,
    format: Format,
    gate: Peer,
    output: Option<DmaBufFrame>,
}
impl Channel {
    pub(super) fn open(input: &[u8], gate: Peer) -> Result<Self> {
        let Open {
            socket,
            format,
            timeout_ms,
        } = parse(input)?;
        format.validate()?;
        let socket = UnixStream::from(duplicate(socket)?);
        socket.peer_addr()?;
        let client = Client::open(
            socket,
            format,
            Instant::now() + Duration::from_millis(timeout_ms.into()),
        )?;
        Ok(Self {
            client,
            format,
            gate,
            output: None,
        })
    }
    pub(super) fn process(&mut self, input: &[u8]) -> Result<Vec<u8>> {
        self.output = None;
        let Process {
            input,
            output,
            sequence,
            timestamp_ns,
            timeout_ms,
        } = parse(input)?;
        let result = self.client.process(
            input.frame(self.format, sequence, timestamp_ns)?,
            output.frame(self.format, 0, 0)?,
            Instant::now() + Duration::from_millis(timeout_ms.into()),
            || {
                self.gate
                    .invoke("processor.active", &[])
                    .is_ok_and(|v| v == b"true")
            },
            &Logger::stderr("capture.processor"),
        )?;
        finish(&mut self.output, result)
    }
}

#[cfg(feature = "host-managers")]
pub(crate) fn process_signed(
    processor: &mut streaming_host_plugins::interfaces::processor::SignedProcessor,
    format: Format,
    retained: &mut Option<DmaBufFrame>,
    input: &[u8],
) -> Result<Vec<u8>> {
    *retained = None;
    format.validate()?;
    let Process {
        input,
        output,
        sequence,
        timestamp_ns,
        timeout_ms,
    } = parse(input)?;
    let result = processor
        .process(
            input.frame(format, sequence, timestamp_ns)?,
            output.frame(format, 0, 0)?,
            Instant::now() + Duration::from_millis(timeout_ms.into()),
        )
        .map_err(Error::failed)?;
    finish(retained, result)
}

fn finish(
    retained: &mut Option<DmaBufFrame>,
    result: host::outcome::Completion<Option<DmaBufFrame>>,
) -> Result<Vec<u8>> {
    *retained = result.result;
    let fence = retained
        .as_ref()
        .and_then(|f| f.planes.first()?.acquire_fence.as_ref())
        .map(AsRawFd::as_raw_fd);
    json(serde_json::json!({"decision":result.decision,"fence":fence}))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn duplicate_is_independent_and_rejects_invalid_descriptors() {
        assert!(duplicate(-1).is_err());
        let (mut b, mut a) = std::io::pipe().unwrap();
        let copy = duplicate(a.as_raw_fd()).unwrap();
        drop(copy);
        use std::io::{Read, Write};
        a.write_all(b"x").unwrap();
        let mut out = [0];
        b.read_exact(&mut out).unwrap();
        assert_eq!(&out, b"x");
    }

    #[test]
    fn validate_shape_and_borrow_worker_descriptors() {
        use std::os::fd::AsFd;
        let mut stream = open(b"{}", None).unwrap();
        assert!(
            stream
                .call("processor.validate", br#"{"width":8193,"height":1}"#)
                .is_err()
        );
        stream
            .call("processor.validate", br#"{"width":8192,"height":1}"#)
            .unwrap();
        let (r, w) = std::io::pipe().unwrap();
        let (fence, _) = std::io::pipe().unwrap();
        let fd = fence.as_raw_fd();
        let mut worker = Worker(Peer::new(move |m, p| match m {
            "processor.frame" => {
                let request: serde_json::Value = parse(p)?;
                assert_eq!(request["timestamp_ns"], 12);
                assert_ne!(request["input"], request["output"]);
                for name in ["input", "output"] {
                    assert_eq!(
                        view(name, "dmabuf.fd")?.0.get() - 1,
                        request[name].as_u64().unwrap() as usize
                    );
                }
                json(fd)
            }
            "processor.cleanup" => Ok(vec![]),
            _ => panic!(),
        }));
        let mut decision = Decision::default();
        let out = worker
            .process(
                Frame {
                    input: r.as_fd(),
                    output: w.as_fd(),
                    sequence: 5,
                    timestamp_ns: 12,
                },
                &mut decision,
            )
            .unwrap();
        decision.check_result(true).unwrap();
        assert_ne!(out.as_raw_fd(), fence.as_raw_fd());
        worker.cleanup().unwrap();
    }
}
