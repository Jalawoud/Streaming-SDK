//! Linked provider adapter. The SDK hook only sees stick values. SDL owns
//! controller selection and every device operation, including feedback.
use super::sys;
use crate::plugins::{Descriptor, manifest::Setting};
use std::{
    ffi::CStr,
    fs::{self, File},
    io::{ErrorKind, Read},
    os::unix::fs::OpenOptionsExt,
    ptr::NonNull,
    time::{Duration, Instant},
};
mod plugin;
use plugin::{Sample, StickHooks, dispatch};

pub(crate) const MODULE: Descriptor = Descriptor {
    id: plugin::ID,
    name: plugin::NAME,
    contract: "controller-source/1",
    version: Some(plugin::VERSION),
    packaged: false,
    fields: Some(settings),
};

fn settings() -> Vec<Setting> {
    vec![
        Setting {
            key: "enabled".into(),
            label: "Filter left-stick reversals".into(),
            help: "Only for the paired Bluetooth DualSense. Briefly neutralizes sudden leftward spikes near the right edge. Applies on your next stream.".into(),
            kind: "boolean".into(),
            default: true.into(),
            min: None, max: None, choices: Vec::new(),
        },
        Setting {
            key: "speed".into(),
            label: "Jump threshold (stick units per ms)".into(),
            help: "34 worked on your recorded sweep. Raise it if fast intentional turns are getting blocked.".into(),
            kind: "integer".into(),
            default: plugin::DEFAULT_SPEED.into(),
            min: Some(plugin::MIN_SPEED.into()), max: Some(plugin::MAX_SPEED.into()), choices: Vec::new(),
        },
    ]
}

#[derive(Clone, Copy)]
pub(super) struct Settings {
    device: [u8; 32],
    speed: u32,
}

impl Settings {
    pub(super) fn load() -> Option<Self> {
        // Native installs keep the paired identity beside the backend, never in source.
        let file = std::env::current_exe()
            .ok()?
            .with_file_name("dualsense-guard.sha256");
        let pin = match File::options()
            .read(true)
            .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW)
            .open(file)
        {
            Ok(file) => {
                if !file.metadata().ok()?.is_file() {
                    return None;
                }
                let mut pin = String::new();
                file.take(66).read_to_string(&mut pin).ok()?;
                if pin.len() > 65 {
                    return None;
                }
                pin
            }
            Err(e) if e.kind() == ErrorKind::NotFound => {
                std::env::var("TSUKI_DUALSENSE_DEVICE_SHA256").ok()?
            }
            Err(_) => return None,
        };
        let config = crate::plugins::preferences()
            .linked(MODULE)
            .map_err(|_| {
                eprintln!(
                    "[input] {} settings unavailable, using unmodified SDL input",
                    plugin::NAME
                );
            })
            .ok()?;
        let mut config = config;
        if let Some(value) = std::env::var_os("TSUKI_DUALSENSE_LX_GUARD") {
            config.insert("enabled".into(), (value == "1").into());
        }
        Self::from_config(pin.trim_end_matches('\n'), &config)
    }

    fn from_config(pin: &str, config: &crate::plugins::manifest::Config) -> Option<Self> {
        if !config.get("enabled")?.as_bool()? {
            return None;
        }
        let speed = u32::try_from(config.get("speed")?.as_u64()?).ok()?;
        if !(plugin::MIN_SPEED..=plugin::MAX_SPEED).contains(&speed) {
            return None;
        }
        Some(Self {
            device: hex::decode(pin).ok()?.try_into().ok()?,
            speed,
        })
    }

    fn matches(&self, info: &str) -> bool {
        let Some(id) = info.lines().find(|s| s.starts_with("HID_UNIQ=")) else {
            return false;
        };
        id.len() > "HID_UNIQ=".len()
            && info
                .lines()
                .any(|s| s.eq_ignore_ascii_case("HID_ID=0005:0000054c:00000ce6"))
            && openssl::sha::sha256(format!("{id}\n").as_bytes()) == self.device
    }
}

