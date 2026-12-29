//! Worker-side view of host-copied media. Plane pointers borrow only the
//! isolated process's own validated receive buffer for this call.
use super::{
    bindings::{Host, Media, Outcome, Plane, RawFormat},
    media::pixel_format,
    stream,
};
use streaming_host_sdk::session::{
    StreamInfo,
    media_copy::{Layout, Receipt, Sample},
};

/// Use as the callback to streaming_host_sdk::session::media_copy::serve.
pub fn observe(host: &mut Host, info: &StreamInfo, sample: Sample, data: &[u8]) -> Receipt {
    let description = stream(info);
    let Sample {
        sequence,
        timestamp_ns,
        layout,
    } = sample;
    let mut planes = [Plane::default(); 3];
    let view = match layout {
        Layout::Cpu {
            width,
            height,
            format,
        } => {
            let Ok((packed, size)) = sample.planes() else {
                return Receipt::Failed;
            };
            if data.len() != size {
                return Receipt::Failed;
            }
            let mut count = 0;
            for plane in packed.into_iter().take_while(|p| p.rows > 0) {
                let end = plane.offset + plane.rows * plane.stride;
                planes[count] = Plane::cpu(&data[plane.offset..end], plane.stride as u32);
                count += 1;
            }
            Media::RawVideo {
                sequence,
                timestamp_ns,
                width,
                height,
                format: RawFormat::Cpu(pixel_format(format)),
                planes: &planes[..count],
            }
        }
        Layout::Video {
            keyframe,
            after_invalidation,
        } => Media::CodedVideo {
            sequence,
            timestamp_ns,
            codec: description.codec,
            keyframe,
            after_invalidation,
            data,
        },
        Layout::Opus => Media::Opus {
            sequence,
            timestamp_ns,
            data,
        },
    };
    match host.observe(&description, view) {
        Ok(reply) => match reply.outcome {
            Outcome::Fulfilled => Receipt::Fulfilled,
            Outcome::Fallback(_) => Receipt::Fallback,
            Outcome::Degraded(_) => Receipt::Degraded,
        },
        Err(_) => Receipt::Failed,
    }
}
