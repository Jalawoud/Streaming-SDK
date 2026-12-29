//! One signed test executable rejects unprobed opens. A second process cannot
//! reproduce a first process's enumeration and completed probe cleanup.
use super::*;
use streaming_host_sdk::{
    encoder::{
        EncoderErrorKind,
        worker::{STARTUP_HANDOFF_MINOR, supports_startup_handoff, validate_descriptor},
    },
    interfaces::Descriptor,
};

fn authority(database: &Database, review: Review, action: Action) -> Result<Review, Error> {
    permissions::decide(
        database,
        Decision {
            owner: review.owner,
            artifact: review.artifact,
            scope: review.scope,
            revision: review.revision,
            action,
            confirm_combinations: vec![],
            optional: vec![],
        },
    )
}

fn stage(
    provider: &Arc<SignedEncoderProvider>,
    config: &EncoderConfig,
    context: &ProviderContext,
) -> Result<Arc<dyn EncoderProvider>, Error> {
    let attempt = provider.playback_attempt();
    let candidates = attempt.enumerate()?;
    assert_eq!(candidates.len(), 1);
    assert_eq!(candidates[0].id, "x264");
    attempt.probe("x264", config, context)?;
    Ok(attempt)
}

fn fresh_open(attempt: &dyn EncoderProvider, config: &EncoderConfig, context: &ProviderContext) {
    let Err(error) = attempt.open("x264", config, context) else {
        panic!("startup reused a worker whose probe was unsuitable");
    };
    assert_eq!(error.kind(), EncoderErrorKind::Unavailable);
    assert_eq!(
        error.reason(),
        "This worker never completed its own probe cleanup"
    );
}

#[test]
#[ignore = "requires the separately built startup_handoff x264 example"]
fn signed_cpu_encoder_startup_handoff() -> Result<(), Error> {
    // Neither a minor version nor an operation name is sufficient by itself.
    assert_eq!(STARTUP_HANDOFF_MINOR, 5);
    let mut descriptor = Descriptor {
        id: "streaming.encoder".into(),
        major: 1,
        minor: 4,
        client_crate: None,
        operations: [
            "enumerate",
            "probe",
            "open",
            "submit",
            "poll",
            "control",
            "drain",
            "handoff",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect(),
    };
    validate_descriptor(&descriptor)?;
    assert!(!supports_startup_handoff(&descriptor));
    descriptor.minor = 5;
    validate_descriptor(&descriptor)?;
    assert!(supports_startup_handoff(&descriptor));
    descriptor.operations.retain(|name| name != "handoff");
    validate_descriptor(&descriptor)?;
    assert!(!supports_startup_handoff(&descriptor));
    println!(
        "Validated complete encoder descriptors. Handoff requires minor 5 and the named operation."
    );

    let worker = PathBuf::from(std::env::var_os("VIBESHINE_TEST_HANDOFF_WORKER").unwrap());
    let file = crate::tests::Database::new();
    let database = Database::open(&file.0)?;
    let dir = Temporary(file.0.with_extension("x264-startup"));
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new().mode(0o700).create(&dir.0)?;
    }
    #[cfg(windows)]
    fs::create_dir(&dir.0)?;
    let path = sign(&dir.0, &worker);
    let host = NetworkHost::new(
        Arc::new(MemoryAuditRecorder::new(NonZeroUsize::new(32).unwrap())),
        Arc::new(StderrEmergencyLog),
    );
    let mut module = EncoderModule::open(&database)?;
    module.configure_playback(PluginSettings::new(database.clone()), &host, &path);
    let registration = module.playback.as_ref().unwrap();
    let provider = &registration.provider;
    let pending = provider.review()?;
    assert_eq!(pending.status, Status::Pending);
    assert!(provider.playback_attempt().enumerate().is_err());
    let approved = authority(&database, pending, Action::Approve)?;
    assert_eq!(approved.status, Status::Approved);

    // This real PLAY selection path does not capture any desktop. The witness
    // rejects a fallback open that lacks the very same process's probe state.
    let mut registry = EncoderRegistry::default();
    registration.register(&mut registry);
    let check = module.check_synthetic(&registry, &host, Codec::H264)?;
    assert_eq!(check.backend, "example.cpu/x264");
    let first = &check.units[0];
    assert!(first.keyframe && first.sequence == 1 && !first.bytes.is_empty());
    let reference = Command::new(&worker).arg("--reference").output()?;
    assert!(reference.status.success());
    assert!(
        first.bytes == reference.stdout,
        "the resumed worker changed picture data"
    );
    println!(
        "Signed startup witness preserved enumerate, probe, release, handoff and open in one process. Matched {} H.264 bytes.",
        first.bytes.len()
    );

    let scope = ProviderScope::new(Logger::stderr("cpu-startup"));
    let context = scope.context();
    let rgba = EncoderConfig::new(
        Codec::H264,
        320,
        180,
        FrameRate {
            numerator: 60,
            denominator: 1,
        },
        6_000_000,
        FrameKind::Cpu(PixelFormat::Rgba8),
    );
    fresh_open(provider.as_ref(), &rgba, &context);
    let attempt = stage(provider, &rgba, &context)?;
    let mut changed = rgba.clone();
    changed.bitrate_bps = 5_000_000;
    fresh_open(attempt.as_ref(), &changed, &context);

    // Probe succeeds and its release callback executes, but the callback
    // reports failure. Only the handoff acknowledgement exposes the failure.
    let mut bgra = rgba.clone();
    bgra.input = FrameKind::Cpu(PixelFormat::Bgra8);
    let attempt = stage(provider, &bgra, &context)?;
    fresh_open(attempt.as_ref(), &bgra, &context);
    println!(
        "Missing probe, mismatched config and failed cleanup could not reuse a staged worker."
    );

    let attempt = stage(provider, &rgba, &context)?;
    let live = permissions::list(&database)?
        .into_iter()
        .find(|entry| entry.owner == approved.owner && entry.artifact == approved.artifact)
        .and_then(|entry| entry.isolation)
        .expect("the approved probe should still own the staged worker");
    assert_eq!(
        live.backend,
        if cfg!(windows) {
            "appcontainer"
        } else {
            "bubblewrap"
        }
    );
    assert_eq!(live.active, 1);
    println!(
        "One {} worker remained live after the probe handoff.",
        live.backend
    );
    let revoked = authority(&database, approved, Action::Revoke)?;
    assert_eq!(revoked.status, Status::Revoked);
    let Err(error) = attempt.open("x264", &rgba, &context) else {
        panic!("startup retained authorization after withdrawal");
    };
    assert_eq!(error.kind(), EncoderErrorKind::Interrupted);
    println!("Revocation after probe denied the staged open.");
    Ok(())
}