// Track the SDL node, never a global player index. SteamOS may give SDL
// an evdev handle after a reconnect even when it started on hidraw.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Node {
    Raw(u32),
    Event(u32),
}

impl Node {
    fn parse(path: &str) -> Option<Self> {
        if let Some(n) = path.strip_prefix("/dev/hidraw") {
            return Some(Self::Raw(n.parse().ok()?));
        }
        Some(Self::Event(
            path.strip_prefix("/dev/input/event")?.parse().ok()?,
        ))
    }
    fn path(self) -> String {
        match self {
            Self::Raw(n) => format!("/dev/hidraw{n}"),
            Self::Event(n) => format!("/dev/input/event{n}"),
        }
    }
    fn info(self) -> String {
        match self {
            Self::Raw(n) => format!("/sys/class/hidraw/hidraw{n}/device/uevent"),
            Self::Event(n) => format!("/sys/class/input/event{n}/device/device/uevent"),
        }
    }
}

#[derive(Default)]
pub(super) enum Attachment {
    #[default]
    Idle,
    Unavailable,
    Active(Box<Guard>),
}
impl Attachment {
    pub(super) fn update(
        &mut self,
        settings: Option<&Settings>,
        handle: NonNull<sys::SDL_GameController>,
    ) {
        if let Some(settings) = settings {
            if matches!(self, Self::Idle) {
                *self = Guard::attach(handle, settings)
                    .map_or(Self::Unavailable, |guard| Self::Active(Box::new(guard)));
            }
        } else {
            *self = Self::Idle;
        }
    }
    pub(super) fn filter(&mut self, x: i16, y: i16) -> i16 {
        match self {
            Self::Active(guard) => guard.filter(x, y),
            _ => x,
        }
    }
}

pub(super) struct Guard {
    node: Node,
    settings: Settings,
    reader: Option<Reader>,
    retry: Option<Instant>,
    excluded: bool,
}

impl Guard {
    pub(super) fn attach(
        handle: NonNull<sys::SDL_GameController>,
        settings: &Settings,
    ) -> Option<Self> {
        // SAFETY: caller owns the open handle under SDL's joystick lock.
        let node = unsafe {
            let h = handle.as_ptr();
            if sys::SDL_GameControllerGetVendor(h) != 0x054c
                || sys::SDL_GameControllerGetProduct(h) != 0x0ce6
            {
                return None;
            }
            let path = sys::SDL_GameControllerPath(h);
            if path.is_null() {
                return None;
            }
            Node::parse(CStr::from_ptr(path).to_str().ok()?)?
        };
        Some(Self {
            node,
            settings: *settings,
            reader: None,
            retry: None,
            excluded: false,
        })
    }

    pub(super) fn filter(&mut self, x: i16, y: i16) -> i16 {
        self.poll(Instant::now(), x, y, Reader::open)
    }

    fn poll(
        &mut self,
        now: Instant,
        x: i16,
        y: i16,
        open: impl FnOnce(Node, &Settings) -> Result<Option<Reader>, std::io::Error>,
    ) -> i16 {
        if self.reader.is_none() {
            if self.excluded || self.retry.is_some_and(|t| t > now) {
                return x;
            }
            match open(self.node, &self.settings) {
                Ok(Some(reader)) => {
                    eprintln!(
                        "[input] {} {} active on {}",
                        plugin::NAME,
                        plugin::VERSION,
                        self.node.path()
                    );
                    self.reader = Some(reader);
                    self.retry = None;
                }
                // A different controller must never inherit this one's state.
                Ok(None) => {
                    self.excluded = true;
                    return x;
                }
                Err(e) => {
                    if self.retry.is_none() {
                        eprintln!(
                            "[input] {} unavailable on {} ({e}), retrying",
                            plugin::NAME,
                            self.node.path()
                        );
                    }
                    self.retry = Some(now + Duration::from_secs(1));
                    return x;
                }
            }
        }
        if let Some(out) = self.reader.as_mut().and_then(|r| r.filter(x, y)) {
            return out;
        }
        eprintln!(
            "[input] {} lost {} or fell behind, reopening with fresh state",
            plugin::NAME,
            self.node.path()
        );
        self.reader = None;
        self.retry = Some(now + Duration::from_millis(100));
        x
    }
}

