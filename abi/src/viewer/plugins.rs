//! The shared SDK resolver validates metadata without opening network connections.
use crate::common::*;
use serde::Deserialize;
use streaming_client_sdk::plugins::{self, Links, Pin, Plan, Plugin, StatusRef};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    #[serde(deserialize_with = "plugins::unique")]
    plugins: std::collections::BTreeMap<String, Plugin>,
    query: Option<(String, String)>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Report {
    source: String,
    requirement: String,
    optional: bool,
    status: String,
    id: Option<String>,
    version: Option<String>,
}

#[derive(Deserialize)]
struct UniqueMap(
    #[serde(deserialize_with = "plugins::unique")]
    std::collections::BTreeMap<String, serde_json::Value>,
);

pub(super) fn call(method: &str, input: &[u8]) -> Result<Vec<u8>> {
    match method {
        "plugins.unique" => json(parse::<UniqueMap>(input)?.0),
        "plugins.status" => {
            let report: Report = parse(input)?;
            json(StatusRef::new(
                &report.source,
                &report.requirement,
                report.optional,
                &report.status,
                report.id.as_deref(),
                report.version.as_deref(),
            ))
        }
        "plugins.resolve" => {
            let manifest: Manifest = parse(input)?;
            let plan = Plan::resolve(&manifest.plugins).map_err(Error::invalid)?;
            let depends = manifest
                .query
                .map(|(consumer, provider)| plan.depends_on(&consumer, &provider));
            json(serde_json::json!({"plan":plan,"depends":depends}))
        }
        "plugins.validate" => {
            parse::<Plugin>(input)?.validate().map_err(Error::invalid)?;
            json(())
        }
        "plugins.dependencies" => json(parse::<Plugin>(input)?.links()),
        "plugins.links" => {
            let plugin: Plugin = parse(input)?;
            plugin.validate().map_err(Error::invalid)?;
            json(plugin.links())
        }
        "plugins.inspect" => {
            let (links, id, managed, url): (Links, String, bool, String) = parse(input)?;
            json(serde_json::json!({
                "valid":links.valid(&id,managed),
                "identifies":links.identifies(&url),
                "required":links.required().collect::<Vec<_>>(),
                "all":links.all().collect::<Vec<_>>()
            }))
        }
        "plugins.matches" => {
            let (range, version): (String, Option<String>) = parse(input)?;
            json(plugins::matches(&range, version.as_deref()))
        }
        "plugins.pin" => {
            let pin: Pin = parse(input)?;
            json(
                Pin::new(&pin.source, &pin.version, &pin.commit, &pin.sha256)
                    .map_err(Error::invalid)?,
            )
        }
        "plugins.canonical" => json(plugins::canonical(&parse::<String>(input)?)),
        "plugins.repository" => json(plugins::repository(&parse::<String>(input)?)),
        "plugins.release_redirect" => {
            let (request, from, to): (String, String, String) = parse(input)?;
            json(plugins::release_redirect(&request, &from, &to))
        }
        _ => Err(Error::unsupported()),
    }
}
