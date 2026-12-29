//! No device, frame, packet, path or peer access. The policy and the two
//! metadata reports work independently on an approved PLAY.

#[cfg(any(target_os = "linux", windows))]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use streaming_host_sdk::{
        interfaces::{InterfaceError, worker::Router},
        logging::{FailureAction, Warning},
        outcome::Decision,
        participation::Region,
        session::{
            processing::{
                CAPTURE_OBSERVE, CaptureStatus, ENCODER_OBSERVE, ENCODER_PLAN, EncoderPlan,
            },
            worker::{add_capture_observer, add_encoder_observer, add_plan},
        },
        state::{JsonState, worker::private},
    };
    const ID: &str = "example.encoder-policy";
    let mut router = Router::new(ID, 1, 0);
    add_plan(
        &mut router,
        ENCODER_PLAN.method(ID, 1, 0, "configure"),
        |info, _, d| {
            let plan = EncoderPlan {
                low_latency: Some(false),
                intra_refresh: Some(false),
                region: Some(Region {
                    x: 0,
                    y: 0,
                    width: info.width.min(96),
                    height: info.height.min(48),
                    qp_delta: -3,
                }),
            };
            d.fulfill(Ok(plan.matches(info).then_some(plan)))
        },
    )?;
    let state = private()?;
    // Keep one example per outcome and generation. The process is dedicated
    // to this graph; different PLAYs may briefly overlap on reconnect.
    let mut saved = [None; 3];
    add_capture_observer(
        &mut router,
        CAPTURE_OBSERVE.method(ID, 1, 0, "capture"),
        move |report, context, d| {
            let (slot, key) = match report.status {
                CaptureStatus::Frame { .. } => (0, "last-capture"),
                CaptureStatus::Idle => (1, "last-idle"),
                CaptureStatus::Failed => (2, "last-failure"),
            };
            let id = (report.stream.session_id, report.stream.generation);
            if saved[slot] != Some(id) {
                if state.put_json(key, report).is_err() {
                    *d = Decision::explained(
                        context.logger(),
                        Warning::new(
                            "Could not save the capture report",
                            "The worker's private state is unavailable",
                            "The previous report is retained and video continues",
                        )
                        .for_operation("capture", FailureAction::Degrade),
                    );
                    return Err(InterfaceError::ProviderFailed);
                }
                saved[slot] = Some(id);
            }
            d.fulfill(Ok(()))
        },
    )?;
    add_encoder_observer(
        &mut router,
        ENCODER_OBSERVE.method(ID, 1, 0, "observe"),
        move |report, context, d| {
            // Keep a single record. Do not write per frame or log metadata.
            if report.unit.keyframe && state.put_json("last-keyframe", report).is_err() {
                *d = Decision::explained(
                    context.logger(),
                    Warning::new(
                        "Could not save the keyframe report",
                        "The worker's private state is unavailable",
                        "The previous report is retained and video continues",
                    )
                    .for_operation("observe", FailureAction::Degrade),
                );
                return Err(InterfaceError::ProviderFailed);
            }
            d.fulfill(Ok(()))
        },
    )?;
    router.publish()?;
    Ok(())
}

#[cfg(not(any(target_os = "linux", windows)))]
fn main() -> Result<(), &'static str> {
    Err("Private worker storage is available only on Linux and Windows.")
}
