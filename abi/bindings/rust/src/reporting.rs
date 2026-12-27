//! Registered network conditions through the reporting C API.
use crate::{Endpoint, Result, catalog as api};
use serde::Deserialize;

/// The registry's default classification. The host evaluates evidence separately.
#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Classification {
    Critical,
    SecurityPolicy,
    Warning,
    Informational,
}

/// A registered code and its log-safe description.
#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct Reason {
    pub reason: String,
    pub summary: String,
    pub classification: Classification,
}

/// Look up an exact wire code. Unknown codes return `Ok(None)`.
pub fn reason(code: &str) -> Result<Option<Reason>> {
    Endpoint::open(api::DOMAIN_REPORTING, b"")?.call_json(api::METHOD_REPORTING_REASON_GET, &code)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_input_has_no_description_and_lookup_recovers() {
        for input in [
            "",
            "unregistered\nprivate",
            "AUTH_INVALID\0",
            "auth_invalid",
        ] {
            assert_eq!(reason(input).unwrap(), None);
        }
        let found = reason("AUTH_INVALID").unwrap().unwrap();
        assert_eq!(found.reason, "AUTH_INVALID");
        assert_eq!(found.summary, "Authentication failed");
        assert_eq!(found.classification, Classification::SecurityPolicy);
    }
}
