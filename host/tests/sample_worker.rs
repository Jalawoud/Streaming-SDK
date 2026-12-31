//! Standalone signed fixture for the core observation tests. Synthetic input only.
//! Only receipt counts, generation and comparison results enter private state.
#[cfg(any(target_os = "linux", windows))]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use streaming_host_sdk::{
        interfaces::{InterfaceError, worker::Router},
        session::{
            processing::*,
            worker::{add_observer, add_pcm_filter, add_plan},
        },
        state::{
            JsonState,
            worker::{PRIVATE_RPC_ENV, private},
        },
    };
    if std::env::var_os(PRIVATE_RPC_ENV).is_none() {
        return Ok(());
    }
    const ID: &str = "test.samples";
    let mut router = Router::new(ID, 1, 0);
    let store = private()?;
    // Never spend a timed media callback waiting for an acknowledgement from
    // storage. Keep one bounded, ordered queue of metadata. The tests await
    // each durable receipt independently before checking the next effect.
    let (tx, rx) = std::sync::mpsc::sync_channel::<(&'static str, serde_json::Value)>(8);
    let writer = std::thread::Builder::new()
        .name("sample-receipts".into())
        .spawn(move || {
            for (key, value) in rx {
                if store.put_json(key, &value).is_err() {
                    return false;
                }
            }
            true
        })?;
    let record = move |key, value| {
        tx.try_send((key, value))
            .map_err(|_| InterfaceError::ProviderFailed)
    };
    add_plan(
        &mut router,
        AUDIO_PLAN.method(ID, 1, 0, "gain"),
        |stream, _, d| {
            if stream.app_id == 49 {
                // Exhaust the 60 ms plan timeout, without touching any real device.
                std::thread::sleep(std::time::Duration::from_millis(350));
            }
            d.fulfill(Ok(AudioPlan::new(50, 100)))
        },
    )?;
    add_plan(
        &mut router,
        GAMEPAD_PLAN.method(ID, 1, 0, "zone"),
        |_, _, d| d.fulfill(Ok(GamepadPlan::new(1, 2400, 60, 50))),
    )?;
    add_plan(
        &mut router,
        GAMEPAD_FILTER.method(ID, 1, 0, "buttons"),
        |stream, _, d| {
            let slots = match stream.app_id {
                43 => 2,
                44 => 0,
                _ => 1,
            };
            d.fulfill(Ok(Some(GamepadFilter {
                slots,
                state_buttons: 2,
                button_usages: 1,
            })))
        },
    )?;
    let feedback = record.clone();
    let mut packet = None;
    add_observer(
        &mut router,
        HAPTICS_OBSERVE.method(ID, 1, 0, "feedback"),
        move |report, _, d| {
            assert_eq!(report.slot, 0);
            let generation = report.stream.generation;
            let sequence = report.sequence;
            match &report.effect {
                HapticEffect::Rumble { low, high } => {
                    feedback(
                        "rumble",
                        serde_json::json!([generation, sequence, (*low, *high) == (600, 1200)]),
                    )?;
                }
                HapticEffect::Pcm {
                    first_frame,
                    samples,
                } => {
                    assert!(report.stream.haptics_pcm);
                    assert_eq!(samples.len(), 80);
                    let value = samples[0];
                    assert!(samples.iter().all(|&v| v == value));
                    if *first_frame == 0 {
                        packet = Some((generation, sequence, value, 0));
                    }
                    assert_eq!(packet, Some((generation, sequence, value, *first_frame)));
                    packet = Some((generation, sequence, value, *first_frame + 80));
                    if *first_frame == 160 {
                        feedback(
                            "haptics",
                            serde_json::json!([generation, sequence, value == [-2500, -2500], 240]),
                        )?;
                        packet = None;
                    }
                }
            }
            d.fulfill(Ok(()))
        },
    )?;
    let marker = record.clone();
    add_pcm_filter(
        &mut router,
        PCM_FILTER.method(ID, 1, 0, "replace"),
        move |r, _, d| {
            assert_eq!(r.samples.len(), 80);
            assert!(r.first_frame.is_multiple_of(80));
            if matches!(r.stream.app_id, 43 | 44 | 47 | 48) {
                if r.first_frame == 0 {
                    let app = r.stream.app_id;
                    if matches!(app, 44 | 47) {
                        // The test needs a durable marker before a stall or exit.
                        store
                            .put_json("filter_entered", &app)
                            .map_err(|_| InterfaceError::ProviderFailed)?;
                    } else {
                        marker("filter_entered", app.into())?;
                    }
                }
                match r.stream.app_id {
                    43 if r.first_frame % 240 == 80 => {
                        return d.fulfill(Ok(Some(vec![[0; 2]; 79])));
                    }
                    44 => std::thread::sleep(std::time::Duration::from_secs(3)),
                    47 => std::process::exit(37),
                    48 => return d.fulfill(Ok(None)),
                    _ => {}
                }
            }
            d.fulfill(Ok(Some(
                r.samples
                    .iter()
                    .map(|[left, right]| [*right, left.saturating_neg()])
                    .collect(),
            )))
        },
    )?;
    add_pcm_filter(
        &mut router,
        PCM_FILTER.method(ID, 1, 0, "scale"),
        |r, _, d| {
            d.fulfill(Ok(Some(
                r.samples.iter().map(|[l, r]| [l / 2, *r]).collect(),
            )))
        },
    )?;
    // Keep disk writes out of the fragment loop. The host offers a synthetic
    // 240-frame mix in three fragments. Check *each* one before committing a
    // single bounded receipt. Fault cases need their receipt before retirement.
    let audio = record.clone();
    let mut seen = 0u64;
    let mut generation = None;
    let mut expected_frame = 0;
    let mut block = None;
    add_observer(
        &mut router,
        PCM_OBSERVE.method(ID, 1, 0, "samples"),
        move |r, _, d| {
            if generation.replace(r.stream.generation) != Some(r.stream.generation) {
                expected_frame = 0;
                block = None;
            }
            assert_eq!(r.first_frame, expected_frame);
            assert_eq!(r.samples.len(), PcmObservation::MAX_FRAMES);
            expected_frame += r.samples.len() as u64;
            let value = *block.get_or_insert(r.samples[0]);
            assert!(matches!(value, [5000, -10000] | [10000, -10000]));
            assert!(r.samples.iter().all(|&pair| pair == value));
            seen += 1;
            if r.stream.app_id == 42 && expected_frame % 240 != 0 {
                return d.fulfill(Ok(()));
            }
            let matched = value == [5000, -10000];
            block = None;
            let receipt = serde_json::json!([
                r.stream.generation,
                seen,
                r.first_frame,
                r.samples.len(),
                matched
            ]);
            if matches!(r.stream.app_id, 43 | 44) {
                store
                    .put_json("pcm", &receipt)
                    .map_err(|_| InterfaceError::ProviderFailed)?;
                if r.stream.app_id == 43 {
                    std::process::exit(37);
                }
                std::thread::sleep(std::time::Duration::from_secs(3));
            } else {
                audio("pcm", receipt)?;
            }
            d.fulfill(Ok(()))
        },
    )?;
    let mut received = 0u64;
    add_observer(
        &mut router,
        GAMEPAD_OBSERVE.method(ID, 1, 0, "pad"),
        move |r, _, d| {
            received += 1;
            let matched = match r.control {
                GamepadControl::State {
                    buttons: 18,
                    triggers: [19, 20],
                    sticks: [[0, 12000], [16000, i16::MIN]],
                } => 1,
                GamepadControl::Button {
                    usage: 1,
                    pressed: true,
                } => 2,
                GamepadControl::Axis {
                    usage: 48,
                    value: -35,
                } => 3,
                _ => 0,
            };
            record(
                "pad",
                serde_json::json!([r.stream.generation, received, r.sequence, r.slot, matched]),
            )?;
            d.fulfill(Ok(()))
        },
    )?;
    let result = router.publish();
    if !writer.join().map_err(|_| "Sample receipt writer stopped")? {
        return Err("Sample receipt was not persisted".into());
    }
    result?;
    Ok(())
}
#[cfg(not(any(target_os = "linux", windows)))]
fn main() {}