pub(super) struct Reader {
    file: File,
    hooks: StickHooks,
    last_read: Option<Instant>,
    events: Option<Events>,
    suppressed: u64,
}

impl Reader {
    fn open(node: Node, cfg: &Settings) -> std::io::Result<Option<Self>> {
        // The HID parent still identifies the paired controller when a
        // Flatpak cannot open a newly created /dev/hidrawN. In that case
        // read the same event endpoint SDL is using, without grabbing it.
        let info = fs::read_to_string(node.info())?;
        // A newly created endpoint may predate its populated HID parent.
        if !info
            .lines()
            .any(|l| l.starts_with("HID_UNIQ=") && l.len() > "HID_UNIQ=".len())
        {
            return Err(ErrorKind::NotConnected.into());
        }
        if !cfg.matches(&info) {
            return Ok(None);
        }
        let file = File::options()
            .read(true)
            .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW)
            .open(node.path())?;
        if fs::read_to_string(node.info())? != info {
            return Err(std::io::Error::from(ErrorKind::NotConnected));
        }
        let mut reader = Self::new(file, cfg.speed);
        if let Node::Event(_) = node {
            reader.events = Some(Events::open(&reader.file)?);
        }
        Ok(Some(reader))
    }

    fn filter(&mut self, x: i16, y: i16) -> Option<i16> {
        let out = if let Some(events) = &mut self.events {
            events.sample(&mut self.file, &mut self.hooks, x, y)?
        } else {
            self.hid_sample(x, y)?
        };
        if out != x {
            self.suppressed += 1;
            if self.suppressed == 1 {
                eprintln!(
                    "[input] {} filtered a matching left-stick reversal",
                    plugin::NAME
                );
            }
        }
        Some(out)
    }
    fn new(file: File, speed: u32) -> Self {
        let mut hooks = StickHooks::default();
        plugin::install(&mut hooks, speed);
        Self {
            file,
            hooks,
            last_read: None,
            events: None,
            suppressed: 0,
        }
    }

    fn reset(&mut self) {
        dispatch(&mut self.hooks, Sample::Reset);
        self.last_read = None;
    }

    fn hid_sample(&mut self, x: i16, y: i16) -> Option<i16> {
        let mut report = [0; 128];
        let now = Instant::now();
        // Bound work on the SDL thread, including when it falls behind.
        // A late viewer may still have contiguous reports queued. Inspect
        // device timestamps before deciding that input actually went stale.
        for _ in 0..96 {
            match self.file.read(&mut report) {
                Ok(78) if report[0] == 0x31 => {
                    self.last_read = Some(now);
                    dispatch(
                        &mut self.hooks,
                        Sample::Raw {
                            time: u32::from_le_bytes(report[29..33].try_into().unwrap()),
                            x: report[2],
                            y: report[3],
                        },
                    );
                }
                // SDL may switch the controller from simple mode on startup.
                Ok(10) if report[0] == 1 => self.reset(),
                Err(e) if e.kind() == ErrorKind::WouldBlock => {
                    if self
                        .last_read
                        .is_some_and(|t| now.duration_since(t) > Duration::from_millis(40))
                    {
                        self.reset();
                    }
                    return Some(dispatch(&mut self.hooks, Sample::Mapped { x, y }));
                }
                _ => return None,
            }
        }
        self.reset();
        Some(x)
    }
}

// EV_ABS reports only changes. Seed both axes from this file description,
// then deliver one coherent X/Y pair per SYN_REPORT, with kernel timing.
struct Events {
    xy: [u8; 2],
    changed: bool,
}

