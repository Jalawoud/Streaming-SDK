//! Normalize focused viewer events for a package mapper. Validate the entire
//! batch before emitting its first report. Focus, shortcuts and held input
//! remain with Capture even if a mapper suppresses or remaps an event.
use super::*;
use crate::control::Result;
mod builtin;
pub(super) use builtin::Mapping;

#[repr(C)]
#[derive(Default)]
pub(crate) struct DesktopEvent {
    kind: u32,
    pub(super) flags: u32,
    modifiers: u32,
    code: u32,
    width: u32,
    height: u32,
    x: i32,
    y: i32,
    dx: i32,
    dy: i32,
    finger: i64,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(crate) struct Report {
    kind: u32,
    modifiers: u32,
    x: i32,
    y: i32,
}

impl DesktopEvent {
    #[cfg(all(test, target_os = "linux"))]
    pub(crate) fn key(code: Scancode, down: bool, width: u32, height: u32) -> Self {
        Self {
            kind: if down { 1 } else { 2 },
            code: code as u32,
            width,
            height,
            ..Default::default()
        }
    }

    pub(super) fn from_sdl(e: &Event, (width, height): (u32, u32), p: Intent) -> Option<Self> {
        use Event::*;
        let mut input = Self {
            width,
            height,
            flags: p.absolute as u32
                | (p.swap as u32) << 1
                | (p.reverse as u32) << 2
                | (p.trackpad as u32) << 3,
            ..Default::default()
        };
        input.kind = match *e {
            KeyDown {
                scancode: Some(code),
                keymod,
                repeat: false,
                ..
            }
            | KeyUp {
                scancode: Some(code),
                keymod,
                ..
            } => {
                input.code = code as u32;
                input.modifiers = mods(keymod) as u32;
                if matches!(e, KeyDown { .. }) { 1 } else { 2 }
            }
            MouseButtonDown {
                which,
                mouse_btn,
                x,
                y,
                ..
            }
            | MouseButtonUp {
                which,
                mouse_btn,
                x,
                y,
                ..
            } if which != u32::MAX => {
                input.x = x;
                input.y = y;
                input.code = mouse_btn as u32;
                if !(1..=5).contains(&input.code) {
                    return None;
                }
                if matches!(e, MouseButtonDown { .. }) {
                    3
                } else {
                    4
                }
            }
            MouseMotion {
                which,
                x,
                y,
                xrel,
                yrel,
                ..
            } if which != u32::MAX => {
                (input.x, input.y, input.dx, input.dy) = (x, y, xrel, yrel);
                5
            }
            MouseWheel { x, y, .. } => {
                (input.dx, input.dy) = (x, y);
                6
            }
            FingerDown {
                finger_id,
                x,
                y,
                dx,
                dy,
                ..
            }
            | FingerUp {
                finger_id,
                x,
                y,
                dx,
                dy,
                ..
            }
            | FingerMotion {
                finger_id,
                x,
                y,
                dx,
                dy,
                ..
            } => {
                input.finger = finger_id;
                input.x = (x * width as f32) as i32;
                input.y = (y * height as f32) as i32;
                input.dx = (dx * width as f32) as i32;
                input.dy = (dy * height as f32) as i32;
                match e {
                    FingerDown { .. } => 7,
                    FingerUp { .. } => 8,
                    _ => 9,
                }
            }
            _ => return None,
        };
        Some(input)
    }
}

impl Report {
    fn valid(&self) -> bool {
        match self.kind {
            1 => (1..=255).contains(&self.x) && (0..=1).contains(&self.y) && self.modifiers <= 15,
            2 => (1..=5).contains(&self.x) && (0..=1).contains(&self.y),
            3..=5 => true,
            _ => false,
        }
    }
}

pub(super) fn translate<'a>(
    event: &Event,
    size: (u32, u32),
    intent: Intent,
    out: &'a mut [Report; 4],
    map: impl FnOnce(&mut DesktopEvent, &mut [Report; 4]) -> i32,
) -> Result<Option<&'a [Report]>> {
    let Some(mut input) = DesktopEvent::from_sdl(event, size, intent) else {
        return Ok(None);
    };
    match map(&mut input, out) {
        -2 => Ok(None),
        n @ 0..=4 if out[..n as usize].iter().all(Report::valid) => Ok(Some(&out[..n as usize])),
        _ => Err("desktop-input/1 returned an invalid report batch".into()),
    }
}

