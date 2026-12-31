//! Paired launch offers. A resolver supplies only the current key. The host
//! owns the route, client policy, reservation, credentials and process.
use super::{Extensions, Pairing};
use crate::{Error, moonlight::compatibility::Fields};
use std::sync::Arc;
use streaming_host_sdk::{launch::ContractRef, session::LaunchTarget};

#[derive(Clone)]
pub(super) struct Offer {
    pub(super) feature: String,
    provider: String,
    client: String,
    version: u16,
    prefix: String,
    selector: String,
    resolve: Arc<dyn Fn() -> Option<String> + Send + Sync>,
}

pub(crate) struct Binding<'a> {
    pub(crate) selector: &'a str,
}

// Retain this exact provider instance through pause. A fresh registration
// with the same public identifiers cannot inherit a previous reservation.
#[derive(Clone)]
pub(in crate::moonlight) struct Receipt {
    offer: Offer,
    key: String,
}

impl Receipt {
    pub(in crate::moonlight) fn current(&self) -> bool {
        self.offer.current().as_ref() == Some(&self.key)
    }

    pub(in crate::moonlight) fn matches(&self, other: &Self) -> bool {
        self.key == other.key && Arc::ptr_eq(&self.offer.resolve, &other.offer.resolve)
    }
}

impl Offer {
    fn current(&self) -> Option<String> {
        LaunchTarget::resolve_key(std::panic::AssertUnwindSafe(|| (self.resolve)()))
    }

    pub(super) fn advertise(&self, xml: &mut String) {
        if let Some(key) = self.current() {
            xml.push_str(&format!(
                r#"<Feature provider="{}" id="{}" client="{}" version="{}" capability="{key}"/>"#,
                self.provider, self.feature, self.client, self.version,
            ));
        }
    }
}

impl Extensions {
    pub(in crate::moonlight) fn receipt(&self, fields: &Fields<'_>) -> Option<Receipt> {
        self.targets.iter().find_map(|offer| {
            let key = fields.get(offer.selector.as_str())?;
            Some(Receipt {
                offer: offer.clone(),
                key: key.to_string(),
            })
        })
    }

    pub(crate) fn is_target(&self, prefix: &str) -> bool {
        self.targets.iter().any(|offer| offer.prefix == prefix)
    }

    pub(crate) fn binding(&self, namespace: &str) -> Option<Binding<'_>> {
        self.features
            .iter()
            .filter_map(|f| f.declaration.exclusive)
            .find(|b| b.namespace == namespace)
            .map(|b| Binding {
                selector: b.selector,
            })
            .or_else(|| {
                self.targets
                    .iter()
                    .find(|o| o.prefix == namespace)
                    .map(|o| Binding {
                        selector: &o.selector,
                    })
            })
    }

    pub(super) fn has_selector(&self, name: &str) -> bool {
        self.targets.iter().any(|o| o.selector == name)
    }

    pub(super) fn resolves(&self, name: &str, key: &str) -> bool {
        self.targets
            .iter()
            .any(|o| o.selector == name && o.current().as_deref() == Some(key))
    }
}

impl Pairing {
    /// Bind the documented linked target to the ordinary paired channel.
    pub fn with_launch_target(self, target: LaunchTarget) -> Result<Self, Error> {
        self.offer(target.contract, move || target.current().map(str::to_owned))
    }

    /// Register an operator contract with an isolated, read-only resolver.
    /// Unapproved deployments reserve their route without advertising it.
    #[cfg(any(target_os = "linux", windows))]
    pub fn with_signed_launch_target(self, path: &std::path::Path) -> Result<Self, Error> {
        use streaming_host_module_state::interfaces::assigned::{Assignment, Config};
        let (binding, module) = Config::load(path)?;
        if !matches!(binding.assignment, Assignment::Target) {
            return Err("expected an isolated target resolver".into());
        }
        let target = binding.target.as_ref().ok_or("missing target contract")?;
        let db = self.plugin_settings().database();
        binding.review(&module, db)?;
        // open emits a diagnostic when the package is pending, denied or
        // unavailable. No native fallback and no automatic worker restart.
        let provider = binding.open(&module, db).ok();
        self.offer(target.contract(), move || {
            provider.as_ref()?.resolve_target()
        })
    }

    fn offer(
        mut self,
        contract: ContractRef<'_>,
        resolve: impl Fn() -> Option<String> + Send + Sync + 'static,
    ) -> Result<Self, Error> {
        let ext = &mut self.extensions;
        let prefix = contract.prefix();
        // Internal legacy selector only. The public URL uses the exact
        // namespace and version from the reviewed contract.
        let hash = aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, prefix.as_bytes());
        let selector = format!(
            "pairedTarget{}V{}",
            data_encoding::HEXLOWER.encode(&hash.as_ref()[..16]),
            contract.version
        );
        if !contract.valid()
            || ext.features.len() + ext.targets.len() >= 16
            || ext.binding(&prefix).is_some()
            || ext.reserved_selector(&selector)
            || ext
                .features
                .iter()
                .any(|f| f.declaration.feature == contract.feature)
            || ext.targets.iter().any(|o| o.feature == contract.feature)
        {
            return Err("invalid or duplicate launch target".into());
        }
        ext.targets.push(Offer {
            provider: contract.provider.to_owned(),
            feature: contract.feature.to_owned(),
            client: contract.client.to_owned(),
            version: contract.version,
            prefix,
            selector,
            resolve: Arc::new(resolve),
        });
        Ok(self)
    }
}
