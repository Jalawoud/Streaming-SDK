//! A CUDA effect belongs to its opening thread and the original context pin.
use super::*;
use host::logging::{Diagnostic, Logger, Warning};
use std::{
    ffi::c_void,
    mem::ManuallyDrop,
    num::NonZeroUsize,
    sync::mpsc::{self, Receiver},
};
use streaming_host_encode_truehdr::linux::{
    GpuBuffer, GpuProcessor, OpenFailure, ProcessingFailure, runtime_root,
};

const RGBA: &str = "cuda.rgba8";
const PQ: &str = "cuda.rgb10a2";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Open {
    context: String,
    width: u32,
    height: u32,
    settings: RtxHdrSettings,
    input: Option<String>,
    output: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Submit {
    frame: String,
    settings: RtxHdrSettings,
}

#[derive(Default)]
pub(super) struct Cuda {
    session: Option<Session>,
    unresolved: bool,
}

struct Session {
    processor: GpuProcessor,
    // Unwind, unresolved teardown or a missing current-context confirmation
    // must never run a release callback that could free a live GPU allocation.
    pins: ManuallyDrop<Pins>,
    peer: Peer,
    diagnostics: Receiver<Diagnostic>,
}

struct Pins {
    pending: Option<Resource>,
    images: Option<[Resource; 2]>,
    context: Resource,
    width: u32,
    height: u32,
}

impl Pins {
    fn acquire(request: &Open, packed: bool) -> Result<Self> {
        let Open {
            width,
            height,
            settings,
            ..
        } = *request;
        validate(settings)?;
        if !(16..=8192).contains(&width) || !(16..=8192).contains(&height) {
            return Err(Error::invalid("Invalid TrueHDR image dimensions"));
        }
        let context = opaque(&request.context, "cuda.context")?;
        let images = match (&request.input, &request.output, packed) {
            (None, None, false) => None,
            (Some(src), Some(dst), true) => {
                let a = resource(src, RGBA)?;
                let b = resource(dst, PQ)?;
                let bytes = (width * height * 4) as usize;
                if a.len() < bytes
                    || b.len() < bytes
                    || a.address().get().abs_diff(b.address().get()) < bytes
                    || [&a, &b]
                        .iter()
                        .any(|r| !r.address().get().is_multiple_of(4))
                {
                    return Err(Error::invalid("Expected two distinct packed CUDA images"));
                }
                Some([a, b])
            }
            _ => {
                return Err(Error::invalid(
                    "Supply input and output only for packed CUDA images",
                ));
            }
        };
        Ok(Self {
            context,
            images,
            width,
            height,
            pending: None,
        })
    }

    fn approve(
        &self,
        peer: &Peer,
        operation: &str,
        settings: Option<RtxHdrSettings>,
        frame: Option<&Resource>,
    ) -> Result<()> {
        let mut views = vec![borrow("context", &self.context)];
        if let Some([a, b]) = &self.images {
            views.extend([borrow("input", a), borrow("output", b)]);
        }
        if let Some(pin) = frame.or(self.pending.as_ref()) {
            views.push(borrow("frame", pin));
        }
        authorize(
            peer,
            json!({
                "operation": operation, "width": self.width, "height": self.height,
                "settings": settings,
            }),
            &views,
        )
    }
}

fn failure(reason: &str, retired: bool) -> Result<Vec<u8>> {
    json(json!({"Err":{"reason":reason,"retired":retired}}))
}

/// Relay only after the SDK operation so a diagnostic cannot switch its context.
/// Keep the staging reason in the reply even if the diagnostic callback failed.
fn report(receiver: &Receiver<Diagnostic>, peer: &Peer) -> Option<Warning> {
    let mut staging = None;
    for message in receiver.try_iter() {
        if let Ok(payload) = json(&message) {
            let _ = peer.invoke("hdr.diagnostic", &payload);
        }
        if let Diagnostic::Warning(w) = message
            && w.operation == "truehdr.images"
        {
            staging = Some(w);
        }
    }
    staging
}

impl Cuda {
    pub(super) fn call(
        &mut self,
        method: &str,
        input: &[u8],
        peer: Option<&Peer>,
    ) -> Result<Vec<u8>> {
        match method {
            "runtime_root" => {
                empty(input)?;
                json(runtime_root())
            }
            "open_in_current_context" | "open_with_packed_buffers" => {
                let peer = peer.ok_or_else(|| Error::invalid("A CUDA host peer is required"))?;
                self.start(method, parse(input)?, peer)
            }
            "uses_packed_buffers" => {
                empty(input)?;
                json(self.active()?.processor.uses_packed_buffers())
            }
            "process" | "process_with_output" | "enqueue_with_release" => {
                self.active()?.submit(method, parse(input)?)
            }
            "is_idle" => {
                empty(input)?;
                let s = self.active()?;
                s.pins.approve(&s.peer, method, None, None)?;
                // SAFETY: the trusted peer confirms the original context is current.
                let idle = unsafe { s.processor.is_idle() };
                if idle {
                    s.pins.pending.take();
                }
                json(idle)
            }
            "retire" => {
                empty(input)?;
                let s = self.active()?;
                s.pins.approve(&s.peer, method, None, None)?;
                match self.session.take().expect("checked above").finish() {
                    Ok(()) => json(json!({"Ok":null})),
                    Err(reason) => {
                        self.unresolved = true;
                        failure(reason, false)
                    }
                }
            }
            _ => Err(Error::unsupported()),
        }
    }

    fn active(&mut self) -> Result<&mut Session> {
        self.session
            .as_mut()
            .ok_or_else(|| Error::failed("No active CUDA effect"))
    }

    fn start(&mut self, method: &str, request: Open, peer: &Peer) -> Result<Vec<u8>> {
        if self.session.is_some() || self.unresolved {
            return Err(Error::failed("A previous CUDA effect has not retired"));
        }
        let pins = Pins::acquire(&request, method == "open_with_packed_buffers")?;
        let size = (pins.width, pins.height);
        let settings = request.settings;
        let root = runtime_root();
        let (sender, diagnostics) = mpsc::channel();
        let log = Logger::with_diagnostics(move |d| {
            sender.send(d.clone()).map_err(std::io::Error::other)
        });
        pins.approve(peer, method, Some(settings), None)?;
        let pins = ManuallyDrop::new(pins);
        // SAFETY: host-approved context and non-overlapping typed allocations.
        // Only the SDK's host runtime directory is used. All pins survive setup
        // and are released only on confirmed retirement.
        let result = unsafe {
            match &pins.images {
                Some([src, dst]) => GpuProcessor::open_with_packed_buffers(
                    &root,
                    size,
                    settings,
                    &log,
                    Some([src.address().get() as u64, dst.address().get() as u64]),
                ),
                None => GpuProcessor::open_in_current_context(&root, size, settings, &log),
            }
        };
        let staging = report(&diagnostics, peer);
        match result {
            Ok(processor) => {
                let packed = processor.uses_packed_buffers();
                self.session = Some(Session {
                    processor,
                    pins,
                    peer: peer.clone(),
                    diagnostics,
                });
                json(json!({"Ok":{"packed":packed,"staging":staging}}))
            }
            Err(error) => {
                let retired = matches!(error, OpenFailure::Retired(_));
                if retired {
                    drop(ManuallyDrop::into_inner(pins));
                } else {
                    self.unresolved = true;
                }
                failure(error.reason(), retired)
            }
        }
    }
}

impl Drop for Cuda {
    fn drop(&mut self) {
        let Some(s) = self.session.take() else { return };
        if s.pins.approve(&s.peer, "retire", None, None).is_ok() {
            let _ = s.finish();
        } else {
            // GPU work might still own these pins. GpuProcessor::drop records
            // a cleanup warning and abandons the effect without driver calls.
            drop(s.processor);
            report(&s.diagnostics, &s.peer);
        }
    }
}

impl Session {
    fn finish(self) -> std::result::Result<(), &'static str> {
        // SAFETY: explicit or close-time authorization checked the context.
        // Retire waits for the stream including any deferred output signal.
        let result = unsafe { self.processor.retire() };
        report(&self.diagnostics, &self.peer);
        if result.is_ok() {
            drop(ManuallyDrop::into_inner(self.pins));
        }
        result
    }

    fn submit(&mut self, method: &str, request: Submit) -> Result<Vec<u8>> {
        if self.pins.pending.is_some() {
            return Err(Error::failed(
                "Confirm CUDA completion with is_idle before submitting",
            ));
        }
        let settings = request.settings;
        validate(settings)?;
        let frame = opaque(&request.frame, "cuda.frame")?;
        self.pins
            .approve(&self.peer, method, Some(settings), Some(&frame))?;
        self.pins.pending = Some(frame);
        let transfer = Transfer {
            peer: &self.peer,
            frame: self.pins.pending.as_ref().expect("installed frame"),
            width: self.pins.width,
            height: self.pins.height,
        };
        let produce = |image, stream| transfer.send("hdr.produce", image, Some(stream));
        let deferred = method == "enqueue_with_release";
        // SAFETY: authorization covers the original current context, stream
        // submissions and all resources in this frame. The host may only queue
        // work on this stream. The frame pin precedes the first callback.
        let result = unsafe {
            match method {
                "process" => self
                    .processor
                    .process(settings, produce)
                    .and_then(|output| {
                        transfer.send("hdr.output", output, None).map_err(|cause| {
                            ProcessingFailure {
                                cause,
                                retired: true,
                            }
                        })
                    }),
                "process_with_output" => self
                    .processor
                    .process_with_output(settings, produce, |image, stream| {
                        transfer.send("hdr.consume", image, Some(stream))
                    })
                    .map(|_| ()),
                _ => self
                    .processor
                    .enqueue_with_release(settings, produce, |image, stream| {
                        transfer.send("hdr.release", image, Some(stream))
                    }),
            }
        };
        report(&self.diagnostics, &self.peer);
        let settled = match &result {
            Ok(()) => !deferred,
            Err(error) => error.retired,
        };
        if settled {
            self.pins.pending.take();
        }
        match result {
            Ok(()) => json(json!({"Ok":{"pending":deferred}})),
            Err(error) => failure(error.cause, error.retired),
        }
    }
}

