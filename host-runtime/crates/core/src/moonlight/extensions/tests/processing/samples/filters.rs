//! Synthetic stereo ramps, through the same per-PLAY processor as desktop Opus.
use super::*;

fn packet(frames: usize, id: i16) -> Vec<[i16; 2]> {
    (0..frames)
        .map(|n| [id + n as i16, -2000 - 2 * n as i16])
        .collect()
}

fn expected(input: &[[i16; 2]], limited: bool, replace: bool) -> Vec<[i16; 2]> {
    input
        .iter()
        .map(|[l, r]| {
            let [left, right] = if replace {
                [*r, l.saturating_neg()]
            } else {
                [*l, *r]
            };
            [if limited { left / 2 } else { left }, right]
        })
        .collect()
}

#[test]
#[ignore = "requires a signed sample_worker and native OS isolation"]
fn signed_samples_pcm_filter_is_atomic_scoped_and_live() {
    let f = fixture(&["pcm_filter", "audio_plan"]);
    assert!(
        f.review
            .scope
            .contains("may read and replace desktop stereo PCM")
    );
    let log = Logger::stderr("pcm-filter");
    for (cert, primary, app) in [(OTHER, true, 42), (CERT, false, 42), (CERT, true, 45)] {
        let (b, _watch) = begin(&f, cert, primary, app, None);
        assert!(b.audio_processing(&log).is_none());
    }
    for (app, frames, ms) in [(42, 240, 5), (46, 480, 10)] {
        let (b, mut watch) = begin(&f, CERT, true, app, None);
        let mut audio = b.audio_processing(&log).unwrap();
        assert!(b.pcm_filter().is_none(), "only one active capture per PLAY");
        let delay = (480 / frames) as i16;
        let mut changed = 0;
        let mut original = 0;
        for i in 0..36 + delay {
            let current = packet(frames, 10_000 + 2 * i);
            let mut actual = current.clone();
            audio.apply(&mut actual);
            if i >= delay {
                let last = packet(frames, 10_000 + 2 * (i - delay));
                if actual == expected(&last, true, true) {
                    changed += 1;
                } else {
                    // A deadline miss must use the whole corresponding packet.
                    assert_eq!(actual, expected(&last, true, false));
                    original += 1;
                }
            } else {
                assert_eq!(actual, vec![[0, 0]; frames]);
            }
            // The Linux desktop monitor can deliver 480 frames in one read.
            // Exercise two adjacent 5 ms callbacks before the worker runs.
            if (i + 1) % delay == 0 {
                std::thread::sleep(Duration::from_millis(ms * delay as u64));
            }
        }
        assert!(changed > 0, "no matching transformed packet");
        println!(
            "PASS approved PCM {frames} frames: {changed} replaced, {original} original, 0 partial, limits after replacement"
        );
        drop(audio);
        let mut fresh = b.audio_processing(&log).unwrap();
        let mut block = packet(frames, 10100);
        fresh.apply(&mut block);
        assert_eq!(
            block,
            vec![[0, 0]; frames],
            "a reopened endpoint must not consume an earlier completion"
        );
        watch.pause();
        let mut block = packet(frames, 10200);
        fresh.apply(&mut block);
        assert_eq!(block, packet(frames, 10200));
    }
    let (b, _watch) = begin(&f, CERT, true, 42, None);
    let mut effect = b.audio_processing(&log).unwrap();
    effect.apply(&mut packet(240, 500));
    std::thread::sleep(Duration::from_millis(30));
    let revoked = f.revoke();
    let mut raw = packet(240, 200);
    effect.apply(&mut raw);
    assert_eq!(raw, packet(240, 200));
    wait(|| stopped(&f));
    decide(
        &f.pairing,
        &revoked,
        Action::Approve,
        &["pcm_filter", "audio_plan"],
    );
    effect.apply(&mut raw);
    assert_eq!(raw, packet(240, 200));
}

