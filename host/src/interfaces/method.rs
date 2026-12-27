//! A single declaration shared by callers, providers and hook participants.
use super::{DeferredId, InterfaceError, ReportedCall, Requirement, Services, call, call_reported};
use serde::{Serialize, de::DeserializeOwned};
use std::marker::PhantomData;

/// A typed operation. Put these constants in the client crate so the provider
/// and its callers agree on the name, minimum version and both payload types.
/// The declaration carries no authority. Each invocation needs a host grant.
pub type Method<I, O> = MethodRef<'static, I, O>;

/// A method whose identifiers may be borrowed from a runtime descriptor.
pub struct MethodRef<'a, I, O> {
    pub interface: &'a str,
    pub major: u16,
    pub min_minor: u16,
    pub operation: &'a str,
    types: PhantomData<fn(I) -> O>,
}

impl<'a, I, O> Copy for MethodRef<'a, I, O> {}
impl<'a, I, O> Clone for MethodRef<'a, I, O> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<'a, I, O> MethodRef<'a, I, O> {
    pub const fn new(interface: &'a str, major: u16, min_minor: u16, operation: &'a str) -> Self {
        Self {
            interface,
            major,
            min_minor,
            operation,
            types: PhantomData,
        }
    }

    pub fn requirement(self) -> Requirement {
        Requirement::new(self.interface, self.major, self.min_minor)
    }

    /// Check visibility without performing the operation. A later call can
    /// still fail (for example, if a provider becomes busy).
    pub fn available(self, services: &dyn Services) -> Result<bool, InterfaceError> {
        let requirement = self.requirement();
        requirement.validate_call(self.operation, "")?;
        let descriptor = services.resolve(&requirement)?;
        if descriptor.id != self.interface
            || descriptor.major != self.major
            || descriptor.minor < self.min_minor
        {
            return Err(InterfaceError::IncompatibleVersion);
        }
        Ok(descriptor.operations.iter().any(|op| op == self.operation))
    }
}

impl<'a, I: Serialize, O: DeserializeOwned> MethodRef<'a, I, O> {
    /// Submit during the handler. Send only the receipt to a background job.
    pub fn defer(self, services: &dyn Services, input: &I) -> Result<DeferredId, InterfaceError> {
        let payload = serde_json::to_string(input).map_err(|_| InterfaceError::InvalidPayload)?;
        let interface = self.requirement();
        interface.validate_call(self.operation, &payload)?;
        services.defer(&interface, self.operation, &payload)
    }

    /// Execute once after the initiating handler has returned successfully.
    /// The host rechecks the original caller and provider at dispatch.
    pub fn run_deferred(self, services: &dyn Services, id: DeferredId) -> ReportedCall<O> {
        super::decode_report(services.run_deferred(&self.requirement(), self.operation, id)?)
    }

    pub fn call(self, services: &dyn Services, input: &I) -> Result<O, InterfaceError> {
        call(services, &self.requirement(), self.operation, input)
    }

    pub fn call_reported(self, services: &dyn Services, input: &I) -> ReportedCall<O> {
        call_reported(services, &self.requirement(), self.operation, input)
    }
}
