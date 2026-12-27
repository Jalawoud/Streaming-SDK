use super::{Completion, Error, Outcome, Reply, Status, plugin};
use crate::{ffi::*, validate};
use std::ffi::{CStr, CString, c_void};
use std::fmt;
use std::ptr;
use std::slice;

/// A synchronous call on a versioned interface. Both endpoints should
/// check the interface, major, operation and current grants before dispatch.
#[derive(Clone, Copy, Eq, PartialEq)]
pub struct Request<'a> {
    pub interface_id: &'a str,
    pub major: u32,
    pub operation: &'a str,
    pub data: &'a [u8],
}

impl fmt::Debug for Request<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Request")
            .field("interface_id", &self.interface_id)
            .field("major", &self.major)
            .field("operation", &self.operation)
            .field("size", &self.data.len())
            .finish_non_exhaustive()
    }
}

impl<'a> Request<'a> {
    pub fn new(interface_id: &'a str, major: u32, operation: &'a str, data: &'a [u8]) -> Self {
        Self {
            interface_id,
            major,
            operation,
            data,
        }
    }

    fn validate(self) -> Result<(), Error> {
        if !validate::identifier(self.interface_id)
            || !validate::identifier(self.operation)
            || self.major == 0
        {
            return Err(Error::invalid(
                "Expected a valid interface, major version and operation",
            ));
        }
        Ok(())
    }
}

/// Scoped host methods. Capturing closures can bind identity and grants
/// without passing an application handle to the plugin.
pub trait Service {
    fn invoke(&self, request: Request<'_>, output: &mut [u8]) -> Reply<usize>;
}

impl<F> Service for F
where
    F: Fn(Request<'_>, &mut [u8]) -> Reply<usize>,
{
    fn invoke(&self, request: Request<'_>, output: &mut [u8]) -> Reply<usize> {
        self(request, output)
    }
}

/// Host capabilities borrowed during one prepare or event call.
///
/// ```compile_fail
/// use vibeshine_portable::bindings::Services;
/// fn retain(services: Services<'_>) -> Services<'static> { services }
/// ```
pub struct Services<'call>(pub(super) Option<&'call vs_services>);

impl Services<'_> {
    pub fn available(&self) -> bool {
        self.0.is_some_and(|table| table.invoke.is_some())
    }

    pub fn invoke(&self, request: Request<'_>, output: &mut [u8]) -> Reply<usize> {
        let Some((context, invoke)) = self.0.and_then(|t| Some((t.context, t.invoke?))) else {
            return Err(Error::new(
                Status::Unsupported,
                "The host supplied no service for this callback",
                "The operation was not dispatched",
            ));
        };
        send(request, output, |request, data, cap, written, outcome| {
            // SAFETY: the host supplied this callback and context for the
            // current call. send() keeps every argument live and disjoint.
            unsafe { invoke(context, request, data, cap, written, outcome) }
        })
    }
}

fn bounds(input: usize, output: usize) -> Result<(), Error> {
    if input > VS_MAX_BYTES || output > VS_MAX_BYTES {
        return Err(Error::new(
            Status::Limit,
            "Call buffers exceeded the ABI limit",
            "The operation was not dispatched",
        ));
    }
    Ok(())
}

pub(super) fn send(
    request: Request<'_>,
    output: &mut [u8],
    call: impl FnOnce(&vs_request, *mut u8, usize, &mut usize, &mut vs_outcome) -> vs_status,
) -> Reply<usize> {
    bounds(request.data.len(), output.len())?;
    request.validate()?;
    let interface =
        CString::new(request.interface_id).map_err(|_| Error::invalid("Invalid interface"))?;
    let operation =
        CString::new(request.operation).map_err(|_| Error::invalid("Invalid operation"))?;
    let raw = vs_request {
        interface_id: interface.as_ptr(),
        operation: operation.as_ptr(),
        major: request.major,
        data: request.data.as_ptr(),
        size: request.data.len(),
    };
    let mut result = vs_outcome::default();
    // A direct host service must acknowledge even a zero-byte reply.
    let mut written = usize::MAX;
    let status = call(
        &raw,
        output.as_mut_ptr(),
        output.len(),
        &mut written,
        &mut result,
    );
    let outcome = Outcome::decode(status, &result)?;
    if written > output.len() {
        return Err(Error::reply_violation(
            "The callee omitted the reply length or exceeded the supplied buffer",
            &result,
        ));
    }
    Ok(Completion {
        value: written,
        outcome,
    })
}

