use super::*;
use ed25519_dalek::{Signer, SigningKey, pkcs8::EncodePublicKey};
use serde_json::{Value, json};
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};
use streaming_host_plugins::{
    Database, package_worker,
    permissions::{self, Action, Review, Status},
    signing_message,
};

fn image(dir: &Path) -> PathBuf {
    dir.join("observer")
        .with_extension(env::consts::DLL_EXTENSION)
}

fn compile(dir: &Path) -> Result<(), Error> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let include = root.join("../host/portable/include");
    let source = root.join("tests/fixtures/media_copy.c");
    let target = image(dir);
    #[cfg(target_os = "linux")]
    let mut cc = Command::new("cc");
    #[cfg(all(windows, target_env = "gnu"))]
    let mut cc = Command::new("gcc.exe");
    #[cfg(any(target_os = "linux", all(windows, target_env = "gnu")))]
    let status = cc
        .current_dir(dir)
        .args(["-std=c11", "-O2", "-shared", "-Wall", "-Wextra", "-Werror"])
        .args(if cfg!(windows) {
            ["-static-libgcc"]
        } else {
            ["-fPIC"]
        })
        .arg("-I")
        .arg(include)
        .arg(source)
        .arg("-o")
        .arg(target)
        .status()?;
    #[cfg(all(windows, not(target_env = "gnu")))]
    let status = Command::new("cl.exe")
        .current_dir(dir)
        .args(["/nologo", "/std:c11", "/O2", "/LD", "/MT", "/I"])
        .arg(include)
        .arg(source)
        .arg(format!("/Fe:{}", target.display()))
        .status()?;
    assert!(status.success());
    Ok(())
}

fn trusted(dir: &Path) -> Result<(), Error> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let include = root.join("../host/portable/include");
    let source = root.join("tests/fixtures/media_copy_reference.c");
    let target = dir.join(format!("reference{}", env::consts::EXE_SUFFIX));
    #[cfg(target_os = "linux")]
    let mut cc = Command::new("cc");
    #[cfg(all(windows, target_env = "gnu"))]
    let mut cc = Command::new("gcc.exe");
    #[cfg(any(target_os = "linux", all(windows, target_env = "gnu")))]
    let status = cc
        .current_dir(dir)
        .args(["-std=c11", "-O2", "-Wall", "-Wextra", "-Werror", "-I"])
        .arg(include)
        .arg(source)
        .arg(image(dir))
        .arg("-o")
        .arg(&target)
        .status()?;
    #[cfg(all(windows, not(target_env = "gnu")))]
    let status = Command::new("cl.exe")
        .current_dir(dir)
        .args(["/nologo", "/std:c11", "/O2", "/MT", "/I"])
        .arg(include)
        .arg(source)
        .arg(dir.join("observer.lib"))
        .arg(format!("/Fe:{}", target.display()))
        .status()?;
    assert!(status.success());
    assert!(Command::new(target).current_dir(dir).status()?.success());
    Ok(())
}

fn sign(dir: &Path, id: &str, bytes: Vec<u8>) -> Result<Value, Error> {
    let mut private = [0; 32];
    getrandom::fill(&mut private)?;
    let key = SigningKey::from_bytes(&private);
    let names = ["media.raw_video", "media.coded_video", "media.opus"];
    let optional =
        names.map(|name| json!({"interface":"streaming.worker","major":1,"operation":name}));
    let manifest =
        json!({"version":2, "drivers":[], "privileges":{"level":"user", "optional":optional}});
    let package = package_worker(bytes, &serde_json::to_vec(&manifest)?)?;
    let signature = key.sign(&signing_message(id, &package)?);
    let write = |suffix: &str, data: &[u8]| -> std::io::Result<PathBuf> {
        let file = dir.join(format!("{id}.{suffix}"));
        fs::write(&file, data)?;
        Ok(file)
    };
    Ok(json!({
        "id":id, "executable":write("package",&package)?,
        "pinned_key":write("pem",key.verifying_key().to_public_key_pem(Default::default())?.as_bytes())?,
        "signature":write("sig",&signature.to_bytes())?
    }))
}

pub struct Installed {
    root: PathBuf,
    observer: Value,
    adapter: Value,
}

impl Installed {
    pub fn db(&self) -> PathBuf {
        self.root.join("host.db")
    }

    pub fn configuration(&self, source: &str) -> Result<PathBuf, Error> {
        self.configuration_with_divisor(source, None)
    }

    pub fn configuration_with_divisor(
        &self,
        source: &str,
        raw_divisor: Option<u8>,
    ) -> Result<PathBuf, Error> {
        let path = self.root.join(format!("{source}.json"));
        let config = json!({
            "version":1, "observer":self.observer, "adapter":self.adapter,
            "stream":{"source":source,"app_id":7,"session_id":33,"generation":81,
                "raw_divisor":raw_divisor}
        });
        fs::write(&path, serde_json::to_vec(&config)?)?;
        Ok(path)
    }

