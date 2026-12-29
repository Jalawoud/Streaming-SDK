//! Link only the shared decision model and grant preflight.
mod auxiliary;
#[path = "../../../runtime/src/model.rs"]
pub mod model;
mod runtime_checks;

fn main() {
    auxiliary::activate(1);
    auxiliary::send(runtime_checks::sample());
}
