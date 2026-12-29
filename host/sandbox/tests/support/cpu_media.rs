//! Exercise the real CPU frame and access-unit transport. The fixture
//! returns transformed input bytes for comparison. It performs no coding.
use std::{
    io::{self, Read, Write},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};
use streaming_host_sdk::{
    encoder::{worker, *},
    interfaces,
    lifecycle::ProviderContext,
    outcome::Decision,
};
use streaming_sandbox::{Error, Sandbox};
use streaming_security::Mediator;

struct Marker(Option<AccessUnit>);

impl EncoderProvider for Marker {
    fn enumerate(&self) -> EncoderResult<Vec<EncoderCandidate>> {
        Ok(vec![])
    }
    fn probe(&self, _: &str, _: &EncoderConfig, _: &ProviderContext) -> EncoderResult<()> {
        unreachable!("this transport fixture is never selected as a codec")
    }
    fn open(
        &self,
        id: &str,
        _: &EncoderConfig,
        _: &ProviderContext,
    ) -> EncoderResult<Box<dyn EncoderSession>> {
        assert_eq!(id, "fixture");
        Ok(Box::new(Self(None)))
    }
}

impl EncoderSession for Marker {
    fn submit_reported(
        &mut self,
        frame: EncoderFrame,
        decision: &mut Decision,
    ) -> EncoderResult<SubmitResult> {
        let EncoderFrame::Cpu(mut frame) = frame else {
            panic!("expected CPU-only input")
        };
        assert_eq!(frame.bytes.len(), 1024);
        frame.bytes.reverse();
        self.0 = Some(AccessUnit {
            bytes: frame.bytes,
            sequence: frame.sequence,
            timestamp_ns: frame.timestamp_ns,
            keyframe: true,
            after_reference_invalidation: false,
            pyrowave: None,
        });
        Ok(decision.fulfill(SubmitResult::Accepted))
    }
    fn poll(&mut self) -> EncoderResult<Option<AccessUnit>> {
        Ok(self.0.take())
    }
    fn drain(&mut self) -> EncoderResult<DrainResult> {
        Ok(DrainResult::Complete)
    }
}

pub fn serve() -> Result<(), Error> {
    worker::publish(Marker(None))?;
    Ok(())
}

struct Pair<R, W>(R, W);
impl<R: Read, W> Read for Pair<R, W> {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        self.0.read(bytes)
    }
}
impl<R, W: Write> Write for Pair<R, W> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.1.write(bytes)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.1.flush()
    }
}
#[cfg(windows)]
impl worker::EncoderPipe for Pair<io::PipeReader, io::PipeWriter> {
    fn set_deadline(&mut self, _: Instant) {
        // A single absolute deadline bounds both pipes in roundtrip().
    }
}

pub fn roundtrip(exe: &[u8], grant: Mediator) -> Result<(), Error> {
    let mut launch = Sandbox::supervised("encoder", exe, grant.clone());
    // Positive control for the ordinary (non-broker-only) diagnostic path.
    launch.logger = streaming_host_sdk::logging::Logger::new(|_| Ok(())).with_owner("encoder");
    #[cfg(target_os = "linux")]
    let (host, endpoint) = std::os::unix::net::UnixStream::pair()?;
    #[cfg(target_os = "linux")]
    {
        if rustix::process::geteuid().is_root() {
            launch.account = Some(streaming_sandbox::WorkerAccount {
                uid: 65534,
                gid: 65534,
            });
        }
        launch.resources.encoder_channel = Some(&endpoint);
    }
    #[cfg(windows)]
    let host = {
        let (reader, input) = io::pipe()?;
        let (output, writer) = io::pipe()?;
        launch.resources.encoder_channel = Some((reader, writer));
        Pair(output, input)
    };
    let mut child = launch.spawn_piped()?;
    #[cfg(target_os = "linux")]
    drop(endpoint);
    let (reader, writer) = child.take_pipes().unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    let (result, finished) = mpsc::sync_channel(1);
    let exchange = thread::spawn(move || {
        let mut wire = Pair(reader, writer);
        let answer = (|| -> Result<(), Error> {
            let hello = interfaces::worker::read_descriptor(&mut wire)?;
            worker::validate_descriptor(&hello)?;
            let client = worker::Client::new(host)?;
            let config = EncoderConfig::new(
                Codec::H264,
                16,
                16,
                FrameRate {
                    numerator: 60,
                    denominator: 1,
                },
                4_000_000,
                FrameKind::Cpu(PixelFormat::Rgba8),
            );
            client.open(&mut wire, "fixture", &config)??;
            let bytes: Vec<u8> = (0..1024).map(|n| (n % 199) as u8).collect();
            let frame = EncoderFrame::Cpu(CpuFrame {
                width: 16,
                height: 16,
                format: PixelFormat::Rgba8,
                color: None,
                sequence: 17,
                timestamp_ns: 23,
                bytes: bytes.clone(),
                planes: vec![CpuPlane {
                    offset: 0,
                    stride: 64,
                }],
            });
            assert!(matches!(
                client.submit(&mut wire, frame, deadline)??,
                SubmitResult::Accepted
            ));
            let output = client.poll(&mut wire, deadline)??.unwrap();
            assert_eq!((output.sequence, output.timestamp_ns), (17, 23));
            assert!(output.bytes.iter().eq(bytes.iter().rev()));
            Ok(())
        })();
        let _ = result.send(answer);
    });
    finished.recv_timeout(deadline.saturating_duration_since(Instant::now()))??;
    exchange.join().unwrap();
    grant.revoke();
    assert!(!child.active());
    child.retire(false);
    println!("Dedicated CPU encoder pipes passed payload and timing round trip");
    Ok(())
}
