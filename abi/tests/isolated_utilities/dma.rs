//! Synthetic encoder for the opt-in Linux surface transport check.
use std::os::fd::AsRawFd;
use streaming_host_sdk::{
    encoder::*, lifecycle::ProviderContext, outcome::Decision, stream::dmabuf::FrameColor,
};

unsafe extern "C" {
    fn inspect_pattern(fd: i32, fence: i32) -> i32;
}

#[derive(Default)]
struct Probe(Option<AccessUnit>);

impl EncoderProvider for Probe {
    fn enumerate(&self) -> EncoderResult<Vec<EncoderCandidate>> {
        Ok(vec![EncoderCandidate {
            id: "linear".into(),
            name: "Synthetic".into(),
            hardware: false,
            codecs: vec![Codec::H264],
            inputs: vec![FrameKind::DmaBuf],
        }])
    }

    fn probe(&self, name: &str, config: &EncoderConfig, _: &ProviderContext) -> EncoderResult<()> {
        assert_eq!(name, "linear");
        assert_eq!(config.input, FrameKind::DmaBuf);
        assert_eq!((config.width, config.height), (64, 64));
        config.validate()
    }

    fn open(
        &self,
        name: &str,
        config: &EncoderConfig,
        context: &ProviderContext,
    ) -> EncoderResult<Box<dyn EncoderSession>> {
        self.probe(name, config, context)?;
        Ok(Box::new(Self::default()))
    }
}

impl EncoderSession for Probe {
    fn submit_reported(
        &mut self,
        frame: EncoderFrame,
        decision: &mut Decision,
    ) -> EncoderResult<SubmitResult> {
        let EncoderFrame::DmaBuf(frame) = frame else {
            panic!("expected a DMA-BUF")
        };
        assert_eq!((frame.width, frame.height), (64, 64));
        assert_eq!(
            (frame.fourcc, frame.modifier),
            (u32::from_le_bytes(*b"XR24"), 0)
        );
        assert_eq!(frame.color, FrameColor::Srgb);
        let [plane] = frame.planes.as_slice() else {
            panic!("expected one plane")
        };
        assert_eq!((plane.offset, plane.pitch), (0, 256));
        let fence = plane
            .acquire_fence
            .as_ref()
            .expect("required acquire fence");
        // SAFETY: the test owner supplies one allocated 16 KiB surface.
        // This synchronous check borrows both descriptors, never ownership.
        let marker = unsafe { inspect_pattern(plane.dma_buf.as_raw_fd(), fence.as_raw_fd()) };
        let seed = u8::try_from(marker).expect("bad test pattern or sync_file");
        let gamma = frame.gamma_lut.as_ref().expect("required frame sidecar");
        assert_eq!((gamma.source().crtc_id, gamma.source().blob_id), (9, 11));
        let sample = gamma.sample([0, 65535, 0]);
        assert_eq!(sample, [7, 611, 59]);
        assert!(self.0.is_none());
        self.0 = Some(AccessUnit {
            bytes: vec![0, 0, 1, 0x65, seed, sample[2] as u8],
            sequence: frame.sequence,
            timestamp_ns: frame.timestamp_ns,
            keyframe: true,
            after_reference_invalidation: false,
            pyrowave: None,
        });
        Ok(decision.fulfill(SubmitResult::Accepted))
    }

    fn poll(&mut self) -> EncoderResult<Option<AccessUnit>> {
        Ok(self.0.take())
    }

    fn drain(&mut self) -> EncoderResult<DrainResult> {
        Ok(self
            .0
            .take()
            .map_or(DrainResult::Complete, DrainResult::Output))
    }
}

fn main() -> std::io::Result<()> {
    worker::publish(Probe::default())
}