struct Transfer<'a> {
    peer: &'a Peer,
    frame: &'a Resource,
    width: u32,
    height: u32,
}

impl Transfer<'_> {
    fn send(
        &self,
        method: &str,
        image: GpuBuffer,
        stream: Option<*mut c_void>,
    ) -> std::result::Result<(), &'static str> {
        const INVALID: &str = "Invalid CUDA image or stream";
        let address = usize::try_from(image.pointer)
            .ok()
            .and_then(NonZeroUsize::new)
            .ok_or(INVALID)?;
        let row = self.width as usize * 4;
        let len = (self.height as usize - 1)
            .checked_mul(image.pitch)
            .and_then(|bytes| bytes.checked_add(row))
            .ok_or(INVALID)?;
        if image.pitch < row
            || len > isize::MAX as usize
            || address.get().checked_add(len).is_none()
        {
            return Err(INVALID);
        }
        let format = if method == "hdr.produce" { RGBA } else { PQ };
        let mut views = vec![
            borrow("frame", self.frame),
            View::new("image", format, address, len),
        ];
        if let Some(stream) = stream {
            views.push(View::new(
                "stream",
                "cuda.stream",
                NonZeroUsize::new(stream.expose_provenance()).ok_or(INVALID)?,
                0,
            ));
        }
        let data = json(json!({"width": self.width, "height": self.height, "pitch": image.pitch}))
            .map_err(|_| INVALID)?;
        match self
            .peer
            .invoke_borrowed(method, &data, &views)
            .and_then(|reply| parse::<bool>(&reply))
        {
            Ok(true) => Ok(()),
            _ => Err(match method {
                "hdr.produce" => "The host did not confirm writing the TrueHDR input",
                "hdr.release" => "The host did not confirm the TrueHDR output completion signal",
                _ => "The host did not confirm reading the TrueHDR output",
            }),
        }
    }
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