impl Events {
    fn open(file: &File) -> std::io::Result<Self> {
        use std::os::fd::AsRawFd;
        let fd = file.as_raw_fd();
        let clock = libc::CLOCK_MONOTONIC;
        // SAFETY: EVIOCSCLOCKID reads one int and changes only the timestamp
        // clock of this independent descriptor. The SDL handle is untouched.
        if unsafe { libc::ioctl(fd, libc::_IOW::<libc::c_int>(b'E' as u32, 0xa0), &clock) } < 0 {
            return Err(std::io::Error::last_os_error());
        }
        let axis = |code: u32| -> std::io::Result<u8> {
            let mut a = [0i32; 6];
            // SAFETY: EVIOCGABS writes exactly the six i32 fields of input_absinfo.
            if unsafe {
                libc::ioctl(
                    fd,
                    libc::_IOR::<[i32; 6]>(b'E' as u32, 0x40 + code),
                    a.as_mut_ptr(),
                )
            } < 0
            {
                return Err(std::io::Error::last_os_error());
            }
            if a[1] != 0 || a[2] != 255 || !(0..=255).contains(&a[0]) {
                return Err(std::io::Error::from(ErrorKind::InvalidData));
            }
            Ok(a[0] as u8)
        };
        Ok(Self {
            xy: [axis(0)?, axis(1)?],
            changed: false,
        })
    }

    fn accept(
        &mut self,
        hooks: &mut StickHooks,
        time: u32,
        kind: u16,
        code: u16,
        value: i32,
    ) -> Option<()> {
        match (kind, code) {
            (3, 0 | 1) => {
                self.xy[usize::from(code)] = value.try_into().ok()?;
                self.changed = true;
            }
            (0, 3) => return None, // SYN_DROPPED: reopen, resnapshot, reset history.
            (0, 0) if self.changed => {
                self.changed = false;
                dispatch(
                    hooks,
                    Sample::Change {
                        time,
                        x: self.xy[0],
                        y: self.xy[1],
                    },
                );
            }
            _ => (),
        }
        Some(())
    }

    fn sample(&mut self, file: &mut File, hooks: &mut StickHooks, x: i16, y: i16) -> Option<i16> {
        const SIZE: usize = std::mem::size_of::<libc::input_event>();
        let mut bytes = [0u8; SIZE * 32];
        // Drain up to 512 events per SDL sample. No synchronous waits on the input thread.
        for _ in 0..16 {
            match file.read(&mut bytes) {
                Err(e) if e.kind() == ErrorKind::WouldBlock => {
                    let time = monotonic_ticks()?;
                    return Some(dispatch(hooks, Sample::Poll { time, x, y }));
                }
                Ok(n) if n > 0 && n % SIZE == 0 => {
                    for b in bytes[..n].chunks_exact(SIZE) {
                        // SAFETY: the kernel supplied a complete native input_event.
                        // The buffer need not be aligned. No other event data is retained.
                        let e = unsafe { b.as_ptr().cast::<libc::input_event>().read_unaligned() };
                        let time = ticks(e.time.tv_sec as u64, e.time.tv_usec as u64);
                        self.accept(hooks, time, e.type_, e.code, e.value)?;
                    }
                }
                _ => return None,
            }
        }
        None
    }
}

fn ticks(sec: u64, us: u64) -> u32 {
    (sec as u32)
        .wrapping_mul(3_000_000)
        .wrapping_add((us as u32).wrapping_mul(3))
}

fn monotonic_ticks() -> Option<u32> {
    let mut ts = std::mem::MaybeUninit::<libc::timespec>::uninit();
    // SAFETY: clock_gettime initializes the complete struct on success.
    let time = unsafe {
        if libc::clock_gettime(libc::CLOCK_MONOTONIC, ts.as_mut_ptr()) != 0 {
            return None;
        }
        ts.assume_init()
    };
    Some(ticks(time.tv_sec as u64, time.tv_nsec as u64 / 1000))
}

#[cfg(test)]
mod tests {
    use super::*;
    const MS: u32 = 3000;
    fn axis(x: u8) -> i16 {
        (i32::from(x) * 257 - 32768) as i16
    }

