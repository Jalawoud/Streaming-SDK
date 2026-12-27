//! Claims can outlive the scope's cleanup hooks, but never the endpoint.
//! A claim dropped without confirmation leaves the underlying SDK fence active.
use super::*;
use host::lifecycle::{self, CleanupResult, ResourceClaim};

#[derive(Default)]
pub(super) struct Pins {
    owners: HashMap<String, Resource>,
    claims: HashMap<String, ResourceClaim>,
}

impl Release {
    fn failure(self) -> CleanupFailure {
        let mut failure = CleanupFailure::new(self.reason);
        if let Some(id) = self.audit_id {
            failure = failure.with_audit_id(id);
        }
        failure
    }
}

impl Reuse {
    pub(super) fn checked(self) -> Result<ResourceReuse> {
        Ok(match self {
            Self::Independent => ResourceReuse::Independent,
            Self::Shared(key) => {
                label(&key)?;
                ResourceReuse::Shared(key)
            }
            Self::AfterRelease(key) => {
                label(&key)?;
                ResourceReuse::AfterRelease(key)
            }
        })
    }
}

const WARNING: &str = "Provider cleanup failed";
const EFFECT: &str = "The host continues teardown and may start another provider.";

impl Diagnostics {
    pub(super) fn cleanup(
        &self,
        input: &[u8],
    ) -> Result<impl FnOnce() -> CleanupResult + 'static + use<>> {
        let peer = self.peer()?;
        let name: String = parse(input)?;
        label(&name)?;
        let message = json(name)?;
        Ok(move || {
            let reply = peer
                .invoke("diagnostics.cleanup", &message)
                .map_err(|_| CleanupFailure::new("Cleanup callback failed"))?;
            let failure: Option<Release> = parse(&reply)
                .map_err(|_| CleanupFailure::new("Cleanup callback returned a malformed result"))?;
            match failure {
                Some(failure) => Err(failure.failure()),
                None => Ok(()),
            }
        })
    }

    pub(super) fn finish(&mut self, input: Option<&[u8]>) -> Result<Vec<u8>> {
        let hook = if let Some(data) = input {
            self.scope()?;
            Some(self.cleanup(data)?)
        } else {
            None
        };
        if let Some(mut scope) = self.scope.take() {
            if let Some(hook) = hook {
                scope.finish_with(hook)
            } else {
                scope.finish()
            }
            for owner in self.pins.owners.drain().map(|(_, owner)| owner) {
                scope.drop_owner(owner);
            }
            self.helpers.clear();
            drop(scope);
        }
        self.state()
    }

    pub(super) fn lifetime(&mut self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        match method {
            "lifecycle.claim" => {
                let (name, reuse): (String, Reuse) = parse(input)?;
                label(&name)?;
                if self.scope()?.context().cancellation().is_cancelled()
                    || self.pins.claims.contains_key(&name)
                {
                    return Err(Error::failed("retiring provider or duplicate claim name"));
                }
                let claim = reuse
                    .checked()?
                    .claim(&self.logger)
                    .map_err(Error::failed)?;
                self.pins.claims.insert(name, claim);
            }
            "lifecycle.confirm_release" => {
                let name: String = parse(input)?;
                self.pins
                    .claims
                    .remove(&name)
                    .ok_or_else(|| Error::invalid("missing claim"))?
                    .confirm_release();
            }
            "lifecycle.pin_owner" => {
                let name: String = parse(input)?;
                if self.scope()?.context().cancellation().is_cancelled()
                    || self.pins.owners.contains_key(&name)
                {
                    return Err(Error::failed("retiring provider or duplicate owner name"));
                }
                let owner = resource(&name, "provider.owner")?;
                self.pins.owners.insert(name, owner);
            }
            "lifecycle.drop_owner" => {
                let key: String = parse(input)?;
                let scope = self
                    .scope
                    .as_ref()
                    .ok_or_else(|| Error::failed("provider has finished"))?;
                let owner = self
                    .pins
                    .owners
                    .remove(&key)
                    .ok_or_else(|| Error::invalid("missing pinned owner"))?;
                scope.drop_owner(owner);
            }
            "lifecycle.warn" => {
                let failure = parse::<Release>(input)?.failure();
                failure.warn(&self.logger, WARNING, EFFECT);
                return json(json!({"reason":failure.reason(),"audit_id":failure.audit_id()}));
            }
            "lifecycle.warn_within" => {
                let (reason, budget): (String, u64) = parse(input)?;
                lifecycle::warn_within(
                    &self.logger,
                    reason,
                    WARNING,
                    EFFECT,
                    Duration::from_nanos(budget),
                );
            }
            _ => return Err(Error::unsupported()),
        }
        json(())
    }
}

impl Drop for Diagnostics {
    fn drop(&mut self) {
        let _ = self.finish(None);
    }
}
