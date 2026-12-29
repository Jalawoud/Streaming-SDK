//! Windows-only records. A VHF port never leaves its owner thread.
use super::{
    native::{Authority, Route, empty, select},
    *,
};
use sdk::vhf::{Device, Provider};
use serde_json::json as obj;

#[derive(Default)]
pub(super) struct Port {
    active: Option<(u32, Device)>,
    route: Option<Route<Provider>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Exchange {
    function: u32,
    request: Vec<u8>,
    capacity: usize,
}

impl Port {
    pub(super) fn call(&mut self, host: &Authority, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        match method {
            "vhf.select" => select(
                &mut self.route,
                host,
                method,
                input,
                &sdk::VHF,
                Provider::selected,
            ),
            "vhf.is_updated" => {
                empty(input)?;
                json(self.route.as_ref().is_some_and(|r| r.provider.is_updated()))
            }
            "vhf.candidate" => {
                if self.active.is_some() {
                    return Err(Error::failed("VHF device already open"));
                }
                let index: u32 = parse(input)?;
                let source = self.route.as_ref().map_or("bundled", |r| r.source);
                host.approve(method, obj!({"index":index, "source":source}))?;
                let route = self.route.get_or_insert_with(Default::default);
                match route.provider.candidate(index) {
                    Ok(result) => {
                        self.active = result.map(|device| (index, device));
                        json(obj!({"opened": self.active.is_some(), "error":null, "skip":false}))
                    }
                    Err((code, skip)) => json(obj!({"opened":false, "error":code, "skip":skip})),
                }
            }
            "vhf.exchange" => {
                let (index, device) = self
                    .active
                    .as_ref()
                    .ok_or_else(|| Error::failed("no VHF device"))?;
                let Exchange {
                    function,
                    request,
                    capacity,
                } = parse(input)?;
                if !(0x800..=0x807).contains(&function)
                    || !(8..=64).contains(&request.len())
                    || capacity > 64
                {
                    return Err(Error::invalid("invalid VHF exchange"));
                }
                host.approve(
                    method,
                    obj!({
                        "index":index, "function":function, "request":request, "capacity":capacity
                    }),
                )?;
                let mut reply = [0u8; 64];
                match device.exchange(function, &request, &mut reply[..capacity]) {
                    Ok(n) => json(obj!({"reply":&reply[..n], "error":null})),
                    Err(code) => json(obj!({"reply":null, "error":code})),
                }
            }
            "vhf.close" => {
                empty(input)?;
                let (index, _) = self
                    .active
                    .as_ref()
                    .ok_or_else(|| Error::failed("no VHF device"))?;
                host.approve(method, obj!({"index":index}))?;
                self.active = None;
                json(())
            }
            _ => Err(Error::unsupported()),
        }
    }
}
