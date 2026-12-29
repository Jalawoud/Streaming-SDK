//! Synchronous table callbacks. The trusted host owns the channel,
//! chooses resources and enforces the active caller chain for each effect.
use crate::{
    ffi::{self, Buffer, Bytes, EMPTY, Host, Method, OK},
    unit::{Unit, check_json},
};
use serde_json::Value;
use std::panic::{AssertUnwindSafe, catch_unwind};
use streaming_host_sdk::{
    interfaces::{
        InterfaceError as Error, MAX_PAYLOAD, Requirement,
        extensions::{Cursor, EVENTS, MAJOR, MAX_EVENT, TopicRef},
    },
    state::{MAX_KEY_BYTES, MAX_VALUE_BYTES, StateError},
};

pub static HOST: Host = Host {
    abi_version: ffi::ABI,
    struct_size: size_of::<Host>() as u32,
    resolve,
    invoke,
    publish,
    read_event,
    read_file,
    state_get,
    state_put,
};

fn status(run: impl FnOnce(&Unit) -> Result<i32, Error>) -> i32 {
    catch_unwind(AssertUnwindSafe(|| run(Unit::current()?.as_ref())))
        .unwrap_or(Err(Error::ProviderFailed))
        .unwrap_or_else(ffi::code)
}

pub(crate) fn state_error(error: StateError) -> Error {
    match error {
        StateError::InvalidKey | StateError::InvalidValue => Error::InvalidPayload,
        StateError::LimitExceeded => Error::LimitExceeded,
        StateError::Conflict => Error::Busy,
        StateError::Unavailable => Error::Unavailable,
    }
}

unsafe extern "C" fn resolve(method: Method, minor: *mut u16) -> i32 {
    status(|unit| {
        if minor.is_null() {
            return Err(Error::InvalidPayload);
        }
        // SAFETY: the caller supplies immutable bounded names and disjoint
        // output storage through this callback.
        let (req, op) = unsafe { method.decode()? };
        let version = match unit.local_minor(&req, op)? {
            Some(version) => version,
            None => {
                let descriptor = unit.scope.services()?.resolve(&req)?;
                descriptor.validate()?;
                if descriptor.id != req.id
                    || descriptor.major != req.major
                    || descriptor.minor < req.min_minor
                {
                    return Err(Error::IncompatibleVersion);
                }
                if !descriptor.operations.iter().any(|name| name == op) {
                    return Err(Error::UnknownOperation);
                }
                descriptor.minor
            }
        };
        // SAFETY: checked output is live per the ABI.
        unsafe { minor.write(version) };
        Ok(OK)
    })
}

unsafe extern "C" fn invoke(
    method: Method,
    json: Bytes,
    reply: *mut Buffer,
    report: *mut Buffer,
) -> i32 {
    status(|unit| {
        // SAFETY: arguments are valid and outputs disjoint for this callback.
        let (req, op) = unsafe { method.decode()? };
        let input = unsafe { json.text(MAX_PAYLOAD)? };
        let reply = unsafe { Buffer::prepare(reply)? };
        let report = if report.is_null() {
            None
        } else {
            Some(unsafe { Buffer::prepare(report)? })
        };
        check_json(input)?;
        let result = match unit.local_call(&req, op, input)? {
            Some(result) => result,
            None => unit.scope.services()?.invoke_reported(&req, op, input)?,
        };
        result
            .decision
            .check_result(result.result.is_ok())
            .map_err(|_| Error::InvalidContract)?;
        if let Some(report) = report {
            let decision =
                serde_json::to_vec(&result.decision).map_err(|_| Error::InvalidPayload)?;
            // SAFETY: this is the caller's prepared diagnostic buffer.
            unsafe { report.write(&decision)? };
        }
        let payload = result.result?;
        check_json(&payload)?;
        // SAFETY: only the prepared output receives the validated JSON bytes.
        unsafe { reply.write(payload.as_bytes())? };
        Ok(OK)
    })
}

fn topic<'a>(unit: &Unit, verb: &str, name: &'a str) -> Result<TopicRef<'a, Value>, Error> {
    Requirement::new(name, 1, 0).validate()?;
    if !unit.scope.allows(EVENTS, MAJOR, &format!("{verb}.{name}")) {
        return Err(Error::Denied);
    }
    Ok(TopicRef::new(name))
}

