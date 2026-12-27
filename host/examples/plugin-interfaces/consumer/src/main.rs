extern crate streaming_abi as _;

use example_display_client::{DisplayClient, DisplayMode};
use std::process::ExitCode;
use streaming_sdk::Result;
use streaming_sdk::interfaces::{Completion, Decision, FailureAction, Warning, Worker};

fn main() -> Result<ExitCode> {
    let completed = Worker::run(display)?;
    Ok(if completed.result {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

fn display(services: &Worker) -> Result<Completion<bool>> {
    let failure = |operation, warning, reason: &str, outcome| {
        let decision = Warning {
            operation,
            warning,
            reason,
            outcome,
            action: FailureAction::FailOperation,
            audit_id: None,
        }
        .decision()?;
        Ok(Completion {
            result: false,
            decision,
        })
    };
    let displays = match DisplayClient::connect(services) {
        Ok(client) => client,
        Err(error) => {
            return failure(
                "display.resolve",
                "Could not find a virtual display provider",
                &error.reason(),
                "This consumer will not request a virtual screen.",
            );
        }
    };
    let failed_create = |reason: &str| {
        failure(
            "display.create",
            "Could not start a virtual display",
            reason,
            "This consumer cannot use a virtual screen from this request.",
        )
    };
    let mode = DisplayMode {
        width: 1920,
        height: 1080,
    };
    // Decide before dispatch. A failed exchange may already have created a display.
    let (display, decision) = if services.supports_reported_invocation()? {
        let completed = match displays.create_reported(mode) {
            Ok(reply) => reply,
            Err(error) => return failed_create(&error.reason()),
        };
        if let Err(error) = completed.decision.check_result(completed.result.is_ok()) {
            return failed_create(&error.message);
        }
        match completed.result {
            Ok(handle) => (handle, completed.decision),
            Err(_) => {
                return Ok(Completion {
                    result: false,
                    decision: completed.decision,
                });
            }
        }
    } else {
        match displays.create(mode) {
            Ok(handle) => (handle, Decision::fulfilled()?),
            Err(error) => return failed_create(&error.reason()),
        }
    };
    let cleanup = match displays.release(display) {
        Ok(true) => None,
        Ok(false) => Some("The provider did not recognize the display handle".into()),
        Err(error) => Some(error.reason()),
    };
    if let Some(reason) = cleanup {
        let _ = Warning {
            operation: "provider.cleanup",
            warning: "Could not release the virtual display",
            reason: &reason,
            outcome: "The consumer cannot confirm release. Session teardown continues.",
            action: FailureAction::Degrade,
            audit_id: None,
        }
        .record();
    }
    Ok(Completion {
        result: true,
        decision,
    })
}
