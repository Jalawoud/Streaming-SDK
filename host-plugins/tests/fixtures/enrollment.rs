//! Local test key, temporary approval store and real signed worker launch.
// Each integration test uses a subset of these helpers.
#![allow(dead_code)]
use ed25519_dalek::{Signer, SigningKey, pkcs8::EncodePublicKey};
use serde_json::json;
use std::{
    env, fs, io,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use streaming_host_plugins::{
    Database, Error, PluginSettings, VerifiedModule,
    interfaces::{Grant, SessionInterfaces},
    package_worker,
    permissions::{self, Action, Decision, Review, Status},
    sdk::privileges::Level,
    signing_message,
};

pub fn report(result: &str) {
    // The retirement logger may still be writing a multipart warning.
    // Keep markers whole when CI combines stdout and stderr.
    let _diagnostics = std::io::stderr().lock();
    println!("{result}");
}

pub fn sign_worker(
    example: &str,
    id: &str,
    required: &[Grant],
    optional: &[Grant],
) -> Result<VerifiedModule, Error> {
    sign_worker_at_level(example, id, required, optional, Level::User)
}

pub fn sign_worker_at_level(
    example: &str,
    id: &str,
    required: &[Grant],
    optional: &[Grant],
    level: Level,
) -> Result<VerifiedModule, Error> {
    let package = signed_package(example, id, required, optional, level)?;
    VerifiedModule::verify(id, &package.public_key, package.bytes, &package.signature)
}

struct TestPackage {
    public_key: String,
    signature: [u8; 64],
    bytes: Vec<u8>,
}

fn signed_package(
    example: &str,
    id: &str,
    required: &[Grant],
    optional: &[Grant],
    level: Level,
) -> Result<TestPackage, Error> {
    let key = SigningKey::from_bytes(&[83; 32]);
    let manifest = json!({
        "version": 2, "drivers": [],
        "privileges": {"level": level, "required": required, "optional": optional}
    });
    let path = PathBuf::from(
        env::var_os("STREAMING_TEST_HOST_WORKERS")
            .ok_or("set STREAMING_TEST_HOST_WORKERS to the worker example directory")?,
    )
    .join(format!("{example}{}", env::consts::EXE_SUFFIX));
    let bytes = package_worker(
        VerifiedModule::read_artifact(&path)?,
        &serde_json::to_vec(&manifest)?,
    )?;
    let signature = key.sign(&signing_message(id, &bytes)?);
    Ok(TestPackage {
        public_key: key.verifying_key().to_public_key_pem(Default::default())?,
        signature: signature.to_bytes(),
        bytes,
    })
}

pub fn install_user_worker(
    root: &Path,
    example: &str,
    id: &str,
    optional: &[Grant],
) -> Result<serde_json::Value, Error> {
    let package = signed_package(example, id, &[], optional, Level::User)?;
    fs::write(root.join("fixture.pub"), package.public_key)?;
    fs::write(root.join("fixture.sig"), package.signature)?;
    fs::write(root.join("fixture.worker"), package.bytes)?;
    Ok(
        json!({"id":id, "pinned_key":"fixture.pub", "signature":"fixture.sig",
              "executable":"fixture.worker"}),
    )
}

pub fn approve(db: &Database, id: &str, required: &[Grant]) -> Result<Review, Error> {
    let pending = permissions::list(db)?
        .into_iter()
        .find(|r| r.owner.ends_with(&format!(":{id}")))
        .ok_or("signed worker has no permission request")?;
    assert_eq!(pending.status, Status::Pending);
    let approved = decide(db, pending, Action::Approve, vec![])?;
    assert_eq!(approved.status, Status::Approved);
    assert_eq!(approved.approved.len(), required.len());
    assert!(required.iter().all(|op| approved.approved.contains(op)));
    Ok(approved)
}

pub fn revoke(db: &Database, approved: Review) -> Result<(), Error> {
    assert_eq!(
        decide(db, approved, Action::Revoke, vec![])?.status,
        Status::Revoked
    );
    Ok(())
}

pub fn decide(
    db: &Database,
    review: Review,
    action: Action,
    optional: Vec<Grant>,
) -> Result<Review, Error> {
    permissions::decide(
        db,
        Decision {
            owner: review.owner,
            scope: review.scope,
            revision: review.revision,
            artifact: review.artifact,
            action,
            confirm_combinations: vec![],
            optional,
        },
    )
}

pub fn run(name: &str, host: fn(&Path) -> Result<(), Error>) -> Result<(), Error> {
    // The supervisor must be able to reopen the live approval store.
    let mut random = [0; 16];
    getrandom::fill(&mut random)?;
    let root = env::temp_dir().join(format!(
        "{name}-{}",
        data_encoding::HEXLOWER.encode(&random)
    ));
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new().mode(0o700).create(&root)?;
    }
    #[cfg(windows)]
    fs::create_dir(&root)?;
    let result = std::panic::catch_unwind(|| host(&root));
    let cleanup = remove_store(&root);
    if let Err(error) = &cleanup {
        eprintln!(
            "Temporary approval store {} remains ({error})",
            root.display()
        );
    }
    // Never let a cleanup retry hide an earlier launch or test failure.
    result.unwrap_or_else(|panic| std::panic::resume_unwind(panic))?;
    cleanup?;
    Ok(())
}

fn remove_store(root: &Path) -> io::Result<()> {
    // On Windows an asynchronous retirement can still hold a SQLite
    // connection after dropping the registry. ERROR_SHARING_VIOLATION
    // need not map to PermissionDenied.
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match fs::remove_dir_all(root) {
            Ok(()) if !root.try_exists()? => return Ok(()),
            Ok(()) => return Err(io::ErrorKind::AlreadyExists.into()),
            Err(e) if e.kind() == io::ErrorKind::NotFound && !root.try_exists()? => {
                return Ok(());
            }
            Err(e)
                if cfg!(windows)
                    && Instant::now() < deadline
                    && (matches!(
                        e.kind(),
                        io::ErrorKind::PermissionDenied | io::ErrorKind::DirectoryNotEmpty
                    ) || e.raw_os_error() == Some(32)) =>
            {
                std::thread::sleep(Duration::from_millis(20))
            }
            Err(e) => return Err(e),
        }
    }
}

pub fn graph(settings: &PluginSettings) -> Result<SessionInterfaces, Error> {
    #[cfg(target_os = "linux")]
    let account =
        rustix::process::geteuid()
            .is_root()
            .then_some(streaming_sandbox::WorkerAccount {
                uid: 65534,
                gid: 65534,
            });
    #[cfg(windows)]
    let account = None;
    Ok(SessionInterfaces::new(account)?.with_settings(settings.clone()))
}
