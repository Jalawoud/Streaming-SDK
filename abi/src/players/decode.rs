//! Standalone client.video.decoder (ffmpeg-decoder/1), separate from video-decode/1.
use super::*;
use std::{
    ffi::{CStr, CString, c_void},
    ptr::{self, NonNull},
    sync::OnceLock,
};

type Api = streaming_client_decode::Api<Meta, Packet>;
type Clock = unsafe extern "C" fn() -> u64;

#[cfg(feature = "client")]
unsafe extern "C" {
    // Same pointer and time base as runtime/src/video.rs::decoder_api.
    pub(super) fn ml_frame_clock() -> u64;
}
#[cfg(not(feature = "client"))]
pub(super) unsafe extern "C" fn ml_frame_clock() -> u64 {
    use std::time::Instant;
    static START: OnceLock<Instant> = OnceLock::new();
    // Zero is reserved for an unknown timestamp.
    1 + START.get_or_init(Instant::now).elapsed().as_micros() as u64
}

// Exact StreamingFrameMeta and StreamingPyroPacket layouts from client/include.
#[derive(Clone, Copy, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
#[repr(C)]
pub(super) struct Meta {
    tags: [u32; 4],
    receive_us: u64,
    reassembled_us: u64,
    decode_submit_us: u64,
    lost_packets: u32,
    modeled_lead_us: u32,
    capture_host_us: u64,
}
#[derive(Clone, Copy, Deserialize)]
#[serde(deny_unknown_fields)]
#[repr(C)]
pub(super) struct Packet {
    size: u32,
    flags: u32,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Update {
    clock: Option<String>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Request {
    width: u32,
    height: u32,
    format: u32,
    #[serde(default)]
    system_hardware: bool,
    vaapi_path: Option<String>,
}

impl Request {
    fn frame_size(&self) -> Result<usize> {
        // Match Profile and the runtime's 4K allocation bound. A bridge
        // consumer can also decode smaller fixtures than playback Mode.
        if !(1..=8192).contains(&self.width)
            || !(1..=8192).contains(&self.height)
            || self.width * self.height > 3840 * 2160
            || !self.format.is_power_of_two()
            || self.format & 0xfff05 == 0
        {
            return Err(Error::invalid("invalid decoder format or dimensions"));
        }
        if self.vaapi_path.is_some() && (self.system_hardware || !cfg!(target_os = "linux"))
            || self.pyro() && (self.system_hardware || self.vaapi_path.is_some())
        {
            return Err(Error::invalid("invalid hardware decoder selection"));
        }
        let (w, h) = (self.width as usize, self.height as usize);
        let chroma = if self.format & 0xacc04 != 0 {
            w * h
        } else {
            w.div_ceil(2) * h.div_ceil(2)
        };
        Ok((w * h + 2 * chroma) * if self.format & 0xcaa00 != 0 { 2 } else { 1 })
    }

    fn pyro(&self) -> bool {
        self.format & 0xf0000 != 0
    }
}

#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct Unit {
    meta: Meta,
    packets: Vec<Packet>,
    critical_packets: u32,
}

impl Unit {
    fn parse(input: &[u8], pyro: bool) -> Result<(Self, &[u8])> {
        let split = input
            .iter()
            .take(256 * 1024 + 1)
            .position(|&b| b == b'\n')
            .ok_or_else(|| Error::invalid("expected a bounded packet header followed by LF"))?;
        let header: Self = parse(&input[..split])?;
        let data = &input[split + 1..];
        if data.is_empty()
            || data.len() > 64 * 1024 * 1024
            || header.packets.len() > 4096
            || header.critical_packets as usize > header.packets.len()
            || !pyro && !header.packets.is_empty()
        {
            return Err(Error::invalid("invalid access unit or packet map"));
        }
        let mut left = data.len();
        for packet in &header.packets {
            if packet.size == 0 || packet.size as usize > left || packet.flags > 2 {
                return Err(Error::invalid("invalid decoder packet size or flags"));
            }
            left -= packet.size as usize;
        }
        if !header.packets.is_empty() && left != 0 {
            return Err(Error::invalid("packet map does not cover the access unit"));
        }
        Ok((header, data))
    }
}

#[derive(Default)]
pub(super) struct Selection {
    selected: Option<(Api, Clock)>,
    decoder: Option<Decoder>,
}

impl Selection {
    fn update(&mut self, peer: Option<&Peer>, input: &[u8]) -> Result<Vec<u8>> {
        if self.decoder.is_some() {
            return Err(Error::invalid("close decoder before selecting a module"));
        }
        let req: Update = parse(input)?;
        self.selected = None;
        authorize(peer, &streaming_client_decode::MODULE, "decoder.updated", &req)?;
        let pin = req
            .clock
            .as_deref()
            .map(|name| resource(name, "decoder.clock"))
            .transpose()?;
        let clock: Clock = if let Some(pin) = &pin {
            let ptr = ptr::with_exposed_provenance::<Option<Clock>>(pin.address().get());
            if pin.len() != size_of::<Option<Clock>>() || !ptr.is_aligned() {
                return Err(Error::invalid("invalid decoder clock registration"));
            }
            // SAFETY: the registration is an immutable C clock function pointer
            // with a thread-safe, process-lifetime implementation.
            unsafe { ptr.read() }.ok_or_else(|| Error::invalid("null decoder clock"))?
        } else {
            // Common-C starts its monotonic epoch on the first read. Prime
            // it before the first submitted picture, where zero means unknown.
            // SAFETY: same no-argument process clock as the integrated player.
            unsafe { ml_frame_clock() };
            ml_frame_clock
        };
        // SAFETY: the host authorized native execution from its pinned
        // selection. Metadata and packet types match the SDK's C headers.
        let selected =
            unsafe { streaming_client_decode::updated::<Meta, Packet>(clock) }.map_err(|_| {
                Error::failed(
                    "decoder verification or initialization failed, use the bundled decoder",
                )
            })?;
        if let (Some(_), Some(pin)) = (&selected, pin) {
            // The library is process-resident, including after an endpoint
            // closes. updated() only accepts the original clock thereafter.
            static CLOCK_OWNER: OnceLock<Resource> = OnceLock::new();
            CLOCK_OWNER.get_or_init(|| pin);
        }
        self.selected = selected.map(|api| (api, clock));
        json(self.selected.is_some())
    }

