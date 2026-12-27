//! Windows-only records. A VHF port never leaves its owner thread.
use super::{
    native::{Authority, Route, empty, select},
    *,
};
use sdk::vhf::{Device, Provider};
use serde_json::json as obj;

pub(super) fn record(request: &sdk::Request, out: sdk::platform::Response) -> Result<Vec<u8>> {
    if request.kind == 0 {
        return json(obj!({"kind":"mouse", "point":[out.point.x, out.point.y]}));
    }
    // SAFETY: The bundled converter initializes the matching union member.
    // Pointer::convert also validates the contact type, ID and location after
    // a signed provider returns. Read only that member, never native handles.
    let (info, mut record) = unsafe {
        match (request.kind, out.record.r#type) {
            (1, 2) => {
                let t = out.record.Anonymous.touchInfo;
                let r = t.rcContact;
                let raw = t.rcContactRaw;
                (
                    t.pointerInfo,
                    obj!({
                        "kind":"touch", "touch_flags":t.touchFlags, "touch_mask":t.touchMask,
                        "contact":[r.left,r.top,r.right,r.bottom], "orientation":t.orientation,
                        "contact_raw":[raw.left,raw.top,raw.right,raw.bottom], "pressure":t.pressure
                    }),
                )
            }
            (2, 3) => {
                let p = out.record.Anonymous.penInfo;
                (
                    p.pointerInfo,
                    obj!({
                        "kind":"pen", "pen_flags":p.penFlags, "pen_mask":p.penMask,
                        "pressure":p.pressure, "rotation":p.rotation, "tilt":[p.tiltX,p.tiltY]
                    }),
                )
            }
            _ => return Err(Error::failed("unexpected Windows pointer type")),
        }
    };
    record["point"] = obj!([info.ptPixelLocation.x, info.ptPixelLocation.y]);
    record["pointer"] = obj!({
        "type":info.pointerType, "id":info.pointerId, "flags":info.pointerFlags, "frame":info.frameId,
        "time":info.dwTime, "history_count":info.historyCount, "input":info.InputData,
        "keys":info.dwKeyStates, "counter":info.PerformanceCount, "button_change":info.ButtonChangeType,
        "himetric":[info.ptHimetricLocation.x,info.ptHimetricLocation.y],
        "pixel_raw":[info.ptPixelLocationRaw.x,info.ptPixelLocationRaw.y],
        "himetric_raw":[info.ptHimetricLocationRaw.x,info.ptHimetricLocationRaw.y]
    });
    json(record)
}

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
