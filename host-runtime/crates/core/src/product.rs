//! Process identity supplied by the embedding application before any service starts.
use crate::Error;
use std::sync::OnceLock;

#[derive(Clone, Copy, Debug)]
pub struct Product {
    /// Lowercase DNS label used for LAN discovery, console assets and core diagnostics.
    pub id: &'static str,
    /// Default host name and common name for a newly provisioned certificate.
    pub name: &'static str,
    pub version: &'static str,
    /// Exact historical factory names which should follow a rename.
    pub previous_names: &'static [&'static str],
    /// Fixed service unit this distribution may operate on its own behalf.
    pub user_service: Option<&'static str>,
}

impl Product {
    pub const DEFAULT: Self = Self {
        id: "streaming-host",
        name: "Streaming Host",
        version: env!("CARGO_PKG_VERSION"),
        previous_names: &[],
        user_service: None,
    };

    /// Publish once, before opening any settings, identities, listeners or workers.
    pub fn install(self) -> Result<(), Error> {
        self.validate()?;
        PRODUCT
            .set(self)
            .map_err(|_| "host application already initialized")?;
        crate::log_owner::install_core_source(self.id)?;
        Ok(())
    }

    fn validate(&self) -> Result<(), Error> {
        // The label also selects a static asset path on the restricted phone listener.
        // Never let it authorize the management API prefix.
        // A discovery label includes a hyphen and the 32 hex digits of the host ID.
        if matches!(self.id, "" | "api")
            || self.id.len() > 30
            || self.id.starts_with('-')
            || self.id.ends_with('-')
            || !self
                .id
                .bytes()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
            || self.name.trim().is_empty()
            || self.name.len() > 63
            || self.name.chars().any(char::is_control)
            || self.version.trim().is_empty()
            || self.version.chars().any(char::is_control)
        {
            return Err("invalid host product identity".into());
        }
        if let Some(unit) = self.user_service
            && (!unit
                .as_bytes()
                .first()
                .is_some_and(u8::is_ascii_alphanumeric)
                || !unit.ends_with(".service")
                || !unit
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-' | b'_')))
        {
            return Err("invalid host user service name".into());
        }
        Ok(())
    }

    pub(crate) fn configured_name(&self, saved: String) -> String {
        if self.previous_names.contains(&saved.as_str()) {
            self.name.into()
        } else {
            saved
        }
    }
}

static PRODUCT: OnceLock<Product> = OnceLock::new();

pub(crate) fn product() -> &'static Product {
    PRODUCT.get_or_init(|| Product::DEFAULT)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_migrate_names_declared_by_the_application() {
        let product = Product {
            name: "Example",
            previous_names: &["Previous Default"],
            ..Product::DEFAULT
        };
        assert_eq!(
            product.configured_name("Previous Default".into()),
            "Example"
        );
        assert_eq!(
            product.configured_name("Previous Default Studio".into()),
            "Previous Default Studio"
        );
        assert_eq!(
            Product::DEFAULT.configured_name("Previous Default".into()),
            "Previous Default"
        );
    }
    #[test]
    fn product_values_are_safe_for_discovery_and_unit_selection() {
        assert!(Product::DEFAULT.validate().is_ok());
        for id in [
            "",
            "api",
            "-bad",
            "ab/",
            "a.b",
            "A",
            "ab-",
            "1234567890123456789012345678901",
        ] {
            assert!(
                Product {
                    id,
                    ..Product::DEFAULT
                }
                .validate()
                .is_err()
            );
        }
        for unit in [
            "--all.service",
            "../host.service",
            "a.socket",
            "a b.service",
        ] {
            assert!(
                Product {
                    user_service: Some(unit),
                    ..Product::DEFAULT
                }
                .validate()
                .is_err()
            );
        }
    }
}
