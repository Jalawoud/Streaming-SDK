//! Explicit operator command. Neither a discovery address, a provider request,
//! a remote advertisement nor a paired GameStream identity confers this grant.
use super::*;
use serde::{Deserialize, Serialize};
use std::{
    fs::File,
    path::{Path, PathBuf},
    thread,
};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Binding {
    id: String,
    release: String,
    sha256: String,
    endpoint: SocketAddr,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Review {
    command: Vec<String>,
    host: Binding,
    session: Option<Binding>,
}

fn matches_command(command: &[&str], session: bool) -> bool {
    (match command {
        ["probe" | "list-apps" | "resume-status", _] => !session,
        ["stream", _, _] => session,
        _ => false,
    }) && command
        .iter()
        .all(|s| !s.is_empty() && !s.chars().any(char::is_control))
}

fn read(path: &Path) -> Result<(Review, String)> {
    if !path.symlink_metadata()?.is_file() {
        return Err("expected local peer review file".into());
    }
    let mut bytes = Vec::new();
    File::open(path)?.take(16385).read_to_end(&mut bytes)?;
    if bytes.len() > 16384 {
        return Err("oversized peer review".into());
    }
    let review: Review = serde_json::from_slice(&bytes)?;
    let command = review
        .command
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>();
    if !matches_command(&command, review.session.is_some()) {
        return Err("expected an exact host command or both stream roles".into());
    }
    for (binding, role) in [(&review.host, "host-provider")]
        .into_iter()
        .chain(review.session.as_ref().map(|s| (s, "session-provider")))
    {
        if !binding.id.starts_with(&format!("core.{role}."))
            || binding.id.chars().any(char::is_control)
            || semver::Version::parse(&binding.release).is_err()
            || hex::decode(&binding.sha256)?.len() != 32
            || binding.endpoint.ip().is_multicast()
        {
            return Err("invalid reviewed provider".into());
        }
        #[cfg(target_os = "macos")]
        check_endpoint(binding.endpoint)?;
        #[cfg(not(target_os = "macos"))]
        let grant: PeerGrant = serde_json::from_value(
            json!({"transport":"tcp","name":"protocol","peer":binding.endpoint}),
        )?;
        #[cfg(not(target_os = "macos"))]
        PeerGrant::operations(&[grant])?;
    }
    let fingerprint = openssl::sha::sha256(&serde_json::to_vec(&(
        "connected-v1",
        crate::application().id,
        &bytes,
    ))?);
    Ok((review, hex::encode(fingerprint)))
}

// Check the same selected package and bounded image used by the isolated
// dispatcher. Inspection must never open a provider or contact its peer.
// Execution repeats this check before the first dial, including both roles,
// then verifies the live channel digest again in Active::decide.
fn check_selection(review: &Review) -> Result<()> {
    let mut prefs = crate::plugins::preferences();
    let host = prefs.select(Slot::Host)?.ok_or(PAIR_ERROR)?;
    let session = prefs.select(Slot::Session)?.ok_or(PAIR_ERROR)?;
    for (selected, binding, contract) in [
        (host, Some(&review.host), "host-provider/1"),
        (session, review.session.as_ref(), "session-provider/1"),
    ] {
        let Some(binding) = binding else { continue };
        let provider = &selected.provider;
        if provider.is_linked()
            || provider.descriptor.contract != contract
            || provider.id() != binding.id
            || provider.descriptor.version.as_deref() != Some(binding.release.as_str())
        {
            return Err(format!(
                "peer review does not match selected {contract} identity and release"
            )
            .into());
        }
        let image = crate::plugins::external::snapshot(provider.path())?;
        if hex::encode(openssl::sha::sha256(&image)) != binding.sha256 {
            return Err(format!("peer review does not match selected {contract} image").into());
        }
    }
    Ok(())
}

pub(crate) fn inspect(path: &Path) -> Result<()> {
    let (review, receipt) = read(path)?;
    check_selection(&review)?;
    println!(
        "{}",
        json!({"application":crate::application().id,"transport":"tcp","selection_checked":true,"review":review,"receipt":receipt,
        "scope":"One connection per listed role, arbitrary payloads. Remove the review file to revoke."})
    );
    Ok(())
}

pub(super) struct Active {
    review: Review,
    activation: u64,
    host_used: AtomicBool,
    session_used: AtomicBool,
    revoked: AtomicBool,
    file: PathBuf,
    receipt: String,
    connections: Mutex<Vec<ProtocolRevocation>>,
}
static CURRENT: Mutex<Option<Arc<Active>>> = Mutex::new(None);

pub(crate) struct Guard;
impl Drop for Guard {
    fn drop(&mut self) {
        if let Some(active) = CURRENT.lock().unwrap().take() {
            active.revoke();
        }
    }
}

pub(super) fn current() -> Option<Arc<Active>> {
    CURRENT.lock().unwrap().clone()
}
pub(crate) fn required() -> bool {
    current().is_some()
}

pub(crate) fn activate(file: &Path, approved: &str, command: &[&str]) -> Result<Guard> {
    if !authority::isolated() || RESOLVER.get().is_some() {
        return Err("operator peers require isolation and no embedding resolver".into());
    }
    let (review, receipt) = read(file)?;
    if receipt != approved || review.command != command {
        return Err("peer review or command differs from approval".into());
    }
    check_selection(&review)?;
    let mut slot = CURRENT.lock().unwrap();
    if slot.is_some() {
        return Err("another peer approval is active".into());
    }
    let state = Arc::new(Active {
        review,
        receipt,
        file: file.into(),
        activation: authority::generation(),
        host_used: AtomicBool::new(false),
        session_used: AtomicBool::new(false),
        revoked: AtomicBool::new(false),
        connections: Mutex::default(),
    });
    let weak = Arc::downgrade(&state);
    thread::Builder::new()
        .name("peer-review".into())
        .spawn(move || {
            while let Some(r) = weak.upgrade() {
                if !r.current() {
                    r.revoke();
                    break;
                }
                drop(r);
                thread::sleep(Duration::from_millis(100));
            }
        })?;
    *slot = Some(state);
    Ok(Guard)
}

impl Active {
    fn current(&self) -> bool {
        !self.revoked.load(Ordering::Acquire)
            && self.activation == authority::generation()
            && read(&self.file).is_ok_and(|(_, r)| r == self.receipt)
    }
    fn revoke(&self) {
        self.revoked.store(true, Ordering::Release);
        for peer in self.connections.lock().unwrap().drain(..) {
            peer.revoke();
        }
    }
    pub(super) fn decide(&self, request: &ProtocolRequest) -> Result<Option<ProtocolPeer>> {
        let command = &self.review.command;
        let (binding, contract, operation, used) =
            match (&self.review.session, request.operation.as_str()) {
                (Some(s), "negotiate") if self.host_used.load(Ordering::Acquire) => {
                    (s, "session-provider/1", "negotiate", &self.session_used)
                }
                _ => (
                    &self.review.host,
                    "host-provider/1",
                    if command[0] == "stream" {
                        "authorize"
                    } else {
                        command[0].as_str()
                    },
                    &self.host_used,
                ),
            };
        if request.activation != self.activation
            || request.operation != operation
            || request.contract != contract
            || request.release.as_ref() != Some(&binding.release)
            || request.id != binding.id
            || request.image_sha256.map(hex::encode).as_ref() != Some(&binding.sha256)
            || request.address.as_ref() != Some(&command[1])
            || !self.current()
            || used.swap(true, Ordering::AcqRel)
        {
            return Err("no current peer approval for this image, operation and target".into());
        }
        // Only the operator's concrete address enters connect_timeout. No DNS.
        let stream = TcpStream::connect_timeout(&binding.endpoint, Duration::from_secs(3))?;
        let (peer, revoke) = request.approve(binding.endpoint, stream)?;
        let mut live = self.connections.lock().unwrap();
        if !self.current() {
            revoke.revoke();
            return Err("peer approval withdrawn".into());
        }
        live.push(revoke);
        eprintln!(
            "[plugins] {} {} approved one connected TCP peer",
            request.id, operation
        );
        Ok(Some(peer))
    }
}
