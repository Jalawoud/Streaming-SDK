//! CPU pipe qualification. Echo marked input bytes, without claiming codec support.
use streaming_host_module_state::{
    Database, Error, PluginSettings, VerifiedModule,
    interfaces::{SignedEncoderProvider, WorkerMedia},
    permissions,
};
use streaming_host_sdk::{
    encoder::*,
    lifecycle::{ProviderContext, ProviderScope},
    logging::Logger,
    outcome::Decision,
};
struct Echo(Option<AccessUnit>);
impl EncoderProvider for Echo {
    fn enumerate(&self) -> EncoderResult<Vec<EncoderCandidate>> {
        Ok(vec![EncoderCandidate {
            id: "echo".into(),
            name: "Pipe fixture".into(),
            hardware: false,
            codecs: vec![Codec::H264],
            inputs: vec![FrameKind::Cpu(PixelFormat::Bgra8)],
        }])
    }
    fn probe(&self, _: &str, c: &EncoderConfig, _: &ProviderContext) -> EncoderResult<()> {
        c.validate()
    }
    fn open(
        &self,
        _: &str,
        c: &EncoderConfig,
        _: &ProviderContext,
    ) -> EncoderResult<Box<dyn EncoderSession>> {
        c.validate()?;
        Ok(Box::new(Self(None)))
    }
}
impl EncoderSession for Echo {
    fn submit_reported(
        &mut self,
        frame: EncoderFrame,
        d: &mut Decision,
    ) -> EncoderResult<SubmitResult> {
        let EncoderFrame::Cpu(f) = frame else {
            panic!("expected CPU input")
        };
        assert_eq!(f.bytes.len(), 256 * 256 * 4);
        let private = streaming_host_sdk::state::worker::private().unwrap();
        assert_eq!(private.read_file("palette").unwrap(), [9]);
        assert!(private.write_file("palette", b"denied").is_err());
        assert!(private.read_file("other").is_err());
        assert_eq!(private.read_file("palette").unwrap(), [9]);
        self.0 = Some(AccessUnit {
            sequence: f.sequence,
            timestamp_ns: f.timestamp_ns,
            bytes: f.bytes,
            keyframe: true,
            after_reference_invalidation: false,
            pyrowave: None,
        });
        Ok(d.fulfill(SubmitResult::Accepted))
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
pub fn serve() -> std::io::Result<()> {
    worker::publish(Echo(None))
}
pub fn exercise(
    module: VerifiedModule,
    db: &Database,
    account: Option<streaming_sandbox::WorkerAccount>,
) -> Result<(), Error> {
    let provider = SignedEncoderProvider::new(module, account, WorkerMedia::default())?
        .with_settings(PluginSettings::new(db.clone()))
        .for_playback()?;
    let r = provider.review()?;
    permissions::decide(
        db,
        permissions::Decision {
            owner: r.owner,
            artifact: r.artifact,
            scope: r.scope,
            revision: r.revision,
            action: permissions::Action::Approve,
            optional: vec![],
            confirm_combinations: vec![],
        },
    )?;
    let mut scope = ProviderScope::new(Logger::stderr("test-pipe"));
    let config = EncoderConfig::new(
        Codec::H264,
        256,
        256,
        FrameRate {
            numerator: 60,
            denominator: 1,
        },
        1_000_000,
        FrameKind::Cpu(PixelFormat::Bgra8),
    );
    let mut s = provider.open("echo", &config, &scope.context())?;
    let bytes: Vec<u8> = (0..256 * 256 * 4).map(|i| (i % 251) as u8).collect();
    let input = CpuFrame {
        width: 256,
        height: 256,
        sequence: 307,
        timestamp_ns: 29,
        format: PixelFormat::Bgra8,
        color: None,
        bytes: bytes.clone(),
        planes: vec![CpuPlane {
            offset: 0,
            stride: 1024,
        }],
    };
    assert!(matches!(
        s.submit(EncoderFrame::Cpu(input))?,
        SubmitResult::Accepted
    ));
    let out = s.poll()?.unwrap();
    assert_eq!((out.sequence, out.timestamp_ns), (307, 29));
    assert_eq!(out.bytes, bytes);
    assert!(matches!(s.drain()?, DrainResult::Complete));
    scope.finish_with(|| s.cleanup());
    Ok(())
}