impl Capture {
    pub(super) fn forward(&self, report: &Report) {
        let Report {
            kind,
            x,
            y,
            modifiers,
        } = *report;
        match kind {
            1 => {
                let source = x as u8;
                let mut target = source;
                if y != 0
                    && let Some(hooks) = crate::HOOKS.get()
                {
                    hooks
                        .key_transform
                        .apply(&source, &mut target, |_, k| *k != 0);
                }
                self.link
                    .use_active(|h| h.key(source, target, y != 0, modifiers as i8))
            }
            2 => self.click(x as u8, y != 0),
            3 => self.relative(short(x), short(y)),
            4 => self.position(x, y),
            5 => self.scroll(x, y),
            _ => unreachable!("validated desktop report"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sdl2::mouse::MouseState;

    fn motion() -> Event {
        Event::MouseMotion {
            timestamp: 1,
            window_id: 1,
            which: 1,
            mousestate: MouseState::from_sdl_state(0),
            x: 123,
            y: 456,
            xrel: 3,
            yrel: -7,
        }
    }

    #[test]
    fn mapping_is_bounded_and_rejects_the_entire_invalid_batch() {
        let mut batch = [Report::default(); 4];
        let size = (1280, 720);
        let p = Intent {
            absolute: true,
            reverse: true,
            ..Intent::default()
        };
        let none = translate(
            &Event::Quit { timestamp: 0 },
            size,
            p,
            &mut batch,
            |_, _| panic!("local event reached the mapper"),
        )
        .unwrap();
        assert!(none.is_none());
        let consumed = translate(&motion(), size, p, &mut batch, |e, _| {
            assert_eq!((e.width, e.height, e.x, e.y), (1280, 720, 123, 456));
            assert_eq!(e.flags, 5);
            0
        })
        .unwrap()
        .unwrap();
        assert!(consumed.is_empty());
        assert!(
            translate(&motion(), size, p, &mut batch, |_, _| -2)
                .unwrap()
                .is_none()
        );
        for code in [-3, -1, 5, 2] {
            assert!(
                translate(&motion(), size, p, &mut batch, |_, out| {
                    out[0] = Report {
                        kind: 3,
                        ..Default::default()
                    };
                    out[1] = Report {
                        kind: 2,
                        x: 6,
                        y: 1,
                        ..Default::default()
                    };
                    code
                })
                .is_err()
            );
        }
    }

    #[cfg(any(target_os = "linux", all(windows, target_env = "gnu")))]
    #[test]
    fn package_mapper_receives_normalized_events_and_can_delegate() {
        use crate::plugins::native::Factory;
        use std::{fs, process::Command};
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        fs::write(root.join("desktop-input.json"), r#"{
            "id":"core.desktop-input.test","name":"Fixture","contract":"desktop-input/1",
            "settings":[{"key":"test","kind":"choice","label":"Test","choices":["✓","other"],"default":"✓"}]
        }"#).unwrap();
        let compiler = if cfg!(windows) { "gcc" } else { "cc" };
        let library = format!(
            "core.desktop-input.test.{}",
            std::env::consts::DLL_EXTENSION
        );
        assert!(
            Command::new(compiler)
                .current_dir(env!("CARGO_MANIFEST_DIR"))
                .args(if cfg!(windows) {
                    &[][..]
                } else {
                    &["-fPIC", "-pthread"][..]
                })
                .args([
                    "-std=c11",
                    "-shared",
                    "-Inative",
                    r#"-DSLOT="desktop-input""#,
                    "native/tests/media_provider.c",
                    "-o"
                ])
                .arg(root.join(library))
                .status()
                .unwrap()
                .success()
        );
        let mut mapper = Factory::<Desktop>::fixture(root)
            .unwrap()
            .desktop()
            .unwrap();
        mapper.reset();
        let mut batch = [Report::default(); 4];
        let reports = translate(
            &motion(),
            (1280, 720),
            Intent::default(),
            &mut batch,
            |event, out| mapper.desktop(event, out),
        )
        .unwrap()
        .unwrap();
        assert_eq!(reports.len(), 1);
        assert_eq!((reports[0].kind, reports[0].x, reports[0].y), (3, 6, -7));
        let button = Event::MouseButtonDown {
            timestamp: 0,
            window_id: 1,
            which: 1,
            mouse_btn: MouseButton::Left,
            clicks: 1,
            x: 100,
            y: 200,
        };
        assert!(
            translate(
                &button,
                (1280, 720),
                Intent::default(),
                &mut batch,
                |event, out| mapper.desktop(event, out)
            )
            .unwrap()
            .is_none()
        );
    }
}

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Viewport {
    pub(crate) source: [f32; 4],
    pub(crate) destination: [f32; 4],
}
impl Default for Viewport {
    fn default() -> Self {
        Self {
            source: [0., 0., 1., 1.],
            destination: [0., 0., 1., 1.],
        }
    }
}
impl Viewport {
    pub fn valid(&self) -> bool {
        [self.source, self.destination]
            .into_iter()
            .all(|[x, y, w, h]| {
                x >= 0. && y >= 0. && w > 0. && h > 0. && x + w <= 1. && y + h <= 1.
            })
    }
    /// What one plugin shows, where another one puts it.
    #[cfg(any(streaming_media, test))]
    pub fn placed(self, place: Self) -> Self {
        Self {
            source: self.source,
            destination: place.destination,
        }
    }
    #[cfg(all(test, target_os = "linux"))]
    pub fn crop(self, source: [f32; 4]) -> Self {
        Self { source, ..self }
    }
    #[cfg(all(test, target_os = "linux"))]
    pub fn turned(self) -> Self {
        Self {
            source: self.destination,
            destination: self.source,
        }
    }
    /// Combine two steps into one mapping. This one drew the stream into a
    /// picture, then `above` drew that picture into the next. If nothing of
    /// the stream is left in view, the upper step's mapping has to do.
    pub fn then(self, above: Self) -> Self {
        let mut out = above;
        for i in 0..2 {
            let (from, to) = (
                self.destination[i],
                self.destination[i] + self.destination[i + 2],
            );
            let start = above.source[i].max(from);
            let length = (above.source[i] + above.source[i + 2]).min(to) - start;
            if length <= 0. {
                return above;
            }
            let scale = self.source[i + 2] / self.destination[i + 2];
            let zoom = above.destination[i + 2] / above.source[i + 2];
            let place = |rect: &mut [f32; 4], at: f32, size: f32| {
                rect[i] = at.clamp(0., 1.);
                rect[i + 2] = size.min(1. - rect[i]);
            };
            place(
                &mut out.source,
                self.source[i] + (start - from) * scale,
                length * scale,
            );
            place(
                &mut out.destination,
                above.destination[i] + (start - above.source[i]) * zoom,
                length * zoom,
            );
        }
        if out.valid() { out } else { above }
    }
    pub(super) fn point(&self, x: i32, y: i32, w: u32, h: u32) -> (f32, f32) {
        let axis = |i: usize, v: i32, n: u32| {
            self.source[i]
                + self.source[i + 2]
                    * ((v as f32 / n.max(1) as f32 - self.destination[i]) / self.destination[i + 2])
                        .clamp(0., 1.)
        };
        (axis(0, x, w), axis(1, y, h))
    }
}

#[repr(C)]
pub(crate) struct FocusedEvent {
    base: DesktopEvent,
    pressure: f32,
    contacts_supported: u32,
    now_us: u64,
    viewport: Viewport,
}
#[cfg(all(sdl_controllers, any(target_os = "linux", windows)))]
impl FocusedEvent {
    /// Construct a private observer notification or menu-only action.
    /// There is deliberately no route through SDL, shortcuts or the game.
    pub(crate) fn menu_key(action: &str, down: bool, (width, height): (u32, u32)) -> Option<Self> {
        use sdl2::keyboard::Scancode;
        let code = match action {
            "open" => Scancode::O,
            "up" => Scancode::Up,
            "down" => Scancode::Down,
            "left" => Scancode::Left,
            "right" => Scancode::Right,
            "select" => Scancode::Return,
            "back" => Scancode::Escape,
            _ => return None,
        };
        Some(Self {
            base: DesktopEvent {
                kind: if down { 1 } else { 2 },
                flags: if action == "open" { WATCH } else { LAYER },
                modifiers: if action == "open" { 7 } else { 0 },
                code: code as u32,
                width,
                height,
                ..Default::default()
            },
            pressure: 0.,
            contacts_supported: 0,
            now_us: unsafe { crate::session::wire::ml_frame_clock() },
            viewport: Viewport::default(),
        })
    }
}
#[cfg(all(
    test,
    any(
        target_os = "macos",
        target_os = "linux",
        all(windows, target_env = "gnu")
    )
))]
impl FocusedEvent {
    pub(crate) fn check_poll(
        mapper: &mut crate::plugins::native::Instance<Desktop>,
        sequence: u32,
    ) {
        let event = Self {
            base: DesktopEvent {
                kind: 10,
                width: 1280,
                height: 720,
                ..Default::default()
            },
            pressure: 0.,
            contacts_supported: 0,
            now_us: crate::local_audio::shared_clock(),
            viewport: Viewport::default(),
        };
        let mut reports = [InputReport::default(); 16];
        let count = mapper.map(&event, &mut reports);
        if sequence.is_multiple_of(2) {
            assert_eq!(count, -2);
        } else {
            assert_eq!(count, 1);
            assert_eq!(reports[0].base.x, sequence as i32);
        }
        let pulse = mapper.local_feedback().unwrap_or_default();
        assert_eq!(
            pulse.low,
            if sequence.is_multiple_of(5) {
                0
            } else {
                sequence as u16
            }
        );
    }

