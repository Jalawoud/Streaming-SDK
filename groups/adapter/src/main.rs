//! Native library adapter for the versioned, scoped SDK worker protocol.
//! Run once per reviewed activation. The executable never accepts a plugin
//! path, identity, permission list or native-mode switch from its command line.
mod ffi;
mod image;
mod isolated;
mod services;
mod unit;

use std::{env, process::ExitCode};
use streaming_host_sdk::{
    interfaces::{
        InterfaceError,
        worker::{self, SCOPED_CALLS_ENV},
    },
    logging::{FailureAction, Warning, worker::logger},
    privileges::{EffectiveGrants, NATIVE_APPROVAL_ENV},
};
use unit::Unit;

fn start() -> Result<std::rc::Rc<Unit>, InterfaceError> {
    if env::args_os().count() != 1
        || env::var_os(SCOPED_CALLS_ENV).as_deref() != Some("1".as_ref())
        || env::var_os(NATIVE_APPROVAL_ENV).is_some()
    {
        return Err(InterfaceError::Denied);
    }
    let count = env::var("STREAMING_UNIT_COUNT")
        .ok()
        .and_then(|value| value.parse::<usize>().ok())
        .ok_or(InterfaceError::InvalidContract)?;
    let grants = EffectiveGrants::from_env()?.ok_or(InterfaceError::Denied)?;
    Unit::load(&image::installed(count)?, grants, logger())
}

fn main() -> ExitCode {
    let fail = |operation, reason| {
        let _ = logger().record_warning(
            Warning::new(
                "The isolated peer could not serve requests",
                reason,
                "This unit is unavailable. No native code will be loaded in the application.",
            )
            .for_operation(operation, FailureAction::FailOperation),
        );
        ExitCode::FAILURE
    };
    let unit = match start() {
        Ok(unit) => unit,
        Err(error) => return fail("peer.start", error.reason()),
    };
    match worker::publish(unit.descriptor().clone(), move |request, decision| {
        unit.dispatch(request, decision)
    }) {
        Ok(()) => ExitCode::SUCCESS,
        Err(_) => fail("peer.serve", "The scoped worker protocol failed"),
    }
}
