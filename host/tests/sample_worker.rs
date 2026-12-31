//! Standalone signed fixture for the core observation tests. Synthetic input only.
//! Only receipt counts, generation and comparison results enter private state.
#[cfg(any(target_os = "linux", windows))]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use streaming_host_sdk::{
        interfaces::{InterfaceError, worker::Router},
        session::{
            processing::*,
            worker::{add_observer, add_plan},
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
    add_plan(
        &mut router,
        AUDIO_PLAN.method(ID, 1, 0, "gain"),
        |_, _, d| d.fulfill(Ok(AudioPlan::new(50, 100))),
    )?;
    add_plan(
        &mut router,
        GAMEPAD_PLAN.method(ID, 1, 0, "zone"),
        |_, _, d| d.fulfill(Ok(GamepadPlan::new(1, 2400, 100, 100))),
    )?;
    // Keep disk writes out of the fragment loop. The host offers a synthetic
    // 240-frame mix in three fragments. Check *each* one before committing a
    // single bounded receipt. Fault cases need their receipt before retirement.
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
            store
                .put_json(
                    "pcm",
                    &(
                        r.stream.generation,
                        seen,
                        r.first_frame,
                        r.samples.len(),
                        matched,
                    ),
                )
                .map_err(|_| InterfaceError::ProviderFailed)?;
            match r.stream.app_id {
                43 => std::process::exit(37),
                44 => std::thread::sleep(std::time::Duration::from_secs(3)),
                _ => {}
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
            store
                .put_json(
                    "pad",
                    &(r.stream.generation, received, r.sequence, r.slot, matched),
                )
                .map_err(|_| InterfaceError::ProviderFailed)?;
            d.fulfill(Ok(()))
        },
    )?;
    router.publish()?;
    Ok(())
}
#[cfg(not(any(target_os = "linux", windows)))]
fn main() {}
