use super::*;

const READ: &[u8] = br#"{"op":"snapshot"}"#;
const STEREO: Format = Format {
    channels: 2,
    rate: 48_000,
    speaker_mask: 3,
};

fn access(viewer: &Arc<Viewer>, grants: &[Grant], expected: bool) -> Scope {
    let mut scope = Scope::new(
        viewer.clone(),
        "core.session-hooks.pcmtest".into(),
        Some([1; 32]),
        grants.iter().copied().collect(),
        BTreeSet::new(),
        Arc::new(|| true),
    );
    scope.launcher = Some(Arc::default());
    scope.answer("hello 0123456789abcdef0123456789abcdef");
    let stop = Cancellation::default();
    assert!(scope.request(&stop, 7, READ).unwrap().is_none());
    scope.answer("1 allow");
    let (tag, receipt) = scope.complete(&stop).unwrap();
    assert_eq!(tag, 7);
    assert_eq!(receipt.is_some(), expected);
    scope
}

fn packet(channels: usize, data: &[i16]) -> Vec<u8> {
    let mut out = ((data.len() / channels) as i32).to_le_bytes().to_vec();
    out.extend(data.iter().flat_map(|s| s.to_le_bytes()));
    out
}

#[test]
fn pcm_permissions_and_leases_are_independent() {
    let viewer = Arc::new(Viewer::default());
    let mut metrics = access(&viewer, &[Grant::Audio], true);
    assert!(metrics.media_slot.is_none());
    let observer = access(&viewer, &[Grant::AudioSamples], true);
    let mixer = access(&viewer, &[Grant::AudioMix], true);
    assert!(observer.mix(50, 0, false, 32768).is_err());
    assert!(metrics.mix(50, 0, false, 32768).is_err());
    mixer.mix(50, 0, false, 32768).unwrap();
    let original = packet(2, &[i16::MIN, i16::MAX]);
    let mut scratch = vec![];
    assert_eq!(
        viewer.pcm(STEREO, &original, &mut scratch),
        packet(2, &[-16384, 16383])
    );
    assert!(metrics.pcm_snapshot().is_none());
    assert!(mixer.pcm_snapshot().is_none());
    assert_eq!(observer.pcm_snapshot().unwrap().pcm, [i16::MIN, i16::MAX]);
    assert!(observer.pcm_snapshot().is_none());
    let third = access(&viewer, &[Grant::AudioMix], true);
    let fourth = access(&viewer, &[Grant::AudioMix], true);
    let extra = access(&viewer, &[Grant::AudioMix], false);
    assert!(extra.mix(0, 0, false, 0).is_err());
    assert!(extra.media_slot.is_none());
    assert!(metrics.snapshot().is_ok());
    drop((third, fourth, mixer));
    assert!(std::ptr::eq(
        viewer.pcm(STEREO, &original, &mut scratch),
        original.as_slice()
    ));
}

#[test]
fn pcm_cannot_amplify_or_rewrite_layout_and_can_reset() {
    let viewer = Arc::new(Viewer::default());
    let mixer = access(&viewer, &[Grant::AudioMix], true);
    let original = packet(2, &[i16::MIN, i16::MAX, -55, 95]);
    let mut scratch = vec![];
    for (gain, balance, mono, ceiling, expected) in [
        (100, -100, false, 32768, [i16::MIN, 0, -55, 0]),
        (100, 100, false, 32768, [0, i16::MAX, 0, 95]),
        (100, 25, true, 32768, [0, 0, 15, 20]),
        (50, -20, false, 100, [-100, 100, -27, 38]),
        (100, 0, false, 0, [0; 4]),
        (0, 0, true, 32768, [0; 4]),
    ] {
        mixer.mix(gain, balance, mono, ceiling).unwrap();
        assert_eq!(
            viewer.pcm(STEREO, &original, &mut scratch),
            packet(2, &expected)
        );
    }
    mixer.mix(50, 100, true, 500).unwrap();
    let surround = Format {
        channels: 6,
        speaker_mask: 63,
        ..STEREO
    };
    let raw = packet(6, &[-2200, 50, -10, 20, 0, 9000]);
    assert_eq!(
        viewer.pcm(surround, &raw, &mut scratch),
        packet(6, &[-500, 25, -5, 10, 0, 500])
    );
    for malformed in [&raw[..1], &raw[..5], &raw[..15], &[0; 4]] {
        assert!(std::ptr::eq(
            viewer.pcm(surround, malformed, &mut scratch),
            malformed
        ));
    }
    mixer.mix(100, 0, false, 32768).unwrap();
    assert!(std::ptr::eq(
        viewer.pcm(STEREO, &original, &mut scratch),
        original.as_slice()
    ));
}

#[test]
fn pcm_observation_drops_contention_and_expired_or_revoked_blocks() {
    let viewer = Arc::new(Viewer::default());
    let scope = access(&viewer, &[Grant::AudioSamples], true);
    let observer = scope.media_lease().unwrap().observer.as_ref().unwrap();
    let format = Format {
        channels: 16,
        rate: 48_000,
        speaker_mask: 0xffff,
    };
    let raw = packet(16, &[19; 4096]);
    let mut scratch = vec![];
    let held = observer.latest.lock().unwrap();
    assert!(std::ptr::eq(
        viewer.pcm(format, &raw, &mut scratch),
        raw.as_slice()
    ));
    drop(held);
    assert!(scope.pcm_snapshot().is_none());
    viewer.pcm(format, &raw, &mut scratch);
    viewer.pcm(format, &raw, &mut scratch);
    let latest = scope.pcm_snapshot().unwrap();
    assert_eq!(latest.sequence, 3);
    assert_eq!(latest.pcm, [19; WORDS]);
    viewer.pcm(format, &raw, &mut scratch);
    observer.latest.lock().unwrap().at = Instant::now() - FRESH;
    assert!(scope.pcm_snapshot().is_none());
    viewer.pcm(format, &raw, &mut scratch);
    scope.answer("revoke");
    assert!(scope.pcm_snapshot().is_none());
    assert!(scratch.is_empty());
}

#[test]
fn speaker_trim_is_scoped_and_resettable() {
    let viewer = Arc::new(Viewer::default());
    let mut reader = access(&viewer, &[Grant::AudioSamples], true);
    let mut mixer = access(&viewer, &[Grant::AudioMix], true);
    let stop = Cancellation::default();
    let trim = br#"{"op":"trim","speaker_mask":255,"gains":[0,2,20,50,80,90,98,100]}"#;
    assert!(reader.request(&stop, 10, trim).is_err());
    assert!(mixer.request(&stop, 11, trim).unwrap().is_some());
    let format = Format {
        channels: 8,
        speaker_mask: 255,
        ..STEREO
    };
    let original = packet(8, &[-100; 8]);
    let mut scratch = Vec::new();
    assert_eq!(
        viewer.pcm(format, &original, &mut scratch),
        packet(8, &[0, -2, -20, -50, -80, -90, -98, -100])
    );
    assert!(mixer.pcm_snapshot().is_none());
    assert_eq!(reader.pcm_snapshot().unwrap().pcm, [-100; 8]);
    let reset = br#"{"op":"trim","speaker_mask":3,"gains":[100,100]}"#;
    assert!(mixer.request(&stop, 12, reset).unwrap().is_some());
    assert!(std::ptr::eq(
        viewer.pcm(format, &original, &mut scratch),
        original.as_slice()
    ));
}
