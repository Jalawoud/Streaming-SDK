//! Synthetic provider using the SDK's normal private control and media channels.
//! Fixtures with matching frame and access unit bytes live in encoder_cases.py.
use streaming_host_sdk::{
    encoder::*, lifecycle::ProviderContext, outcome::Decision, participation::Region,
};

#[derive(Default)]
struct Encoder {
    queued: Option<AccessUnit>,
    keyframe: bool,
    pending: bool,
    hint: Option<u64>,
}

impl EncoderProvider for Encoder {
    fn enumerate(&self) -> EncoderResult<Vec<EncoderCandidate>> {
        Ok(vec![EncoderCandidate {
            id: "software".into(),
            name: "Test".into(),
            hardware: false,
            codecs: vec![Codec::H264],
            inputs: vec![FrameKind::Cpu(PixelFormat::Rgba8)],
        }])
    }

    fn probe(&self, name: &str, config: &EncoderConfig, _: &ProviderContext) -> EncoderResult<()> {
        if name != "software"
            || config.codec != Codec::H264
            || config.input != FrameKind::Cpu(PixelFormat::Rgba8)
            || (config.width, config.height) != (16, 16)
        {
            return Err(EncoderError::new(
                EncoderErrorKind::Unsupported,
                "Expected the test RGBA route",
            ));
        }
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

impl EncoderSession for Encoder {
    fn set_regions(&mut self, sequence: u64, regions: &[Region]) {
        self.hint = match regions {
            [] => None,
            [
                Region {
                    x: 1,
                    y: 2,
                    width: 8,
                    height: 6,
                    qp_delta: -4,
                },
            ] => Some(sequence),
            _ => panic!("unexpected region contents"),
        };
    }

    fn control(&mut self, control: EncoderControl) -> EncoderResult<ControlResult> {
        if control != EncoderControl::RequestKeyframe {
            return Ok(ControlResult::Unsupported);
        }
        self.keyframe = true;
        Ok(ControlResult::Applied)
    }

    fn submit_reported(
        &mut self,
        frame: EncoderFrame,
        decision: &mut Decision,
    ) -> EncoderResult<SubmitResult> {
        let hint = self.hint.take();
        if self.queued.is_some() {
            return Ok(decision.fulfill(SubmitResult::Busy(frame)));
        }
        let EncoderFrame::Cpu(frame) = frame else {
            panic!("expected CPU input")
        };
        assert_eq!(frame.format, PixelFormat::Rgba8);
        assert_eq!((frame.width, frame.height), (16, 16));
        assert!(frame.bytes.iter().copied().eq((0..=255).cycle().take(1024)));
        let marker = hint.map_or(0, |sequence| {
            assert_eq!(frame.sequence, sequence);
            4
        });
        self.queued = Some(AccessUnit {
            bytes: vec![0, 0, 0, 1, 0x65, 0xff, b'\n', marker],
            sequence: frame.sequence,
            timestamp_ns: frame.timestamp_ns,
            keyframe: std::mem::take(&mut self.keyframe),
            after_reference_invalidation: false,
            pyrowave: None,
        });
        self.pending = true;
        Ok(decision.fulfill(SubmitResult::Accepted))
    }

    fn poll(&mut self) -> EncoderResult<Option<AccessUnit>> {
        // Delay each unit by one poll so clients can observe the readiness hint.
        if std::mem::take(&mut self.pending) {
            return Ok(None);
        }
        Ok(self.queued.take())
    }

    fn output_due(&mut self) -> EncoderResult<bool> {
        Ok(self.queued.is_some())
    }

    fn drain(&mut self) -> EncoderResult<DrainResult> {
        Ok(self
            .queued
            .take()
            .map_or(DrainResult::Complete, DrainResult::Output))
    }
}

fn main() -> std::io::Result<()> {
    worker::publish(Encoder::default())
}
