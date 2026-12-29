//! Optional embedding of an explicitly trusted C peer on a host-owned
//! provider thread. This crate never loads an image. The standalone worker
//! executable remains the only adapter for isolated, untrusted installations.
//!
//! Enable `trusted-embedding` and disable default features in the embedding.
//! Use a separate host registration and scoped service connection for every
//! provider. Native callbacks have the host process's full OS authority.
//! Operation filters constrain the SDK callbacks only.
#![cfg(feature = "trusted-embedding")]

mod ffi;
mod services;
mod unit;

pub use ffi::{Query as PeerQuery, Table as PeerTable};
use serde_json::value::RawValue;
use std::{any::Any, sync::Arc};
use streaming_host_sdk::{
    interfaces::{
        Descriptor, InterfaceError as Error, MethodRef, Services,
        worker::{Invocation, Router},
    },
    lifecycle::{Cancellation, ProviderContext},
    privileges::{Level, Operation, Request, WORKER_INTERFACE},
};
use unit::{Image, Scope, Unit};

/// Validated, unopened v1 table and the host's residency guard. Construct
/// on the provider thread, after a separate full-trust decision.
pub struct TrustedTable(Image);

impl TrustedTable {
    /// Query a factory the embedding application already trusts. The adapter
    /// accepts no path and does not search for a symbol or read launch metadata.
    ///
    /// # Safety
    ///
    /// The factory, its dependencies and every returned function must obey
    /// `include/streaming_peer.h`, including lifetimes, pointer validity and
    /// the prohibition on unwinding. The host must have authenticated them
    /// for direct execution. Pass an owned image guard that keeps all code
    /// and static storage resident until dropped, or `()` for static code.
    pub unsafe fn query(factory: PeerQuery, resident: impl Any) -> Result<Self, Error> {
        // SAFETY: the caller supplies the trusted v1 factory and pins its code.
        unsafe { Image::query(factory, resident) }.map(Self)
    }
}

struct Embedded {
    services: Arc<dyn Services>,
    approved: Vec<Operation>,
    stop: Cancellation,
}

impl Scope for Embedded {
    fn active(&self) -> bool {
        !self.stop.is_cancelled()
    }

    fn allows(&self, api: &str, major: u16, operation: &str) -> bool {
        self.approved
            .binary_search_by(|item| {
                (item.interface.as_str(), item.major, item.operation.as_str())
                    .cmp(&(api, major, operation))
            })
            .is_ok()
    }

    fn services(&self) -> Result<&dyn Services, Error> {
        Ok(self.services.as_ref())
    }
}

/// Adapt one trusted table to an SDK router, for example inside
/// `SessionInterfaces::register_builtin`. Supply that registration's context
/// and service connection. Use the verified descriptor and only the inbound
/// entry names and outbound operations selected for this principal.
///
/// The returned thread-affine router owns the instance. Its callbacks check
/// cancellation and the local allowlist. The supplied services must enforce
/// the caller chain, resource scope, deadlines and revocation independently.
/// No worker channels, files or private state are provided. Discard this
/// router and its session routes on replacement or permission changes.
pub fn trusted_router(
    table: TrustedTable,
    expected: &Descriptor,
    entries: &[&str],
    approved: &[Operation],
    services: Arc<dyn Services>,
    context: &ProviderContext,
) -> Result<Router<'static>, Error> {
    let image = table.0;
    if image.descriptor != *expected {
        return Err(Error::InvalidContract);
    }
    if entries.len() > expected.operations.len()
        || entries
            .iter()
            .any(|name| !expected.operations.iter().any(|op| op == name))
        || approved
            .iter()
            .any(|grant| grant.interface == WORKER_INTERFACE)
        || context.cancellation().is_cancelled()
    {
        return Err(Error::Denied);
    }
    // Check the narrowed table, including duplicates, before opening C state.
    let selected = Descriptor {
        operations: entries.iter().map(|op| (*op).to_owned()).collect(),
        ..expected.clone()
    };
    selected.validate()?;
    let mut grants = Request {
        level: Level::Root,
        required: approved.to_vec(),
        optional: vec![],
    };
    grants.validate()?;
    grants.required.sort_unstable();
    let scope = Embedded {
        services,
        approved: grants.required,
        stop: context.cancellation(),
    };
    let provider = Unit::open(vec![image], scope, context.logger().clone())?;
    let api = provider.descriptor();
    let mut router = Router::new(&api.id, api.major, api.minor);
    if let Some(name) = &api.client_crate {
        router = router.with_client_crate(name);
    }
    for name in selected.operations {
        let method =
            MethodRef::<Box<RawValue>, Box<RawValue>>::new(&api.id, api.major, api.minor, &name);
        let operation = name.clone();
        let provider = provider.clone();
        router.add(method, move |caller, input, decision| {
            let request = Invocation {
                caller: caller.to_owned(),
                operation: operation.clone(),
                payload: input.get().to_owned(),
            };
            // Preserve the peer's exact JSON representation and disposition.
            let result = provider.dispatch(request, decision)?;
            RawValue::from_string(result).map_err(|_| Error::InvalidPayload)
        })?;
    }
    Ok(router)
}
