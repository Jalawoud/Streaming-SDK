//! Administrative host operations. A worker must never receive this endpoint.
use crate::common::*;
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::PathBuf;
use streaming_host_plugins::{
    self as sdk, Database, VerifiedModule, permissions,
    updates::{MAX_RELEASE, Package, PermissionRequired, Release},
};

#[cfg(any(target_os = "linux", windows))]
mod sessions;
#[cfg(test)]
mod tests;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Files {
    id: String,
    pinned_key: PathBuf,
    executable: PathBuf,
    signature: PathBuf,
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
    files: Option<Files>,
    bundle: Option<Bundle>,
    #[cfg(any(target_os = "linux", windows))]
    session: Option<sessions::Config>,
    #[cfg(any(target_os = "linux", windows))]
    configured: Option<sessions::Configured>,
    #[serde(default)]
    local_operator: bool,
}

struct Packages {
    db: Database,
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
pub fn open(config: &[u8], _peer: Option<Peer>) -> Result<Box<dyn Endpoint>> {
    let config: Config = parse(config)?;
    let db = match &config.database {
        None => sdk(Database::in_memory())?,
        Some(path) if path.is_absolute() => sdk(Database::open(path))?,
        _ => return Err(Error::invalid("expected absolute host database path")),
    };
    #[cfg(any(target_os = "linux", windows))]
    let sessions = sessions::Host::new(config.session.as_ref(), _peer, config.local_operator)?;
    Ok(Box::new(Packages {
        db,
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
                let key = String::from_utf8(sdk::read_regular_file(&f.pinned_key, 4096)?)
                    .map_err(Error::invalid)?;
                let (signature, artifact) = input
                    .split_at_checked(64)
                    .ok_or_else(|| Error::invalid("missing signature"))?;
                sdk(VerifiedModule::verify(
                    &f.id,
                    &key,
                    artifact.to_vec(),
                    signature,
                ))?
            }
            "verify_files" => {
                let f = self.files()?;
                sdk(VerifiedModule::verify_files(
                    &f.id,
                    &f.pinned_key,
                    &f.executable,
                    &f.signature,
                ))?
            }
            _ => return Err(Error::unsupported()),
        };
        self.verified = Some(image);
        self.metadata()
    }
    fn select(&mut self, method: &str) -> Result<Vec<u8>> {
        self.release = None;
        self.package = None;
        let p = match method {
            #[cfg(any(target_os = "linux", windows))]
            "configured" => {
                let c = self
                    .config
                    .configured
                    .as_ref()
                    .ok_or_else(Error::unsupported)?;
                let Some(p) = sdk(c.package.update_package(&c.directory))? else {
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
    fn call(&mut self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        match method {
            "module.package" => {
                let at = input
                    .iter()
                    .position(|&b| b == b'\n')
                    .ok_or_else(|| Error::invalid("expected manifest line and executable"))?;
                return sdk(sdk::package_worker(input[at + 1..].to_vec(), &input[..at]));
            }
            "module.signing_message" => return sdk(sdk::signing_message(&self.files()?.id, input)),
            "module.read_artifact" => {
                return sdk(VerifiedModule::read_artifact(&self.files()?.executable));
            }
            "module.inspect_files" => {
                let f = self.files()?;
                return json(sdk(VerifiedModule::inspect_files(
                    &f.id,
                    &f.pinned_key,
                    &f.executable,
                    &f.signature,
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
            "module.run" => sdk(self.module()?.run(&self.db))?,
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
