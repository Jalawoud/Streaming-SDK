//! Run through runtime/tests/test-apple-media.py with a disposable signed pair.
use super::super::*;
use crate::local_audio::Format;

fn open_worker<R>(root: &std::path::Path, slot: Slot) -> Result<Factory<R>> {
    let selected = slot.fixture(root)?;
    // SAFETY: use the production sealed dispatcher even in a unit test build.
    Ok(Factory(
        unsafe { abi::Factory::prepare_with(slot, selected, Some(isolated))? },
        PhantomData,
    ))
}

#[test]
#[ignore = "requires disposable signed Apple packages"]
fn apple_media_lifetime() -> Result<()> {
    let root = std::path::PathBuf::from(std::env::var("STREAMING_APPLE_FIXTURES")?);
    let sample = abi::extra::PadSnapshot {
        token: 42,
        buttons: 0x1000,
        rx: 123,
        ..Default::default()
    };
    let mut out = [Pad::default()];
    {
        let _scope = authority::enter(&["input-status"])?;
        assert!(open_worker::<Audio>(&root, Slot::Audio).is_err());
        assert!(open_worker::<VideoRepair>(&root, Slot::VideoRepair).is_err());
        let mut input = open_worker::<Controllers>(&root, Slot::Controllers)?.controllers()?;
        assert!(input.map_pads(&[sample], &mut out).is_err());
        assert_eq!(out[0], Pad::default());
        println!("PASS status-only command denied PCM and mapping");
    }
    let _scope = authority::enter(&["stream", "offline", "synthetic"])?;
    {
        // A previously started worker is no authority for another binding
        // with the same suffix. Test both fresh and cached acquisition.
        use super::{Channel, Domain};
        let path = root.join("core.audio-output.pcm.media");
        let alias = || {
            Channel::acquire(
                &path,
                "core.desktop-input.pcm",
                "desktop-input/1",
                Domain::Standard,
            )
        };
        assert!(
            alias()
                .err()
                .is_some_and(|e| e.to_string().contains("identity or metadata"))
        );
        let _live = Channel::acquire(
            &path,
            "core.audio-output.pcm",
            "session-hooks/1",
            Domain::Standard,
        )?;
        assert!(
            alias()
                .err()
                .is_some_and(|e| e.to_string().contains("undeclared Apple media role"))
        );
        println!("PASS rejected undeclared roles before and after worker reuse");
    }
    let mut input = open_worker::<Controllers>(&root, Slot::Controllers)?.controllers()?;
    super::repairtest::exercise(
        open_worker::<VideoRepair>(&root, Slot::VideoRepair)?,
        Mode {
            width: 256,
            height: 256,
            fps: 60,
        },
        true,
    )?;
    println!("PASS signed repair plan, observation and deadline rejection");
    let fmt = Format {
        channels: 2,
        rate: 48000,
        speaker_mask: 3,
    };
    let audio = || open_worker::<Audio>(&root, Slot::Audio)?.audio(fmt);
    let mut sink = audio()?;
    let pcm = [i16::MIN, 23, 0, i16::MAX];
    assert!(sink.audio(&pcm, fmt)?);
    assert!(!sink.audio(&pcm, fmt)?);
    input.map_pads(&[sample], &mut out)?;
    assert_eq!(serde_json::to_value(out[0])?["rx"], 123);
    println!("PASS signed isolated PCM, bounded backpressure and controller snapshot");
    assert!(sink.audio(&[1, 0, 0, 0], fmt).is_err());
    assert!(!super::current_activation(sink.module()));
    out.fill(Pad::default());
    input.map_pads(&[sample], &mut out)?;
    assert_eq!(serde_json::to_value(out[0])?["buttons"], 0x1000);
    let mut recovered = audio()?;
    assert!(recovered.audio(&pcm, fmt)?);
    println!("PASS audio process exit isolated, mapper survived, new audio worker active");
    authority::rotate();
    assert!(input.map_pads(&[sample], &mut out).is_err());
    assert!(recovered.audio(&pcm, fmt).is_err());
    println!("PASS generation change revoked both old worker channels");
    Ok(())
}
