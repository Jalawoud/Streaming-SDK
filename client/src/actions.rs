//! Local, declarative library actions. The launcher owns pairing and rechecks
//! both advertisements on execution, including execution of a saved default.
use crate::launch::ContractRef;

/// Linked providers can continue using static identifiers.
pub type Action = ActionRef<'static>;
pub type Menu = MenuRef<'static>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActionRef<'a> {
    /// Stable local choice ID, scoped to the contract's client ID.
    pub id: &'a str,
    pub label: &'a str,
    pub target: &'a str,
    /// A different, independently paired port on the same address only.
    pub port: Option<u16>,
    /// A locally enabled action may handle ordinary Play on this same host.
    /// A remote action always requires selection or a saved preference.
    pub primary: bool,
    /// Optional per-host default preference key and label.
    pub preference: Option<(&'a str, &'a str)>,
    /// Require local audio and focused input. Never substitute host speakers.
    pub focused: bool,
}

pub struct MenuRef<'a> {
    pub contract: ContractRef<'a>,
    pub source: &'a str,
    pub actions: Vec<ActionRef<'a>>,
    pub message: String,
    pub configure: bool,
}

impl MenuRef<'_> {
    pub fn valid(&self) -> bool {
        use crate::launch::identifier;
        let mut seen = std::collections::BTreeSet::new();
        self.contract.valid()
            && identifier(self.source)
            && self.message.len() <= 512
            && self.actions.len() <= 16
            && self.actions.iter().filter(|a| a.primary).count() <= 1
            && self.actions.iter().all(|a| {
                identifier(a.id)
                    && seen.insert(a.id)
                    && identifier(a.target)
                    && (!a.primary || a.port.is_none())
                    && a.port != Some(0)
                    && (a.port.is_some() || a.target == self.source)
                    && !a.label.is_empty()
                    && a.label.len() <= 128
                    && a.preference.is_none_or(|(key, label)| {
                        identifier(key) && !label.is_empty() && label.len() <= 128
                    })
            })
    }
}

/// One optional callback per linked provider. Configuration is local and
/// validated by the launcher. None means its settings could not be loaded.
pub type Describe = fn(
    &crate::launch::Feature,
    Option<&std::collections::BTreeMap<String, serde_json::Value>>,
) -> Option<Menu>;
