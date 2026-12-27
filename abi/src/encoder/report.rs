use super::*;
use std::io;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Notice {
    error: EncoderError,
    operation: String,
    warning: String,
    outcome: String,
    action: Option<FailureAction>,
}

pub(super) fn logger(peer: &Peer) -> Logger {
    let peer = peer.clone();
    Logger::with_diagnostics(move |record| {
        let data = serde_json::to_vec(record).map_err(io::Error::other)?;
        peer.invoke("encoder.diagnostic", &data)
            .map_err(io::Error::other)?;
        Ok(())
    })
}

pub(super) fn error(input: &[u8]) -> Result<Vec<u8>> {
    let original: EncoderError = parse(input)?;
    let mut error = EncoderError::new(original.kind(), original.reason());
    if let Some(requirement) = original.requirement() {
        error = error.with_requirement(requirement);
    }
    if let Some(id) = original.audit_id() {
        error = error.with_audit_id(id);
    }
    json(error.validated())
}

pub(super) fn warning(input: &[u8], logger: Option<&Logger>) -> Result<Vec<u8>> {
    let Notice {
        error,
        operation,
        warning,
        outcome,
        action,
    } = parse(input)?;
    let error = error.validated();
    let record = error.warning(
        &operation,
        action.unwrap_or(FailureAction::FailOperation),
        &warning,
        &outcome,
    );
    // Check the same bounded, single-line fields for both build and emit.
    Decision::with_explanation(record.clone())
        .validate()
        .map_err(Error::invalid)?;
    if let Some(logger) = logger {
        if let Some(action) = action {
            error.warn_action(logger, &operation, action, &warning, &outcome);
        } else {
            error.warn(logger, &operation, &warning, &outcome);
        }
    }
    json(record)
}