pub(super) fn with_table<T>(
    service: Option<&dyn Service>,
    call: impl FnOnce(*const vs_services) -> T,
) -> T {
    let Some(service) = service else {
        return call(ptr::null());
    };
    call(&vs_services {
        // Use the address of the fat pointer. It remains live on this stack
        // until all synchronous callbacks finish and no service may retain it.
        context: ptr::from_ref(&service).cast_mut().cast(),
        invoke: Some(invoke_service),
    })
}

unsafe extern "C" fn invoke_service(
    context: *mut c_void,
    request: *const vs_request,
    output: *mut u8,
    capacity: usize,
    written: *mut usize,
    outcome: *mut vs_outcome,
) -> vs_status {
    // SAFETY: with_table() supplies this exact &dyn Service until the call
    // returns, and v1 supplies valid, disjoint request and reply pointers.
    unsafe {
        receive(
            request,
            output,
            capacity,
            written,
            outcome,
            |request, output| {
                let service = &*context.cast::<&dyn Service>();
                service.invoke(request, output)
            },
        )
    }
}

/// The caller guarantees valid ABI inputs, disjoint writable outputs and
/// NUL-terminated identifiers for this callback only.
pub(super) unsafe fn receive(
    request: *const vs_request,
    output: *mut u8,
    capacity: usize,
    written: *mut usize,
    outcome: *mut vs_outcome,
    handle: impl FnOnce(Request<'_>, &mut [u8]) -> Reply<usize>,
) -> vs_status {
    // SAFETY: v1 inputs and output slots live until this function returns.
    unsafe {
        if !written.is_null() {
            written.write(0);
        }
        plugin::callback(
            outcome,
            || {
                let req = request
                    .as_ref()
                    .ok_or_else(|| Error::invalid("Missing request"))?;
                bounds(req.size, capacity)?;
                if written.is_null()
                    || req.interface_id.is_null()
                    || req.operation.is_null()
                    || (capacity > 0 && output.is_null())
                    || (req.size > 0 && req.data.is_null())
                {
                    return Err(Error::invalid("Missing call fields"));
                }
                let id = CStr::from_ptr(req.interface_id)
                    .to_str()
                    .map_err(|_| Error::invalid("Invalid interface"))?;
                let op = CStr::from_ptr(req.operation)
                    .to_str()
                    .map_err(|_| Error::invalid("Invalid operation"))?;
                let data = if req.size == 0 {
                    &[]
                } else {
                    slice::from_raw_parts(req.data, req.size)
                };
                let request = Request::new(id, req.major, op, data);
                request.validate()?;
                let buffer = if capacity == 0 {
                    &mut []
                } else {
                    // A native caller may supply uninitialized storage. A safe
                    // &mut [u8] must be fully initialized before plugin access.
                    output.write_bytes(0, capacity);
                    slice::from_raw_parts_mut(output, capacity)
                };
                handle(request, buffer)
            },
            |count| {
                if count > capacity {
                    return Err(Error::contract(
                        "The reported reply exceeds the supplied buffer",
                    ));
                }
                written.write(count);
                Ok(())
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bindings::Diagnostic;

    #[test]
    fn direct_service_must_acknowledge_even_an_empty_reply() {
        let request = Request::new("example.service", 1, "touch", &[]);
        for acknowledge in [false, true] {
            let changed = Outcome::Degraded(
                Diagnostic::new("Read only", "Skipped storage").with_audit_id(79),
            );
            let reply = send(request, &mut [], |_, _, _, written, outcome| {
                *outcome = changed.encode().unwrap();
                if acknowledge {
                    *written = 0;
                }
                VS_OK
            });
            if acknowledge {
                assert_eq!(
                    reply,
                    Ok(Completion {
                        value: 0,
                        outcome: changed
                    })
                );
            } else {
                let error = reply.unwrap_err();
                assert_eq!(error.status, Status::Contract);
                assert_eq!(error.diagnostic.audit_id, Some(79));
            }
        }
    }

    #[test]
    fn malformed_service_disposition_keeps_only_the_audit_receipt() {
        for action in [VS_PENDING, VS_FAILURE, VS_FALLBACK] {
            let reply = send(
                Request::new("example.service", 1, "read", &[]),
                &mut [],
                |_, _, _, written, outcome| {
                    *written = 0;
                    outcome.action = action;
                    outcome.has_audit_id = 1;
                    outcome.audit_id = 47;
                    VS_OK
                },
            );
            let error = reply.unwrap_err();
            assert_eq!(error.status, Status::Contract);
            assert_eq!(error.diagnostic.audit_id, Some(47));
        }
    }
}
