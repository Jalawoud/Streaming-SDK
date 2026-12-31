//! Opt-in, session-local SDR capture. The launcher supplies an existing
//! PipeWire video node serial or explicitly selects its own X11 desktop.
//! Never guess a node or switch sources if the selected source fails.
use crate::{FrameColor, FramePlane, VirtualFrame};
use std::{
    fs::File,
    io::{self, Read},
    os::fd::{AsRawFd, FromRawFd, OwnedFd},
    process::{Child, ChildStdout, Command, Stdio},
    time::{Duration, Instant},
};
use streaming_host_sdk::{
    lifecycle::CleanupResult,
    logging::{FailureAction, Logger, Warning},
    outcome::Decision,
    stream::{CaptureProvider, ProviderResult},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    X11,
    Greeter(std::num::NonZeroU32),
    PipeWire(std::num::NonZeroU64),
}

impl Source {
    pub fn parse(value: &str) -> Result<Self, &'static str> {
        match value {
            "x11" => Ok(Self::X11),
            _ if value.starts_with("greeter:") => value[8..]
                .parse()
                .map(Self::Greeter)
                .map_err(|_| "invalid greeter uid"),
            _ => value
                .strip_prefix("pipewire:")
                .and_then(|v| v.parse().ok())
                .map(Self::PipeWire)
                .ok_or("expected x11 or pipewire:NODE_SERIAL"),
        }
    }

    fn command(self, width: u32, height: u32, fps: u32) -> io::Result<Command> {
        if !(1..=8192).contains(&width)
            || !(1..=8192).contains(&height)
            || width * height > 33_554_432
            || !(1..=480).contains(&fps)
        {
            return Err(io::Error::other("unsupported desktop geometry"));
        }
        let mut cmd = Command::new("/usr/bin/gst-launch-1.0");
        cmd.arg("-q").stdin(Stdio::null());
        match self {
            Self::X11 => {
                if std::env::var_os("WAYLAND_DISPLAY").is_some()
                    || std::env::var_os("DISPLAY").is_none()
                {
                    return Err(io::Error::other("x11 requires a native X11 desktop"));
                }
                cmd.args(["ximagesrc", "use-damage=false"]);
            }
            Self::Greeter(uid) => {
                use std::io::Write;
                use std::os::linux::net::SocketAddrExt;
                use std::os::unix::net::{SocketAddr, UnixStream};
                let addr = SocketAddr::from_abstract_name(format!("streaming.greeter.v1.{uid}"))?;
                let mut channel = UnixStream::connect_addr(&addr)?;
                if rustix::net::sockopt::socket_peercred(&channel)?
                    .uid
                    .as_raw()
                    != uid.get()
                {
                    return Err(io::ErrorKind::PermissionDenied.into());
                }
                channel.write_all(b"video\n")?;
                cmd.stdin(Stdio::from(OwnedFd::from(channel)));
                cmd.args([
                    "fdsrc",
                    "fd=0",
                    "!",
                    "rawvideoparse",
                    "format=bgrx",
                    "width=1280",
                    "height=720",
                    "framerate=30/1",
                ]);
            }
            Self::PipeWire(serial) => {
                cmd.args(["pipewiresrc", &format!("target-object={serial}")]);
            }
        }
        cmd.args([
            "!",
            "queue",
            "leaky=downstream",
            "max-size-buffers=1",
            "!",
            "videorate",
            "!",
            "videoconvert",
            "!",
            "videoscale",
            "add-borders=false",
            "!",
            &format!("video/x-raw,format=BGRx,width={width},height={height},framerate={fps}/1"),
            "!",
            "fdsink",
            "fd=1",
            "sync=false",
        ]);
        Ok(cmd)
    }
}

pub struct DesktopCapture {
    child: Child,
    pipe: ChildStdout,
    render: File,
    width: u32,
    height: u32,
    pixels: Vec<u8>,
    sequence: u64,
    logger: Logger,
}

impl DesktopCapture {
    pub fn open(
        source: Source,
        width: u32,
        height: u32,
        fps: u32,
        logger: Logger,
    ) -> ProviderResult<Self> {
        if !cfg!(streaming_capture_snapshot) {
            return Err("build with GBM capture support to stream a desktop".into());
        }
        let cmd = source.command(width, height, fps)?;
        Self::start(cmd, width, height, logger)
    }
    fn start(mut cmd: Command, width: u32, height: u32, logger: Logger) -> ProviderResult<Self> {
        let pixels = vec![0; (width * height * 4) as usize];
        let render = (128..192)
            .filter_map(|i| {
                File::options()
                    .read(true)
                    .write(true)
                    .open(format!("/dev/dri/renderD{i}"))
                    .ok()
            })
            .find(|render| Self::export(render, width, height, &pixels).is_ok())
            .ok_or("no GPU render node could export a linear desktop DMA-BUF")?;
        let mut child = cmd.stdout(Stdio::piped()).spawn()?;
        let pipe = child.stdout.take().expect("piped stdout");
        Ok(Self {
            child,
            pipe,
            render,
            width,
            height,
            pixels,
            sequence: 0,
            logger,
        })
    }