    pub(crate) fn check_mapper(mapper: &mut crate::plugins::native::Instance<Desktop>) {
        let mut event = Self {
            base: DesktopEvent {
                kind: 5,
                width: 1280,
                height: 720,
                dx: 3,
                dy: -7,
                ..Default::default()
            },
            pressure: 0.625,
            contacts_supported: 1,
            now_us: 420,
            viewport: Viewport {
                destination: [0., 0., 0.75, 1.],
                ..Default::default()
            },
        };
        let report = if mapper.extended() {
            let mut reports = [InputReport::default(); 4];
            assert_eq!(mapper.map(&event, &mut reports), 2);
            let pen = reports[1];
            assert!(pen.valid(true) && !pen.valid(false));
            assert_eq!(
                (pen.base.kind, pen.id, pen.tool, pen.pressure, pen.rotation),
                (7, 72, 2, 0.625, 51)
            );
            event.base.kind = 3;
            assert_eq!(mapper.map(&event, &mut reports), -2);
            reports[0].base
        } else {
            let mut reports = [Report::default(); 4];
            assert_eq!(mapper.desktop(&event.base, &mut reports), 1);
            event.base.kind = 3;
            assert_eq!(mapper.desktop(&event.base, &mut reports), -2);
            reports[0]
        };
        assert!(report.valid());
        assert_eq!((report.kind, report.x, report.y), (3, 6, -7));
        let pulse = mapper.local_feedback().unwrap();
        assert_eq!((pulse.low, pulse.high, pulse.duration_ms), (1001, 27, 10));
        mapper.reset();
        assert!(mapper.local_feedback().is_none());
        if mapper.extended() {
            // These are synthetic focused event types and returned proposals.
            // No local action or remote input is dispatched by this ABI test.
            let flags = [16, 0, 2, 2, 33, 4, 8, 8, 8, 0];
            let expected = [
                (65, 1),
                (2, 0),
                (12, -25),
                (15, 11),
                (-5, 21),
                (155, 322),
                (14, 23),
                (1, 1),
                (1, 0),
                (0x1000, 0),
            ];
            let mut reports = [InputReport::default(); 10];
            for (i, flag) in flags.into_iter().enumerate() {
                let kind = 1 + i as u32;
                event.base.kind = kind;
                event.base.flags = flag;
                event.now_us = 500 + u64::from(kind);
                assert_eq!(mapper.map(&event, &mut reports), 1);
                let report = reports[0];
                assert!(report.valid(true));
                assert_eq!(report.base.kind, kind);
                assert_eq!((report.base.x, report.base.y), expected[i]);
                if matches!(kind, 6 | 7) {
                    assert_eq!((report.id, report.pressure), (72, 0.625));
                }
            }
            event.now_us = 600;
            assert_eq!(mapper.map(&event, &mut reports), 10);
            for (i, report) in reports.iter().enumerate() {
                assert!(report.valid(true));
                assert_eq!((report.base.kind, report.base.x), (9, 1 + i as i32));
            }
            eprintln!(
                "checked 10 focused event kinds, 6 flags, 10 report kinds and 10 local action proposals"
            );
        }
    }

