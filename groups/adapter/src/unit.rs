use crate::{
    ffi::{self, Buffer, Bytes, Outcome, Table},
    services,
};
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    ffi::c_void,
    rc::Rc,
};
use streaming_host_sdk::{
    interfaces::{
        Descriptor, InterfaceError, MAX_PAYLOAD, Requirement, Services,
        extensions::{EVENTS, HOOKS},
        worker::{Invocation, Reply},
    },
    logging::{FailureAction, Logger, Warning},
    outcome::{Completion, Decision},
    privileges::WORKER_INTERFACE,
    state::StateStore,
};

use InterfaceError as Error;
#[path = "../../src/unit_key.rs"]
mod unit_key;
use unit_key::UNIT;
const CALLBACK_BUDGET: u16 = 64;

/// One principal supplied by the host or by the isolated worker runtime.
/// Worker-only resources have no default implementation in an embedding.
pub(crate) trait Scope {
    fn active(&self) -> bool;
    fn allows(&self, api: &str, major: u16, operation: &str) -> bool;
    fn services(&self) -> Result<&dyn Services, Error>;

    fn local_calls(&self) -> bool {
        false
    }
    fn file(&self, _alias: &str) -> Result<Vec<u8>, Error> {
        Err(Error::Denied)
    }
    fn state(&self) -> Result<&dyn StateStore, Error> {
        Err(Error::Denied)
    }
}

pub(crate) struct Image {
    pub(crate) descriptor: Descriptor,
    table: Table,
    _resident: Box<dyn std::any::Any>,
}

impl Image {
    /// SAFETY: the caller vouches for the v1 C ABI and pins the table,
    /// descriptor and callback code with `resident` until the final close.
    pub(crate) unsafe fn query(
        query: ffi::Query,
        resident: impl std::any::Any,
    ) -> Result<Self, Error> {
        let mut table = Table::default();
        // SAFETY: query addresses the exported v1 factory on this resident
        // image. It receives the exact capacity of a fully initialized table.
        let status = unsafe { query(ffi::ABI, size_of::<Table>(), &mut table) };
        if status != ffi::OK
            || table.abi_version != ffi::ABI
            || table.struct_size as usize != size_of::<Table>()
            || table.invoke.is_none()
            || table.open.is_some() != table.close.is_some()
        {
            return Err(Error::IncompatibleVersion);
        }
        // SAFETY: the ABI requires static storage. Parse an owned copy before
        // running any instance callbacks and before releasing the library.
        let bytes = unsafe { table.descriptor.bytes(24 * 1024)? };
        let descriptor: Descriptor =
            serde_json::from_slice(bytes).map_err(|_| Error::InvalidContract)?;
        descriptor.validate()?;
        if matches!(
            descriptor.id.as_str(),
            UNIT | EVENTS | HOOKS | WORKER_INTERFACE
        ) {
            return Err(Error::InvalidContract);
        }
        Ok(Self {
            descriptor,
            table,
            _resident: Box::new(resident),
        })
    }

    fn open(self) -> Result<Instance, Error> {
        let mut context = std::ptr::null_mut();
        if let Some(open) = self.table.open {
            // SAFETY: the matching close remains resident and owns exactly one
            // successful instance. A failed open must clean up its own state.
            if unsafe { open(&mut context) } != ffi::OK {
                return Err(Error::ProviderFailed);
            }
        }
        Ok(Instance {
            image: self,
            context,
            busy: Cell::new(false),
        })
    }
}

struct Instance {
    image: Image,
    context: *mut c_void,
    busy: Cell<bool>,
}

impl Drop for Instance {
    fn drop(&mut self) {
        if let Some(close) = self.image.table.close {
            // SAFETY: the instance was initialized once. Its image is live and
            // there are no calls outstanding on this serialized worker.
            unsafe { close(self.context) };
        }
    }
}

impl Instance {
    fn call(&self, operation: &str, input: &str, log: &Logger) -> Result<Reply, Error> {
        if self.busy.replace(true) {
            return Err(Error::Busy);
        }
        struct Release<'a>(&'a Cell<bool>);
        impl Drop for Release<'_> {
            fn drop(&mut self) {
                self.0.set(false);
            }
        }
        let _release = Release(&self.busy);
        check_json(input)?;
        let mut bytes = vec![0; MAX_PAYLOAD];
        let mut output = Buffer::new(&mut bytes);
        let mut outcome = Outcome::pending();
        let invoke = self.image.table.invoke.ok_or(Error::InvalidContract)?;
        // SAFETY: inputs, table, context and disjoint writable outputs live
        // through this synchronous invocation. Only the fixed local vector
        // supplies reply bytes, even if a plugin rewrites its buffer header.
        let status = unsafe {
            invoke(
                self.context,
                &services::HOST,
                Bytes::view(operation.as_bytes()),
                Bytes::view(input.as_bytes()),
                &mut output,
                &mut outcome,
            )
        };
        let result = if status == ffi::OK {
            if output.size > bytes.len() {
                return Err(Error::LimitExceeded);
            }
            if output.data != bytes.as_mut_ptr() || output.capacity != bytes.len() {
                return Err(Error::InvalidContract);
            }
            bytes.truncate(output.size);
            let value = String::from_utf8(bytes).map_err(|_| Error::InvalidPayload)?;
            check_json(&value)?;
            Ok(value)
        } else {
            Err(Error::ProviderFailed)
        };
        let decision = outcome.checked(result.is_ok(), log)?;
        Ok(Completion { result, decision })
    }
}

pub fn check_json(value: &str) -> Result<(), Error> {
    if value.len() > MAX_PAYLOAD {
        return Err(Error::LimitExceeded);
    }
    serde_json::from_str::<serde_json::Value>(value)
        .map(|_| ())
        .map_err(|_| Error::InvalidPayload)
}

