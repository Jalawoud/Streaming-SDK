use crate::common::*;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use streaming_client_sdk::{
    actions::{ActionRef, MenuRef},
    launch::{ContractRef, Feature},
};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Registration {
    provider: String,
    feature: String,
    client: String,
    version: u16,
    namespace: String,
}
impl Registration {
    pub(super) fn borrow(&self) -> ContractRef<'_> {
        ContractRef {
            provider: &self.provider,
            feature: &self.feature,
            client: &self.client,
            version: self.version,
            namespace: &self.namespace,
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Action {
    id: String,
    label: String,
    target: String,
    port: Option<u16>,
    primary: bool,
    preference: Option<(String, String)>,
    focused: bool,
}

impl Action {
    fn borrow(&self) -> ActionRef<'_> {
        ActionRef {
            id: &self.id,
            label: &self.label,
            target: &self.target,
            port: self.port,
            primary: self.primary,
            preference: self
                .preference
                .as_ref()
                .map(|(k, v)| (k.as_str(), v.as_str())),
            focused: self.focused,
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Menu {
    contract: Registration,
    source: String,
    actions: Vec<Action>,
    message: String,
    configure: bool,
}

impl Menu {
    fn valid(&self) -> bool {
        MenuRef {
            contract: self.contract.borrow(),
            source: &self.source,
            actions: self.actions.iter().map(Action::borrow).collect(),
            message: self.message.clone(),
            configure: self.configure,
        }
        .valid()
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Advertisement {
    provider: String,
    id: String,
    client: String,
    version: u16,
    capability: String,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    feature: Advertisement,
    settings: Option<BTreeMap<String, serde_json::Value>>,
}

pub(super) fn valid(input: &[u8]) -> Result<Vec<u8>> {
    json(parse::<Menu>(input)?.valid())
}

pub(super) fn describe(local: &Registration, peer: &Peer, input: &[u8]) -> Result<Vec<u8>> {
    let request: Request = parse(input)?;
    let ad = &request.feature;
    let feature = Feature {
        provider: ad.provider.clone(),
        id: ad.id.clone(),
        client: ad.client.clone(),
        version: ad.version,
        capability: ad.capability.clone(),
    };
    if !feature.matches(local.borrow(), &ad.capability) {
        return json(());
    }
    // Only the linked local provider may supply labels and port choices.
    let raw = peer.invoke("viewer.actions.describe", &json(&request)?)?;
    let Some(menu) = parse::<Option<Menu>>(&raw).map_err(Error::failed)? else {
        return json(());
    };
    if !menu.valid()
        || local.borrow() != menu.contract.borrow()
        || !feature.matches(local.borrow(), &menu.source)
        || (request.settings.is_none() && !menu.actions.is_empty())
    {
        return Err(Error::failed("invalid or mismatched local action menu"));
    }
    json(menu)
}
