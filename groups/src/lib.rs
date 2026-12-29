//! Explicit groups of approved installations. Each group has a fresh broker,
//! a private service connection per process and no shared writable directory.
//! Do not expose the operator interface or the review file to plugins.
#![cfg(any(target_os = "linux", windows))]

mod broker;
mod command;
mod isolated_call;
mod review;
mod store;
mod transport;
mod unit_key;

pub use broker::{
    Group, Pending, TypedPending,
    port::{MessageIdentity, MessagePort},
};
pub use command::command;
pub use review::{Proposal, inspect};
pub use streaming_sandbox::{
    Error,
    protocol::interfaces::{Descriptor, InterfaceError, Method, Requirement},
};

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};
use streaming_sandbox::{
    Supervision,
    protocol::{
        interfaces::{ReportedCall, Services, extensions, worker},
        outcome::{Completion, Decision},
        plugins,
    },
};
use streaming_security::{
    Access, Binding, CallChain, CallSlot, Grants, Level, Mediator, Operation, Policy, Principal,
    Request, WORKER_INTERFACE,
};
type Fault = InterfaceError;
type Answer<T> = Result<T, Fault>;
const MAX_GROUP: usize = 32;
const MAX_WAIT: Duration = Duration::from_secs(5);
const QUEUE: usize = 16;

fn nonce() -> Answer<[u8; 16]> {
    let mut value = [0u8; 16];
    getrandom::fill(&mut value).map_err(|_| Fault::Unavailable)?;
    Ok(value)
}

fn op(interface: &Requirement, operation: &str) -> Operation {
    Operation {
        interface: interface.id.clone(),
        major: interface.major,
        operation: operation.into(),
    }
}
