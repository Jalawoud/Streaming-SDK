//! Test-only application handles, with no session, file, launch or device grants.
mod auxiliary;

use serde_json::{Value, json};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use streaming_abi as _;
use streaming_sdk::{Endpoint, Result};

mod desktop_values;

fn bytes(value: Value) -> Vec<u8> {
    serde_json::to_vec(&value).unwrap()
}

fn parse(data: &[u8]) -> Value {
    serde_json::from_slice(data).unwrap()
}

fn launch() -> Result<Value> {
    // These two public Rust re-exports compile independently in their SDKs.
    macro_rules! projection {
        ($sdk:ident) => {{
            use $sdk::launch::{ContractRef, Feature, identifier};
            let contract = ContractRef {
                provider: "studio",
                feature: "review",
                client: "core.review",
                version: 2,
                namespace: "review",
            };
            let feature = Feature {
                provider: "studio".into(),
                id: "review".into(),
                client: "core.review".into(),
                version: 2,
                capability: "mix".into(),
            };
            assert!(contract.valid());
            assert!(
                !ContractRef {
                    version: 0,
                    ..contract
                }
                .valid()
            );
            assert!(identifier("mix"));
            assert!(!identifier("../"));
            assert!(contract.path("../", false).is_none());
            assert!(feature.matches(contract, "mix"));
            assert!(!feature.matches(contract, "other"));
            assert!(!feature.matches(
                ContractRef {
                    version: 3,
                    ..contract
                },
                "mix"
            ));
            json!([
                contract.prefix(),
                contract.path("mix", false),
                contract.path("mix", true)
            ])
        }};
    }
    let expected = projection!(streaming_host_sdk);
    assert_eq!(expected, projection!(streaming_client_sdk));
    let config = bytes(
        json!({"contract":{"provider":"studio","feature":"review","client":"core.review",
        "version":2,"namespace":"review"}}),
    );
    let count = Arc::new(AtomicUsize::new(0));
    let observed = count.clone();
    let mut endpoint = Endpoint::open_with("application", &config, move |method, input| {
        assert_eq!(method, "launch.resolve");
        assert_eq!(input, b"null");
        let key = ["mix", "../", ""][observed.fetch_add(1, Ordering::SeqCst)];
        Ok(bytes(json!(key)))
    })?;
    let actual = [
        parse(&endpoint.call("resolve", b"{}")?),
        parse(&endpoint.call("resolve", b"{}")?),
        parse(&endpoint.call("resolve", b"{}")?),
    ];
    assert_eq!(actual, [json!("mix"), Value::Null, Value::Null]);
    for resume in [false, true] {
        let request = bytes(json!({"key":actual[0],"resume":resume}));
        assert_eq!(
            parse(&endpoint.call("path", &request)?),
            expected[1 + usize::from(resume)]
        );
    }
    endpoint.close()?;
    assert_eq!(count.load(Ordering::SeqCst), 3);
    assert_eq!(Arc::strong_count(&count), 1);
    Ok(json!({"routes":expected,"keys":actual}))
}

#[cfg(not(windows))]
fn levels() -> Result<Value> {
    use streaming_host_plugins::parse_log_level;
    let mut logs = Endpoint::open("logs", b"{}")?;
    assert!(logs.call("directory", b"").is_err());
    let mut values = vec![];
    for (input, expected) in [
        (json!("VERBOSE"), Some(0)),
        (json!("debug"), Some(1)),
        (json!(2), Some(2)),
        (json!("warning"), Some(3)),
        (json!("4"), Some(4)),
        (json!("fatal"), Some(5)),
        (json!("none"), Some(6)),
        (json!(7), None),
        (json!("bad"), None),
        (json!(false), None),
    ] {
        assert_eq!(parse_log_level(&input), expected);
        let actual = logs
            .call("parse_log_level", &bytes(input))
            .map(|data| parse(&data));
        if let Some(level) = expected {
            assert_eq!(actual?, level);
        } else {
            assert!(actual.is_err());
        }
        values.push(expected);
    }
    logs.close()?;
    Ok(json!(values))
}

fn main() -> Result<()> {
    auxiliary::activate(streaming_sdk::abi_version());
    let launch = launch()?;
    #[cfg(not(windows))]
    let levels = levels()?;
    let desktop = desktop_values::run()?;
    #[cfg(not(windows))]
    let result = json!({"launch":launch,"levels":levels,"desktop":desktop});
    #[cfg(windows)]
    let result = json!({"launch":launch,"desktop":desktop});
    auxiliary::send(result);
    Ok(())
}
