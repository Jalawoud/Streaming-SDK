//! Exercise both legacy feedback layouts through the actual mailbox, User
//! dispatcher and virtual SDL return path. No raw HID or physical controller.
use super::*;
use crate::{
    input::{feedback, profile::virtual_devices},
    plugins::native::Controller as Output,
};
use std::fs;

const ID: &str = "core.controller-source.probe";
const DEVICE: Option<(u32, u16)> = Some((1, 0x8826));
type Source = Instance<Controllers>;

unsafe extern "C" {
    fn streaming_external_input_focus(mode: i32);
    fn streaming_external_input_primary() -> u64;
    fn streaming_pad_effect(
        kind: u32,
        low: u16,
        high: u16,
        seq: u32,
        data: *const u8,
        len: u16,
    ) -> i32;
}

fn compile(root: &Path, typed: bool) -> Result<[u8; 32]> {
    fs::write(root.join("controller-source.json"),
        br#"{"id":"core.controller-source.probe","name":"SDK test probe","contract":"controller-source/1","version":"1.0.0"}"#)?;
    let image = root.join(library(ID));
    let result = compiler()
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .args([
            "-std=c11",
            "-shared",
            "-Wall",
            "-Wextra",
            "-Werror",
            "-I../client/include",
        ])
        .arg(if typed { "-DTYPED=1" } else { "-DTYPED=0" })
        .args(["src/input/sdl/snapshot/tests/legacy.c", "-lSDL2", "-o"])
        .arg(&image)
        .status()?;
    assert!(result.success());
    Ok(openssl::sha::sha256(&fs::read(image)?))
}

fn poll(
    source: &mut Source,
    isolated: bool,
    mode: i32,
    expected: (u32, i16),
    percent: u8,
) -> Result<[Pad; 2]> {
    if isolated {
        // SAFETY: this is the trusted viewer thread for the next poll only.
        unsafe { streaming_external_input_focus(mode) };
    }
    let mut out = [Output::default(); LIMIT];
    assert_eq!(source.controllers(&mut out)?, 2);
    if isolated {
        // SAFETY: the legacy owner just sampled these same two virtual
        // pads. Only South is down on the first attachment, even when
        // the worker reports a callback count in its button field.
        let raw = unsafe { streaming_external_input_primary() };
        assert_ne!(raw >> 32, 0);
        assert_eq!(raw as u32, u32::from(mode != 0));
        assert_eq!(unsafe { streaming_external_input_primary() }, 0);
    }
    assert_eq!(
        (out[0].state.buttons, out[0].state.lx),
        expected,
        "kind mask and count"
    );
    assert!(source.reports_battery() && source.attached(1)? && source.has_indexed_battery());
    assert_eq!(source.battery()?, Some((2, percent)));
    assert_eq!(source.battery_at(1)?, Some((3, 87)));
    Ok([out[0].state, out[1].state])
}

fn effect(kind: u32, low: u16, high: u16, sequence: u32, bytes: &[u8]) {
    // SAFETY: the production mailbox takes a copy of this exact slice.
    let n = bytes.len().try_into().unwrap();
    assert_eq!(
        unsafe { streaming_pad_effect(kind, low, high, sequence, bytes.as_ptr(), n) },
        1
    );
}

fn payload(source: &mut Source, typed: bool, sequence: u32) {
    let bytes = |n, seed| (0..n).map(|i| (i * 73 + seed) as u8).collect::<Vec<_>>();
    effect(3, 0, 0, sequence, &bytes(960, 19));
    effect(
        4,
        0,
        0,
        sequence + 1,
        &bytes(if typed { 1061 } else { 63 }, 7),
    );
    feedback::select(DEVICE, source);
}

fn exercise_variant(root: &Path, typed: bool, isolated: bool, digest: [u8; 32]) -> Result<()> {
    let temp = tempfile::tempdir()?;
    let devices = controls::twins();
    let mut source = mapper(root, isolated)?;
    assert_eq!(source.image_digest(), isolated.then_some(digest));
    assert_eq!(source.module().extensions.extra.payload.is_some(), typed);
    // The viewer must see only this virtual pair through close, including
    // the automatic stop paths. The provider independently checks its pair.
    let _guard = JoystickLock::acquire();
    assert!(virtual_devices::pair().is_some());
    let read = |s: &mut Source, expected| poll(s, isolated, 1, expected, 29);
    poll(&mut source, isolated, 1, (0, 0), 63)?;
    devices[0].press_trigger();
    read(&mut source, (0, 0))?;
    feedback::select(DEVICE, &mut source);
    read(&mut source, (1, 1))?;

    if isolated {
        // Anonymous, identically named pads can be shared for exactly one
        // stream. Match real device tokens on both sides of the local FFI.
        // No profile or opaque report approval is installed here.
        let controls = crate::viewer::controls::Controls::default();
        let revoked = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let mut review = super::super::legacy::Review::open(&source).unwrap();
        review.observe(&mut source);
        controls.publish_devices(&review.directory);
        assert!(review.directory.source.is_some());
        controls.test_device("device 2 share", &revoked);
        review.prepare(&mut source);
        assert_eq!(read(&mut source, (1, 1))?[1].rx, 2);
        // The C++ owner consumes a decision once even if focus is lost.
        review.prepare(&mut source);
        assert_eq!(poll(&mut source, true, 2, (1, 1), 29)?[1].rx, 0);
        assert_eq!(read(&mut source, (1, 1))?[1].rx, 0);
        controls.test_device("device 1 share", &revoked);
        review.prepare(&mut source);
        assert_eq!(read(&mut source, (1, 1))?[1].rx, 3);
        payload(&mut source, typed, 1);
        controls.test_device("device 2 stop", &revoked);
        review.prepare(&mut source);
        assert_eq!(read(&mut source, (1, 1))?[1].rx, 1);
        revoked.store(true, std::sync::atomic::Ordering::Release);
        review.prepare(&mut source);
        assert_eq!(read(&mut source, (1, 1))?[1].rx, 0);
        println!("legacy live choices typed={typed} masks=2,0,0,3,1,0 no opaque payload");
        // Absent serials, a partially approved pair and permitted background
        // polling must all leave the callback count unchanged.
        payload(&mut source, typed, 3);
        assert_eq!(read(&mut source, (1, 1))?[1].rx, 0);
        virtual_devices::install(&mut source, temp.path(), false)?;
        assert_eq!(read(&mut source, (1, 1))?[1].rx, 1);
        payload(&mut source, typed, 5);
        read(&mut source, (1, 1))?;
        virtual_devices::install(&mut source, temp.path(), true)?;
        assert_eq!(poll(&mut source, true, 2, (1, 1), 29)?[1].rx, 0);
        payload(&mut source, typed, 7);
        assert_eq!(read(&mut source, (1, 1))?[1].rx, 3);
    }
    effect(1, 321, 654, 0, &[]);
    effect(2, 777, 888, 0, &[]);
    effect(6, 2, 125, 0, &[]);
    feedback::select(DEVICE, &mut source);
    let period = read(&mut source, (0x47, 4))?[0];
    assert_eq!((period.ly, period.rx, period.ry), (8000, 0, 0));
    let output = || {
        [
            devices[0].motors(),
            devices[1].motors(),
            devices[0].triggers(),
            devices[1].triggers(),
        ]
    };
    let strengths = [(321 << 16) | 654, 0, 0, (777 << 16) | 888];
    assert_eq!(output(), strengths);

    payload(&mut source, typed, 13);
    let [result, backend] = read(&mut source, (0x5f, 6))?;
    let checksum = if typed { 3565 } else { 7330 };
    assert_eq!((result.ly, result.rx, result.ry), (8000, 32713, checksum));
    let host = controls::version();
    println!(
        "legacy measured isolated={isolated} typed={typed} period_us={} peak={} sum={} host=2.{}.{} provider=2.{}.{}",
        result.ly, result.rx, result.ry, host.minor, host.patch, backend.lx, backend.ly
    );
    assert_eq!(output(), strengths);
    let report_bytes = if typed { 1061 } else { 63 };
    println!(
        "legacy output isolated={isolated} typed={typed} battery=2:63->29,3:87 motors=321/654,0/0 triggers=0/0,777/888 gyro_rate=125 waveform=13:960 report=14:{report_bytes} mask=5f count=6"
    );
    if isolated {
        // An unauthorized reply must not change the original virtual output.
        effect(1, 111, 222, 0, &[]);
        feedback::select(DEVICE, &mut source);
        read(&mut source, (0x5f, 7))?;
        assert_eq!(output(), strengths);
        Profile::test_layout(&[], &[])?.write(temp.path())?;
        payload(&mut source, typed, 15);
        assert_eq!(read(&mut source, (0x5f, 7))?[1].rx, 0);
        println!(
            "legacy telemetry typed={typed} slot masks absent=0 partial=1 background=0 focused=3 revoked=0"
        );
        assert_eq!(output(), strengths);
        println!(
            "legacy denied typed={typed} absent partial background changed-revision altered-motors"
        );
    }
    feedback::retire(&mut source);
    let reset = read(&mut source, (0x5f, if isolated { 8 } else { 7 }))?[0];
    assert_eq!((reset.ly, reset.rx, reset.ry), (0, 0, 0));
    assert_eq!(output(), [0; 4]);
    println!(
        "legacy reset isolated={isolated} typed={typed} motors=0/0,0/0 triggers=0/0,0/0 sha256={}",
        hex::encode(digest)
    );
    drop(source);
    Ok(())
}

#[test]
#[ignore = "dedicated SDL virtual session, C11 compiler, SDL 2.24+ and SDK User isolation"]
fn isolated_legacy_controller_output_and_payload() -> Result<()> {
    let _sdl = virtual_only()?;
    // SAFETY: this test exclusively owns SDL after disabling physical drivers.
    assert_eq!(unsafe { sys::SDL_NumJoysticks() }, 0);
    for typed in [false, true] {
        let root = tempfile::tempdir()?;
        let digest = compile(root.path(), typed)?;
        exercise_variant(root.path(), typed, false, digest)?;
        #[cfg(windows)]
        if crate::plugins::external::headless() {
            let error = Factory::<Controllers>::isolated_fixture(root.path())
                .err()
                .expect("headless worker has no virtual SDL mirror");
            assert!(
                error
                    .to_string()
                    .contains("isolated media preflight failed"),
                "{error}"
            );
            println!("legacy headless worker rejected typed={typed} before open");
            continue;
        }
        exercise_variant(root.path(), typed, true, digest)?;
    }
    Ok(())
}
