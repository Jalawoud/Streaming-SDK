use super::*;
#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Event {
    kind: u32,
    flags: u32,
    modifiers: u32,
    code: u32,
    width: u32,
    height: u32,
    x: i32,
    y: i32,
    dx: i32,
    dy: i32,
    finger: i64,
    key: Option<String>,
    layer: Option<usize>,
    watch: Vec<usize>,
    poll: Option<usize>,
    pressure: f32,
    contacts_supported: u32,
    now_us: u64,
    viewport: Option<[[f32; 4]; 2]>,
}
#[repr(C)]
struct Focused {
    kind: u32,
    flags: u32,
    modifiers: u32,
    code: u32,
    width: u32,
    height: u32,
    x: i32,
    y: i32,
    dx: i32,
    dy: i32,
    finger: i64,
    pressure: f32,
    contacts_supported: u32,
    now_us: u64,
    viewport: [[f32; 4]; 2],
}
#[derive(Serialize, Default, Clone, Copy)]
#[repr(C)]
struct Report {
    kind: u32,
    modifiers: u32,
    x: i32,
    y: i32,
}
#[derive(Serialize, Default, Clone, Copy)]
#[repr(C)]
struct Extended {
    #[serde(flatten)]
    base: Report,
    pointer_id: u32,
    phase: u8,
    tool: u8,
    buttons: u8,
    tilt: u8,
    pressure: f32,
    major: f32,
    minor: f32,
    rotation: u16,
}
#[repr(C)]
struct Mapper {
    base: streaming_client_plugins::native::Table,
    map: Option<
        unsafe extern "C" fn(*mut std::ffi::c_void, *const Focused, *mut Extended, u32) -> i32,
    >,
}
impl Media {
    pub(super) fn desktop(&self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        let event: Event = parse(input)?;
        let focused = method == "media.focused";
        if !(1..=10).contains(&event.kind)
            || event.flags > 15
            || event.width == 0
            || event.height == 0
            || (event.kind == 10) != event.poll.is_some()
            || event.kind == 10 && !focused
            || event.key.is_some() && event.kind > 2
            || event.watch.len() > 16
            || !(0.0..=1.0).contains(&event.pressure)
        {
            return Err(Error::invalid("invalid focused input"));
        }
        let mut request = Focused {
            kind: event.kind,
            flags: event.flags,
            modifiers: event.modifiers,
            code: event.code,
            width: event.width,
            height: event.height,
            x: event.x,
            y: event.y,
            dx: event.dx,
            dy: event.dy,
            finger: event.finger,
            pressure: event.pressure,
            contacts_supported: event.contacts_supported,
            now_us: event.now_us,
            viewport: event.viewport.unwrap_or([[0., 0., 1., 1.]; 2]),
        };
        let mut order = Vec::new();
        for i in event.watch {
            if !order.contains(&(i, 16)) {
                order.push((i, 16))
            }
        }
        if let Some(i) = event.layer {
            order.push((i, 32))
        }
        if let Some(index) = event.poll {
            order.push((index, 0))
        } else {
            let mut append = |key: &str| {
                for pos in 0..self.session.len() {
                    let Some(i) = self.session.claim(key, pos) else {
                        break;
                    };
                    if !order.contains(&(i, 0)) {
                        order.push((i, 0))
                    }
                }
            };
            if let Some(key) = event.key {
                append(&streaming_client_plugins::packaged::key_claim(&key))
            }
            append(match event.kind {
                1 | 2 => "input.keys",
                3..=6 => "input.mouse",
                _ => "input.touch",
            });
        }
        for (i, reason) in order {
            let (table, ctx) = self
                .session
                .get(i)
                .ok_or_else(|| Error::invalid("invalid desktop provider"))?;
            request.flags = event.flags | reason;
            // SAFETY: only trusted desktop implementations, size-checked v1 or extended tables
            // and matching repr(C) records. All callback data lives through the call.
            let map = unsafe { &*table };
            if map.capabilities & 64 != 0 {
                if !focused {
                    return Err(Error::invalid("use media.focused with an extended mapper"));
                }
                if (map.size as usize) < size_of::<Mapper>() {
                    return Err(Error::failed("short mapper table"));
                }
                let f = unsafe { &*table.cast::<Mapper>() }
                    .map
                    .ok_or_else(Error::unsupported)?;
                let mut reports = [Extended::default(); 32];
                let count = unsafe { f(ctx, &request, reports.as_mut_ptr(), 32) };
                if count == -2 {
                    continue;
                }
                let values = reports
                    .get(..count as usize)
                    .ok_or_else(|| Error::failed("extended mapper failed"))?;
                if reason != 16 {
                    return json(values);
                }
            } else if event.kind != 10 {
                let f = map.desktop.ok_or_else(Error::unsupported)?;
                let mut reports = [Report::default(); 32];
                let count = unsafe {
                    f(
                        ctx,
                        std::ptr::from_ref(&request).cast(),
                        reports.as_mut_ptr().cast(),
                        32,
                    )
                };
                if count == -2 {
                    continue;
                }
                let values = reports
                    .get(..count as usize)
                    .ok_or_else(|| Error::failed("desktop mapper failed"))?;
                if reason != 16 {
                    return json(values);
                }
            }
        }
        json(())
    }
}