    fn next(&mut self) -> io::Result<VirtualFrame> {
        use rustix::event::{PollFd, PollFlags, poll};
        let until = Instant::now() + Duration::from_secs(if self.sequence == 0 { 4 } else { 2 });
        let mut rest = self.pixels.as_mut_slice();
        while !rest.is_empty() {
            let timeout = until.saturating_duration_since(Instant::now());
            let mut fds = [PollFd::new(&self.pipe, PollFlags::IN)];
            if timeout.is_zero() || poll(&mut fds, Some(&timeout.try_into().unwrap()))? == 0 {
                return Err(io::ErrorKind::TimedOut.into());
            }
            let n = self.pipe.read(rest)?;
            if n == 0 {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            rest = &mut rest[n..];
        }
        let plane = Self::export(&self.render, self.width, self.height, &self.pixels)?;
        self.sequence += 1;
        let now = rustix::time::clock_gettime(rustix::time::ClockId::Monotonic);
        Ok(VirtualFrame {
            width: self.width,
            height: self.height,
            fourcc: u32::from_le_bytes(*b"XR24"),
            modifier: 0,
            sequence: self.sequence,
            timestamp_ns: now.tv_sec as u64 * 1_000_000_000 + now.tv_nsec as u64,
            color: FrameColor::Srgb,
            gamma_lut: None,
            planes: vec![plane],
        })
    }

    #[cfg(streaming_capture_snapshot)]
    #[allow(unsafe_code)]
    fn export(render: &File, width: u32, height: u32, pixels: &[u8]) -> io::Result<FramePlane> {
        assert_eq!(pixels.len(), width as usize * height as usize * 4);
        unsafe extern "C" {
            fn streaming_desktop_export(
                render: i32,
                width: u32,
                height: u32,
                pixels: *const u8,
                pitch: *mut u32,
            ) -> i32;
        }
        let mut pitch = 0;
        // SAFETY: open bounds the geometry and allocates exactly four bytes per pixel.
        // The bridge borrows both buffers and the render fd for this call only.
        let fd = unsafe {
            streaming_desktop_export(
                render.as_raw_fd(),
                width,
                height,
                pixels.as_ptr(),
                &mut pitch,
            )
        };
        if fd < 0 {
            return Err(io::Error::other("could not export desktop DMA-BUF"));
        }
        // SAFETY: gbm_bo_get_fd transfers a new descriptor on success.
        let dma_buf = unsafe { OwnedFd::from_raw_fd(fd) };
        Ok(FramePlane {
            dma_buf,
            pitch,
            offset: 0,
            acquire_fence: None,
        })
    }

    #[cfg(not(streaming_capture_snapshot))]
    fn export(_: &File, _: u32, _: u32, _: &[u8]) -> io::Result<FramePlane> {
        Err(io::ErrorKind::Unsupported.into())
    }

    fn stop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for DesktopCapture {
    fn drop(&mut self) {
        self.stop();
    }
}

impl CaptureProvider for DesktopCapture {
    type Frame = VirtualFrame;
    fn capture(&mut self, decision: &mut Decision) -> ProviderResult<Option<VirtualFrame>> {
        match self.next() {
            Ok(frame) => Ok(decision.fulfill(Some(frame))),
            Err(e) => {
                self.stop();
                *decision = Decision::explained(
                    &self.logger,
                    Warning::new(
                        "Desktop capture stopped",
                        &e.to_string(),
                        "The selected desktop source is unavailable",
                    )
                    .for_operation("desktop.capture", FailureAction::FailOperation),
                );
                Err(e.into())
            }
        }
    }
    fn cleanup(&mut self) -> CleanupResult {
        self.stop();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "requires GStreamer and an accessible GBM render node"]
    fn synthetic_source_exports_two_complete_frames_and_retires() {
        let mut cmd = Command::new("/usr/bin/gst-launch-1.0");
        cmd.args([
            "-q",
            "videotestsrc",
            "num-buffers=2",
            "!",
            "video/x-raw,format=BGRx,width=640,height=480",
            "!",
            "fdsink",
            "fd=1",
        ]);
        let mut capture =
            DesktopCapture::start(cmd, 640, 480, Logger::stderr("desktop-test")).unwrap();
        for sequence in 1..=2 {
            let frame = capture.next().unwrap();
            assert_eq!(frame.sequence, sequence);
            assert!(frame.planes[0].pitch >= 640 * 4);
        }
        assert!(capture.next().is_err());
        capture.cleanup().unwrap();
        assert!(capture.child.try_wait().unwrap().is_some());
    }
    #[test]
    #[ignore = "requires GStreamer, an isolated network namespace and a GBM render node"]
    fn greeter_socket_yields_scaled_frames() {
        use std::io::Write;
        use std::os::linux::net::SocketAddrExt;
        use std::os::unix::net::{SocketAddr, UnixListener};
        let uid = rustix::process::geteuid().as_raw();
        let addr = SocketAddr::from_abstract_name(format!("streaming.greeter.v1.{uid}")).unwrap();
        let socket = UnixListener::bind_addr(&addr).unwrap();
        let publisher = std::thread::spawn(move || {
            let (mut channel, _) = socket.accept().unwrap();
            let mut header = [0; 6];
            channel.read_exact(&mut header).unwrap();
            assert_eq!(&header, b"video\n");
            channel.write_all(&vec![100; 3 * 1280 * 720 * 4]).unwrap();
        });
        let mut capture = DesktopCapture::open(
            Source::Greeter(uid.try_into().unwrap()),
            640,
            480,
            30,
            Logger::stderr("greeter-test"),
        )
        .unwrap();
        let frame = capture.next().unwrap();
        assert_eq!((frame.width, frame.height), (640, 480));
        publisher.join().unwrap();
        capture.cleanup().unwrap();
    }

    #[test]
    fn requires_one_explicit_source_and_bounded_geometry() {
        for s in [
            "",
            "pipewire:0",
            "pipewire:default",
            "pipewire:2 ! fakesink",
            "x11:1",
        ] {
            assert!(Source::parse(s).is_err());
        }
        let source = Source::parse("pipewire:189").unwrap();
        let cmd = source.command(1280, 720, 60).unwrap();
        assert!(cmd.get_args().any(|a| a == "target-object=189"));
        assert!(source.command(u32::MAX, 1, 1).is_err());
    }
}
