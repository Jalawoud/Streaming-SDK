//! Optional host scheduling support. The installed host owns startup,
//! scheduling policy, and the code allowed to create a device.
use crate::common::*;
use serde::Deserialize;
use streaming_host_priority as priority;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {}

struct Scheduling {
    host: Option<Peer>,
    started: bool,
}

pub fn open(config: &[u8], peer: Option<Peer>) -> Result<Box<dyn Endpoint>> {
    parse::<Config>(config)?;
    Ok(Box::new(Scheduling {
        host: peer,
        started: false,
    }))
}

impl Scheduling {
    fn approved(&self, operation: &str) -> Result<Peer> {
        let host = self
            .host
            .as_ref()
            .ok_or_else(|| Error::invalid("host policy required"))?;
        let allowed: bool = parse(&host.invoke("scheduling.authorize", operation.as_bytes())?)?;
        if !allowed {
            return Err(Error::failed("host declined scheduling operation"));
        }
        Ok(host.clone())
    }

    // Startup and the installed launcher have different process-wide
    // obligations. Never allow a request to select between them.
    fn startup(&mut self, role: &str, operation: &str) -> Result<Resource> {
        if self.started {
            return Err(Error::invalid("startup role already consumed"));
        }
        let owner = resource("startup", role)?;
        self.approved(operation)?;
        self.started = true;
        Ok(owner)
    }
}

impl Endpoint for Scheduling {
    fn call(&mut self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        if !input.is_empty() {
            return Err(Error::invalid("scheduling operations take no arguments"));
        }
        match method {
            "available" => json(priority::available()),
            "adopt" => {
                let _owner = self.startup("scheduling.host", method)?;
                json(priority::adopt()?)
            }
            #[cfg(target_os = "linux")]
            "handoff" => {
                let _owner = self.startup("scheduling.launcher", method)?;
                priority::hand_to_exec()?;
                Ok(Vec::new())
            }
            "raise" => {
                self.approved(method)?;
                json(priority::raise_current_thread())
            }
            "device" => {
                let owner = resource("device", "scheduling.device")?;
                let host = self.approved(method)?;
                priority::run(move || {
                    let _pin = owner;
                    host.invoke("scheduling.create_device", b"")
                })
            }
            _ => Err(Error::unsupported()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::num::NonZeroUsize;
    #[test]
    fn no_startup_authority_from_a_wire_request() {
        let mut api = open(b"{}", None).unwrap();
        let actual: bool = parse(&api.call("available", b"").unwrap()).unwrap();
        assert_eq!(actual, priority::available());
        for m in ["adopt", "handoff", "raise", "device"] {
            assert!(api.call(m, b"").is_err());
            assert!(api.call(m, b"arbitrary").is_err());
        }
    }

    #[test]
    fn device_requires_pin_and_approval_and_preserves_failure() {
        let mut api = open(
            b"{}",
            Some(Peer::new(|method, input| match method {
                "scheduling.authorize" => json(input == b"device"),
                "scheduling.create_device" => Err(Error::failed("device unavailable")),
                _ => Err(Error::unsupported()),
            })),
        )
        .unwrap();
        assert!(api.call("device", b"").is_err());
        assert!(api.call("raise", b"").is_err());
        with_test_resource(
            "device",
            "scheduling.device",
            NonZeroUsize::MIN,
            0,
            (),
            || {
                assert_eq!(
                    api.call("device", b"").unwrap_err().message,
                    "device unavailable"
                );
            },
        );
        assert!(api.call("device", b"").is_err());
        assert!(api.call("available", b"").is_ok());
    }
}
