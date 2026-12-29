//! Synthetic source only. Trusted reference executes only the known SDK
//! example built by the test runner. No worker ever receives a desktop.
#![cfg(any(target_os = "linux", windows))]
use ed25519_dalek::{Signer, SigningKey, pkcs8::EncodePublicKey};
use sha2::{Digest, Sha256};
use std::{
    fs, io,
    path::Path,
    process::{Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use streaming_host_plugins::{
    Database, Error, VerifiedModule,
    interfaces::cpu_processor::{Config, Source},
    package_worker,
    permissions::{self, Action, Review, Status},
    sdk::{
        cpu_processor::{Channel, Format},
        encoder::{CpuFrame, CpuPlane, PixelFormat},
        outcome::{Completion, Disposition},
    },
    signing_message,
};

const WIDTH: u32 = 640;
const HEIGHT: u32 = 360;
const FORMAT: Format = Format {
    width: WIDTH,
    height: HEIGHT,
};
const WAIT: Duration = Duration::from_millis(500);

fn source() -> Arc<CpuFrame> {
    let stride = WIDTH as usize * 4 + 7;
    let mut bytes = vec![253; 19 + HEIGHT as usize * stride];
    for (index, pixel) in bytes[19..]
        .chunks_exact_mut(stride)
        .flat_map(|row| row[..WIDTH as usize * 4].as_chunks_mut::<4>().0.iter_mut())
        .enumerate()
    {
        pixel.copy_from_slice(&[index as u8, (index / 31) as u8, (index / 137) as u8, 211]);
    }
    Arc::new(CpuFrame {
        width: WIDTH,
        height: HEIGHT,
        format: PixelFormat::Bgra8,
        color: None,
        sequence: 77,
        timestamp_ns: 18_910_702,
        bytes,
        planes: vec![CpuPlane { offset: 19, stride }],
    })
}

fn verify(report: Completion<Option<CpuFrame>>) -> Vec<u8> {
    assert_eq!(report.decision.disposition(), Disposition::Fulfilled);
    let frame = report.result.unwrap();
    assert_eq!((frame.sequence, frame.timestamp_ns), (77, 18_910_702));
    assert_eq!(frame.bytes.len(), WIDTH as usize * HEIGHT as usize * 4);
    for (i, pixel) in frame.bytes.as_chunks::<4>().0.iter().enumerate() {
        assert_eq!(
            pixel,
            &[!(i as u8), !((i / 31) as u8), !((i / 137) as u8), 211]
        );
    }
    frame.bytes
}

fn decide(db: &Database, review: Review, action: Action) -> Result<(), Error> {
    permissions::decide_local(
        db,
        permissions::Decision {
            owner: review.owner,
            artifact: review.artifact,
            scope: review.scope,
            revision: review.revision,
            action,
            optional: vec![],
            confirm_combinations: vec![],
        },
    )?;
    Ok(())
}

fn run(executable: &Path, db: &Database) -> Result<(), Error> {
    let input = source();
    let bytes = fs::read(executable)?;
    let digest = data_encoding::HEXLOWER.encode(&Sha256::digest(&bytes));
    let mut reference = Command::new(executable)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let mut channel = Channel::open(
        reference.stdout.take().unwrap(),
        reference.stdin.take().unwrap(),
        FORMAT,
    )?;
    let mut trusted = vec![];
    let mut trusted_us = vec![];
    for _ in 0..12 {
        let began = Instant::now();
        let output = channel.process(&input)?;
        trusted_us.push(began.elapsed().as_micros());
        trusted = verify(output);
    }
    drop(channel);
    assert!(reference.wait()?.success());
    assert_eq!(bytes, fs::read(executable)?);
    let mut secret = [0; 32];
    getrandom::fill(&mut secret)?;
    let key = SigningKey::from_bytes(&secret);
    let owner = "fixture.cpu-processor";
    let package = package_worker(
        bytes,
        include_bytes!("../../host/examples/cpu_processor.manifest.json"),
    )?;
    let signature = key.sign(&signing_message(owner, &package)?);
    let module = VerifiedModule::verify(
        owner,
        &key.verifying_key().to_public_key_pem(Default::default())?,
        package,
        &signature.to_bytes(),
    )?;
    let mut config = Config {
        application: "example".into(),
        resource: "preview".into(),
        source: Source::Synthetic,
        app_id: 24,
        session_id: 412,
        generation: 3,
        format: FORMAT,
        account: None,
    };
    let live = Arc::new(AtomicBool::new(true));
    let first = config.review(&module, db)?;
    assert_eq!(first.status, Status::Pending);
    assert!(config.open(&module, db, live.clone(), || true).is_err());
    decide(db, first, Action::Approve)?;
    assert_eq!(config.review(&module, db)?.status, Status::Approved);
    config.generation += 1;
    assert_eq!(config.review(&module, db)?.status, Status::Pending);
    config.generation -= 1;
    config.resource = "other".into();
    assert_eq!(config.review(&module, db)?.status, Status::Pending);
    config.resource = "preview".into();
    config.source = Source::Desktop;
    assert_eq!(config.review(&module, db)?.status, Status::Pending);
    config.source = Source::Synthetic;
    config.format.width += 1;
    assert_eq!(config.review(&module, db)?.status, Status::Pending);
    config.format = FORMAT;
    assert!(config.open(&module, db, live.clone(), || false).is_err());
    let processor = config.open(&module, db, live.clone(), || true)?;
    let mut isolated_us = vec![];
    for _ in 0..12 {
        let began = Instant::now();
        let pending = processor.submit(input.clone(), WAIT)?;
        assert_eq!(
            processor.submit(input.clone(), WAIT).err().unwrap().kind(),
            io::ErrorKind::WouldBlock
        );
        let output = pending.wait()?;
        isolated_us.push(began.elapsed().as_micros());
        assert_eq!(verify(output), trusted);
    }
    let held = processor.submit(input.clone(), WAIT)?;
    decide(db, config.review(&module, db)?, Action::Revoke)?;
    assert!(held.wait().is_err());
    assert!(processor.submit(input.clone(), WAIT).is_err());
    drop(processor);
    decide(db, config.review(&module, db)?, Action::Approve)?;
    let resumed = config.open(&module, db, live.clone(), || true)?;
    assert_eq!(
        verify(resumed.submit(input.clone(), WAIT)?.wait()?),
        trusted
    );
    let held = resumed.submit(input.clone(), WAIT)?;
    live.store(false, Ordering::Release);
    assert!(held.wait().is_err());
    assert!(resumed.submit(input.clone(), WAIT).is_err());
    assert!(config.open(&module, db, live, || true).is_err());
    drop(resumed);
    // The application can retire a source after the worker writes the
    // result, while ownership of the output is still pending.
    let allowed = Arc::new(AtomicBool::new(true));
    let gate = allowed.clone();
    let expires = config.open(&module, db, Arc::new(AtomicBool::new(true)), move || {
        gate.load(Ordering::Acquire)
    })?;
    let held = expires.submit(input.clone(), WAIT)?;
    std::thread::sleep(Duration::from_millis(40));
    allowed.store(false, Ordering::Release);
    assert!(held.wait().is_err());
    drop(expires);
    let last = config.open(&module, db, Arc::new(AtomicBool::new(true)), || true)?;
    let request = last.submit(input.clone(), WAIT)?;
    drop(request);
    assert!(last.submit(input, WAIT).is_err());
    trusted_us.sort();
    isolated_us.sort();
    println!(
        "PASS CPU processor sha256={digest} verified_pixels={} bytes_each_direction={} frames=12 direct_median_us={} isolated_median_us={} source_scope=ok single_slot=ok approval_revoked=ok retired_source=ok cancel=ok recovery=ok",
        WIDTH * HEIGHT,
        trusted.len(),
        (trusted_us[5] + trusted_us[6]) / 2,
        (isolated_us[5] + isolated_us[6]) / 2
    );
    Ok(())
}

#[test]
#[ignore = "requires the separately built cpu_processor example and native isolation"]
fn signed_cpu_processor_matches_direct_output() -> Result<(), Error> {
    let mut random = [0; 16];
    getrandom::fill(&mut random)?;
    let root = std::env::temp_dir().join(data_encoding::HEXLOWER.encode(&random));
    fs::create_dir(&root)?;
    let result = run(
        Path::new(&std::env::var_os("STREAMING_TEST_CPU_PROCESSOR").unwrap()),
        &Database::open(&root.join("approval.db"))?,
    );
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        match fs::remove_dir_all(&root) {
            Err(error)
                if cfg!(windows)
                    && matches!(error.raw_os_error(), Some(5 | 32 | 145))
                    && Instant::now() < deadline =>
            {
                std::thread::sleep(Duration::from_millis(20))
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => break,
            other => {
                other?;
                break;
            }
        }
    }
    result
}