struct Routes {
    descriptor: Descriptor,
    indices: BTreeMap<String, (usize, usize)>,
}

impl Routes {
    fn new(images: &[Image]) -> Result<Self, Error> {
        let apis = images
            .iter()
            .map(|image| &image.descriptor)
            .collect::<Vec<_>>();
        let descriptor = unit_key::descriptor(&apis)?;
        let routes = images.iter().enumerate().flat_map(|(index, image)| {
            (0..image.descriptor.operations.len()).map(move |method| (index, method))
        });
        let indices = descriptor.operations.iter().cloned().zip(routes).collect();
        Ok(Self {
            descriptor,
            indices,
        })
    }
}

pub struct Unit {
    members: Vec<Instance>,
    routes: Routes,
    pub(crate) scope: Box<dyn Scope>,
    budget: Cell<u16>,
    logger: Logger,
}

// Service functions accept no caller ID or plugin-supplied session pointer.
// Only the thread inside a scoped invocation has a current unit. Local calls
// keep this guard, service scope, budget and host-bound principal unchanged.
thread_local! {
    static CURRENT: RefCell<Option<Rc<Unit>>> = const { RefCell::new(None) };
}

impl Unit {
    pub(crate) fn open(
        images: Vec<Image>,
        scope: impl Scope + 'static,
        logger: Logger,
    ) -> Result<Rc<Self>, Error> {
        // Check the complete set for incompatible tables and ambiguous routes
        // before opening instances. Rust drops earlier opens on partial failure.
        let routes = Routes::new(&images)?;
        let members = images
            .into_iter()
            .map(Image::open)
            .collect::<Result<_, _>>()?;
        Ok(Rc::new(Self {
            members,
            routes,
            scope: Box::new(scope),
            budget: Cell::new(0),
            logger,
        }))
    }

    pub fn descriptor(&self) -> &Descriptor {
        &self.routes.descriptor
    }

    pub fn dispatch(
        self: &Rc<Self>,
        request: Invocation,
        decision: &mut Decision,
    ) -> Result<String, Error> {
        let report = self
            .enter(&request)
            .unwrap_or_else(|error| self.failure(error));
        *decision = report.decision;
        report.result
    }

    fn failure(&self, error: Error) -> Reply {
        let reason = match error {
            Error::InvalidContract => {
                "The native provider returned an invalid decision or reply buffer"
            }
            other => other.reason(),
        };
        let warning = Warning::new(
            "Could not confirm the peer operation",
            reason,
            "The caller receives no result. A dispatched call may already have taken effect.",
        )
        .for_operation("peer.invoke", FailureAction::FailOperation);
        Completion {
            result: Err(error),
            decision: Decision::explained(&self.logger, warning),
        }
    }

    fn enter(self: &Rc<Self>, request: &Invocation) -> Result<Reply, Error> {
        let &(index, method) = self
            .routes
            .indices
            .get(&request.operation)
            .ok_or(Error::UnknownOperation)?;
        if !self.scope.active() || CURRENT.with_borrow(Option::is_some) {
            return Err(Error::Denied);
        }
        struct Reset;
        impl Drop for Reset {
            fn drop(&mut self) {
                CURRENT.take();
            }
        }
        let _reset = Reset;
        CURRENT.set(Some(self.clone()));
        self.budget.set(CALLBACK_BUDGET);
        let member = &self.members[index];
        let reply = member.call(
            &member.image.descriptor.operations[method],
            &request.payload,
            &self.logger,
        )?;
        self.scope.active().then_some(reply).ok_or(Error::Denied)
    }

    pub fn current() -> Result<Rc<Self>, Error> {
        let active = CURRENT.with_borrow(Clone::clone).ok_or(Error::Denied)?;
        if !active.scope.active() {
            return Err(Error::Denied);
        }
        let remaining = active
            .budget
            .get()
            .checked_sub(1)
            .ok_or(Error::LimitExceeded)?;
        active.budget.set(remaining);
        Ok(active)
    }

    fn member(&self, req: &Requirement, operation: &str) -> Result<Option<&Instance>, Error> {
        // This allowlist applies to both local calls and the scoped host
        // service connection. A separate host check still owns live authority.
        if !self.scope.allows(&req.id, req.major, operation) {
            return Err(Error::Denied);
        }
        if !self.scope.local_calls() {
            return Ok(None);
        }
        let Some(member) = self.members.iter().find(|item| {
            let api = &item.image.descriptor;
            api.id == req.id && api.major == req.major
        }) else {
            return Ok(None);
        };
        let descriptor = &member.image.descriptor;
        if descriptor.minor < req.min_minor {
            return Err(Error::IncompatibleVersion);
        }
        if !descriptor.operations.iter().any(|op| op == operation) {
            return Err(Error::UnknownOperation);
        }
        Ok(Some(member))
    }

    pub fn local_minor(&self, req: &Requirement, operation: &str) -> Result<Option<u16>, Error> {
        Ok(self
            .member(req, operation)?
            .map(|member| member.image.descriptor.minor))
    }

    pub fn local_call(
        &self,
        req: &Requirement,
        operation: &str,
        payload: &str,
    ) -> Result<Option<Reply>, Error> {
        let Some(member) = self.member(req, operation)? else {
            return Ok(None);
        };
        match member.call(operation, payload, &self.logger) {
            Ok(report) => Ok(Some(report)),
            Err(Error::Busy) => Err(Error::Busy),
            // As in worker::publish, a dispatched provider failure keeps
            // its explanation and returns a single provider error code.
            Err(error) => {
                let mut report = self.failure(error);
                report.result = Err(Error::ProviderFailed);
                Ok(Some(report))
            }
        }
    }
}
