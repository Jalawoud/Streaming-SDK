//! Three independent package bindings. Only the viewer opens a graphics device.
use super::*;
use crate::plugins::native::draw::{D3D11, EffectPlan};
use std::{ffi::c_void, ptr::NonNull};

unsafe extern "C" {
    fn streaming_test_dxgi_crop_open(
        frame: *const u8,
        bytes: usize,
        hardware: i32,
        device: *mut *mut c_void,
    ) -> *mut c_void;
    fn streaming_test_dxgi_crop_draw(
        crop: *mut c_void,
        plan: *const EffectPlan,
        pixels: *mut u8,
        bytes: usize,
    ) -> i32;
    fn streaming_test_dxgi_crop_close(crop: *mut c_void);
}

struct Crop(NonNull<c_void>);

impl Drop for Crop {
    fn drop(&mut self) {
        // SAFETY: the fixture returned one owned, thread-local object.
        unsafe { streaming_test_dxgi_crop_close(self.0.as_ptr()) }
    }
}

impl Crop {
    fn open(frame: &[u8], hardware: bool) -> Result<(Self, NonNull<c_void>)> {
        let mut device = std::ptr::null_mut();
        // SAFETY: open checks the length, copies the region synchronously
        // and lends its device until the owner is dropped.
        let raw = unsafe {
            streaming_test_dxgi_crop_open(frame.as_ptr(), frame.len(), hardware.into(), &mut device)
        };
        let owner = Self(NonNull::new(raw).ok_or("D3D11 crop creation failed")?);
        Ok((owner, NonNull::new(device).ok_or("missing D3D11 device")?))
    }

    fn render(&mut self, plan: Option<&EffectPlan>) -> Vec<u8> {
        let mut pixels = vec![0; 1280 * 720 * 4];
        // SAFETY: the owner, optional plan and exact-size destination stay
        // valid throughout this synchronous draw and staging readback.
        let line = unsafe {
            streaming_test_dxgi_crop_draw(
                self.0.as_ptr(),
                plan.map_or(std::ptr::null(), std::ptr::from_ref),
                pixels.as_mut_ptr(),
                pixels.len(),
            )
        };
        assert_eq!(line, 0, "D3D11 crop failed at dxgi_effect.c:{line}");
        pixels
    }
}

fn changes(a: &[u8], b: &[u8]) -> usize {
    assert_eq!(a.len(), b.len());
    let count = a
        .chunks_exact(4)
        .zip(b.chunks_exact(4))
        .filter(|(a, b)| a != b)
        .count();
    assert!(count > 0, "no RGBA pixels changed");
    count
}

#[test]
#[ignore = "Windows D3D11, FFmpeg, AppContainer and a GNU C compiler, run serially"]
fn isolated_d3d11_migration() -> Result<()> {
    let hardware = std::env::var_os("STREAMING_REQUIRE_HARDWARE").is_some();
    let software = std::env::var_os("STREAMING_REQUIRE_SOFTWARE").is_some();
    assert_ne!(hardware, software, "select hardware or software explicitly");
    let (policy, setting, backend) = if hardware {
        (DecoderPolicy::Hardware, "Hardware only", "D3D11VA + D3D11")
    } else {
        (
            DecoderPolicy::Software,
            "Software only",
            "FFmpeg software + WARP",
        )
    };
    let source = compile("../client/examples/decoder/policy.c", &[])?;
    configure(source.path(), true, setting)?;
    let stack = tempfile::tempdir()?;
    Factories::<VideoDraw>::draw_stack(stack.path())?;
    let preference = DecodePreference::Explicit(Profile::H264);
    let original = decode_first(&mut Decoder::selected(
        None,
        &preference,
        MODE,
        DecoderPolicy::Software,
    )?)?;
    let traffic = Factories::<VideoDraw>::take_draw_traffic;
    let mut expected = None;
    for sandbox in [false, true] {
        traffic();
        let (factory, grant) =
            Factory::<VideoDecoder>::policy_fixture(source.path(), sandbox, true)?;
        let mut decoder = Decoder::selected(Some(factory), &preference, MODE, policy)?;
        assert_eq!(decoder.hardware, hardware);
        let decoder_setup = traffic();
        assert_eq!(decoder_setup.0 != 0, sandbox);
        let n = u64::from(hardware);
        let frame = decode_first_with_counts(&mut decoder, (n, n))?;
        assert!(frame == original, "hardware and software YUV differ");
        assert_eq!(traffic(), (0, 0, 0));

        let (mut target, device) = Crop::open(&frame, hardware)?;
        let off = target.render(None);
        let (factory, leases) = Factories::<VideoDraw>::plan_group(stack.path(), sandbox)?;
        let crop = Mode {
            width: 640,
            height: 360,
            fps: 60,
        };
        let providers = factory.draw(crop, Profile::H264, device, D3D11)?;
        let effects_setup = traffic();
        assert_eq!(effects_setup.0 != 0, sandbox);
        assert_eq!(providers.running().count(), 2);
        let read = |scale, dither| {
            let (_, plan) = providers.effect_plan().expect("missing effect plan");
            assert_eq!((plan.scale, plan.deband, plan.dither), (scale, 8, dither));
            plan
        };
        let combined = target.render(Some(&read(1, 2)));
        assert_eq!(traffic(), (0, 0, 0));
        let finish = providers
            .running()
            .find(|&i| providers[i].module().id == "core.video-draw.plan")
            .unwrap();
        let settings = providers[finish].module().live.as_ref().unwrap();
        assert_eq!(
            settings.apply("dither", &0.into(), Default::default())?,
            sandbox
        );
        let adjusted = target.render(Some(&read(1, 0)));
        assert_eq!(traffic().0, usize::from(sandbox));
        assert_eq!(
            settings.apply("dither", &2.into(), Default::default())?,
            sandbox
        );
        assert!(target.render(Some(&read(1, 2))) == combined);
        assert_eq!(traffic().0, usize::from(sandbox));
        leases["core.video-draw.upscale"].revoke();
        let finishing = target.render(Some(&read(0, 2)));
        leases["core.video-draw.plan"].revoke();
        assert!(!settings.editable() && providers.effect_plan().is_none());
        assert!(target.render(None) == off, "revocation left a stale effect");
        assert_eq!(traffic(), (0, 0, 0));
        grant.revoke();
        let Err(error) = decode_first_with_counts(&mut decoder, (n, n)) else {
            panic!("decoded another frame after revocation")
        };
        assert_eq!(error.to_string(), "decoder plan activation expired");
        assert_eq!(decoder.surface_counts(), (n, n));

        eprintln!(
            "{backend} sandbox={sandbox} YUV={} acquired/released={n}/{n} setup decoder={decoder_setup:?} draw={effects_setup:?} changed_pixels_of_921600 combined={} dither={} scaling={} finishing={} combined_SHA256={}",
            hex::encode(openssl::sha::sha256(&frame)),
            changes(&off, &combined),
            changes(&adjusted, &combined),
            changes(&finishing, &combined),
            changes(&off, &finishing),
            hex::encode(openssl::sha::sha256(&combined))
        );
        let images = [off, combined, adjusted, finishing];
        if let Some(reference) = &expected {
            assert!(&images == reference, "trusted and isolated pictures differ");
        } else {
            expected = Some(images);
        }
    }
    Ok(())
}
