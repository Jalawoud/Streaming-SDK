//! Data contract for a single, bounded administrative choice. A policy can
//! change capacity, never confer trust, approve a ticket or enable pairing.
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::OnceLock;

pub const FIELD: &str = "pairing_max_pending";
const MAX_PENDING: usize = 8;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Policy {
    version: u32,
    pending: usize,
    #[serde(default)]
    control: Option<Control>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Control {
    label: String,
    maximum: usize,
}

impl Policy {
    pub fn parse(bytes: &[u8]) -> Result<Self, &'static str> {
        let policy: Self = serde_json::from_slice(bytes).map_err(|_| "invalid pairing policy")?;
        if policy.version != 1
            || !(1..=MAX_PENDING).contains(&policy.pending)
            || policy.control.as_ref().is_some_and(|control| {
                !(policy.pending..=MAX_PENDING).contains(&control.maximum)
                    || control.label.trim().is_empty()
                    || control.label.len() > 96
                    || control.label.chars().any(char::is_control)
            })
        {
            return Err("unsupported pairing policy or invalid capacity");
        }
        Ok(policy)
    }

    pub fn control(&self) -> Option<Value> {
        self.control.as_ref().map(|control| {
            json!({
                "key": FIELD, "kind": "number", "default": self.pending,
                "label": control.label, "min": 1, "max": control.maximum, "step": 1
            })
        })
    }

    pub fn accepts(&self, value: &Value) -> bool {
        self.control.as_ref().is_some_and(|control| {
            value
                .as_u64()
                .is_some_and(|n| (1..=control.maximum as u64).contains(&n))
        })
    }

    pub fn limit(&self, value: Option<&Value>) -> usize {
        // Retain a newer writer's value across rollback without applying it
        // outside the loaded policy's range or breaking an older reader.
        value
            .filter(|v| self.accepts(v))
            .and_then(Value::as_u64)
            .map_or(self.pending, |n| n as usize)
    }

    pub fn listener_threads(&self) -> usize {
        let capacity = self.control.as_ref().map_or(self.pending, |c| c.maximum);
        (capacity + 2).max(4)
    }
}

struct Deployment {
    policy: Policy,
    console: streaming_host_web_console::Console,
}

static DEPLOYMENT: OnceLock<Deployment> = OnceLock::new();

/// Install the authenticated host data before any stores or listeners are opened.
/// A malformed selection never falls through to a linked default.
pub fn install_host_data(policy: &[u8], console: Vec<u8>) -> Result<(), crate::Error> {
    let deployment = Deployment {
        policy: Policy::parse(policy)?,
        console: streaming_host_web_console::Console::from_verified(console)
            .map_err(|_| "invalid selected web console")?,
    };
    DEPLOYMENT
        .set(deployment)
        .map_err(|_| "host data already installed".into())
}

pub(crate) fn console() -> Option<&'static streaming_host_web_console::Console> {
    DEPLOYMENT.get().map(|d| &d.console)
}

pub(crate) fn current() -> &'static Policy {
    static LINKED: Policy = Policy {
        version: 1,
        pending: 2,
        control: None,
    };
    DEPLOYMENT.get().map_or(&LINKED, |d| &d.policy)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounded_capacity_and_downgrade() {
        let old = Policy::parse(br#"{"version":1,"pending":2}"#).unwrap();
        let new = Policy::parse(
            br#"{"version":1,"pending":3,"control":{"label":"Requests","maximum":5}}"#,
        )
        .unwrap();
        assert_eq!((old.limit(None), old.listener_threads()), (2, 4));
        assert_eq!((new.limit(None), new.listener_threads()), (3, 7));
        assert_eq!(new.limit(Some(&json!(5))), 5);
        assert_eq!(old.limit(Some(&json!(5))), 2);
        for value in [json!(-1), json!(0), json!(1.5), json!("2"), json!(6)] {
            assert!(!new.accepts(&value));
            assert_eq!(new.limit(Some(&value)), 3);
        }
    }

    #[test]
    fn cannot_change_authentication_or_exhaust_workers() {
        for invalid in [
            r#"{"version":1,"pending":0}"#,
            r#"{"version":1,"pending":9}"#,
            r#"{"version":2,"pending":2}"#,
            r#"{"version":1,"pending":2,"enable_pairing":true}"#,
            r#"{"version":1,"pending":3,"control":{"label":"Bad","maximum":2}}"#,
            r#"{"version":1,"pending":3,"control":{"label":"","maximum":5}}"#,
        ] {
            assert!(Policy::parse(invalid.as_bytes()).is_err());
        }
    }
}
