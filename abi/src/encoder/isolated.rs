//! Trusted host side of the existing Linux encoder worker protocol. The host
//! owns worker launch, identity verification, grants and process retirement.
use super::*;
use host::interfaces::{Descriptor, worker::read_descriptor};
use std::{
    io::{self, Read, Write},
    net::Shutdown,
    os::unix::net::UnixStream,
    time::{Duration, Instant},
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Channels {
    control_fd: i32,
    media_fd: i32,
    timeout_ms: u32,
}

// Reset SO_RCVTIMEO/SO_SNDTIMEO to the remaining exchange budget per syscall.
// A slow peer dribbling bytes into the header cannot extend the call forever.
struct Control {
    socket: UnixStream,
    deadline: Instant,
}
impl Control {
    fn remaining(&self) -> io::Result<Duration> {
        let d = self.deadline.saturating_duration_since(Instant::now());
        if d.is_zero() {
            return Err(io::ErrorKind::TimedOut.into());
        }
        Ok(d)
    }
}
impl Read for Control {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        self.socket.set_read_timeout(Some(self.remaining()?))?;
        self.socket.read(b)
    }
}
impl Write for Control {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        self.socket.set_write_timeout(Some(self.remaining()?))?;
        self.socket.write(b)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.socket.flush()
    }
}

struct Remote {
    client: worker::Client,
    control: Control,
    descriptor: Descriptor,
    timeout: Duration,
    due: bool,
    closed: bool,
}

pub(super) fn attach(c: Channels, logger: Option<Logger>) -> Result<Box<dyn Endpoint>> {
    if c.control_fd == c.media_fd || c.timeout_ms == 0 {
        return Err(Error::invalid(
            "Expected two separate connected sockets and a positive timeout",
        ));
    }
    let socket = UnixStream::from(media::duplicate(c.control_fd)?);
    let media = UnixStream::from(media::duplicate(c.media_fd)?);
    socket.peer_addr()?;
    media.peer_addr()?;
    let timeout = Duration::from_millis(c.timeout_ms.into());
    let mut control = Control {
        socket,
        deadline: Instant::now() + timeout,
    };
    let descriptor = read_descriptor(&mut control)?;
    worker::validate_descriptor(&descriptor)?;
    let client = match logger {
        Some(logger) => worker::Client::with_logger(media, logger)?,
        None => worker::Client::new(media)?,
    };
    Ok(Box::new(Remote {
        client,
        control,
        descriptor,
        timeout,
        due: false,
        closed: false,
    }))
}

impl Remote {
    fn shutdown(&mut self) {
        if !self.closed {
            self.closed = true;
            self.client.shutdown();
            let _ = self.control.socket.shutdown(Shutdown::Both);
        }
    }

    fn exchange(&mut self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        let deadline = Instant::now() + self.timeout;
        let stream = &mut self.control;
        stream.deadline = deadline;
        match method {
            "descriptor" => json(&self.descriptor),
            "enumerate" => json(self.client.enumerate(stream)?),
            "probe" | "open" => {
                let Route { candidate, config } = parse(input)?;
                if !valid_backend_id(&candidate) {
                    return Err(Error::invalid("Invalid encoder candidate"));
                }
                config.validate().map_err(Error::invalid)?;
                if method == "probe" {
                    json(self.client.probe(stream, &candidate, &config)?)
                } else {
                    json(self.client.open(stream, &candidate, &config)?)
                }
            }
            "handoff" if worker::supports_startup_handoff(&self.descriptor) => {
                json(self.client.handoff(stream)?)
            }
            "submit" => {
                let mut decision = Decision::default();
                let (frame, regions) = media::decode_submission(input)?;
                let regions = if self.descriptor.minor >= worker::REGION_HINTS_MINOR {
                    regions.as_slice()
                } else {
                    &[]
                };
                let reply = self.client.submit_reported_with_regions(
                    stream,
                    frame,
                    regions,
                    deadline,
                    &mut decision,
                )?;
                let result = reply.map(|s| matches!(s, SubmitResult::Accepted));
                self.due = false;
                json(Completion { result, decision })
            }
            "control" => {
                let mut decision = Decision::default();
                let result = self.client.control_reported(
                    stream,
                    parse(input)?,
                    self.descriptor.minor,
                    &mut decision,
                )?;
                json(Completion { result, decision })
            }
            "poll" => {
                self.due = false;
                let result = if self.descriptor.minor >= worker::OUTPUT_DUE_MINOR {
                    self.client
                        .poll_with_due(stream, deadline)?
                        .map(|(unit, due)| {
                            self.due = due;
                            unit
                        })
                } else {
                    self.client.poll(stream, deadline)?
                };
                media::encode_output(
                    result.map(|u| u.map_or(DrainResult::Pending, DrainResult::Output)),
                )
            }
            "output_due" => json(EncoderResult::Ok(self.due)),
            "drain" => media::encode_output(self.client.drain(stream, deadline)?),
            _ => Err(Error::unsupported()),
        }
    }
}
impl Endpoint for Remote {
    fn call(&mut self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        if matches!(method, "cleanup" | "shutdown") {
            self.shutdown();
            return json(());
        }
        if self.closed {
            return Err(Error::invalid("Worker connection retired"));
        }
        let result = self.exchange(method, input);
        if result
            .as_ref()
            .is_err_and(|e| e.code == Error::failed("").code)
        {
            self.shutdown()
        }
        result
    }
}
impl Drop for Remote {
    fn drop(&mut self) {
        self.shutdown()
    }
}
