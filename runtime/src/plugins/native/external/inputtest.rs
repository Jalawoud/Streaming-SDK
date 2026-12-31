//! Optional integration tests against the actual packaged plugins. Run alone:
//! STREAMING_TEST_PLUGINS=/path/to/out cargo test --lib isolated_input_ -- --ignored --test-threads=1
use super::super::*;
use sdl2::sys::{self, SDL_GameControllerAxis as Axis, SDL_GameControllerButton as Button};
use std::sync::atomic::{AtomicU32, Ordering};

fn fixture(slot: Slot, package: &str) -> Result<abi::Factory> {
    let root = std::path::PathBuf::from(std::env::var("STREAMING_TEST_PLUGINS")?)
        .join(package)
        .join("core-plugins")
        .canonicalize()?;
    let mut resolved = slot.arranged(&root, &[])?.plugins;
    assert_eq!(resolved.len(), 1);
    // SAFETY: force a host-owned worker proxy even in a unit test build.
    unsafe { abi::Factory::prepare_with(slot, resolved.pop().unwrap(), Some(isolated)) }
}

#[test]
#[ignore = "requires packaged Graphs plugin and SDK sandbox"]
fn isolated_input_graphs_metrics() -> Result<()> {
    let factory = fixture(Slot::SessionHooks, "graphs")?;
    let hook = factory.module().extensions.hooks.as_ref().unwrap();
    assert!(
        hook.cb.arrival.is_some() && hook.cb.decoded.is_some() && hook.cb.presentation.is_some()
    );
    assert!(hook.cb.gap.is_some() && hook.cb.poll.is_some() && hook.facts.counters.is_some());
    assert!(
        hook.cb.connected.is_none() && hook.cb.message.is_none() && hook.facts.prepare.is_none()
    );
    let mut stream = Factory::<Stream>(factory, PhantomData).open(Open {
        width: 1280,
        height: 720,
        fps: 60,
        format: 1,
        ..Open::default()
    })?;
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    for frame in 1..=12 {
        let us = u64::from(frame) * 16_667;
        stream.dispatch(hooks::Event::Arrival(
            hooks::Arrival {
                frame,
                rtp: frame * 1500,
                bytes: 4096,
                idr: u32::from(frame == 1),
                rtt_ms: 5,
                variance_ms: 1,
                first_us: us,
                assembled_us: us + 100,
            },
            vec![],
        ));
        stream.dispatch(hooks::Event::Decoded(hooks::Decoded {
            frame,
            rtp: frame * 1500,
            submitted_us: us + 200,
            output_us: us + 400,
        }));
        stream.dispatch(hooks::Event::Presentation(hooks::Presentation {
            frame,
            rtp: frame * 1500,
            id: frame.into(),
            time_us: us + 500,
            observed_us: us + 520,
            accepted: 1,
            ..Default::default()
        }));
        stream.counters(|| hooks::Counters {
            assembled: frame.into(),
            decoded: frame.into(),
            ..Default::default()
        });
        stream.poll(
            us + 1_000,
            &mut [0; 32],
            &tx,
            |_, _| panic!("unexpected protocol message"),
            |_| panic!("unexpected call"),
            |_, _| Err("no viewer grants".into()),
        );
    }
    stream.gap(2);
    assert!(rx.try_recv().is_err());
    // A dead worker cannot answer a fresh inspection on its existing channel.
    let verify = fixture(Slot::SessionHooks, "graphs")?;
    assert_eq!(
        verify.module().id,
        "core.session-hooks.xanderfrangos.graphs"
    );
    Ok(())
}

static RUMBLE: AtomicU32 = AtomicU32::new(0);

struct VirtualPad(*mut sys::SDL_Joystick);
impl VirtualPad {
    fn press(&self, button: Button, down: bool) {
        // SAFETY: the owner detaches this virtual joystick only on drop.
        assert_eq!(
            unsafe { sys::SDL_JoystickSetVirtualButton(self.0, button as i32, down.into()) },
            0,
            "button {}: {}",
            button as i32,
            sdl2::get_error()
        );
    }

    fn connect(primary: bool, button: Button) -> Self {
        unsafe extern "C" fn pulse(_: *mut c_void, low: u16, high: u16) -> i32 {
            RUMBLE.store(u32::from(low) << 16 | u32::from(high), Ordering::Relaxed);
            // SDL2-compat forwards the callback through SDL3's bool API.
            let mut v = sys::SDL_version {
                major: 0,
                minor: 0,
                patch: 0,
            };
            unsafe { sys::SDL_GetVersion(&mut v) };
            i32::from(v.minor == 32 && v.patch >= 50)
        }
        // SAFETY: SDL requires an initially zeroed descriptor. All callback
        // pointers and strings are static. Only these virtual pads are opened.
        unsafe {
            let mut desc: sys::SDL_VirtualJoystickDesc = std::mem::zeroed();
            desc.version = sys::SDL_VIRTUAL_JOYSTICK_DESC_VERSION as u16;
            desc.type_ = sys::SDL_JoystickType::SDL_JOYSTICK_TYPE_GAMECONTROLLER as u16;
            desc.naxes = Axis::SDL_CONTROLLER_AXIS_MAX as u16;
            desc.nbuttons = Button::SDL_CONTROLLER_BUTTON_MAX as u16;
            desc.name = c"Isolated controller fixture".as_ptr();
            if primary {
                desc.vendor_id = 0x054c;
                desc.product_id = 0x0ce6;
                desc.Rumble = Some(pulse);
            } else {
                desc.vendor_id = 0x045e;
                desc.product_id = 0x028e;
            }
            let index = sys::SDL_JoystickAttachVirtualEx(&desc);
            assert!(index >= 0);
            let pad = sys::SDL_JoystickOpen(index);
            assert!(!pad.is_null());
            let result = Self(pad);
            result.press(button, true);
            result
        }
    }
}