    pub(crate) fn shortcut(code: Scancode, down: bool, width: u32, height: u32) -> Self {
        Self {
            base: DesktopEvent {
                kind: if down { 1 } else { 2 },
                flags: WATCH,
                modifiers: 7,
                code: code as u32,
                width,
                height,
                ..DesktopEvent::default()
            },
            pressure: 0.,
            contacts_supported: 0,
            now_us: 0,
            viewport: Viewport::default(),
        }
    }
}
#[repr(C)]
#[derive(Default, Clone, Copy)]
pub(crate) struct InputReport {
    base: Report,
    id: u32,
    phase: u8,
    tool: u8,
    buttons: u8,
    tilt: u8,
    pressure: f32,
    major: f32,
    minor: f32,
    rotation: u16,
}
impl InputReport {
    fn valid(&self, contacts: bool) -> bool {
        match self.base.kind {
            6 | 7 => {
                contacts
                    && self.phase <= 7
                    && self.tool <= 2
                    && self.buttons <= 7
                    && (self.tilt <= 90 || self.tilt == 255)
                    && (self.rotation <= 360 || self.rotation == 65535)
                    && [self.pressure, self.major, self.minor]
                        .iter()
                        .all(|v| (0.0..=1.0).contains(v))
            }
            8 => (0..=1).contains(&self.base.x) && (0..=1).contains(&self.base.y),
            9 => (1..=14).contains(&self.base.x),
            10 => self.base.x as u32 & !0xf3ff == 0,
            _ => self.base.valid(),
        }
    }
    fn contact(&self, output: &Output, x: f32, y: f32) -> bool {
        (output.send)(Message::Contact {
            pen: self.base.kind == 7,
            phase: self.phase,
            id: self.id,
            x,
            y,
            pressure: self.pressure,
            major: self.major,
            minor: self.minor,
            rotation: self.rotation,
            tool: self.tool,
            buttons: self.buttons,
            tilt: self.tilt,
        })
    }
}
impl Held {
    pub(super) fn cancel_contacts(&mut self) {
        for (i, held) in self.contacts.iter_mut().enumerate() {
            if *held {
                let end = InputReport {
                    base: Report {
                        kind: 6 + i as u32,
                        ..Default::default()
                    },
                    phase: 7,
                    ..Default::default()
                };
                *held = !end.contact(&self.output, 0., 0.);
            }
        }
    }
}
impl Capture {
    // Consume before the next event so a later menu change or shortcut
    // always wins. Never replay an action across focus or session loss.
    pub(crate) fn apply_shortcut(&mut self, viewer: &crate::viewer::Viewer) {
        let Some((index, action)) = self.shortcut_request.take() else {
            return;
        };
        if !self.acquired
            || !self.input_focused()
            || !self.link.live()
            || !self.mappers.running().any(|i| i == index)
            || !self.mappers[index].shortcut_active(action, &self.shortcut_grants)
        {
            return;
        }
        match action {
            11 | 12 => viewer.set(action == 11),
            13 | 14 => {
                let target = if action == 13 {
                    FullscreenType::Off
                } else {
                    FullscreenType::Desktop
                };
                if self.w.fullscreen_state() != target {
                    self.release();
                    if let Err(error) = self.w.set_fullscreen(target) {
                        crate::incident::warn(
                            "input.window-mode",
                            "Window mode change failed",
                            error,
                            "Previous mode retained",
                        );
                    }
                    self.sync();
                }
            }
            _ => (),
        }
    }
    pub fn take_actions(&mut self) -> u8 {
        let actions = std::mem::take(&mut self.local);
        let keys = [
            Keycode::X,
            Keycode::D,
            Keycode::Z,
            Keycode::M,
            Keycode::C,
            Keycode::L,
            Keycode::K,
        ];
        for (i, key) in keys.into_iter().enumerate() {
            if actions & (8 << i) != 0 {
                self.shortcut(key);
            }
        }
        (actions & 7) as u8
    }
    pub fn viewport(&mut self, v: Viewport) {
        self.viewport = v
    }
    pub(super) fn map_extended(&mut self, index: usize, e: Option<&Event>, why: u32) -> bool {
        if !self.acquired || !self.input_focused() || !self.link.live() {
            return true;
        }
        let (width, height) = self.w.size();
        let mut base = if let Some(e) = e {
            let Some(v) = DesktopEvent::from_sdl(e, (width, height), self.p) else {
                return false;
            };
            v
        } else {
            DesktopEvent {
                kind: 10,
                width,
                height,
                flags: self.p.absolute as u32,
                ..Default::default()
            }
        };
        base.flags |= why;
        let base_kind = base.kind;
        let mut supported = 0;
        self.link
            .use_active(|h| supported = u32::from((h.output.contacts)()));
        let pressure = match e {
            Some(
                Event::FingerDown { pressure, .. }
                | Event::FingerUp { pressure, .. }
                | Event::FingerMotion { pressure, .. },
            ) => *pressure,
            _ => 0.,
        };
        let event = FocusedEvent {
            base,
            pressure,
            contacts_supported: supported,
            now_us: unsafe { crate::session::wire::ml_frame_clock() },
            viewport: self.viewport,
        };
        let mut batch = [InputReport::default(); 16];
        let n = self.mappers[index].map(&event, &mut batch);
        if n == -2 {
            return false;
        }
        let Some(reports) = batch
            .get(..n as usize)
            .filter(|r| r.iter().all(|v| v.valid(supported != 0)))
        else {
            self.mapper_failed(index, "returned an invalid report batch");
            return true;
        };
        if why == WATCH {
            return false;
        }
        if let Some(request) = reports.iter().find(|r| r.base.kind == 9 && r.base.x >= 11) {
            if reports.len() != 1 || base_kind != 1 || why != 0 || self.mappers[index].watches() {
                self.mapper_failed(index, "invalid local shortcut context");
            } else {
                self.shortcut_request = Some((index, request.base.x));
            }
            return true;
        }
        for report in reports {
            match report.base.kind {
                6 | 7 => {
                    let (x, y) = self
                        .viewport
                        .point(report.base.x, report.base.y, width, height);
                    self.link.use_active(|h| {
                        if report.contact(&h.output, x, y) {
                            h.contacts[report.base.kind as usize - 6] = report.phase != 7
                        }
                    });
                }
                8 => {
                    self.p.absolute = report.base.x != 0;
                    self.cursor = report.base.y != 0;
                    self.grab();
                }
                10 => {
                    self.pads
                        .insert(self.mappers[index].id().into(), report.base.x as u32);
                    self.pad_buttons = self.pads.values().fold(0, |all, pad| all | pad);
                }
                9 => self.local |= 1 << (report.base.x - 1),
                _ => self.forward(&report.base),
            }
        }
        true
    }
}