    #[test]
    fn only_enabled_bluetooth_pad_with_matching_pin_is_eligible() {
        let pin = hex::encode(openssl::sha::sha256(b"HID_UNIQ=pad-a\n"));
        let info = "HID_ID=0005:0000054C:00000CE6\nHID_UNIQ=pad-a\n";
        let mut values: crate::plugins::manifest::Config =
            settings().into_iter().map(|s| (s.key, s.default)).collect();
        let cfg = Settings::from_config(&pin, &values).unwrap();
        assert!(cfg.matches(info));
        assert!(!cfg.matches(&info.replace("pad-a", "pad-b")));
        assert!(!cfg.matches(&info.replace("0005:", "0003:")));
        assert!(!cfg.matches(&info.replace("0CE6", "0DF2")));
        assert!(Settings::from_config("", &values).is_none());
        values.insert("enabled".into(), false.into());
        assert!(Settings::from_config(&pin, &values).is_none());
        assert_eq!(Node::parse("/dev/hidraw12"), Some(Node::Raw(12)));
        assert_eq!(Node::parse("/dev/input/event20"), Some(Node::Event(20)));
        assert_eq!(Node::parse("/dev/hidraw12/anything"), None);
    }
    #[test]
    fn nonblocking_report_reader_uses_device_clock_and_falls_back() {
        use std::os::{fd::OwnedFd, unix::net::UnixDatagram};
        let (rx, tx) = UnixDatagram::pair().unwrap();
        rx.set_nonblocking(true).unwrap();
        let mut reader = Reader::new(File::from(OwnedFd::from(rx)), plugin::DEFAULT_SPEED);
        let send = |ms: u32, x: u8| {
            let mut b = [0u8; 78];
            b[0] = 0x31;
            b[2] = x;
            b[3] = 100;
            b[29..33].copy_from_slice(&(ms * MS).to_le_bytes());
            tx.send(&b).unwrap();
        };
        tx.send(&[1; 10]).unwrap();
        send(1, 255);
        send(2, 0);
        assert_eq!(reader.filter(i16::MIN, axis(100)), Some(0));
        send(3, 255);
        send(40, 0);
        assert_eq!(reader.filter(i16::MIN, axis(100)), Some(i16::MIN));
        send(41, 255);
        send(42, 0);
        assert_eq!(reader.filter(i16::MIN, axis(100)), Some(0));
        reader.last_read = Some(Instant::now() - Duration::from_millis(41));
        assert_eq!(reader.filter(i16::MIN, axis(100)), Some(i16::MIN));
        // A full 64-report batch still receives the normal filter.
        for i in 0..64 {
            send(43 + i, if i == 63 { 0 } else { 255 });
        }
        assert_eq!(reader.filter(i16::MIN, axis(100)), Some(0));
        for i in 0..96 {
            send(110 + i, if i == 95 { 0 } else { 255 });
        }
        assert_eq!(reader.filter(i16::MIN, axis(100)), Some(i16::MIN));
        assert_eq!(reader.filter(i16::MIN, axis(100)), Some(i16::MIN));
        send(210, 255);
        assert_eq!(reader.filter(i16::MAX, axis(100)), Some(i16::MAX));
        reader.last_read = Some(Instant::now() - Duration::from_millis(45));
        for i in 211..=255 {
            send(i, if i == 211 { 0 } else { 255 });
        }
        assert_eq!(reader.filter(i16::MIN, axis(100)), Some(0));
        tx.send(&[1; 64]).unwrap();
        assert_eq!(reader.filter(i16::MIN, axis(100)), None);
    }