    pub(super) fn call(
        &mut self,
        peer: Option<&Peer>,
        method: &str,
        input: &[u8],
    ) -> Result<Vec<u8>> {
        match method {
            "decoder.updated" => self.update(peer, input),
            "decoder.clock" => {
                empty(input)?;
                let clock = self
                    .selected
                    .as_ref()
                    .map_or(ml_frame_clock as Clock, |(_, c)| *c);
                // SAFETY: linked clock or the pinned process-wide callback.
                json(unsafe { clock() })
            }
            "decoder.open" => {
                if self.decoder.is_some() {
                    return Err(Error::invalid("close decoder first"));
                }
                let (api, _) = self
                    .selected
                    .ok_or_else(|| Error::invalid("select an updated decoder first"))?;
                let req: Request = parse(input)?;
                let size = req.frame_size()?;
                let device = req
                    .vaapi_path
                    .as_deref()
                    .map(|path| {
                        if !std::path::Path::new(path).is_absolute()
                            || path.chars().any(char::is_control)
                        {
                            return Err(Error::invalid("expected an absolute VA-API device path"));
                        }
                        CString::new(path).map_err(Error::invalid)
                    })
                    .transpose()?;
                authorize(peer, &streaming_client_decode::MODULE, method, &req)?;
                // SAFETY: the host approved this exact device and format. The
                // module borrows the path for open and owns the returned decoder.
                let handle = unsafe {
                    (api.open)(
                        device.as_ref().map_or(ptr::null(), |s| s.as_ptr()),
                        req.system_hardware.into(),
                        req.format as i32,
                        req.width,
                        req.height,
                    )
                };
                let context = NonNull::new(handle)
                    .ok_or_else(|| Error::failed("decoder rejected the requested mode"))?;
                self.decoder = Some(Decoder {
                    api,
                    context,
                    size,
                    pyro: req.pyro(),
                    pending: None,
                });
                json(object!({"frame_bytes":size}))
            }
            "decoder.close" => {
                empty(input)?;
                self.decoder = None;
                json(())
            }
            _ => self
                .decoder
                .as_mut()
                .ok_or_else(|| Error::invalid("open decoder first"))?
                .call(method, input),
        }
    }
}

struct Decoder {
    api: Api,
    context: NonNull<c_void>,
    size: usize,
    pyro: bool,
    pending: Option<Unit>,
}

impl Drop for Decoder {
    fn drop(&mut self) {
        // SAFETY: the table remains mapped and owns this unique decoder.
        unsafe { (self.api.close)(self.context.as_ptr()) };
    }
}

impl Decoder {
    fn failure(&self) -> Option<String> {
        // SAFETY: read the optional provider-owned C string synchronously
        // before calling any other function on this decoder.
        let s = unsafe { (self.api.failure)(self.context.as_ptr()) };
        if s.is_null() {
            return None;
        }
        let message: String = unsafe { CStr::from_ptr(s) }
            .to_string_lossy()
            .chars()
            .filter(|c| !c.is_control())
            .take(512)
            .collect();
        (!message.trim().is_empty()).then_some(message)
    }

