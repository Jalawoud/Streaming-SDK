//! Shared validation and serialization. The caller chooses the conversion provider.
use super::*;
use sdk::{Contact, Request, Tool, desktop::Event};
use serde_json::{Value, json as obj};

pub(super) fn desktop(input: &[u8]) -> Result<(Event, Value)> {
    let event = parse::<DesktopInput>(input)?.event()?;
    let record =
        obj!({"kind":event.kind,"code":event.code,"down":event.down,"x":event.x,"y":event.y});
    Ok((event, record))
}

pub(super) fn pointer(
    method: &str,
    input: &[u8],
    bounds: Option<[i32; 4]>,
    convert: impl FnOnce(&Request) -> std::io::Result<sdk::platform::Response>,
) -> Result<Vec<u8>> {
    let mut request = parse::<PointerInput>(input)?.request()?;
    request.bounds = bounds.unwrap_or_default();
    if method == "pointer.request" {
        return describe(&request);
    }
    #[cfg(windows)]
    if bounds.is_none() {
        return Err(Error::invalid(
            "Windows pointer conversion requires monitor bounds",
        ));
    }
    let response = if method == "pointer.bundled" {
        sdk::platform::convert(&request).ok_or_else(|| Error::invalid("invalid pointer request"))?
    } else {
        convert(&request)
            .map_err(|_| Error::failed("pointer conversion failed or returned an invalid record"))?
    };
    #[cfg(target_os = "linux")]
    {
        json(
            response
                .events()
                .iter()
                .map(|e| obj!({"kind":e.kind, "code":e.code, "value":e.value}))
                .collect::<Vec<_>>(),
        )
    }
    #[cfg(windows)]
    record(&request, response)
}

#[cfg(windows)]
fn record(request: &sdk::Request, out: sdk::platform::Response) -> Result<Vec<u8>> {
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

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum DesktopInput {
    Key { code: u16, down: bool },
    Button { code: u16, down: bool },
    Motion { x: i32, y: i32 },
    Wheel { x: i32, y: i32 },
}

impl DesktopInput {
    fn event(self) -> Result<Event> {
        Ok(match self {
            Self::Key { code, down } if (1..=254).contains(&code) => Event::key(code, down),
            Self::Button { code, down } if (1..=5).contains(&code) => Event::button(code, down),
            Self::Motion { x, y } => Event::motion(x, y),
            Self::Wheel { x, y } => Event::wheel(x, y),
            _ => return Err(Error::invalid("invalid desktop key or button")),
        })
    }
}

#[derive(Deserialize)]
#[serde(remote = "sdk::Sample", deny_unknown_fields)]
struct Sample {
    x: u16,
    y: u16,
    #[serde(default)]
    pressure: u16,
    rotation: Option<u16>,
    tilt: Option<u8>,
    #[serde(default)]
    major: u16,
    #[serde(default)]
    minor: u16,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum PointerInput {
    Mouse {
        x: u16,
        y: u16,
    },
    Touch {
        slot: u8,
        #[serde(with = "Phase")]
        phase: sdk::Phase,
        touching: bool,
        #[serde(with = "Sample")]
        sample: sdk::Sample,
        tracking: Option<i32>,
        primary: Option<[u16; 2]>,
    },
    Pen {
        slot: u8,
        #[serde(with = "Phase")]
        phase: sdk::Phase,
        touching: bool,
        #[serde(with = "Sample")]
        sample: sdk::Sample,
        #[serde(default)]
        eraser: bool,
        #[serde(default)]
        buttons: u8,
    },
}

impl PointerInput {
    fn request(self) -> Result<Request> {
        let (slot, phase, contact, tracking, primary) = match self {
            Self::Mouse { x, y } => return Ok(Request::mouse(x, y)),
            Self::Touch {
                slot,
                phase,
                touching,
                sample,
                tracking,
                primary,
            } => {
                let contact = Contact {
                    tool: Tool::Touch(u32::from(slot)),
                    touching,
                    sample,
                };
                (slot, phase, contact, tracking.unwrap_or(-2), primary)
            }
            Self::Pen {
                slot,
                phase,
                touching,
                sample,
                eraser,
                buttons,
            } => {
                let contact = Contact {
                    tool: Tool::Pen { eraser, buttons },
                    touching,
                    sample,
                };
                (slot, phase, contact, 0, None)
            }
        };
        if tracking < -2
            || contact.sample.rotation == Some(u16::MAX)
            || contact.sample.tilt.is_some_and(|t| t > 90)
        {
            return Err(Error::invalid("invalid tracking, rotation or tilt"));
        }
        let mut request = Request::contact(usize::from(slot), contact, phase);
        request.tracking = tracking;
        if let Some([x, y]) = primary {
            request.primary = 1;
            request.primary_x = x;
            request.primary_y = y;
        }
        Ok(request)
    }
}

fn describe(r: &Request) -> Result<Vec<u8>> {
    json(obj!({
        "bounds":r.bounds, "kind":r.kind, "x":r.x, "y":r.y, "pressure":r.pressure,
        "rotation":r.rotation, "major":r.major, "minor":r.minor, "primary_x":r.primary_x,
        "primary_y":r.primary_y, "tracking":r.tracking, "phase":r.phase, "touching":r.touching,
        "eraser":r.eraser, "buttons":r.buttons, "tilt":r.tilt, "slot":r.slot, "primary":r.primary
    }))
}
