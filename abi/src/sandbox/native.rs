//! Native providers require independently authenticated bytes and a second,
//! local startup decision. Neither activation metadata nor a signature grants
//! unrestricted execution on its own.
use super::*;
use ::sandbox::Snapshot;
use security_sdk::{NativeApproval, Request};
use streaming_host_plugins::VerifiedModule;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Trust {
    publisher_pem: String,
    signature: Vec<u8>,
    #[serde(skip)]
    pub request: Option<Request>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Consent {
    approved: bool,
    scope: String,
    approval: NativeApproval,
}

impl Trust {
    pub fn validate(&self, policy: &Value, resources: &resources::Resources) -> Result<()> {
        let settings = &policy["sandbox"];
        if self.publisher_pem.is_empty()
            || self.publisher_pem.len() > 4096
            || self.signature.len() != 64
        {
            return Err(Error::invalid(
                "native launch requires a pinned publisher key and raw signature",
            ));
        }
        if !settings["scoped"].is_object()
            || settings["services"] != true
            || !settings["account"].is_null()
            || settings["state"] == true
            || settings["settings"] == true
            || ["files", "peers"]
                .iter()
                .any(|name| settings[*name].as_array().is_some_and(|a| !a.is_empty()))
            || !resources.operations().is_empty()
            || resources.file_check
        {
            return Err(Error::invalid(
                "native launch requires a scoped provider with no device or file bindings",
            ));
        }
        Ok(())
    }

    pub fn verify(
        &self,
        peer: &Peer,
        authority: &Supervisor,
        logger: &host::logging::Logger,
    ) -> Result<(Vec<u8>, host::lifecycle::ResourceReuse)> {
        let Snapshot::Native(approval) = authority.snapshot() else {
            return Err(Error::invalid("native approval required"));
        };
        let request = self
            .request
            .as_ref()
            .ok_or_else(|| Error::invalid("native request required"))?;
        let (_, id) = approval
            .owner()
            .rsplit_once(':')
            .ok_or_else(|| Error::invalid("missing native module ID"))?;
        let status = authority.status();
        let bytes = peer.invoke("sandbox.native_image", &json(&status)?)?;
        let module = VerifiedModule::verify(id, &self.publisher_pem, bytes, &self.signature)
            .map_err(Error::failed)?;
        let (image, reuse) = module
            .approved_native_image(request, approval)
            .map_err(Error::failed)?;
        if module
            .prepare_launch(None, logger)
            .map_err(Error::failed)?
            .is_none()
        {
            return Err(Error::failed("native provider driver unavailable"));
        }
        let review = json(json!({"activation":status, "request":request}))?;
        let consent: Consent = parse(&peer.invoke("sandbox.authorize_native", &review)?)?;
        if !consent.approved
            || consent.approval != *approval
            || consent.scope != status["scope"]
            || !authority.active()
        {
            return Err(Error::failed("native startup authorization denied"));
        }
        Ok((image.to_vec(), reuse))
    }
}
