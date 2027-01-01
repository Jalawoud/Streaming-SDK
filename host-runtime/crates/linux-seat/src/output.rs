//! The allocation is a live service connection, never a console output name.
use super::*;
use streaming_host_virtual_screen::{SeatRelay, VirtualScreenSource};

pub(super) struct Output {
    _capture: SeatRelay,
    _socket_dir: tempfile::TempDir,
    _lease: UnixStream,
}

fn source(reply: &str) -> io::Result<VirtualScreenSource> {
    let invalid = || io::Error::other("Invalid private DRM assignment");
    let (card, connector) = reply
        .trim_end_matches('\n')
        .split_once(" Virtual-")
        .ok_or_else(invalid)?;
    let card = card.parse::<u32>().map_err(|_| invalid())?;
    let connector = connector.parse::<u32>().map_err(|_| invalid())?;
    if card >= 64 || connector == 0 || reply != format!("{card} Virtual-{connector}\n") {
        return Err(invalid());
    }
    Ok(VirtualScreenSource {
        card: Some(card),
        connector,
    })
}

impl Output {
    pub(super) fn claim(cmd: &mut Command, w: u32, h: u32, fps: u32) -> io::Result<Self> {
        use std::io::{BufRead, BufReader};
        let hz = env::var("AMATERASU_SEAT_REFRESH_HZ")
            .unwrap_or_else(|_| fps.clamp(24, 500).to_string())
            .parse::<u32>()
            .ok()
            .filter(|v| (24..=500).contains(v))
            .ok_or(io::ErrorKind::InvalidInput)?;
        let mut lease = UnixStream::connect("/run/streaming-host-virtual-screen/seat.sock")
            .inspect_err(|_| warn("The private VKMS display service is unavailable"))?;
        if !rustix::net::sockopt::socket_peercred(&lease)?.uid.is_root() {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        lease.set_read_timeout(Some(Duration::from_secs(5)))?;
        lease.set_write_timeout(Some(Duration::from_secs(1)))?;
        writeln!(lease, "{w} {h} {hz}")?;
        let mut line = String::new();
        BufReader::new((&lease).take(40)).read_line(&mut line)?;
        let assigned = source(&line)?;
        let card = format!("/dev/dri/card{}", assigned.card.unwrap());
        let dir = tempfile::Builder::new()
            .prefix("seat-screen-")
            .tempdir_in("/tmp")?;
        let path = dir.path().join("capture");
        let relay = SeatRelay::bind(&path, assigned, lease.try_clone()?, Logger::stderr(ID))?;
        cmd.args(["--dev-bind", &card, &card])
            .arg("--ro-bind")
            .arg(path)
            .arg("/tmp/seat-capture.sock")
            .env("SEAT_CARD", &card)
            .env("SEAT_CONNECTOR", format!("Virtual-{}", assigned.connector))
            .env("SEAT_HZ", hz.to_string());
        let _ = Logger::stderr(ID).info(format!(
            "Private Virtual Screen {card} Virtual-{} at {w}x{h} {hz} Hz",
            assigned.connector
        ));
        Ok(Self {
            _capture: relay,
            _socket_dir: dir,
            _lease: lease,
        })
    }
}

#[test]
fn require_a_complete_explicit_assignment() {
    assert_eq!(
        source("3 Virtual-11\n").unwrap(),
        VirtualScreenSource {
            card: Some(3),
            connector: 11
        }
    );
    for bad in [
        "Virtual-1\n",
        "3 Virtual-0\n",
        "3 Virtual-1",
        "3 Virtual-1 2\n",
        "003 Virtual-1\n",
        "128 Virtual-1\n",
    ] {
        assert!(source(bad).is_err());
    }
}