impl Drop for VirtualPad {
    fn drop(&mut self) {
        // SAFETY: the controller provider keeps SDL initialized throughout.
        unsafe {
            let id = sys::SDL_JoystickInstanceID(self.0);
            sys::SDL_JoystickClose(self.0);
            if let Some(index) = (0..sys::SDL_NumJoysticks())
                .find(|&i| sys::SDL_JoystickGetDeviceInstanceID(i) == id)
            {
                sys::SDL_JoystickDetachVirtual(index);
            }
        }
    }
}

#[test]
#[ignore = "requires packaged Controllers plugin, SDK sandbox and no physical controllers"]
fn isolated_input_multiple_controllers() -> Result<()> {
    unsafe extern "C" {
        fn streaming_external_input_focus(enabled: i32);
    }
    let mut controller =
        Factory::<Controllers>(fixture(Slot::Controllers, "controllers")?, PhantomData)
            .controllers()?;
    assert_eq!(
        unsafe { sys::SDL_NumJoysticks() },
        0,
        "test needs a dedicated SDL session"
    );
    // Xbox attaches first, but the saved layout puts PlayStation first.
    // Removing the first player leaves a sparse saved rank for the second.
    let second = VirtualPad::connect(false, Button::SDL_CONTROLLER_BUTTON_B);
    let first = VirtualPad::connect(true, Button::SDL_CONTROLLER_BUTTON_A);
    crate::input::profile::install_test_order(&mut controller, &[(1, true), (0, true)])?;
    let mut sample = [Controller::default(); 16];
    let buttons = |pad: &Controller| {
        serde_json::to_value(pad.state).unwrap()["buttons"]
            .as_u64()
            .unwrap()
    };
    unsafe { streaming_external_input_focus(1) };
    assert_eq!(controller.controllers(&mut sample)?, 2);
    assert_eq!((sample[0].family, sample[1].family), (2, 1));
    assert_eq!((buttons(&sample[0]), buttons(&sample[1])), (0x1000, 0x2000));
    assert!(controller.attached(1)?);
    assert!(controller.reports_battery() && controller.has_indexed_battery());
    assert!(controller.battery()?.is_some() && controller.battery_at(1)?.is_some());
    assert_ne!(controller.details()?.unwrap().capabilities & 2, 0);
    controller.feedback(&extra::Effect {
        kind: 1,
        low: 123,
        high: 456,
        ..Default::default()
    });
    assert_eq!(RUMBLE.load(Ordering::Relaxed), 123 << 16 | 456);
    // No fresh permission to read the next sample, so the worker sees neutral
    // devices and any active effect stops.
    assert_eq!(controller.controllers(&mut sample)?, 2);
    assert_eq!((buttons(&sample[0]), buttons(&sample[1])), (0, 0));
    assert_eq!(RUMBLE.load(Ordering::Relaxed), 0);
    drop(first);
    unsafe { streaming_external_input_focus(1) };
    assert_eq!(controller.controllers(&mut sample)?, 2);
    assert_eq!((buttons(&sample[0]), buttons(&sample[1])), (0, 0x2000));
    drop(second);
    assert_eq!(controller.controllers(&mut sample)?, 0);
    Ok(())
}

#[test]
#[ignore = "requires packaged Controllers plugin, SDK sandbox and no physical controllers"]
fn isolated_input_new_pad_after_customizing() -> Result<()> {
    unsafe extern "C" {
        fn streaming_external_input_focus(enabled: i32);
    }
    let mut source =
        Factory::<Controllers>(fixture(Slot::Controllers, "controllers")?, PhantomData)
            .controllers()?;
    // SAFETY: real SDL session owned by this test, only virtual pads below.
    assert_eq!(unsafe { sys::SDL_NumJoysticks() }, 0);
    let saved = VirtualPad::connect(false, Button::SDL_CONTROLLER_BUTTON_B);
    crate::input::profile::install_test_order(&mut source, &[(0, true)])?;
    drop(saved);
    let _new = VirtualPad::connect(true, Button::SDL_CONTROLLER_BUTTON_A);
    let mut sample = [Controller::default(); 16];
    unsafe { streaming_external_input_focus(1) };
    assert_eq!(source.controllers(&mut sample)?, 1);
    assert_eq!(sample[0].family, 2);
    Ok(())
}

#[cfg(all(
    sdl_controllers,
    any(target_os = "linux", all(windows, target_env = "gnu"))
))]
mod menu;
