//! Common registration path for playback and standalone managers.
use crate::common::*;
use serde::Deserialize;
use streaming_client_plugins::Manager;
// SAFETY: callers select T exactly according to the documented C resource kind.
// The application must register a non-null function pointer variable of that type.
unsafe fn function<T: Copy>(pins: &mut Vec<Resource>, name: &str, kind: &str) -> Result<T> {
    let r = resource(name, kind)?;
    let p = std::ptr::with_exposed_provenance::<Option<T>>(r.address().get());
    if r.len() != size_of::<Option<T>>() || !p.is_aligned() {
        return Err(Error::invalid("invalid callback resource"));
    }
    let f = unsafe { p.read() }.ok_or_else(|| Error::invalid("null callback"))?;
    pins.push(r);
    Ok(f)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Register {
    binding: serde_json::Value,
    entry: String,
    feedback: Option<String>,
    configure: Option<String>,
}

pub(crate) fn register(
    manager: &mut Manager,
    registrations: &mut Vec<Resource>,
    method: &str,
    input: &[u8],
) -> Result<Vec<u8>> {
    let Register {
        binding,
        entry,
        feedback,
        configure,
    } = parse(input)?;
    let binding = binding.to_string();
    let mut pins = Vec::new();
    // SAFETY: the embedding host registers static SDK function pointers.
    // Successful registrations pin executable code through manager and session teardown.
    let result = unsafe {
        match method {
            "register.media" if configure.is_none() => {
                let get = function(&mut pins, &entry, "native.media.entry")?;
                if let Some(name) = feedback {
                    let poll = function(&mut pins, &name, "native.media.feedback")?;
                    manager.register_media_with_feedback(&binding, get, poll)
                } else {
                    manager.register_media(&binding, get)
                }
            }
            "register.pacing" if feedback.is_none() => {
                let get = function(&mut pins, &entry, "native.pacing.entry")?;
                let configure = configure
                    .as_deref()
                    .map(|name| function(&mut pins, name, "native.pacing.configure"))
                    .transpose()?;
                manager.register_pacing(&binding, get, configure)
            }
            _ => return Err(Error::invalid("unexpected callback for this registration")),
        }
    };
    result.map_err(Error::failed)?;
    registrations.extend(pins);
    json(())
}