    pub fn inspect(&self, source: &str) -> Result<MediaDeployment, Error> {
        let path = self.configuration(source)?;
        MediaDeployment::inspect("example", &self.db(), &path)
    }

    pub fn inspect_divisor(&self, source: &str, divisor: u8) -> Result<MediaDeployment, Error> {
        let path = self.configuration_with_divisor(source, Some(divisor))?;
        MediaDeployment::inspect("example", &self.db(), &path)
    }

    fn decide(&self, review: Review, action: Action) -> Result<(), Error> {
        let optional = if action == Action::Approve {
            review.available
        } else {
            vec![]
        };
        permissions::decide_local(
            &Database::open(&self.db())?,
            permissions::Decision {
                owner: review.owner,
                artifact: review.artifact,
                scope: review.scope,
                revision: review.revision,
                action,
                optional,
                confirm_combinations: vec![],
            },
        )?;
        Ok(())
    }

    pub fn revoke(&self, source: &str, role: &str) -> Result<(), Error> {
        let r = serde_json::from_value(self.inspect(source)?.summary()[role].clone())?;
        self.decide(r, Action::Revoke)
    }

    pub fn approve(&self, source: &str) -> Result<MediaObserver, Error> {
        self.approve_config(source, None)
    }

    pub fn approve_divisor(&self, source: &str, divisor: u8) -> Result<MediaObserver, Error> {
        self.approve_config(source, Some(divisor))
    }

    fn approve_config(&self, source: &str, divisor: Option<u8>) -> Result<MediaObserver, Error> {
        let inspect = || match divisor {
            Some(n) => self.inspect_divisor(source, n),
            None => self.inspect(source),
        };
        let first = inspect()?.summary();
        assert!(first["one_use_receipt"].is_null());
        for role in ["observer", "adapter"] {
            let r: Review = serde_json::from_value(first[role].clone())?;
            assert!(matches!(r.status, Status::Pending | Status::Revoked));
            assert_eq!(r.available.len(), 1);
            assert_eq!(r.available[0].operation, format!("media.{source}"));
            self.decide(r, Action::Approve)?;
            if role == "observer" {
                assert!(inspect()?.activate("unapproved").is_err());
            }
        }
        let approved = inspect()?;
        let summary = approved.summary();
        let receipt = summary["one_use_receipt"].as_str().unwrap();
        assert!(inspect()?.activate(&"0".repeat(64)).is_err());
        // A second process could have inspected the same approved revisions
        // before the first one consumed them. Both cannot activate.
        let parallel = inspect()?;
        let observer = approved.activate(receipt)?;
        assert!(parallel.activate(receipt).is_err());
        let used = inspect()?;
        assert_eq!(used.summary()["consumed"], true);
        assert!(used.summary()["one_use_receipt"].is_null());
        assert!(used.activate(receipt).is_err());
        Ok(observer)
    }
}

pub fn exercise(run: impl FnOnce(&Installed) -> Result<(), Error>) -> Result<(), Error> {
    let worker = fs::read(
        env::var_os("STREAMING_TEST_MEDIA_WORKER").ok_or("build streaming-media-worker first")?,
    )?;
    let mut token = [0; 16];
    getrandom::fill(&mut token)?;
    let root = env::temp_dir().join(format!(
        "media-copy-{}",
        data_encoding::HEXLOWER.encode(&token)
    ));
    let create = fs::DirBuilder::new();
    #[cfg(unix)]
    let create = {
        use std::os::unix::fs::DirBuilderExt;
        let mut create = create;
        create.mode(0o700);
        create
    };
    create.create(&root)?;
    let result = (|| {
        compile(&root)?;
        trusted(&root)?;
        let observer = sign(&root, "portable", fs::read(image(&root))?)?;
        let adapter = sign(&root, "adapter", worker)?;
        let fixture = Installed {
            root: root.clone(),
            observer,
            adapter,
        };
        let signature = root.join("portable.sig");
        let saved = fs::read(&signature)?;
        fs::write(&signature, [0; 64])?;
        assert!(fixture.inspect("opus").is_err());
        fs::write(&signature, saved)?;
        run(&fixture)
    })();
    cleanup(&root)?;
    result
}

#[cfg(not(windows))]
fn cleanup(root: &Path) -> std::io::Result<()> {
    fs::remove_dir_all(root)
}

#[cfg(windows)]
fn cleanup(root: &Path) -> std::io::Result<()> {
    // The sandbox supervisor can hold its read-only SQLite connection for
    // another polling interval after the delivery thread retires. Windows
    // disallows deletion during that interval. Only retry this owned fixture.
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        match fs::remove_dir_all(root) {
            Err(error)
                if matches!(error.raw_os_error(), Some(5 | 32 | 145))
                    && Instant::now() < deadline =>
            {
                thread::sleep(Duration::from_millis(20));
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            result => return result,
        }
    }
}