#[test]
fn mapped_contacts_and_layer_coordinates() {
    let v = Viewport {
        source: [0.25, 0.0, 0.5, 1.0],
        destination: [0., 0.25, 1., 0.5],
    };
    assert!(v.valid());
    assert_eq!(v.point(100, 0, 200, 100), (0.5, 0.0));
    assert_eq!(v.point(400, 200, 400, 200), (0.75, 1.0));
    assert!(
        !Viewport {
            source: [0., 0., f32::NAN, 1.],
            ..v
        }
        .valid()
    );
    let mut r = InputReport::default();
    r.base.kind = 6;
    assert!(!r.valid(false));
    assert!(r.valid(true));
    r.pressure = f32::NAN;
    assert!(!r.valid(true));
}

#[test]
fn stacked_layers_combine_into_one_pointer_mapping() {
    let zoom = |x: f32, w: f32| Viewport {
        source: [x, 0., w, 1.],
        ..Default::default()
    };
    let left = Viewport {
        destination: [0., 0., 0.5, 1.],
        ..Default::default()
    };
    let same = Viewport::default();
    // Doing nothing in either step changes nothing.
    assert_eq!(same.then(left), left);
    assert_eq!(left.then(same), left);
    // Zoom to the middle half, then shrink into the left half of the window.
    let v = zoom(0.25, 0.5).then(left);
    assert_eq!(
        (v.source, v.destination),
        ([0.25, 0., 0.5, 1.], [0., 0., 0.5, 1.])
    );
    assert_eq!(v.point(50, 0, 200, 100).0, 0.5);
    // The other order: a zoom to the middle half of a split picture shows the
    // right half of the stream in the left half of the window.
    let v = left.then(zoom(0.25, 0.5));
    assert_eq!(
        (v.source, v.destination),
        ([0.5, 0., 0.5, 1.], [0., 0., 0.5, 1.])
    );
    assert_eq!(v.point(50, 0, 200, 100).0, 0.75);
    // Two zooms multiply.
    let v = zoom(0.5, 0.5).then(zoom(0.5, 0.5));
    assert_eq!(
        (v.source, v.destination),
        ([0.75, 0., 0.25, 1.], [0., 0., 1., 1.])
    );
    // A zoom to where the stream is not still gives a usable mapping.
    let v = left.then(zoom(0.5, 0.5));
    assert!(v.valid());
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn extended_mapper_batches_eight_transitions_on_a_focused_poll() -> Result<()> {
    use crate::plugins::{
        native::{Factory, extension_fixture},
        packaged::Slot,
    };
    let tmp = tempfile::tempdir()?;
    extension_fixture(tmp.path(), Slot::Desktop)?;
    let mut mapper = Factory::<Desktop>::fixture(tmp.path())?.desktop()?;
    assert!(mapper.extended());
    let pulse = mapper.local_feedback().unwrap();
    assert_eq!((pulse.low, pulse.high, pulse.duration_ms), (3, 4, 15));
    let event = FocusedEvent {
        base: DesktopEvent {
            kind: 10,
            ..Default::default()
        },
        now_us: 123,
        pressure: 0.,
        contacts_supported: 0,
        viewport: Default::default(),
    };
    let mut out = [InputReport::default(); 16];
    let count = mapper.map(&event, &mut out);
    assert_eq!(count, 8);
    let mut reports = [InputReport::default(); 16];
    let poll = FocusedEvent {
        now_us: 456,
        contacts_supported: 1,
        ..event
    };
    assert_eq!(mapper.map(&poll, &mut reports), 7);
    assert!(reports[..7].iter().all(|r| r.valid(true)));
    reports[5].base.x = 14;
    assert!(reports[5].valid(true));
    reports[5].base.x = 15;
    reports[6].base.x = -1;
    assert!(!reports[5].valid(true) && !reports[6].valid(true));
    assert!(out[..8].iter().all(|r| r.valid(false)));
    assert_eq!(
        out[..8]
            .iter()
            .map(|r| (r.base.x, r.base.y))
            .collect::<Vec<_>>(),
        [
            (65, 1),
            (66, 1),
            (67, 1),
            (68, 1),
            (68, 0),
            (67, 0),
            (66, 0),
            (65, 0)
        ]
    );
    Ok(())
}