    #[test]
    fn right_edge_capture_survives_batched_hid_reads() {
        use std::os::{fd::OwnedFd, unix::net::UnixDatagram};
        let (rx, tx) = UnixDatagram::pair().unwrap();
        rx.set_nonblocking(true).unwrap();
        let mut reader = Reader::new(File::from(OwnedFd::from(rx)), plugin::DEFAULT_SPEED);
        // Arrival times in us and left-stick bytes from the Deck sweep.
        // Model the SDL consumer polling every 5 ms after several HID reports.
        for (raw, sdl_x, sdl_y, expected) in [
            // Include the first rapid drop and rebound that arm the detector.
            (
                vec![
                    (15658u32, 249u8, 86u8),
                    (16516u32, 255u8, 86u8),
                    (19311u32, 203u8, 85u8),
                ],
                203,
                85,
                axis(203),
            ),
            (
                vec![
                    (20251u32, 193u8, 85u8),
                    (21628u32, 128u8, 85u8),
                    (22749u32, 212u8, 84u8),
                    (24318u32, 182u8, 84u8),
                    (25240u32, 178u8, 84u8),
                ],
                178,
                84,
                axis(178),
            ),
            (
                vec![
                    (26498u32, 151u8, 84u8),
                    (28057u32, 167u8, 84u8),
                    (29296u32, 192u8, 84u8),
                ],
                192,
                84,
                axis(192),
            ),
            (
                vec![
                    (30255u32, 199u8, 84u8),
                    (31494u32, 230u8, 85u8),
                    (32730u32, 215u8, 85u8),
                    (33997u32, 240u8, 84u8),
                ],
                240,
                84,
                axis(240),
            ),
            (
                vec![(36500u32, 228u8, 84u8), (37749u32, 209u8, 84u8)],
                209,
                84,
                axis(209),
            ),
            (
                vec![
                    (40263u32, 76u8, 83u8),
                    (41505u32, 54u8, 83u8),
                    (42747u32, 36u8, 82u8),
                ],
                36,
                82,
                0,
            ),
            (
                vec![
                    (45254u32, 16u8, 81u8),
                    (46499u32, 159u8, 83u8),
                    (47750u32, 64u8, 82u8),
                    (48997u32, 65u8, 83u8),
                ],
                65,
                83,
                0,
            ),
            (
                vec![
                    (50250u32, 64u8, 84u8),
                    (51493u32, 52u8, 83u8),
                    (52746u32, 27u8, 83u8),
                    (54043u32, 195u8, 85u8),
                ],
                195,
                85,
                axis(195),
            ),
        ] {
            for (us, x, y) in raw {
                let mut packet = [0u8; 78];
                packet[0] = 0x31;
                packet[2] = x;
                packet[3] = y;
                packet[29..33].copy_from_slice(&(us * 3).to_le_bytes());
                tx.send(&packet).unwrap();
            }
            assert_eq!(reader.filter(axis(sdl_x), axis(sdl_y)), Some(expected));
        }
    }

    fn pending_guard() -> Guard {
        Guard {
            node: Node::Event(20),
            settings: Settings {
                speed: plugin::DEFAULT_SPEED,
                device: [0; 32],
            },
            reader: None,
            retry: None,
            excluded: false,
        }
    }

    fn fake_events() -> (Reader, std::os::unix::net::UnixDatagram) {
        use std::os::{fd::OwnedFd, unix::net::UnixDatagram};
        let (rx, tx) = UnixDatagram::pair().unwrap();
        rx.set_nonblocking(true).unwrap();
        let mut r = Reader::new(File::from(OwnedFd::from(rx)), plugin::DEFAULT_SPEED);
        r.events = Some(Events {
            xy: [128, 82],
            changed: false,
        });
        (r, tx)
    }

