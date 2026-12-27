//! State-worker services are scoped to the SDK's actual ProviderContext.
//! They cannot create an independent scope or outlive the worker callback.
use super::*;
use host::{
    lifecycle::{CleanupFailure, Helper, ProviderContext, ResourceReuse},
    logging::Diagnostic,
};
use std::{collections::BTreeMap, num::NonZeroUsize};

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Claim {
    Independent,
    Shared(String),
    AfterRelease(String),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Release {
    reason: String,
    audit_id: Option<u64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct HelperSpec {
    name: String,
    capacity: NonZeroUsize,
}

struct Services<'a> {
    context: &'a ProviderContext,
    peer: &'a Peer,
    helpers: BTreeMap<String, Helper<Vec<u8>>>,
}

fn name(s: String) -> Result<String> {
    if host::launch::identifier(&s) {
        Ok(s)
    } else {
        Err(Error::invalid("invalid worker identifier"))
    }
}

impl Services<'_> {
    fn serve(&mut self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        match method {
            "worker.cancelled" => return json(self.context.cancellation().is_cancelled()),
            "worker.reserve" => {
                let resource = match parse(input)? {
                    Claim::Independent => ResourceReuse::Independent,
                    Claim::Shared(id) => ResourceReuse::Shared(name(id)?),
                    Claim::AfterRelease(id) => ResourceReuse::AfterRelease(name(id)?),
                };
                self.context.reserve(resource).map_err(Error::failed)?;
            }
            "worker.log" => {
                let log = self.context.logger();
                match parse(input)? {
                    Diagnostic::Warning(event) => log.record_warning(event),
                    Diagnostic::Failure(event) => log.record(event),
                    Diagnostic::Log(event) => log.record_log(event),
                }?;
            }
            "worker.defer_cleanup" => {
                let label = json(name(parse(input)?)?)?;
                let peer = self.peer.clone();
                self.context.defer_cleanup(move || {
                    let result = peer
                        .invoke("worker.cleanup", &label)
                        .and_then(|reply| parse::<Option<Release>>(&reply))
                        .map_err(|_| CleanupFailure::new("Worker cleanup callback failed"))?;
                    if let Some(Release { reason, audit_id }) = result {
                        let mut failure = CleanupFailure::new(reason);
                        if let Some(id) = audit_id {
                            failure = failure.with_audit_id(id)
                        }
                        return Err(failure);
                    }
                    Ok(())
                });
            }
            "worker.spawn_helper" => {
                let spec: HelperSpec = parse(input)?;
                let id = name(spec.name)?;
                if spec.capacity.get() > 1024
                    || self.helpers.len() >= 16
                    || self.helpers.contains_key(&id)
                {
                    return Err(Error::invalid(
                        "invalid helper capacity, count or duplicate name",
                    ));
                }
                let peer = self.peer.clone();
                let method = format!("worker.work.{id}");
                let logger = self.context.logger().clone();
                let helper =
                    self.context
                        .spawn_helper(spec.capacity, move |job: Vec<u8>, cancel| {
                            if !cancel.is_cancelled()
                                && peer
                                    .invoke_scoped(&method, &job, |service, _| match service {
                                        "worker.cancelled" => json(cancel.is_cancelled()),
                                        _ => Err(Error::unsupported()),
                                    })
                                    .is_err()
                            {
                                let _ = logger.log_warning(
                                    "Worker helper failed",
                                    "The callback returned an error",
                                    "This job was discarded.",
                                );
                            }
                        })?;
                self.helpers.insert(id, helper);
            }
            _ => {
                let id = method
                    .strip_prefix("worker.send.")
                    .ok_or_else(Error::unsupported)?;
                let helper = self
                    .helpers
                    .get(id)
                    .ok_or_else(|| Error::invalid("unknown helper"))?;
                helper.try_send(input.to_vec()).map_err(Error::failed)?;
            }
        }
        json(())
    }
}

pub(crate) fn run(peer: &Peer, input: &[u8], context: &ProviderContext) -> Result<Vec<u8>> {
    run_named(peer, "worker.run", input, context)
}

pub(crate) fn run_named(
    peer: &Peer,
    method: &str,
    input: &[u8],
    context: &ProviderContext,
) -> Result<Vec<u8>> {
    run_with_views(peer, method, input, context, &[])
}

/// Compose worker services with a synchronous continuation on the same
/// provider. Each callback receives its own bounded helper namespace.
pub(crate) fn services<'a>(
    peer: &'a Peer,
    context: &'a ProviderContext,
) -> impl FnMut(&str, &[u8]) -> Result<Vec<u8>> + 'a {
    let mut scope = Services {
        context,
        peer,
        helpers: BTreeMap::new(),
    };
    move |service, data| scope.serve(service, data)
}

pub(crate) fn run_with_views(
    peer: &Peer,
    method: &str,
    input: &[u8],
    context: &ProviderContext,
    views: &[View<'_>],
) -> Result<Vec<u8>> {
    let mut serve = services(peer, context);
    peer.invoke_with(method, input, views, |service, data| {
        let service = match service {
            "cancelled" if method == "worker.initialize" => "worker.cancelled",
            "operation.cancelled" if method.starts_with("operation.") && data.is_empty() => {
                "worker.cancelled"
            }
            _ => service,
        };
        serve(service, data)
    })
}
