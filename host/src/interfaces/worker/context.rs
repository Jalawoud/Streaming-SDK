//! Optional correlation between a serving worker's incoming call and its
//! outbound RPC. The ID is an opaque lookup key, never an asserted identity.
use super::{Invocation, MAX_FRAME, receive, send};
use serde::{Deserialize, Serialize};
use std::{
    cell::Cell,
    io::{self, Read, Write},
};

/// Opt in on a serving worker's launch and verify the scoped handshake.
pub const SCOPED_CALLS_ENV: &str = "VIBESHINE_SCOPED_CALLS";

thread_local! {
    static CURRENT: Cell<Option<CallId>> = const { Cell::new(None) };
}

/// Carry to a helper with `current()` and `run()`. The host matches this
/// against the exact private channel and expires it when the handler returns.
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallId([u8; 16]);

impl CallId {
    /// Hosts must supply a fresh unpredictable value per exchange.
    pub fn new(bytes: [u8; 16]) -> Self {
        Self(bytes)
    }

    pub fn current() -> Option<Self> {
        CURRENT.get()
    }

    pub fn run<T>(self, callback: impl FnOnce() -> T) -> T {
        with_call(Some(self), callback)
    }
}

pub(crate) fn with_call<T>(id: Option<CallId>, callback: impl FnOnce() -> T) -> T {
    struct Reset(Option<CallId>);
    impl Drop for Reset {
        fn drop(&mut self) {
            CURRENT.set(self.0);
        }
    }
    let _reset = Reset(CURRENT.replace(id));
    callback()
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Bound {
    id: CallId,
    request: Invocation,
}

pub(super) fn scoped() -> bool {
    std::env::var_os(SCOPED_CALLS_ENV).as_deref() == Some("1".as_ref())
}

pub(super) fn read(
    input: &mut impl Read,
    scoped: bool,
) -> io::Result<Option<(Option<CallId>, Invocation)>> {
    if scoped {
        Ok(receive::<Bound>(input, MAX_FRAME)?.map(|call| (Some(call.id), call.request)))
    } else {
        Ok(receive(input, MAX_FRAME)?.map(|call| (None, call)))
    }
}

pub(super) fn write(
    output: &mut impl Write,
    request: Invocation,
    id: Option<CallId>,
) -> io::Result<()> {
    match id {
        Some(id) => send(output, &Bound { id, request }, MAX_FRAME),
        None => super::begin_exchange(output, request),
    }
}
