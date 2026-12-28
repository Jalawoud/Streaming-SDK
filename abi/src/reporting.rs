//! Registered condition observations and declarative driver requirements.
//! Only the host callback knows the origin and target of a report.
use crate::common::*;
use host::drivers::{DriverDependency, LINUX_VIBESHINE_DRM, Requirement};
use reporting_sdk::{Classification, Condition, ReasonCode, Reporter};
use serde::{Deserialize, Serialize};
use std::sync::mpsc;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    #[serde(default)]
    include_location: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Observation {
    reason: String,
    error: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Dependency {
    id: String,
    requirement: Requirement,
}

#[derive(Serialize)]
struct Description {
    reason: &'static str,
    classification: &'static str,
    summary: &'static str,
}

fn describe(reason: ReasonCode) -> Description {
    Description {
        reason: reason.as_str(),
        classification: match reason.classification() {
            Classification::Critical => "critical",
            Classification::SecurityPolicy => "security_policy",
            Classification::Warning => "warning",
            Classification::Informational => "informational",
        },
        summary: reason.summary(),
    }
}

#[derive(Serialize)]
struct Site {
    file: &'static str,
    line: u32,
    column: u32,
}

#[derive(Serialize)]
struct Notice {
    #[serde(skip_serializing_if = "Option::is_none")]
    location: Option<Site>,
    #[serde(flatten)]
    description: Description,
    error: Option<String>,
}

struct Sink {
    reporter: Reporter,
    delivered: mpsc::Receiver<bool>,
}

impl Sink {
    fn new(peer: Peer, config: Config) -> Self {
        // SDK reporting is synchronous but its sink returns (). Carry delivery
        // status back to this endpoint without granting any policy authority.
        let (tx, delivered) = mpsc::sync_channel(1);
        let reporter = Reporter::new(move |observation, location| {
            let payload = Notice {
                location: config.include_location.then(|| Site {
                    file: location.file(),
                    line: location.line(),
                    column: location.column(),
                }),
                description: describe(observation.reason),
                error: observation.error,
            };
            let ok = json(payload)
                .and_then(|bytes| peer.invoke("reporting.condition", &bytes))
                .is_ok();
            let _ = tx.try_send(ok);
        });
        Self {
            reporter,
            delivered,
        }
    }

    fn report(&self, observation: Observation) -> Result<Vec<u8>> {
        let code = ReasonCode::from_code(&observation.reason)
            .ok_or_else(|| Error::invalid("unregistered condition"))?;
        let mut condition = Condition::new(code);
        if let Some(error) = observation.error {
            condition = condition.with_error(error);
        }
        self.reporter.report(condition);
        match self.delivered.try_recv() {
            Ok(true) => json(()),
            _ => Err(Error::failed("condition delivery failed")),
        }
    }
}

struct Reporting(Option<Sink>);

pub fn open(config: &[u8], peer: Option<Peer>) -> Result<Box<dyn Endpoint>> {
    let config: Config = parse(config)?;
    Ok(Box::new(Reporting(peer.map(|p| Sink::new(p, config)))))
}

impl Endpoint for Reporting {
    fn call(&mut self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        if matches!(method, "reason.all" | "driver.linux_streaming_drm") && !input.is_empty() {
            return Err(Error::invalid("expected empty input"));
        }
        match method {
            "reason.all" => json(
                ReasonCode::ALL
                    .iter()
                    .copied()
                    .map(describe)
                    .collect::<Vec<_>>(),
            ),
            "reason.get" => json(ReasonCode::from_code(&parse::<String>(input)?).map(describe)),
            "report" => self
                .0
                .as_ref()
                .ok_or_else(Error::unsupported)?
                .report(parse(input)?),
            "driver.linux_streaming_drm" => json(LINUX_VIBESHINE_DRM),
            "driver.new" => {
                let request: Dependency = parse(input)?;
                json(DriverDependency::new(&request.id, request.requirement))
            }
            "driver.valid_id" => json(parse::<DriverDependency>(input)?.valid_id()),
            "driver.valid_list" => json(DriverDependency::valid_list(&parse::<
                Vec<DriverDependency>,
            >(input)?)),
            _ => Err(Error::unsupported()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json as object};

    #[test]
    fn registry_round_trips_permanent_codes() {
        let mut endpoint = open(b"{}", None).unwrap();
        let rows: Vec<Value> = parse(&endpoint.call("reason.all", b"").unwrap()).unwrap();
        assert_eq!(rows.len(), ReasonCode::ALL.len());
        for (row, code) in rows.iter().zip(ReasonCode::ALL) {
            assert_eq!(row["reason"], code.as_str());
            assert_eq!(row["summary"], code.summary());
            let input = json(code.as_str()).unwrap();
            let found: Value = parse(&endpoint.call("reason.get", &input).unwrap()).unwrap();
            assert_eq!(found, *row);
        }
        assert_eq!(
            endpoint.call("reason.get", br#""unknown""#).unwrap(),
            b"null"
        );
        assert_eq!(
            endpoint
                .call("report", br#"{"reason":"HDR_UNAVAILABLE"}"#)
                .unwrap_err()
                .code,
            3
        );
    }

    #[test]
    fn host_owns_scope_and_receives_only_registered_conditions() {
        let (tx, rx) = mpsc::channel();
        let peer = Peer::new(move |method, bytes| {
            assert_eq!(method, "reporting.condition");
            let condition: Value = parse(bytes)?;
            tx.send(condition.clone()).unwrap();
            if condition["error"].is_string() {
                return Err(Error::failed("private callback detail"));
            }
            Ok(vec![])
        });
        let mut endpoint = open(b"{}", Some(peer)).unwrap();
        for input in [
            r#"{}"#,
            r#"{"reason":"unknown"}"#,
            r#"{"reason":"HDR_UNAVAILABLE","target":"injected"}"#,
            r#"{"reason":"HDR_UNAVAILABLE","classification":"critical"}"#,
        ] {
            assert_eq!(
                endpoint.call("report", input.as_bytes()).unwrap_err().code,
                1
            );
        }
        assert!(rx.try_recv().is_err());
        let failed = endpoint
            .call(
                "report",
                br#"{"reason":"HDR_UNAVAILABLE","error":"no signal"}"#,
            )
            .unwrap_err();
        assert_eq!(failed.code, 2);
        assert_eq!(failed.message, "condition delivery failed");
        assert_eq!(
            rx.try_recv().unwrap(),
            object!({
                "reason":"HDR_UNAVAILABLE","classification":"warning",
                "summary":ReasonCode::HdrUnavailable.summary(),"error":"no signal"
            })
        );
        assert_eq!(
            endpoint
                .call("report", br#"{"reason":"SESSION_ENDED_NORMALLY"}"#)
                .unwrap(),
            b"null"
        );
        let received = rx.try_recv().unwrap();
        assert_eq!(received["classification"], "informational");
        assert!(received["error"].is_null());
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn location_comes_from_the_sdk_report_call_only() {
        let (tx, rx) = mpsc::channel();
        let peer = Peer::new(move |_, bytes| {
            tx.send(parse::<Value>(bytes)?).unwrap();
            Ok(vec![])
        });
        let mut reporter = open(br#"{"include_location":true}"#, Some(peer)).unwrap();
        assert!(
            reporter
                .call(
                    "report",
                    br#"{"reason":"HDR_UNAVAILABLE","location":{"line":10}}"#
                )
                .is_err()
        );
        assert!(rx.try_recv().is_err());
        reporter
            .call("report", br#"{"reason":"HDR_UNAVAILABLE"}"#)
            .unwrap();
        let event = rx.try_recv().unwrap();
        let site = &event["location"];
        assert_eq!(site["file"], file!());
        assert!(site["line"].as_u64().unwrap() > 0);
        assert!(site["column"].as_u64().unwrap() > 0);
    }

    #[test]
    fn invalid_parameters_do_not_poison_lookup() {
        assert!(open(br#"{"origin":"plugin"}"#, None).is_err());
        let mut endpoint = open(b"{}", None).unwrap();
        for method in ["reason.all", "driver.linux_streaming_drm"] {
            assert_eq!(endpoint.call(method, b"extra").unwrap_err().code, 1);
            assert!(endpoint.call(method, b"").is_ok());
        }
        let invalid = br#"{"id":"../file","requirement":"required"}"#;
        assert_eq!(endpoint.call("driver.valid_id", invalid).unwrap(), b"false");
        assert_eq!(
            endpoint
                .call("driver.new", br#"{"id":"x","requirement":"unknown"}"#)
                .unwrap_err()
                .code,
            1
        );
    }

    #[test]
    fn driver_contract_is_declarative_and_validates_lists() {
        let mut endpoint = open(b"{}", None).unwrap();
        let id: String = parse(&endpoint.call("driver.linux_streaming_drm", b"").unwrap()).unwrap();
        assert_eq!(id, LINUX_VIBESHINE_DRM);
        let declaration = json(object!({"id":id,"requirement":"optional"})).unwrap();
        let result = endpoint.call("driver.new", &declaration).unwrap();
        assert_eq!(result, declaration);
        assert_eq!(endpoint.call("driver.valid_id", &result).unwrap(), b"true");
        let mut driver: Value = parse(&result).unwrap();
        driver["install_package"] = object!("display-driver+dev");
        for (list, expected) in [
            (object!([driver]), true),
            (object!([driver, driver]), false),
            (
                object!([{"id":"device","requirement":"required","install_package":"bad package"}]),
                false,
            ),
        ] {
            assert_eq!(
                endpoint
                    .call("driver.valid_list", &json(list).unwrap())
                    .unwrap(),
                json(expected).unwrap()
            );
        }
        assert_eq!(
            endpoint
                .call(
                    "driver.valid_list",
                    br#"[{"id":"device","requirement":"optional","command":"install"}]"#
                )
                .unwrap_err()
                .code,
            1
        );
    }
}
