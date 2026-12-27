//! Cadence callbacks run on the capture worker, using only its original grants.
//! Losing the ability to repeat a picture must never discard a valid capture.
use super::*;

fn degrade(reported: &mut bool, reason: &str) {
    if !*reported {
        *reported = true;
        let _ = logger().record_warning(
            Warning::new(
                "Desktop repetition suspended",
                reason,
                "Capture continues without replaying the previous image",
            )
            .for_operation("capture.frame", FailureAction::Degrade),
        );
    }
}

pub(super) fn clock_for(peer: Option<Peer>) -> impl FnMut() -> Option<u64> {
    let mut previous = None;
    let mut reported = false;
    move || {
        let Some(peer) = &peer else {
            return Some(clock());
        };
        let value = peer
            .invoke("desktop.capture.clock", &[])
            .ok()
            .and_then(|bytes| bytes.try_into().ok())
            .map(u64::from_le_bytes);
        if let Some(now) = value
            && Some(now) >= previous
        {
            reported = false;
            previous = value;
            return value;
        }
        degrade(&mut reported, "The source clock failed or moved backwards");
        None
    }
}

pub(super) fn retainer(grant: Option<Mapper>) -> impl FnMut(&EncoderFrame) -> Option<EncoderFrame> {
    let mut reported = false;
    move |frame| {
        let Some(grant) = &grant else {
            return retain(frame);
        };
        match retained(grant, frame) {
            Ok(copy) => {
                reported = false;
                copy
            }
            Err(_) => {
                degrade(
                    &mut reported,
                    "The capture owner could not grant a valid independent image",
                );
                None
            }
        }
    }
}

fn retained(grant: &Mapper, frame: &EncoderFrame) -> Result<Option<EncoderFrame>> {
    let bytes = media::invoke_frame(&grant.source.0, "desktop.capture.retain", frame)?;
    let copy = match bytes.as_slice() {
        [] => return Ok(None),
        [1] => return Ok(retain(frame)),
        [2, packet @ ..] => Capturer::decode(packet, &grant.resources)?,
        _ => return Err(Error::invalid("invalid image retention reply")),
    };
    if frame.kind() != copy.kind()
        || frame.dimensions() != copy.dimensions()
        || frame.sequence() != copy.sequence()
        || frame.timestamp_ns() != copy.timestamp_ns()
        || frame.color() != copy.color()
        || !compatible(frame, &copy)
    {
        return Err(Error::invalid("retained image changed identity or lease"));
    }
    Ok(Some(copy))
}

fn compatible(frame: &EncoderFrame, copy: &EncoderFrame) -> bool {
    match (frame, copy) {
        (EncoderFrame::Cpu(a), EncoderFrame::Cpu(b)) => a.planes == b.planes && a.bytes == b.bytes,
        #[cfg(any(target_os = "linux", target_os = "freebsd"))]
        (EncoderFrame::DmaBuf(a), EncoderFrame::DmaBuf(b)) => {
            a.fourcc == b.fourcc && a.color == b.color && a.gamma_lut == b.gamma_lut
        }
        // A keyed mutex cannot be held simultaneously for two reads.
        (EncoderFrame::Native(a), EncoderFrame::Native(b)) => {
            use host::encoder::NativeSync::WindowsKeyedMutex;
            a.resource.handle() != b.resource.handle()
                || ![a.resource.synchronization(), b.resource.synchronization()]
                    .iter()
                    .any(|sync| matches!(sync, WindowsKeyedMutex { .. }))
        }
        _ => false,
    }
}
