//! Independently selectable cosmetic settings for authorized endpoints.
//! No raw audio, keystrokes, controller reports or launch strings cross IPC.
use streaming_host_sdk::{
    interfaces::worker::Router,
    session::{processing::*, worker::add_plan},
};

const ID: &str = "example.processing";

fn main() -> std::io::Result<()> {
    let mut router = Router::new(ID, 1, 0);
    add_plan(
        &mut router,
        AUDIO_PLAN.method(ID, 1, 0, "audio"),
        |info, _, d| {
            d.fulfill(Ok(if info.app_id == 44 {
                AudioPlan::IDENTITY
                    .with_compression(4000, 25)
                    .and_then(|plan| plan.with_crossfeed(25))
            } else {
                AudioPlan::new(50, 100)
            }))
        },
    )
    .map_err(std::io::Error::other)?;
    add_plan(
        &mut router,
        INPUT_PLAN.method(ID, 1, 0, "input"),
        |info, _, d| {
            d.fulfill(Ok(if info.app_id == 44 {
                InputPlan::axes(50, 125)
            } else {
                InputPlan::new(75)
            }))
        },
    )
    .map_err(std::io::Error::other)?;
    add_plan(
        &mut router,
        GAMEPAD_PLAN.method(ID, 1, 0, "gamepad"),
        |info, _, d| {
            d.fulfill(Ok(if info.app_id == 44 {
                GamepadPlan::channels(1, [0, 17000], [100, 25], [100, 10])
                    .and_then(|plan| plan.analog([50, 75], [50, 25], true))
            } else {
                GamepadPlan::new(1, 2400, 60, 50)
            }))
        },
    )
    .map_err(std::io::Error::other)?;
    add_plan(
        &mut router,
        LAUNCH_PLAN.method(ID, 1, 0, "launch"),
        |stream, _, d| d.fulfill(Ok(LaunchPlan::for_stream(stream, true, true))),
    )
    .map_err(std::io::Error::other)?;
    router.publish()
}
