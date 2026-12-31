//! No device, frame, packet, path or peer access. The policy and the two
//! metadata reports work independently on an approved PLAY.

#[cfg(any(target_os = "linux", windows))]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use streaming_host_sdk::{
        interfaces::{InterfaceError, worker::Router},
        lifecycle::ProviderContext,
        logging::{FailureAction, Logger, Warning},
        outcome::Decision,
        participation::Region,
        session::{
            processing::{
                CAPTURE_OBSERVE, CaptureObservation, CaptureStatus, ENCODER_OBSERVE, ENCODER_PLAN,
                EncoderObservation, EncoderPlan,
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
    // A callback accepts a best-effort observation. Waiting for a database
    // commit here can consume the entire deadline and retire every hook on
    // this endpoint. One writer keeps accepted samples ordered and bounded.
    enum Report {
        Capture(&'static str, CaptureObservation),
        Keyframe(EncoderObservation),
    }
    let state = private()?;
    let (send, pending) = std::sync::mpsc::sync_channel::<(Report, Logger)>(4);
    let writer = std::thread::Builder::new()
        .name("example-metadata".into())
        .spawn(move || {
            for (report, logger) in pending {
                let saved = match report {
                    Report::Capture(key, sample) => state.put_json(key, &sample),
                    Report::Keyframe(sample) => state.put_json("last-keyframe", &sample),
                };
                if saved.is_err() {
                    let _ = logger.log_warning(
                        "Could not save a media report",
                        "The worker's private state is unavailable",
                        "The previous report is retained and video continues",
                    );
                }
            }
        })?;
    let offer = move |report, context: &ProviderContext, d: &mut Decision| {
        let operation = match &report {
            Report::Capture(..) => "capture",
            Report::Keyframe(_) => "observe",
        };
        send.try_send((report, context.logger().clone()))
            .map_err(|_| {
                *d = Decision::explained(
                    context.logger(),
                    Warning::new(
                        "Could not queue a media report",
                        "The bounded report writer is busy or unavailable",
                        "This report is skipped and video continues",
                    )
                    .for_operation(operation, FailureAction::Degrade),
                );
                InterfaceError::ProviderFailed
            })
    };
    let capture = offer.clone();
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
                capture(Report::Capture(key, *report), context, d)?;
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
            if report.unit.keyframe {
                offer(Report::Keyframe(*report), context, d)?;
            }
            d.fulfill(Ok(()))
        },
    )?;
    let result = router.publish();
    writer.join().map_err(|_| "Media report writer stopped")?;
    result?;
    Ok(())
}

#[cfg(not(any(target_os = "linux", windows)))]
fn main() -> Result<(), &'static str> {
    Err("Private worker storage is available only on Linux and Windows.")
}