    // Build complete Linux input_event packets without depending on a controller.
    fn packet(us: u64, kind: u16, code: u16, value: i32) -> Vec<u8> {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&((us / 1_000_000) as libc::time_t).to_ne_bytes());
        bytes.extend_from_slice(&((us % 1_000_000) as libc::suseconds_t).to_ne_bytes());
        bytes.extend_from_slice(&kind.to_ne_bytes());
        bytes.extend_from_slice(&code.to_ne_bytes());
        bytes.extend_from_slice(&value.to_ne_bytes());
        assert_eq!(bytes.len(), std::mem::size_of::<libc::input_event>());
        bytes
    }

    #[test]
    fn event_reports_use_syn_boundaries_preserve_y_and_filter_only_matching_x() {
        let mut hooks = StickHooks::default();
        plugin::install(&mut hooks, plugin::DEFAULT_SPEED);
        let mut ev = Events {
            xy: [128, 110],
            changed: false,
        };
        let poll = |y| Sample::Poll {
            time: 3 * MS,
            x: axis(10),
            y: axis(y),
        };
        ev.accept(&mut hooks, MS, 3, 0, 255).unwrap();
        ev.accept(&mut hooks, MS, 0, 0, 0).unwrap();
        ev.accept(&mut hooks, 2 * MS, 3, 0, 10).unwrap();
        ev.accept(&mut hooks, 2 * MS, 3, 1, 108).unwrap();
        ev.accept(&mut hooks, 2 * MS, 3, 4, 1).unwrap();
        ev.accept(&mut hooks, 2 * MS, 1, 304, 1).unwrap();
        assert_eq!(dispatch(&mut hooks, poll(108)), axis(10));
        ev.accept(&mut hooks, 2 * MS, 0, 0, 0).unwrap();
        assert_eq!(dispatch(&mut hooks, poll(108)), 0);
        assert_eq!(dispatch(&mut hooks, poll(110)), axis(10));
        assert!(ev.accept(&mut hooks, 4 * MS, 0, 3, 0).is_none());
        assert!(ev.accept(&mut hooks, 4 * MS, 3, 1, 256).is_none());
    }

    #[test]
    fn failed_open_and_evdev_overrun_retry_fresh_while_still_connected() {
        let mut g = pending_guard();
        let now = Instant::now();
        let attempt =
            |g: &mut Guard, ms, open: fn(Node, &Settings) -> std::io::Result<Option<Reader>>| {
                g.poll(now + Duration::from_millis(ms), axis(10), axis(82), open)
            };
        assert_eq!(
            attempt(&mut g, 0, |_, _| Err(ErrorKind::PermissionDenied.into())),
            axis(10)
        );
        assert_eq!(attempt(&mut g, 999, |_, _| unreachable!()), axis(10));
        let (reader, writer) = fake_events();
        // The kernel timestamp is sampled immediately before queuing the input.
        let mut ts = std::mem::MaybeUninit::<libc::timespec>::uninit();
        // SAFETY: a successful clock_gettime initializes the result.
        let us = unsafe {
            assert_eq!(
                libc::clock_gettime(libc::CLOCK_MONOTONIC, ts.as_mut_ptr()),
                0
            );
            let ts = ts.assume_init();
            ts.tv_sec as u64 * 1_000_000 + ts.tv_nsec as u64 / 1000
        };
        let batch = [
            packet(us - 1250, 3, 0, 255),
            packet(us - 1250, 0, 0, 0),
            packet(us, 3, 0, 10),
            packet(us, 0, 0, 0),
        ]
        .concat();
        writer.send(&batch).unwrap();
        assert_eq!(
            g.poll(
                now + Duration::from_secs(1),
                axis(10),
                axis(82),
                |node, _| {
                    assert_eq!(node, Node::Event(20));
                    Ok(Some(reader))
                }
            ),
            0
        );
        writer.send(&packet(us, 0, 3, 0)).unwrap();
        assert_eq!(attempt(&mut g, 1001, |_, _| unreachable!()), axis(10));
        assert!(g.reader.is_none());
        assert_eq!(attempt(&mut g, 1099, |_, _| unreachable!()), axis(10));
        let (fresh, _other) = fake_events();
        assert_eq!(
            g.poll(
                now + Duration::from_millis(1101),
                axis(10),
                axis(82),
                |_, _| Ok(Some(fresh))
            ),
            axis(10)
        );
        assert!(g.reader.is_some());
    }

    #[test]
    fn another_matching_model_is_excluded_until_a_new_sdl_handle() {
        let mut g = pending_guard();
        let now = Instant::now();
        assert_eq!(g.poll(now, axis(1), axis(127), |_, _| Ok(None)), axis(1));
        assert_eq!(
            g.poll(
                now + Duration::from_secs(20),
                axis(1),
                axis(127),
                |_, _| unreachable!()
            ),
            axis(1)
        );
    }
}
