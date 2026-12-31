//! Administrative host operations. A worker must never receive this endpoint.
use crate::common::*;
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use streaming_host_plugins::{
    self as sdk, Database, VerifiedModule, permissions,
    updates::{MAX_RELEASE, Package, PermissionRequired, Release},
};

#[cfg(any(target_os = "linux", windows))]
mod sessions;
#[cfg(test)]
mod tests;
mod transactions;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Files {
    id: Option<String>,
    pinned_key: Option<PathBuf>,
    executable: PathBuf,
    signature: Option<PathBuf>,
}

impl Files {
    fn id(&self) -> Result<&str> {
        self.id
            .as_deref()
            .ok_or_else(|| Error::invalid("missing host module id"))
    }
    fn key(&self) -> Result<&Path> {
        self.pinned_key
            .as_deref()
            .ok_or_else(|| Error::invalid("missing pinned key"))
    }
    fn signature(&self) -> Result<&Path> {
        self.signature
            .as_deref()
            .ok_or_else(|| Error::invalid("missing signature path"))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReadFile {
    path: PathBuf,
    limit: usize,
}

#[cfg(target_os = "linux")]
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ProtectedModule {
    uid: u32,
    id: String,
    pinned_key: PathBuf,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Bundle {
    id: Option<String>,
    config: PathBuf,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    database: Option<PathBuf>,
    builtin: Option<transactions::Builtin>,
    files: Option<Files>,
    bundle: Option<Bundle>,
    #[cfg(any(target_os = "linux", windows))]
    session: Option<sessions::Config>,
    #[cfg(any(target_os = "linux", windows))]
    configured: Option<sessions::Configured>,
    #[cfg(any(target_os = "linux", windows))]
    encoder_config: Option<PathBuf>,
    #[serde(default)]
    local_operator: bool,
}

struct Packages {
    db: Database,
    builtin: transactions::BuiltinStore,
    may_open_database: bool,
    config: Config,
    verified: Option<VerifiedModule>,
    package: Option<Package>,
    release: Option<Release>,
    #[cfg(any(target_os = "linux", windows))]
    sessions: sessions::Host,
}

fn sdk<T>(result: std::result::Result<T, sdk::Error>) -> Result<T> {
    result.map_err(|e| {
        if e.is::<PermissionRequired>() {
            Error::failed("permission_required")
        } else {
            Error::failed(e)
        }
    })
}
pub fn open(config: &[u8], peer: Option<Peer>) -> Result<Box<dyn Endpoint>> {
    let config: Config = parse(config)?;
    #[cfg(any(target_os = "linux", windows))]
    let sessions =
        sessions::Host::new(config.session.as_ref(), peer.clone(), config.local_operator)?;
    #[cfg(any(target_os = "linux", windows))]
    if config.encoder_config.is_some() && config.configured.is_some() {
        return Err(Error::invalid("choose one configured update source"));
    }
    let shared_db = shared::<Database>();
    let may_open_database =
        shared_db.is_none() && config.database.is_none() && config.local_operator;
    let db = match (&config.database, shared_db) {
        (Some(_), Some(_)) => {
            return Err(Error::invalid(
                "cannot combine database capability and path",
            ));
        }
        (None, Some(db)) => (*db).clone(),
        (None, None) => sdk(Database::in_memory())?,
        (Some(path), None) if path.is_absolute() => sdk(Database::open(path))?,
        _ => return Err(Error::invalid("expected absolute host database path")),
    };
    Ok(Box::new(Packages {
        db,
        builtin: transactions::BuiltinStore::new(peer),
        may_open_database,
        config,
        verified: None,
        package: None,
        release: None,
        #[cfg(any(target_os = "linux", windows))]
        sessions,
    }))
}

impl Packages {
    fn module(&self) -> Result<&VerifiedModule> {
        self.verified
            .as_ref()
            .ok_or_else(|| Error::invalid("verify a module first"))
    }
    fn files(&self) -> Result<&Files> {
        self.config
            .files
            .as_ref()
            .ok_or_else(|| Error::invalid("missing pinned worker files"))
    }
    fn selected(&self) -> Result<&Package> {
        self.package
            .as_ref()
            .ok_or_else(|| Error::invalid("select a package first"))
    }
    fn release(&self) -> Result<&Release> {
        self.release
            .as_ref()
            .ok_or_else(|| Error::invalid("verify a release first"))
    }
    fn metadata(&self) -> Result<Vec<u8>> {
        let m = self.module()?;
        json(json!({"artifact":m.artifact_digest(),"privileges":m.privilege_request()}))
    }
    fn verify(&mut self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        // Invalidate any older handle even when selecting a malformed replacement.
        self.verified = None;
        let image = match method {
            #[cfg(any(target_os = "linux", windows))]
            "configured" => {
                let c = self
                    .config
                    .configured
                    .as_ref()
                    .ok_or_else(Error::unsupported)?;
                sdk(c.package.verify(&c.directory))?
            }
            "verify" => {
                // Pin identity and public key separately from the signed payload.
                let f = self.files()?;
                let key = String::from_utf8(sdk::read_regular_file(f.key()?, 4096)?)
                    .map_err(Error::invalid)?;
                let (signature, artifact) = input
                    .split_at_checked(64)
                    .ok_or_else(|| Error::invalid("missing signature"))?;
                sdk(VerifiedModule::verify(
                    f.id()?,
                    &key,
                    artifact.to_vec(),
                    signature,
                ))?
            }
            "verify_files" => {
                let f = self.files()?;
                sdk(VerifiedModule::verify_files(
                    f.id()?,
                    f.key()?,
                    &f.executable,
                    f.signature()?,
                ))?
            }
            _ => return Err(Error::unsupported()),
        };
        self.verified = Some(image);
        self.metadata()
    }
    #[cfg(any(target_os = "linux", windows))]
    fn configured_update(&self) -> Result<Option<Package>> {
        #[cfg(any(target_os = "linux", windows))]
        if let Some(path) = &self.config.encoder_config {
            // This pin is for update discovery only. Playback reviews and
            // launches also require the encoder-specific deployment policy.
            let pkg = sdk(sdk::interfaces::SignedEncoderProvider::configured_package(
                path,
            ))?;
            return sdk(pkg.update_package(path.parent().unwrap_or_else(|| Path::new("."))));
        }
        let c = self
            .config
            .configured
            .as_ref()
            .ok_or_else(Error::unsupported)?;
        sdk(c.package.update_package(&c.directory))
    }
    fn select(&mut self, method: &str) -> Result<Vec<u8>> {
        self.release = None;
        self.package = None;
        let p = match method {
            #[cfg(any(target_os = "linux", windows))]
            "configured" => {
                let Some(p) = self.configured_update()? else {
                    return json(());
                };
                p
            }
            "bundle" => {
                let b = self.config.bundle.as_ref().ok_or_else(Error::unsupported)?;
                sdk(match &b.id {
                    Some(id) => Package::bundle_named(id, &b.config),
                    None => Package::bundle(&b.config),
                })?
            }
            _ => return Err(Error::unsupported()),
        };
        let description = json(
            json!({"id":p.id(),"settings_id":p.settings_id(),"repository":p.repository(),"target":p.target(),"limit":p.limit()}),
        )?;
        self.package = Some(p);
        Ok(description)
    }
    fn update(&mut self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        match method {
            "bundle" | "configured" => return self.select(method),
            "installed_bundle" => return json(sdk(self.selected()?.installed_bundle())?),
            "verified_version" => return json(sdk(self.selected()?.verified_version())?),
            "verify_release" | "downloaded" => {
                self.release = None;
                let p = self.selected()?;
                let release = if method == "downloaded" {
                    let Some(r) = sdk(p.downloaded())? else {
                        return json(());
                    };
                    r
                } else {
                    if input.len() > MAX_RELEASE {
                        return Err(Error::invalid("release document too large"));
                    }
                    sdk(p.verify_release(input))?
                };
                let result = json(
                    json!({"version":release.version(),"filename":release.filename(),"release":release}),
                )?;
                self.release = Some(release);
                return Ok(result);
            }
            "newer" => return json(sdk(self.selected()?.newer(self.release()?))?),
            "stage" => {
                let p = self.selected()?;
                let release = self.release()?;
                if input.len() > p.limit() {
                    return Err(Error::invalid("package exceeds size limit"));
                }
                sdk(p.stage(release, input.to_vec()))?
            }
            "review_download" => sdk(self.selected()?.review_download(self.release()?, &self.db))?,
            "install" => {
                sdk(self
                    .selected()?
                    .install_with_policy(self.release()?, &self.db))?;
                // Explicitly re-verify before any subsequent standalone launch.
                self.verified = None;
                self.release = None;
            }
            _ => return Err(Error::unsupported()),
        }
        json(())
    }
}

impl Endpoint for Packages {
    fn share(&self, name: &str) -> Result<Shared> {
        match name {
            "database" => Ok(Shared::new(self.db.clone())),
            #[cfg(any(target_os = "linux", target_os = "macos", windows))]
            "protected_core" if self.config.local_operator => {
                Ok(Shared::new(sdk(sdk::protected::core_store())?))
            }
            #[cfg(windows)]
            "protected_builtin" if self.config.local_operator => {
                let builtin = self
                    .config
                    .builtin
                    .as_ref()
                    .ok_or_else(Error::unsupported)?;
                Ok(Shared::new(sdk(sdk::protected::builtin_store(
                    &builtin.id,
                ))?))
            }
            _ => Err(Error::unsupported()),
        }
    }
    fn call(&mut self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        // An operator can authenticate a package without creating a persistent
        // database. A live graph or existing state can never be rebound.
        if method == "database.open" && self.may_open_database {
            let path: PathBuf = parse(input)?;
            if !path.is_absolute() {
                return Err(Error::invalid("expected absolute host database path"));
            }
            self.db = sdk(Database::open(&path))?;
            self.config.database = Some(path);
            self.may_open_database = false;
            return json(());
        }
        if !matches!(
            method,
            "module.verify"
                | "module.verify_files"
                | "module.metadata"
                | "module.inspect_files"
                | "file.read"
                | "permissions.validate"
        ) {
            self.may_open_database = false;
        }
        match method {
            "file.read" if self.config.local_operator => {
                let ReadFile { path, limit } = parse(input)?;
                if limit == 0 || limit > 128 * 1024 * 1024 {
                    return Err(Error::invalid("invalid file limit"));
                }
                return Ok(sdk::read_regular_file(&path, limit)?);
            }
            "module.package_files" => {
                let manifest = match parse::<Option<PathBuf>>(input)? {
                    Some(path) => sdk::read_regular_file(&path, sdk::MAX_MANIFEST_BYTES)?,
                    None => br#"{"version":3,"drivers":[]}"#.to_vec(),
                };
                let bytes = sdk(VerifiedModule::read_artifact(&self.files()?.executable))?;
                return sdk(sdk::package_worker(bytes, &manifest));
            }
            "module.package" => {
                let at = input
                    .iter()
                    .position(|&b| b == b'\n')
                    .ok_or_else(|| Error::invalid("expected manifest line and executable"))?;
                return sdk(sdk::package_worker(input[at + 1..].to_vec(), &input[..at]));
            }
            "module.signing_message" => {
                return sdk(sdk::signing_message(self.files()?.id()?, input));
            }
            "module.read_artifact" => {
                return sdk(VerifiedModule::read_artifact(&self.files()?.executable));
            }
            "module.inspect_files" => {
                let f = self.files()?;
                return json(sdk(VerifiedModule::inspect_files(
                    f.id()?,
                    f.key()?,
                    &f.executable,
                    f.signature()?,
                ))?);
            }
            "module.verify" | "module.verify_files" | "module.configured" => {
                return self.verify(&method["module.".len()..], input);
            }
            "module.metadata" => return self.metadata(),
            "module.drivers" => {
                let m = self
                    .verified
                    .take()
                    .ok_or_else(|| Error::invalid("verify a module first"))?;
                self.verified = Some(sdk(m.with_configured_drivers(parse(input)?))?);
            }
            #[cfg(any(target_os = "linux", windows))]
            "module.prepare_launch" => {
                return json(
                    sdk(self
                        .module()?
                        .prepare_launch(Some(&self.db), &sdk::diagnostic_logger("packages")))?
                    .is_some(),
                );
            }
            #[cfg(any(target_os = "linux", windows))]
            "module.review" => {
                return json(sdk(self
                    .module()?
                    .review_standalone(&self.db, parse(input)?))?);
            }
            #[cfg(any(target_os = "linux", windows))]
            "module.session_scope" => {
                let module = self
                    .verified
                    .take()
                    .ok_or_else(|| Error::invalid("verify a module first"))?;
                self.verified = Some(sdk(module.with_session_scope(parse(input)?))?);
            }
            "module.run" => sdk(self.module()?.run(&self.db))?,
            #[cfg(target_os = "linux")]
            "module.run_protected" if self.config.local_operator => {
                sdk(self.module()?.run_with_protected_state(&self.db))?;
            }
            #[cfg(target_os = "linux")]
            "protected.serve_core" if self.config.local_operator => {
                sdk(sdk::protected::linux::serve_core(parse(input)?))?;
            }
            #[cfg(target_os = "linux")]
            "protected.serve_module" if self.config.local_operator => {
                let ProtectedModule {
                    uid,
                    id,
                    pinned_key,
                } = parse(input)?;
                let key = String::from_utf8(sdk::read_regular_file(&pinned_key, 4096)?)
                    .map_err(Error::invalid)?;
                sdk(sdk::protected::linux::serve_module(uid, &id, &key))?;
            }
            #[cfg(windows)]
            "display.active_targets" => {
                return json(sdk(sdk::interfaces::display::active_targets())?);
            }
            #[cfg(any(target_os = "linux", windows))]
            "assigned.review" => {
                let (config, module) =
                    sdk(sdk::interfaces::assigned::Config::load(&parse::<PathBuf>(
                        input,
                    )?))?;
                return json(sdk(config.review(&module, &self.db))?);
            }
            #[cfg(any(target_os = "linux", windows))]
            "encoder.review" => {
                let settings = sdk::Manager::new(self.db.clone());
                let (_, provider) = sdk(sdk::interfaces::SignedEncoderProvider::from_config(
                    settings,
                    None,
                    &parse::<PathBuf>(input)?,
                ))?;
                return json(sdk(sdk(provider.for_playback())?.review())?);
            }
            "permissions.validate" => {
                let _: permissions::Decision = parse(input)?;
            }
            "permissions.list" => return json(sdk(permissions::list(&self.db))?),
            "permissions.decide" => {
                return json(sdk(permissions::decide(&self.db, parse(input)?))?);
            }
            "permissions.decide_local" if self.config.local_operator => {
                return json(sdk(permissions::decide_local(&self.db, parse(input)?))?);
            }
            #[cfg(any(target_os = "linux", windows))]
            "permissions.approve_root" if self.config.local_operator => {
                return json(sdk(permissions::approve_root(&self.db, parse(input)?))?);
            }
            "database.read_builtin"
            | "database.initialize_builtin"
            | "database.store.get"
            | "database.store.list"
            | "database.store.apply" => {
                return self
                    .builtin
                    .call(&self.db, self.config.builtin.as_ref(), method, input);
            }
            "database.prepare_secret_migration" if self.config.local_operator => {
                sdk(self.db.prepare_secret_migration())?
            }
            "database.record_driver_dependencies" => sdk(self
                .db
                .record_driver_dependencies(self.module()?, &parse::<Vec<_>>(input)?))?,
            "database.driver_dependencies" => {
                let claims = sdk(self.db.driver_dependencies())?;
                return json(
                    claims
                        .into_iter()
                        .map(|c| {
                            json!({
                                "module": c.module,
                                "publisher": c.publisher,
                                "dependency": c.dependency
                            })
                        })
                        .collect::<Vec<_>>(),
                );
            }
            "database.remove_module_data" if self.config.local_operator => {
                let module = self.module()?;
                if parse::<String>(input)? != module.artifact_digest() {
                    return Err(Error::invalid("unexpected artifact digest"));
                }
                sdk(self.db.remove_module_data(module))?;
            }
            "log_level" => return json(sdk::parse_log_level(&parse::<Value>(input)?)),
            "log_directory" => {
                return json(self.config.database.as_deref().map(sdk::log_directory));
            }
            _ => {
                if let Some(op) = method.strip_prefix("update.") {
                    return self.update(op, input);
                }
                #[cfg(any(target_os = "linux", windows))]
                if let Some(op) = method.strip_prefix("session.") {
                    return self.sessions.call(
                        op,
                        input,
                        &self.db,
                        &self.config,
                        self.verified.as_ref(),
                    );
                }
                return Err(Error::unsupported());
            }
        }
        json(())
    }
}
