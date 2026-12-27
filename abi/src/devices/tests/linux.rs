use super::*;
use sdk::uinput::Device;
use std::{
    fs::File,
    os::{fd::OwnedFd, unix::net::UnixDatagram},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

// Every Linux device open in these tests consumes a fixture descriptor on
// this thread. Only Xbox evdev is selected, never the native gadget backend.
fn channel() -> (io::Result<File>, UnixDatagram) {
    let (writer, reader) = UnixDatagram::pair().unwrap();
    reader.set_nonblocking(true).unwrap();
    (Ok(File::from(OwnedFd::from(writer))), reader)
}

fn read(reader: &UnixDatagram) -> Option<(u16, u16, i32)> {
    let mut report = [0; size_of::<libc::input_event>()];
    match reader.recv(&mut report) {
        Ok(n) => assert_eq!(n, report.len()),
        Err(e) if e.kind() == io::ErrorKind::WouldBlock => return None,
        Err(e) => panic!("{e}"),
    }
    let data = &report[report.len() - 8..];
    Some((
        u16::from_ne_bytes(data[..2].try_into().unwrap()),
        u16::from_ne_bytes(data[2..4].try_into().unwrap()),
        i32::from_ne_bytes(data[4..].try_into().unwrap()),
    ))
}

#[test]
fn uinput_writes_only_approved_controls_and_releases_held_keys() {
    let (writer, reader) = channel();
    let _fixture = Device::fixture(vec![writer]);
    let approved = Arc::new(AtomicBool::new(false));
    let gate = approved.clone();
    let peer = Peer::new(move |method, data| match method {
        "devices.authorize" if gate.load(Ordering::SeqCst) => authorize(data),
        _ => Err(Error::failed("permission revoked")),
    });
    let mut api = open(b"{}", Some(peer)).unwrap();
    let d = &mut *api;
    let spec = br#"{"name":"Test input","keys":[30,31],"layout":{"kind":"basic","relative":[0]}}"#;
    assert!(d.call("uinput.open", spec).is_err());
    approved.store(true, Ordering::SeqCst);
    d.call("uinput.open", spec).unwrap();
    assert!(d.call("uinput.open", spec).is_err());
    assert!(
        d.call("uinput.key", br#"{"code":42,"pressed":true}"#)
            .is_err()
    );
    call(d, "uinput.key", object!({"code":30,"pressed":true}));
    call(d, "uinput.key", object!({"code":31,"pressed":true}));
    call(d, "uinput.relative", object!({"code":0,"value":-23}));
    call(d, "uinput.relative", object!({"code":0,"value":0}));
    d.call("uinput.sync", &[]).unwrap();
    call(d, "uinput.release", object!([30]));
    approved.store(false, Ordering::SeqCst);
    assert!(
        d.call("uinput.key", br#"{"code":30,"pressed":true}"#)
            .is_err()
    );
    // The test socket correctly rejects the final UI_DEV_DESTROY ioctl.
    assert!(d.call("uinput.destroy", &[]).is_err());
    d.call("uinput.destroy", &[]).unwrap();
    let output: Vec<_> = std::iter::from_fn(|| read(&reader)).collect();
    assert_eq!(
        output,
        [
            (1, 30, 1),
            (1, 31, 1),
            (2, 0, -23),
            (0, 0, 0),
            (1, 30, 0),
            (0, 0, 0),
            (1, 31, 0),
            (0, 0, 0)
        ]
    );
}

#[test]
fn distinct_absolute_layouts_validate_axis_and_drop_releases_controls() {
    for layout in [
        object!({"kind":"digitizer","axes":[[0,0,65535]],"direct":true}),
        object!({"kind":"gamepad","axes":[[0,-32768,32767]],"identity":[1,2,3],"force_feedback":false}),
    ] {
        let (writer, reader) = channel();
        let _fixture = Device::fixture(vec![writer]);
        let mut api = open(b"{}", Some(test_host())).unwrap();
        call(
            &mut *api,
            "uinput.open",
            object!({"name":"Local test","keys":[304],"layout":layout}),
        );
        assert!(
            api.call("uinput.absolute", br#"{"code":3,"value":100}"#)
                .is_err()
        );
        assert!(
            api.call("uinput.relative", br#"{"code":0,"value":100}"#)
                .is_err()
        );
        call(
            &mut *api,
            "uinput.absolute",
            object!({"code":0,"value":1200}),
        );
        call(
            &mut *api,
            "uinput.key",
            object!({"code":304,"pressed":true}),
        );
        drop(api);
        assert_eq!(read(&reader), Some((3, 0, 1200)));
        assert_eq!(read(&reader), Some((1, 304, 1)));
        assert_eq!(read(&reader), Some((1, 304, 0)));
        assert_eq!(read(&reader), Some((0, 0, 0)));
    }
}

#[test]
fn player_one_neutralizes_stale_route_then_resumes_same_device() {
    let (keyboard, keys) = channel();
    let (pointer, _mouse) = channel();
    let (pad, reports) = channel();
    let (keyboard2, _keys2) = channel();
    let (pointer2, _mouse2) = channel();
    let _fixture = Device::fixture(vec![
        keyboard,
        pointer,
        Err(io::ErrorKind::Unsupported.into()),
        pad,
        keyboard2,
        pointer2,
    ]);
    let mut api = open(b"{}", Some(test_host())).unwrap();
    let d = &mut *api;
    let source = |resume| object!({"source":"linux","gamepad":"xbox_one","player_one":{"family":"Xbox","resume":resume}});
    call(d, "provider.open", source(false));
    let arrival = call(d, "provider.apply", object!({"GamepadArrival":{"pad":0}}));
    assert!(
        arrival["decision"]["explanation"]["reason"]
            .as_str()
            .unwrap()
            .contains("force feedback")
    );
    let key = call(
        d,
        "provider.apply",
        object!({"Key":{"usage":4,"pressed":true}}),
    );
    assert_eq!(key["ok"], true);
    assert_eq!(read(&keys), Some((1, 30, 1)));
    assert_eq!(read(&keys), Some((0, 0, 0)));
    let press = object!({"GamepadButton":{"pad":0,"usage":1,"pressed":true}});
    assert_eq!(call(d, "provider.apply", press.clone())["ok"], true);
    assert_eq!(read(&reports), Some((1, 304, 1)));
    while read(&reports).is_some() {}
    assert_eq!(get(d, "player.park"), true);
    assert_eq!(get(d, "player.park"), false);
    assert_eq!(read(&reports), Some((1, 304, 0)));
    while read(&reports).is_some() {}
    let stale = call(d, "provider.apply", press.clone());
    assert!(
        stale["decision"]["explanation"]["reason"]
            .as_str()
            .unwrap()
            .contains("retired")
    );
    assert_eq!(read(&reports), None);
    assert!(d.call("provider.close", &[]).is_err());
    assert_eq!(read(&keys), Some((1, 30, 0)));
    assert!(
        d.call("provider.open", &json(source(false)).unwrap())
            .is_err()
    );
    call(d, "provider.open", source(true));
    assert_eq!(
        call(d, "provider.apply", press)["decision"]["disposition"],
        "Fulfilled"
    );
    assert_eq!(read(&reports), Some((1, 304, 1)));
    assert_eq!(get(d, "player.park"), true);
    d.call("player.release", &[]).unwrap();
    assert!(d.call("provider.close", &[]).is_err());
}