#[test]
#[ignore = "requires a signed sample_worker and native OS isolation"]
fn signed_samples_pcm_filter_abstains_rejects_partial_and_never_waits_for_failure() {
    let log = Logger::stderr("pcm-filter-failure");
    for app in [43, 48, 44, 47] {
        let f = fixture(&["pcm_filter"]);
        let (b, _watch) = begin(&f, CERT, true, app, None);
        let mut effect = b.audio_processing(&log).unwrap();
        let mut current = packet(240, 1000);
        effect.apply(&mut current);
        assert_eq!(current, vec![[0, 0]; 240]);
        wait(|| metadata::<u32>(&f, "filter_entered") == Some(app));
        if matches!(app, 44 | 47) {
            let start = Instant::now();
            let mut pending = packet(240, 1000);
            effect.apply(&mut pending);
            // The extra 5 ms slot primes with silence unless the worker
            // has already exited and the capture has resumed direct output.
            assert!(pending == vec![[0, 0]; 240] || pending == packet(240, 1000));
            for _ in 0..250 {
                let mut input = packet(240, 1000);
                effect.apply(&mut input);
                assert_eq!(input, packet(240, 1000));
            }
            assert!(
                start.elapsed() < Duration::from_secs(1),
                "capture waited for a stalled filter"
            );
            wait(|| stopped(&f));
            let mut raw = packet(240, 3000);
            effect.apply(&mut raw);
            assert_eq!(raw, packet(240, 3000));
        } else {
            std::thread::sleep(Duration::from_millis(40));
            let mut pending = packet(240, 1100);
            effect.apply(&mut pending);
            assert_eq!(pending, vec![[0, 0]; 240]);
            let mut next = packet(240, 1200);
            effect.apply(&mut next);
            assert_eq!(
                next,
                packet(240, 1000),
                "an invalid or declined fragment must discard the whole replacement"
            );
        }
    }
    println!("PASS invalid second fragment, abstention, stall, crash, recovery without replay");
}

