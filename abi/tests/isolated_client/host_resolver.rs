//! Cross-check the independently compiled host SDK against the client resolver.
use super::{Value, from_slice, json, parse};
use serde::Deserialize;
use streaming_host_sdk::plugins::{self, Links, Pin, Plan, Plugin, StatusRef};

#[derive(Deserialize)]
struct Unique(
    #[serde(deserialize_with = "plugins::unique")] std::collections::BTreeMap<String, Value>,
);

pub(super) fn check(method: &str, input: &[u8], expected: &Value) {
    let request = parse(input);
    let field = |name: &str| request[name].as_str().unwrap();
    let text = |index: usize| request[index].as_str().unwrap();
    let actual = match method {
        "plugins.unique" => {
            assert!(from_slice::<Unique>(br#"{"a":1,"a":2}"#).is_err());
            json!(from_slice::<Unique>(input).unwrap().0)
        }
        "plugins.status" => json!(StatusRef::new(
            field("source"),
            field("requirement"),
            request["optional"].as_bool().unwrap(),
            field("status"),
            request["id"].as_str(),
            request["version"].as_str()
        )),
        "plugins.resolve" => {
            let plugins = serde_json::from_value(request["plugins"].clone()).unwrap();
            let plan = Plan::resolve(&plugins).unwrap();
            let q = &request["query"];
            json!({"depends":plan.depends_on(q[0].as_str().unwrap(),q[1].as_str().unwrap()),"plan":plan})
        }
        "plugins.validate" | "plugins.dependencies" | "plugins.links" => {
            let plugin: Plugin = from_slice(input).unwrap();
            plugin.validate().unwrap();
            if method == "plugins.validate" {
                Value::Null
            } else {
                json!(plugin.links())
            }
        }
        "plugins.inspect" => {
            let (links, id, managed, url): (Links, String, bool, String) =
                from_slice(input).unwrap();
            json!({"valid":links.valid(&id,managed),"identifies":links.identifies(&url),
                 "required":links.required().collect::<Vec<_>>(), "all":links.all().collect::<Vec<_>>()})
        }
        "plugins.matches" => json!(plugins::matches(text(0), request[1].as_str())),
        "plugins.pin" => json!(
            Pin::new(
                field("source"),
                field("version"),
                field("commit"),
                field("sha256")
            )
            .unwrap()
        ),
        "plugins.canonical" => json!(plugins::canonical(request.as_str().unwrap())),
        "plugins.repository" => json!(plugins::repository(request.as_str().unwrap())),
        "plugins.release_redirect" => json!(plugins::release_redirect(text(0), text(1), text(2))),
        _ => panic!("missing host resolver vector for {method}"),
    };
    assert_eq!(&actual, expected, "host {method}");
}
