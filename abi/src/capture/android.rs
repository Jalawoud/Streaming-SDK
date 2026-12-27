//! The application supplies the authorized MediaProjection and lends an ImageReader plane.
use super::*;
use host::{
    encoder::ColorInfo,
    lifecycle::ProviderScope,
    logging::Logger,
    stream::android::{self, FrameSender, ImageCapture, Rgba8888, Submission},
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Plane {
    width: u32,
    height: u32,
    row_stride: usize,
    pixel_stride: usize,
    color: Option<ColorInfo>,
    sequence: u64,
    timestamp_ns: u64,
}

fn unpack(input: &[u8]) -> Result<(Rgba8888, u64, u64, &[u8])> {
    let end = input
        .iter()
        .take(8193)
        .position(|&b| b == b'\n')
        .ok_or_else(|| Error::invalid("expected ImageReader metadata line"))?;
    let p: Plane = parse(&input[..end])?;
    Ok((
        Rgba8888 {
            width: p.width,
            height: p.height,
            row_stride: p.row_stride,
            pixel_stride: p.pixel_stride,
            color: p.color,
        },
        p.sequence,
        p.timestamp_ns,
        &input[end + 1..],
    ))
}

pub(super) fn convert(input: &[u8]) -> Result<Vec<u8>> {
    let (layout, sequence, timestamp_ns, bytes) = unpack(input)?;
    let frame = layout
        .frame(bytes, sequence, timestamp_ns)
        .map_err(Error::invalid)?;
    crate::encoder::media::encode_frame(&frame)
}

pub(super) struct Projection {
    scope: ProviderScope,
    sender: FrameSender,
    provider: ImageCapture,
}
impl Projection {
    pub fn open() -> Self {
        let scope = ProviderScope::new(Logger::stderr("android.capture"));
        let (sender, provider) = android::capture_session(&scope.context());
        scope.started();
        Self {
            scope,
            sender,
            provider,
        }
    }
    pub fn submit(&self, input: &[u8]) -> Result<Vec<u8>> {
        let (layout, sequence, timestamp_ns, bytes) = unpack(input)?;
        match self
            .sender
            .submit(layout, bytes, sequence, timestamp_ns)
            .map_err(Error::invalid)?
        {
            Submission::Queued => json("Queued"),
            Submission::Replaced => json("Replaced"),
        }
    }
    pub fn take(&mut self) -> Result<Vec<u8>> {
        match checked("android.capture", |d| self.provider.capture(d))? {
            None => Ok(Vec::new()),
            Some(frame) => crate::encoder::media::encode_frame(&frame),
        }
    }
}
impl Drop for Projection {
    fn drop(&mut self) {
        self.sender.close();
        self.scope.finish_with(|| self.provider.cleanup());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn android_slot_keeps_last_valid_submission_and_revocation_discards_it() {
        let mut s = open(b"{}", None).unwrap();
        let plane = |sequence: u64| {
            let mut bytes=json(serde_json::json!({"width":2,"height":2,"row_stride":12,"pixel_stride":5,"sequence":sequence,"timestamp_ns":100})).unwrap();
            bytes.push(b'\n');
            bytes.extend(0..21);
            bytes
        };
        assert!(s.call("android.submit", &plane(1)).is_err());
        s.call("android.open", &[]).unwrap();
        assert_eq!(s.call("android.submit", &plane(2)).unwrap(), br#""Queued""#);
        assert_eq!(
            s.call("android.submit", &plane(1)).unwrap(),
            br#""Replaced""#
        );
        let mut bad = plane(3);
        bad.pop();
        assert!(s.call("android.submit", &bad).is_err());
        let bytes = s.call("android.capture", &[]).unwrap();
        assert_eq!(bytes, s.call("android.frame", &plane(1)).unwrap());
        let EncoderFrame::Cpu(f) = crate::encoder::media::decode_frame(&bytes).unwrap() else {
            panic!()
        };
        assert_eq!((f.sequence, f.timestamp_ns), (1, 100));
        assert_eq!(
            f.bytes,
            [0, 1, 2, 3, 5, 6, 7, 8, 12, 13, 14, 15, 17, 18, 19, 20]
        );
        assert!(s.call("android.capture", &[]).unwrap().is_empty());
        s.call("android.submit", &plane(4)).unwrap();
        s.call("android.close", &[]).unwrap();
        assert!(s.call("android.capture", &[]).is_err());
        s.call("android.open", &[]).unwrap();
        assert!(s.call("android.capture", &[]).unwrap().is_empty());
    }
}
