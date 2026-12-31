//! Host-owned constraints on coexisting grants in one activation.
use super::{InterfaceError, Level, Operation, Requirement};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CombinationAction {
    Deny,
    Confirm,
    /// Display a notice without requiring a confirmation ID.
    Warn,
}

/// A match needs at least one exact grant from each side. Rules never add
/// operations or replace the checks on the individual grants.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Combination {
    pub id: String,
    pub action: CombinationAction,
    pub left: Vec<Operation>,
    pub right: Vec<Operation>,
}

/// Match both sides in one subject's selected capabilities. Client viewer
/// scopes and host operations use different types and distinct policies.
pub fn matches_pair<T: PartialEq>(selected: &[T], left: &[T], right: &[T]) -> bool {
    left.iter().any(|item| selected.contains(item))
        && right.iter().any(|item| selected.contains(item))
}

impl Combination {
    pub fn matches(&self, grants: &[Operation]) -> bool {
        matches_pair(grants, &self.left, &self.right)
    }

    /// Validate the complete policy before filtering by deployment or request.
    pub fn validate(rules: &[Self]) -> Result<(), InterfaceError> {
        let mut names = BTreeSet::new();
        for rule in rules {
            Requirement::new(&rule.id, 1, 0).validate()?;
            if !names.insert(&rule.id) || rule.left.is_empty() || rule.right.is_empty() {
                return Err(InterfaceError::InvalidContract);
            }
            let mut seen = BTreeSet::new();
            for op in rule.left.iter().chain(&rule.right) {
                // A rule can apply to more than one level. Reject typos in
                // reserved channels before a host filters by availability.
                if !seen.insert(op)
                    || ![Level::User, Level::Admin, Level::Root]
                        .into_iter()
                        .any(|level| op.validate(level).is_ok())
                {
                    return Err(InterfaceError::InvalidContract);
                }
            }
        }
        Ok(())
    }

    /// Check the *selected* set. A confirmation belongs to one decision only.
    /// Extra, duplicate, stale and missing confirmations all fail closed.
    pub fn check(
        rules: &[Self],
        grants: &[Operation],
        confirmed: &[String],
    ) -> Result<(), InterfaceError> {
        Self::validate(rules)?;
        let mut consent: BTreeSet<_> = confirmed.iter().collect();
        if consent.len() != confirmed.len() {
            return Err(InterfaceError::Denied);
        }
        for rule in rules {
            if rule.action != CombinationAction::Warn
                && rule.matches(grants)
                && (rule.action == CombinationAction::Deny || !consent.remove(&rule.id))
            {
                return Err(InterfaceError::Denied);
            }
        }
        if !consent.is_empty() {
            return Err(InterfaceError::Denied);
        }
        Ok(())
    }
}
