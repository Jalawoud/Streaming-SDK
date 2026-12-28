//! A provider's client crate can export a typed setting beside its own methods.
//! The host binds the destination to the provider of the versioned interface.
//! No payload contains an owner, field selector or second edit.
//!
//! Export this typed field from the controller plugin's own client crate.
//! A consumer can request its grant, then propose one change at a known
//! revision. On a conflict it must reconsider the edit.
//!
//! ```
//! use streaming_host_sdk::{
//!     interfaces::{InterfaceError, Services},
//!     settings::peer::{Reply, Setting},
//! };
//!
//! pub const RUMBLE: Setting<u8> = Setting::new("example.controller", 1, "rumble_percent");
//!
//! fn change_rumble(api: &dyn Services) -> Result<Reply, InterfaceError> {
//!     let revision = RUMBLE.revision(api)?;
//!     RUMBLE.set(api, revision, 70)
//! }
//! assert_eq!(RUMBLE.grant().operation, "streaming.settings.set.rumble_percent");
//! ```
use super::{Deserialize, Serialize};
use crate::{
    interfaces::{self, InterfaceError, Requirement, Services},
    privileges::Operation,
};
use std::marker::PhantomData;

/// Reserved on provider interfaces. Only the broker handles these operations.
pub const PREFIX: &str = "streaming.settings.set.";

pub fn field(operation: &str) -> Option<&str> {
    operation
        .strip_prefix(PREFIX)
        .filter(|key| super::valid_key(key))
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "snake_case")]
pub enum Change<T> {
    Revision,
    Set { revision: u64, value: T },
}

/// A conflict leaves the record untouched. Reconsider the change before retrying.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reply {
    Revision(u64),
    Conflict,
}

pub struct Setting<T> {
    interface: &'static str,
    major: u16,
    key: &'static str,
    marker: PhantomData<fn(T)>,
}

impl<T> Setting<T> {
    pub const fn new(interface: &'static str, major: u16, key: &'static str) -> Self {
        Self {
            interface,
            major,
            key,
            marker: PhantomData,
        }
    }

    /// The host must offer this grant and approve it for the actual caller.
    pub fn grant(&self) -> Operation {
        Operation {
            interface: self.interface.into(),
            major: self.major,
            operation: format!("{PREFIX}{}", self.key),
        }
    }

    fn call<V: Serialize>(
        &self,
        services: &dyn Services,
        command: Change<V>,
    ) -> Result<Reply, InterfaceError> {
        let grant = self.grant();
        if field(&grant.operation).is_none() {
            return Err(InterfaceError::InvalidContract);
        }
        interfaces::call(
            services,
            &Requirement::new(grant.interface.as_str(), grant.major, 0),
            &grant.operation,
            &command,
        )
    }

    /// Only the revision is visible. No read access to settings is implied.
    pub fn revision(&self, services: &dyn Services) -> Result<u64, InterfaceError> {
        match self.call(services, Change::<()>::Revision)? {
            Reply::Revision(revision) => Ok(revision),
            Reply::Conflict => Err(InterfaceError::InvalidPayload),
        }
    }
}

impl<T: Serialize> Setting<T> {
    pub fn set(
        &self,
        services: &dyn Services,
        revision: u64,
        value: T,
    ) -> Result<Reply, InterfaceError> {
        self.call(services, Change::Set { revision, value })
    }
}
