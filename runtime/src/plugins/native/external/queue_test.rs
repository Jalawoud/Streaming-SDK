use super::super::*;

/// Optional compatibility replay. Use a synthetic sink in both modes. Callback
/// intervals differ by scheduling, so compare units, configuration and the
/// observed increase in buffered audio, not two wall-clock samples.
#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
#[ignore = "explicitly trusted metered Audio Buffer fixture, dummy SDL audio and SDK isolation"]
fn isolated_audio_buffer_reports_real_callback_queue() -> Result<()> {
    use crate::local_audio::Format;
    use std::{
        thread,
        time::{Duration, Instant},
    };
    assert_eq!(std::env::var("SDL_AUDIODRIVER").as_deref(), Ok("dummy"));
    let root =
        std::path::PathBuf::from(std::env::var("STREAMING_TEST_AUDIO_DIR")?).canonicalize()?;
    let id = "core.audio-output.xanderfrangos.buffer";
    let fmt = Format {
        channels: 2,
        rate: 48000,
        speaker_mask: 3,
    };
    let replay = |sandbox: bool, ms: u32| -> Result<u32> {
        let mut arranged = Slot::Audio.arranged(&root, &[("audio-output", id)])?;
        assert_eq!(arranged.plugins.len(), 1);
        let mut selected = arranged.plugins.pop().unwrap();
        assert_eq!(selected.provider.id(), id);
        selected
            .config
            .insert("buffer".into(), format!("{ms} ms").into());
        let auth: abi::Authorize = if sandbox { isolated } else { dispatch };
        // SAFETY: explicit trusted fixture in the reference pass. The isolated
        // pass admits only the SDK broker callback table.
        let factory = unsafe { abi::Factory::prepare_with(Slot::Audio, selected, Some(auth))? };
        assert_eq!(super::image_digest(factory.module()).is_some(), sandbox);
        let mut sink = Factory::<Audio>(factory, PhantomData).open(Open {
            channels: fmt.channels,
            rate: fmt.rate,
            ..Default::default()
        })?;
        let start = Instant::now();
        let mut peak = 0;
        let mut observations = 0;
        let mut last = 0;
        for index in 0..36u64 {
            assert!(sink.audio(&[123i16; 960], fmt)?);
            if let Some(report) = sink.buffer_metrics() {
                assert_eq!(report.target_us, ms * 1000);
                assert_eq!(report.request_us, 10000);
                if last != report.sequence && report.interval_us > 0 {
                    observations += 1;
                    peak = peak.max(report.buffered_us);
                    last = report.sequence;
                }
            }
            thread::sleep(Duration::from_millis((index + 1) * 10).saturating_sub(start.elapsed()));
        }
        eprintln!(
            "Audio Buffer isolated={sandbox} target_ms={ms} observations={observations} peak_us={peak}"
        );
        assert!(observations >= 10);
        assert!(peak > 0);
        Ok(peak)
    };
    #[cfg(target_os = "linux")]
    let modes = [false, true];
    #[cfg(target_os = "macos")]
    let modes = [true];
    for isolated in modes {
        let low = replay(isolated, 20)?;
        let high = replay(isolated, 80)?;
        assert!(high > low + 20000);
    }
    Ok(())
}
