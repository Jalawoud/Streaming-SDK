//! Layouts in include/streaming_peer.h. No C pointer leaves this process.
use std::{
    ffi::{CStr, c_void},
    ptr, slice, str,
};
use streaming_host_sdk::{
    interfaces::{InterfaceError as Error, Requirement},
    logging::{FailureAction, Logger, Warning},
    outcome::Decision,
};

pub const ABI: u32 = 1;
pub const OK: i32 = 0;
pub const EMPTY: i32 = 1;

pub fn code(error: Error) -> i32 {
    match error {
        Error::Denied => 2,
        Error::MissingProvider => 3,
        Error::IncompatibleVersion => 4,
        Error::UnknownOperation => 5,
        Error::InvalidContract | Error::InvalidPayload => 6,
        Error::LimitExceeded => 7,
        Error::Busy => 8,
        Error::Unavailable => 9,
        Error::ProviderFailed => 10,
    }
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Bytes {
    pub data: *const u8,
    pub size: usize,
}

impl Bytes {
    pub fn view(bytes: &[u8]) -> Self {
        Self {
            data: bytes.as_ptr(),
            size: bytes.len(),
        }
    }

    /// Caller guarantees the C view is readable and immutable through this borrow.
    pub unsafe fn bytes(&self, limit: usize) -> Result<&[u8], Error> {
        if self.size > limit {
            return Err(Error::LimitExceeded);
        }
        if self.size == 0 {
            return Ok(&[]);
        }
        if self.data.is_null() {
            return Err(Error::InvalidPayload);
        }
        // SAFETY: the C caller owns a valid buffer for this callback.
        Ok(unsafe { slice::from_raw_parts(self.data, self.size) })
    }

    pub unsafe fn text(&self, limit: usize) -> Result<&str, Error> {
        // SAFETY: the caller supplies a view with the lifetime above.
        str::from_utf8(unsafe { self.bytes(limit)? }).map_err(|_| Error::InvalidPayload)
    }
}

#[repr(C)]
pub struct Buffer {
    pub data: *mut u8,
    pub capacity: usize,
    pub size: usize,
}

impl Buffer {
    pub fn new(bytes: &mut [u8]) -> Self {
        Self {
            data: bytes.as_mut_ptr(),
            capacity: bytes.len(),
            size: 0,
        }
    }

    /// The C caller supplies exclusive access to the output and its backing storage.
    pub unsafe fn prepare<'a>(out: *mut Self) -> Result<&'a mut Self, Error> {
        // SAFETY: initialized buffer structure per the C callback contract.
        let out = unsafe { out.as_mut() }.ok_or(Error::InvalidPayload)?;
        out.size = 0;
        if out.capacity != 0 && out.data.is_null() {
            return Err(Error::InvalidPayload);
        }
        Ok(out)
    }

    pub unsafe fn write(&mut self, value: &[u8]) -> Result<(), Error> {
        if value.len() > self.capacity {
            return Err(Error::LimitExceeded);
        }
        if !value.is_empty() {
            // SAFETY: the caller prepared a disjoint output buffer of this capacity.
            unsafe { ptr::copy_nonoverlapping(value.as_ptr(), self.data, value.len()) };
        }
        self.size = value.len();
        Ok(())
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Method {
    pub id: Bytes,
    pub operation: Bytes,
    pub major: u16,
    pub min_minor: u16,
}

impl Method {
    pub unsafe fn decode(&self) -> Result<(Requirement, &str), Error> {
        // SAFETY: immutable argument views through the active callback.
        let id = unsafe { self.id.text(128)? };
        let operation = unsafe { self.operation.text(128)? };
        let req = Requirement::new(id, self.major, self.min_minor);
        req.validate_call(operation, "")?;
        Ok((req, operation))
    }
}

#[repr(C)]
pub struct Outcome {
    pub action: u32,
    pub has_audit_id: u32,
    pub audit_id: u64,
    pub reason: [u8; 192],
    pub effect: [u8; 192],
}

impl Outcome {
    pub fn pending() -> Self {
        Self {
            action: 0,
            has_audit_id: 0,
            audit_id: 0,
            reason: [0; 192],
            effect: [0; 192],
        }
    }

    pub fn checked(&self, success: bool, log: &Logger) -> Result<Decision, Error> {
        let text = |bytes: &[u8; 192]| -> Result<String, Error> {
            let value = CStr::from_bytes_until_nul(bytes).map_err(|_| Error::InvalidContract)?;
            Ok(value
                .to_str()
                .map_err(|_| Error::InvalidContract)?
                .to_owned())
        };
        let reason = text(&self.reason)?;
        let effect = text(&self.effect)?;
        let action = match (success, self.action) {
            (true, 1)
                if self.has_audit_id == 0
                    && self.audit_id == 0
                    && reason.is_empty()
                    && effect.is_empty() =>
            {
                return Ok(Decision::fulfilled());
            }
            (true, 2) => FailureAction::UseFallback,
            (true, 3) => FailureAction::Degrade,
            (false, 4) => FailureAction::FailOperation,
            _ => return Err(Error::InvalidContract),
        };
        let mut warning = Warning::new("Peer operation changed", &reason, &effect)
            .for_operation("peer.invoke", action);
        match self.has_audit_id {
            0 if self.audit_id == 0 => {}
            1 => warning.audit_id = Some(self.audit_id),
            _ => return Err(Error::InvalidContract),
        }
        let decision = Decision::with_explanation(warning.clone());
        decision
            .check_result(success)
            .map_err(|_| Error::InvalidContract)?;
        // Preserve the explanation even when the diagnostic channel is full.
        let _ = log.record_warning(warning);
        Ok(decision)
    }
}

#[repr(C)]
pub struct Host {
    pub abi_version: u32,
    pub struct_size: u32,
    pub resolve: unsafe extern "C" fn(Method, *mut u16) -> i32,
    pub invoke: unsafe extern "C" fn(Method, Bytes, *mut Buffer, *mut Buffer) -> i32,
    pub publish: unsafe extern "C" fn(Bytes, Bytes, *mut u64) -> i32,
    pub read_event:
        unsafe extern "C" fn(Bytes, u32, *mut u64, *mut u64, *mut Buffer, *mut Buffer) -> i32,
    pub read_file: unsafe extern "C" fn(Bytes, *mut Buffer) -> i32,
    pub state_get: unsafe extern "C" fn(Bytes, *mut Buffer) -> i32,
    pub state_put: unsafe extern "C" fn(Bytes, Bytes) -> i32,
}

pub type Invoke =
    unsafe extern "C" fn(*mut c_void, *const Host, Bytes, Bytes, *mut Buffer, *mut Outcome) -> i32;

#[repr(C)]
#[derive(Default)]
/// Opaque output of the v1 peer factory. Layout is defined by `streaming_peer.h`.
pub struct Table {
    pub(crate) abi_version: u32,
    pub(crate) struct_size: u32,
    pub(crate) descriptor: Bytes,
    pub(crate) open: Option<unsafe extern "C" fn(*mut *mut c_void) -> i32>,
    pub(crate) invoke: Option<Invoke>,
    pub(crate) close: Option<unsafe extern "C" fn(*mut c_void)>,
}

/// A previously resolved `streaming_peer_query_v1` function.
pub type Query = unsafe extern "C" fn(u32, usize, *mut Table) -> i32;