    fn call(&mut self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        let context = self.context.as_ptr();
        if method != "decoder.send" {
            empty(input)?;
        }
        match method {
            "decoder.counts" => {
                let (mut acquired, mut released) = (0, 0);
                // SAFETY: exclusive decoder and two writable counters.
                unsafe { (self.api.counts)(context, &mut acquired, &mut released) };
                json(object!({"acquired":acquired,"released":released}))
            }
            "decoder.failure" => json(self.failure()),
            "decoder.reset" => {
                // SAFETY: exclusive, live decoder.
                unsafe { (self.api.reset)(context) };
                self.pending = None;
                json(())
            }
            "decoder.send" => {
                if self.pending.is_some() {
                    return Err(Error::invalid(
                        "receive or reset the pending PyroWave picture first",
                    ));
                }
                let (unit, bytes) = Unit::parse(input, self.pyro)?;
                // SAFETY: bounded access unit and immutable metadata, copied by send.
                let result = unsafe {
                    (self.api.send)(context, bytes.as_ptr(), bytes.len() as i32, &unit.meta)
                };
                if result < 0 {
                    return Err(Error::failed(format!(
                        "decoder rejected access unit ({result})"
                    )));
                }
                if self.pyro {
                    self.pending = Some(unit);
                }
                json(result)
            }
            "decoder.receive" => self.receive(),
            _ => Err(Error::unsupported()),
        }
    }

    fn receive(&mut self) -> Result<Vec<u8>> {
        let unit = self.pending.take().unwrap_or_default();
        let mut meta = Meta::default();
        let mut pixels = vec![0; self.size];
        // SAFETY: the writable frame has the negotiated planar size. The map
        // was validated against this exact unit and lives through the call.
        let n = unsafe {
            (self.api.receive)(
                self.context.as_ptr(),
                pixels.as_mut_ptr(),
                self.size as i32,
                &mut meta,
                unit.packets.as_ptr(),
                unit.packets.len(),
                unit.critical_packets,
            )
        };
        if n == 0 {
            return Ok(Vec::new());
        }
        let mut out = if n == self.size as i32 {
            json(object!({"status":"frame","meta":meta}))?
        } else if n == -2 && self.pyro && !unit.packets.is_empty() {
            pixels.clear();
            let reason = self
                .failure()
                .unwrap_or_else(|| "PyroWave rejected the access unit".into());
            json(object!({"status":"skipped","reason":reason,"meta":meta}))?
        } else {
            let reason = self
                .failure()
                .unwrap_or_else(|| "no decoder details".into());
            return Err(Error::failed(format!(
                "decoder could not output a complete planar frame ({n}): {reason}"
            )));
        };
        out.push(b'\n');
        out.extend(pixels);
        Ok(out)
    }
}