#[test]
#[ignore = "requires a signed sample_worker and native OS isolation"]
fn signed_samples_pcm_filter_conflict_and_concurrent_play() {
    let log = Logger::stderr("pcm-filter-concurrent");
    {
        let first = fixture(&["pcm_filter"]);
        let (a, _a) = begin(&first, CERT, true, 42, None);
        let (b, _b) = begin(&first, CERT, true, 46, None);
        // Model an exhausted PLAY budget after one source was registered.
        // A later source may be exclusive or push the chain over the limit.
        // Use the actual approved participant and paired subject for both cases.
        let bound = a.bound.as_ref().unwrap();
        let listeners = &bound.listeners;
        let partial_scan = |deadline| {
            let mut plans = crate::moonlight::extensions::processing::Plans::default();
            let play = Arc::new(std::sync::atomic::AtomicBool::new(true));
            listeners.processors[0].prepare(
                &mut plans,
                &bound.info,
                &listeners.subject,
                &play,
                Instant::now() + Duration::from_secs(1),
            );
            plans.pcm_filter.start(
                bound.info,
                &listeners.subject,
                play,
                &listeners.connection,
                deadline,
            );
            plans.pcm_filter.open().is_some()
        };
        assert!(partial_scan(Instant::now() + Duration::from_secs(1)));
        assert!(!partial_scan(Instant::now()));
        let mut left = a.audio_processing(&log).unwrap();
        let mut right = b.audio_processing(&log).unwrap();
        let mut matched = [false; 2];
        for step in 0..=10 {
            for (idx, processor, frames, base) in
                [(0, &mut left, 240, 3000), (1, &mut right, 480, 9000)]
            {
                let mut audio = packet(frames, base + step);
                processor.apply(&mut audio);
                let delay = (480 / frames) as i16;
                if step < delay {
                    assert_eq!(audio, vec![[0, 0]; frames]);
                    continue;
                }
                let prior = packet(frames, base + step - delay);
                if audio == expected(&prior, false, true) {
                    matched[idx] = true;
                } else {
                    assert_eq!(audio, prior);
                }
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(matched, [true, true]);
        a.client.as_ref().unwrap().update(Grants(CONTROLLER));
        let mut raw = packet(240, 7000);
        left.apply(&mut raw);
        assert_eq!(raw, packet(240, 7000));
    }
    {
        let mut over_limit = fixture(&["pcm_filter"]);
        let processors = Arc::make_mut(
            &mut Arc::get_mut(&mut over_limit.pairing)
                .unwrap()
                .extensions
                .listeners
                .processors,
        );
        let original = processors[0].clone();
        for _ in 0..streaming_host_sdk::interfaces::extensions::MAX_PARTICIPANTS {
            processors.push(original.clone());
        }
        let (b, _watch) = begin(&over_limit, CERT, true, 42, None);
        assert!(b.audio_processing(&log).is_none());
    }
    let mut first = with_filters(&["pcm_filter"], &["replace"], true);
    assert!(first.review.scope.contains("exclusive desktop PCM filter"));
    let second = fixture(&["pcm_filter"]);
    join(&mut first, &second);
    let (conflict, _watch) = begin(&first, CERT, true, 42, None);
    assert!(conflict.audio_processing(&log).is_none());
    second.revoke();
    let (single, _watch) = begin(&first, CERT, true, 42, None);
    assert!(single.pcm_filter().is_some());
    println!(
        "PASS independent concurrent PLAYs, lost VIEW, explicit writer conflict and fresh selection"
    );
}

fn join(first: &mut Signed, second: &Signed) {
    let processors = &mut Arc::get_mut(&mut first.pairing)
        .unwrap()
        .extensions
        .listeners
        .processors;
    Arc::make_mut(processors).extend(
        second
            .pairing
            .extensions
            .listeners
            .processors
            .iter()
            .cloned(),
    );
}

#[test]
#[ignore = "requires a signed sample_worker and native OS isolation"]
fn signed_samples_pcm_filter_orders_stages_and_retires_only_revoked_contributions() {
    let log = Logger::stderr("pcm-order");
    for (operations, app) in [
        (["replace", "scale"], 42),
        (["scale", "replace"], 42),
        (["replace", "scale"], 43),
        (["replace", "scale"], 48),
    ] {
        let f = with_filters(&["pcm_filter"], &operations, false);
        assert!(!f.review.scope.contains("exclusive desktop PCM filter"));
        let (b, _watch) = begin(&f, CERT, true, app, None);
        let mut effect = b.audio_processing(&log).unwrap();
        let mut observed = 0;
        for i in 0..=10 {
            let mut mix = packet(240, 9001 + i);
            effect.apply(&mut mix);
            if i < 2 {
                assert_eq!(mix, vec![[0, 0]; 240]);
            } else {
                let prior = packet(240, 8999 + i);
                let wanted = if app != 42 {
                    // Abstention or an invalid second fragment must preserve
                    // the complete input to the remaining scale stage.
                    expected(&prior, true, false)
                } else if operations[0] == "scale" {
                    expected(&expected(&prior, true, false), false, true)
                } else {
                    expected(&prior, true, true)
                };
                if mix == wanted {
                    observed += 1;
                } else {
                    assert_eq!(mix, prior);
                }
            }
            std::thread::sleep(Duration::from_millis(15));
        }
        assert!(observed > 0, "no complete ordered output");
        println!(
            "PASS ordered PCM {operations:?} app {app}: {observed}/9 matching complete packets"
        );
    }

    let mut first = with_filters(&["pcm_filter"], &["replace"], false);
    let second = with_filters(&["pcm_filter"], &["scale"], false);
    join(&mut first, &second);
    let (b, _watch) = begin(&first, CERT, true, 42, None);
    let mut effect = b.audio_processing(&log).unwrap();
    let mut seen = [false; 2];
    for i in 0..=16 {
        if i == 8 {
            first.revoke();
        }
        let mut mix = packet(240, 6600 + i);
        effect.apply(&mut mix);
        if i < 2 {
            assert_eq!(mix, vec![[0, 0]; 240]);
        } else {
            let prior = packet(240, 6598 + i);
            if matches!(i, 8 | 9) {
                assert_eq!(mix, prior, "queued output depended on a retired grant");
            } else if mix == expected(&prior, true, i < 8) {
                seen[usize::from(i > 8)] = true;
            } else {
                assert_eq!(mix, prior);
            }
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    assert_eq!(seen, [true, true]);
    second.revoke();
    let mut mix = packet(240, 3000);
    effect.apply(&mut mix);
    assert_eq!(mix, packet(240, 3000));
    println!(
        "PASS two independent signed workers, queued result withdrawn, surviving stage, immediate final bypass"
    );
}
