//! Worker side of the metadata-only virtual screen observer.
use super::*;
use host::interfaces::capture_observer as observer;

pub(super) fn serve(peer: &Peer, lifecycle: bool) -> Result<Vec<u8>> {
    observer::publish_with_context(|context| {
        if lifecycle {
            initialize(&context, peer)?;
        }
        Ok(
            move |observation: observer::Observation, decision: &mut Decision| {
                let report: Result<Completion<Reply<()>>> =
                    worker_callback(&context, peer, "observer.observe", &object!(observation));
                let validated = report.and_then(|report| {
                    let ack = observer::Acknowledgement {
                        result: report.result,
                        decision: report.decision,
                    };
                    ack.check().map_err(Error::invalid)?;
                    Ok(Report {
                        result: ack.result.map(|_| Value::Null),
                        decision: ack.decision,
                    })
                });
                settle(context.logger(), decision, validated).map(|_| ())
            },
        )
    })?;
    json(())
}
