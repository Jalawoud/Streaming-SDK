//! Full host-modules control with exactly the same inputs as the value-only build.
mod auxiliary;
mod projection_values;

fn main() -> streaming_sdk::Result<()> {
    auxiliary::activate(streaming_sdk::abi_version());
    auxiliary::send(projection_values::sample()?);
    Ok(())
}
