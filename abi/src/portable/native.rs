//! Native trust comes from an embedding host registration. An operation can
//! select an approved slot but cannot supply executable bytes, a pointer or
//! a path. Both the library and the factory owner outlive plugin destruction.
use super::*;
use std::{
    mem,
    path::Path,
    ptr, slice, str,
    sync::atomic::{AtomicPtr, Ordering},
};

pub(crate) fn with_library<T>(
    name: &str,
    call: impl FnOnce(vs::TrustedLibrary<'_>) -> T,
) -> Result<(T, Resource)> {
    let owner = resource(name, "portable.library")?;
    if owner.len() == 0 || owner.len() > isize::MAX as usize {
        return Err(Error::invalid(
            "Expected a portable library path registration",
        ));
    }
    // SAFETY: this kind pins one readable, immutable UTF-8 byte allocation.
    // No unbounded C string scan or dereference of caller payload values.
    let bytes = unsafe {
        slice::from_raw_parts(
            ptr::with_exposed_provenance::<u8>(owner.address().get()),
            owner.len(),
        )
    };
    let path = Path::new(
        str::from_utf8(bytes).map_err(|_| Error::invalid("Invalid library path encoding"))?,
    );
    if !path.is_absolute() || bytes.contains(&0) {
        return Err(Error::invalid(
            "Expected an approved absolute library path without NUL",
        ));
    }
    // SAFETY: registration also attests to the image, dependencies, ABI and
    // protection against substitution. These checks alone cannot grant trust.
    let library = unsafe { vs::TrustedLibrary::new(path) };
    Ok((call(library), owner))
}

fn factory(name: &str) -> Result<(vs::Factory, Resource)> {
    let owner = resource(name, "portable.factory")?;
    let slot = ptr::with_exposed_provenance::<ffi::vs_entry_fn>(owner.address().get());
    if owner.len() != mem::size_of::<ffi::vs_entry_fn>() || !slot.is_aligned() {
        return Err(Error::invalid("Expected one aligned portable factory slot"));
    }
    // SAFETY: this registration refers to immutable, initialized vs_entry_fn
    // storage and attests to the function's ABI and lifetime if non-null.
    let factory =
        unsafe { slot.read() }.ok_or_else(|| Error::invalid("Missing portable factory"))?;
    Ok((factory, owner))
}

fn attach_table(name: &str) -> Result<(std::result::Result<vs::Host, vs::Error>, Resource)> {
    let owner = resource(name, "portable.table")?;
    type Slot = AtomicPtr<ffi::vs_plugin>;
    let slot = ptr::with_exposed_provenance_mut::<*mut ffi::vs_plugin>(owner.address().get());
    if owner.len() != mem::size_of::<Slot>() || !slot.cast::<Slot>().is_aligned() {
        return Err(Error::invalid(
            "Expected a writable portable table pointer slot",
        ));
    }
    // SAFETY: portable.table pins writable, pointer-sized storage, aligned
    // for atomic access. The owner does not access or replace the slot while
    // registered. Even two endpoints bound to the same slot can claim it once.
    let slot = unsafe { Slot::from_ptr(slot) };
    let table = slot.swap(ptr::null_mut(), Ordering::AcqRel);
    if table.is_null() {
        return Err(Error::invalid(
            "The portable table has no transferable instance",
        ));
    }
    // SAFETY: a non-null registration attests to an initialized v1 table
    // with a unique context, valid callbacks and code pinned through destroy.
    let result = unsafe { vs::Host::attach_table(table) };
    if result.is_err() {
        // vs_attach transfers ownership only on success.
        slot.store(table, Ordering::Release);
    }
    Ok((result, owner))
}

pub(super) struct Instance {
    // Drop order matters when an endpoint is destroyed during unwinding.
    pub host: vs::Host,
    _owner: Option<Resource>,
}

#[derive(Serialize)]
pub(super) struct Capabilities {
    prepare: bool,
    event: bool,
    invoke: bool,
    observe: bool,
}

impl From<vs::Capabilities> for Capabilities {
    fn from(value: vs::Capabilities) -> Self {
        Self {
            prepare: value.prepare(),
            event: value.event(),
            invoke: value.invoke(),
            observe: value.observe(),
        }
    }
}

#[derive(Serialize)]
struct Startup {
    result: Decision<Capabilities>,
    rollback: Option<Cause>,
}

impl Portable {
    pub(super) fn start(&mut self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        if self.instance.is_some() || self.retired {
            return Err(Error::invalid("Expected a fresh portable endpoint"));
        }
        let mut rollback = None;
        let warning = |diagnostic| rollback = Some(diagnostic);
        let (result, owner) = match method {
            "attach" => {
                empty(input)?;
                let peer = self.peer.clone().ok_or_else(Error::unsupported)?;
                let result = if self.config.observe.is_empty() {
                    vs::Host::attach(Attached::<false>(peer))
                } else {
                    vs::Host::attach(Attached::<true>(peer))
                };
                (result, None)
            }
            "attach_table" => {
                let (result, owner) = attach_table(&parse::<String>(input)?)?;
                (result, Some(owner))
            }
            "create" => {
                let (factory, owner) = factory(&parse::<String>(input)?)?;
                // SAFETY: portable.factory requires a trusted v1 factory. Keep
                // the owning registration pinned even if its slot is unbound.
                let result = unsafe { vs::Host::create_with(factory, warning) };
                (result, Some(owner))
            }
            "load" => {
                let (result, owner) = with_library(&parse::<String>(input)?, |library| {
                    vs::Host::load_trusted_with(library, warning)
                })?;
                (result, Some(owner))
            }
            _ => return Err(Error::unsupported()),
        };
        let result = result.map(|host| {
            let capabilities = Capabilities::from(host.capabilities());
            self.instance = Some(Instance {
                host,
                _owner: owner,
            });
            vs::Completion::fulfilled(capabilities)
        });
        report(&self.logger, "portable.start", &result);
        if let Some(d) = &rollback {
            warn(&self.logger, "portable.rollback", FailureAction::Degrade, d);
        }
        json(Startup {
            result: result.into(),
            rollback: rollback.map(Cause::from),
        })
    }

    pub(super) fn retire(&mut self) -> Result<vs::Reply<()>> {
        let instance = self.instance.take().ok_or_else(Error::unsupported)?;
        self.retired = true;
        let reply = instance.host.close();
        report(&self.logger, "portable.close", &reply);
        Ok(reply)
    }
}

impl Drop for Portable {
    fn drop(&mut self) {
        if self.instance.is_some() {
            let _ = self.retire();
        }
    }
}
