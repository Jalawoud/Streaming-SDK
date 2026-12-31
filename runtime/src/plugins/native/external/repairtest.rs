//! Permit the exact same value-only repair test on signed and User workers.
use super::super::*;
use sdl2::{pixels::PixelFormatEnum, render::WindowCanvas};

pub(super) fn exercise(source: Factory<VideoRepair>, mode: Mode, sandbox: bool) -> Result<()> {
    run(source, mode, sandbox, None)
}

fn pattern(x: i32, y: i32) -> u8 {
    let n = ((x + y * 1021) as u32).wrapping_mul(2_654_435_761);
    75 + (((n >> 24) ^ (n >> 16)) % 87) as u8
}

fn original(canvas: &mut WindowCanvas, id: u64) -> Result<Vec<u8>> {
    let texture = canvas.texture_creator();
    let mut image = texture.create_texture_streaming(PixelFormatEnum::RGB24, 256, 256)?;
    let mut pixels = vec![0; 256 * 256 * 3];
    for (i, rgb) in pixels.chunks_exact_mut(3).enumerate() {
        let x = (i % 256) as i32;
        rgb.fill(pattern(x - if id == 2 { 8 } else { 0 }, (i / 256) as i32));
    }
    image.update(None, &pixels, 256 * 3)?;
    canvas.clear();
    canvas.copy(&image, None, None)?;
    Ok(canvas.read_pixels(None, PixelFormatEnum::RGB24)?)
}

pub(super) fn run(
    source: Factory<VideoRepair>,
    mode: Mode,
    sandbox: bool,
    mut canvas: Option<&mut WindowCanvas>,
) -> Result<()> {
    // Host side layout of StreamingAdaptiveRepairFrameV1 and its tails.
    #[repr(C)]
    #[derive(Default)]
    struct Schedule {
        decoded: u64,
        refresh: u32,
        period: u32,
        target: u64,
        fraction: f32,
    }
    #[repr(C)]
    #[derive(Default)]
    struct Stall {
        wait: u32,
        fraction: f32,
    }
    #[repr(C)]
    struct Frame {
        size: u32,
        epoch: u32,
        id: u64,
        frame: *const FrameMeta,
        // next, yuv, next_yuv, context, back, target, user, draw_next
        unused: [Context; 8],
        previous: u64,
        now: u64,
        schedule: *mut Schedule,
        adaptive: u32,
        stall: *mut Stall,
        overlap: u64,
        decode: u64,
        draw: u64,
        handoff: u64,
        earliest: *mut u64,
        observe: u32,
    }
    let mut planner = if let Some(canvas) = canvas.as_ref() {
        assert!(sandbox);
        let device = NonNull::new(canvas.raw().cast()).ok_or("no renderer")?;
        source.repair(mode, Profile::H264, device, 500)?
    } else {
        #[cfg(linux_pyrowave)]
        {
            source.vulkan_repair(mode, Profile::H264, 500)?
        }
        #[cfg(not(linux_pyrowave))]
        {
            let mut open = video_open(mode, Profile::H264);
            open.flags |= 8;
            source.open_with_device(open, ptr::null_mut(), 500)?
        }
    };
    assert_eq!(planner.module().api.capabilities, 8 | 16);
    #[cfg(linux_pyrowave)]
    assert!(planner.deadline_swap());
    let (ctx, repair) = planner.callback();
    for id in 1..=4u64 {
        let now = id * 16667;
        let meta = FrameMeta {
            tags: [id as u32, id as u32 * 1500, 1, 0],
            receive_us: now - 300,
            reassembled_us: now - 200,
            decode_submit_us: now - 150,
            capture_host_us: 8877,
            modeled_lead_us: 123,
            ..Default::default()
        };
        let mut schedule = Schedule {
            decoded: now - 100,
            refresh: 8000,
            ..Default::default()
        };
        let mut earliest = 0;
        let mut stall = Stall::default();
        let request = Frame {
            size: size_of::<Frame>() as u32,
            epoch: if canvas.is_some() { 2 } else { 1 },
            id,
            frame: &meta,
            unused: [ptr::null_mut(); 8],
            previous: now - 14667,
            now,
            schedule: &mut schedule,
            adaptive: 1,
            stall: &mut stall,
            overlap: 17,
            decode: 101,
            draw: 102,
            handoff: 103,
            earliest: &mut earliest,
            observe: u32::from(id == 3),
        };
        let before = canvas.as_deref_mut().map(|c| original(c, id)).transpose()?;
        let mut phase = 0;
        // SAFETY: the request and output slots remain live for this callback.
        let code = unsafe { repair(ctx, ptr::from_ref(&request).cast(), &mut phase) };
        if let Some(canvas) = canvas.as_deref_mut() {
            let after = canvas.read_pixels(None, PixelFormatEnum::RGB24)?;
            let before = before.unwrap();
            if id == 2 {
                assert_ne!(after, before);
                let mut exact = 0;
                let mut total = 0;
                for y in 16..240 {
                    for x in 16..240 {
                        let off = (y * 256 + x) * 3;
                        if after[off] == pattern(x as i32 - 6, y as i32) {
                            exact += 1;
                        }
                        total += 1;
                    }
                }
                assert!(exact * 100 > total * 95, "{exact}/{total}");
                eprintln!("PASS phase 0.75 reconstructed {exact}/{total} exact interior pixels");
            } else {
                assert!(after == before, "modified original {id}");
                eprintln!("PASS frame {id} untouched, status {code}");
            }
            canvas.present();
        }
        if id == 4 {
            if sandbox {
                assert!(code < 0);
                assert_eq!((schedule.target, earliest, phase, stall.wait), (0, 0, 0, 0));
            } else {
                assert_eq!(schedule.target, now + 40000);
            }
            break;
        }
        assert_eq!(code, i32::from(id == 2));
        if id != 3 {
            assert_eq!(
                (schedule.target, schedule.period, earliest),
                (now + 2000, 16667, now + 500)
            );
        }
        if id == 2 && canvas.is_some() {
            assert_eq!((phase, stall.wait), (2625, 0));
        } else if id == 2 {
            assert_eq!((phase, schedule.fraction, stall.wait), (2625, 0.75, 7000));
            assert!((stall.fraction - 1.125).abs() < 0.001);
        }
    }
    eprintln!("sandbox={sandbox} repair metadata, bounded scheduling and rejection passed");
    if canvas.is_some() {
        return Ok(());
    }
    eprintln!(
        "sandbox={sandbox} STREAMING_REPAIR_VULKAN_FSR fraction 0.75 phase 2625 stall 7000, STREAMING_REPAIR_DEADLINE_SWAP advertised, Vulkan selector enabled={}",
        cfg!(linux_pyrowave)
    );
    Ok(())
}