unsafe extern "C" fn publish(name: Bytes, json: Bytes, sequence: *mut u64) -> i32 {
    status(|unit| {
        if sequence.is_null() {
            return Err(Error::InvalidPayload);
        }
        // SAFETY: the views remain valid for this call. Parse before forwarding.
        let topic = topic(unit, "publish", unsafe { name.text(128)? })?;
        let value = serde_json::from_slice(unsafe { json.bytes(MAX_EVENT)? })
            .map_err(|_| Error::InvalidPayload)?;
        let assigned = topic.publish(unit.scope.services()?, &value)?;
        // SAFETY: the caller supplies a writable sequence output.
        unsafe { sequence.write(assigned) };
        Ok(OK)
    })
}

unsafe extern "C" fn read_event(
    name: Bytes,
    mode: u32,
    cursor: *mut u64,
    missed: *mut u64,
    json: *mut Buffer,
    publisher: *mut Buffer,
) -> i32 {
    status(|unit| {
        if !matches!(mode, 0 | 1) || cursor.is_null() || missed.is_null() {
            return Err(Error::InvalidPayload);
        }
        // SAFETY: the caller supplies disjoint, live storage. Only NEXT
        // consumes an initialized cursor. The publisher output is optional.
        let topic = topic(unit, "read", unsafe { name.text(128)? })?;
        let json = unsafe { Buffer::prepare(json)? };
        let publisher = if publisher.is_null() {
            None
        } else {
            Some(unsafe { Buffer::prepare(publisher)? })
        };
        let (event, skipped) = if mode == 0 {
            let Some(event) = topic.latest(unit.scope.services()?)? else {
                return Ok(EMPTY);
            };
            (event, 0)
        } else {
            let mut position = Cursor::after(unsafe { cursor.read() });
            let delivery = topic.next(unit.scope.services()?, &mut position);
            // Preserve SDK progress even when a retained payload fails decoding.
            if delivery.is_err() {
                unsafe { cursor.write(position.sequence()) };
            }
            let Some(delivery) = delivery? else {
                return Ok(EMPTY);
            };
            (delivery.event, delivery.missed)
        };
        let bytes = serde_json::to_vec(&event.payload).map_err(|_| Error::InvalidPayload)?;
        if bytes.len() > MAX_EVENT {
            return Err(Error::LimitExceeded);
        }
        // SAFETY: these are the prepared exclusive outputs above. Commit the
        // cursor only after both buffers fit, allowing larger output storage.
        unsafe {
            if let Some(publisher) = publisher {
                publisher.write(event.publisher.as_bytes())?;
            }
            json.write(&bytes)?;
            cursor.write(event.sequence);
            missed.write(skipped);
        }
        Ok(OK)
    })
}

unsafe extern "C" fn read_file(alias: Bytes, output: *mut Buffer) -> i32 {
    status(|unit| {
        // SAFETY: C supplies a valid alias and writable output for this call.
        let name = unsafe { alias.text(64)? };
        let output = unsafe { Buffer::prepare(output)? };
        let data = unit.scope.file(name)?;
        unsafe { output.write(&data)? };
        Ok(OK)
    })
}

unsafe extern "C" fn state_get(key: Bytes, output: *mut Buffer) -> i32 {
    status(|unit| {
        // SAFETY: C supplies a valid key and writable output for this call.
        let key = unsafe { key.text(MAX_KEY_BYTES)? };
        let output = unsafe { Buffer::prepare(output)? };
        let Some(data) = unit.scope.state()?.get(key).map_err(state_error)? else {
            return Ok(EMPTY);
        };
        unsafe { output.write(&data)? };
        Ok(OK)
    })
}

unsafe extern "C" fn state_put(key: Bytes, value: Bytes) -> i32 {
    status(|unit| {
        // SAFETY: the immutable arguments are valid until this call returns.
        let key = unsafe { key.text(MAX_KEY_BYTES)? };
        let data = unsafe { value.bytes(MAX_VALUE_BYTES)? };
        unit.scope.state()?.put(key, data).map_err(state_error)?;
        Ok(OK)
    })
}
