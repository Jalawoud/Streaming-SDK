//! Read-only projections from the genuine playback crate. The worker never
//! initializes a client, imports a session or allocates a video buffer.
mod auxiliary;
mod runtime_checks;
use streaming_client_runtime as model;

fn main() {
    auxiliary::activate(1);
    let mut result = runtime_checks::sample();
    result["version"] = model::RUNTIME_VERSION.into();
    auxiliary::send(result);
}
