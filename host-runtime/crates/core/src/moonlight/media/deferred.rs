//! A greeter PLAY owns a single selection. Only the first visible frame from
//! the approved owner can dispatch it. The media loop never waits on a process.
use super::*;
use crate::client::{access, stream};
use crate::handoff::Phase;
use crate::moonlight::{
    PLAY_PLACEMENT_BUDGET, PLAY_RESPONSE_BUDGET, PlayClaim, application, extensions, library,
};
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::path::Path;
use streaming_host_sdk::application::LaunchRequest;

#[derive(Default)]
pub(super) struct Launch {
    pending: Option<(Arc<Pairing>, library::App)>,
    result: Option<mpsc::Receiver<io::Result<application::Running>>>,
    cancel: Option<Arc<AtomicBool>>,
}

impl Ready {
    pub(in crate::moonlight) fn defer_until_sign_in(
        mut self,
        pairing: &Arc<Pairing>,
        app: Option<&library::App>,
    ) -> Self {
        if let Some(app) = app.filter(|a| a.sign_in_eligible(pairing)) {
            self.deferred.pending = Some((pairing.clone(), app.clone()));
        }
        self
    }
}

impl Drop for Launch {
    fn drop(&mut self) {
        if let Some(cancel) = self.cancel.take() {
            cancel.store(true, Ordering::Release);
        }
    }
}

impl Launch {
    pub(super) fn poll(
        &mut self,
        ctx: &Context<'_>,
        claim: &PlayClaim,
        desktop: &Desktop,
        running: &mut Option<application::Running>,
    ) {
        if let Some((pairing, app)) = self.pending.take() {
            let Some(Phase::Approved(generation)) = pairing.handoff.as_ref().map(|h| h.phase())
            else {
                return;
            };
            let Some(session) = ctx.hooks.client.clone() else {
                return;
            };
            let hooks = ctx.hooks.clone();
            let display = desktop.display.clone();
            let capture = desktop.placement_capture;
            let color = desktop.launch_color;
            let logger = ctx.logger.clone();
            let (send, receive) = mpsc::sync_channel(1);
            let cancel = Arc::new(AtomicBool::new(false));
            let request =
                LaunchRequest::new(app.id, claim.generation.clone()).with_stopping(cancel.clone());
            self.cancel = Some(cancel);
            self.result = Some(receive);
            let job = Job {
                pairing,
                app,
                generation,
                session,
                hooks,
                request,
                logger,
                color,
                fps: display.mode.fps,
            };
            // A failed spawn disconnects the channel and is reported below.
            let _ = thread::Builder::new()
                .name("sign-in-launch".into())
                .spawn(move || {
                    let Some(runtime) = std::env::var_os("XDG_RUNTIME_DIR") else {
                        return;
                    };
                    let result =
                        job.start(&PathBuf::from(runtime).join("vibeshine2-display"), || {
                            display
                                .session?
                                .lock()
                                .ok()?
                                .placement_before(capture, Instant::now() + PLAY_PLACEMENT_BUDGET)
                                .ok()
                        });
                    let _ = send.send(result);
                });
        }
        if let Some(reply) = &self.result {
            match reply.try_recv() {
                Err(mpsc::TryRecvError::Empty) => return,
                Ok(Ok(app)) => {
                    *running = Some(app);
                    let _ = ctx
                        .logger
                        .info("Started selected Library application after console handoff");
                }
                _ => ctx.warn(
                    "The deferred application could not be authorized or started",
                    "The signed-in desktop stays connected without an automatic retry",
                ),
            }
            self.result = None;
        }
    }
}

struct Job {
    pairing: Arc<Pairing>,
    app: library::App,
    generation: [u8; 32],
    session: Arc<stream::Session>,
    hooks: extensions::Bindings,
    request: LaunchRequest,
    logger: Logger,
    color: crate::frame_limiter::proton::LaunchColor,
    fps: u32,
}

impl Job {
    fn start(
        self,
        directory: &Path,
        placement: impl FnOnce() -> Option<streaming_host_display_engine::linux::placement::Placement>,
    ) -> io::Result<application::Running> {
        let Self {
            pairing,
            app,
            generation,
            session,
            hooks,
            request,
            logger,
            color,
            fps,
        } = self;
        let socket = owner_socket(directory, &generation)?;
        let env = desktop_environment(&socket);
        let mut placement = app.has_command().then(placement).flatten();
        let settings = pairing
            .config
            .snapshot()
            .map_err(|_| io::Error::other("settings unavailable"))?
            .value;
        let mut selected = authorized(&pairing, &session, &app, generation)?;
        if owner_socket(directory, &generation)? != socket || request.is_cancelled() {
            return Err(io::Error::other("desktop retired"));
        }
        selected.environment.extend(env);
        let global = library::launch_prep(&settings, Some(&selected))
            .map_err(|_| io::Error::other("invalid preparation"))?;
        let limiter =
            crate::frame_limiter::Policy::read(&settings, selected.limiter_overrides.as_ref());
        let plan = hooks.launch_plan();
        let resource = library::resource(&selected);
        let provider = || {
            library::Provider::new(
                selected.clone(),
                global.clone(),
                logger.clone(),
                placement.take(),
            )
            .with_pairing(pairing.clone())
            .with_launch_plan(plan.clone())
            .with_limiter(limiter.clone(), fps, Arc::default())
            .with_launch_color(Some(color))
        };
        application::launch_for_play_with_hooks(
            provider,
            request,
            logger.clone(),
            resource,
            Instant::now() + PLAY_RESPONSE_BUDGET,
            hooks,
        )
    }
}

fn authorized(
    pairing: &Pairing,
    session: &stream::Session,
    app: &library::App,
    generation: [u8; 32],
) -> io::Result<library::App> {
    let deny = || io::Error::from(io::ErrorKind::PermissionDenied);
    let cert = stream::current_cert(pairing, &session.client.id).map_err(|_| deny())?;
    let grants = session.grants();
    if !session.live()
        || session.client_disconnected.load(Ordering::Acquire)
        || !grants.catalog()
        || !grants.allows(access::LAUNCH)
        || !session.client.current(pairing).unwrap_or(false)
        || !pairing.greeter_client.is_some_and(|pin| pin.permits(&cert))
        || !pairing
            .handoff
            .as_ref()
            .is_some_and(|h| h.phase() == Phase::Approved(generation))
    {
        return Err(deny());
    }
    let mut current = library::find_app(pairing, app.id)
        .map_err(|_| deny())?
        .filter(|a| {
            a.sign_in_eligible(pairing)
                && a.uuid == app.uuid
                && a.sign_in_record.is_some()
                && a.sign_in_record == app.sign_in_record
        })
        .ok_or_else(deny)?;
    current.environment.clone_from(&session.environment);
    Ok(current)
}

fn owner_socket(directory: &Path, generation: &[u8; 32]) -> io::Result<PathBuf> {
    let name = std::str::from_utf8(generation).map_err(|_| io::ErrorKind::InvalidData)?;
    let path = directory.join(name);
    if !generation.iter().all(u8::is_ascii_hexdigit)
        || std::fs::read_link(directory.join("current"))? != Path::new(name)
        || !path.symlink_metadata()?.file_type().is_socket()
    {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(path)
}

fn desktop_environment(socket: &Path) -> crate::client::actions::Environment {
    // The lingering host predates the desktop. Use the pinned Wayland socket.
    // Only inherit XWayland variables from the matching Plasma generation.
    let mut env = crate::client::actions::Environment::from([
        (
            "WAYLAND_DISPLAY".into(),
            socket.to_string_lossy().into_owned(),
        ),
        ("XDG_SESSION_TYPE".into(), "wayland".into()),
    ]);
    if let Ok(output) = std::process::Command::new("/usr/bin/systemctl")
        .args(["--user", "show-environment", "--output=json"])
        .output()
        && output.status.success()
        && let Ok(data) = serde_json::from_slice::<serde_json::Value>(&output.stdout)
        && let Some(name) = data["WAYLAND_DISPLAY"].as_str()
        && let Some(root) = socket.parent().and_then(Path::parent)
        && let (Ok(a), Ok(b)) = (root.join(name).metadata(), socket.metadata())
        && (a.dev(), a.ino()) == (b.dev(), b.ino())
    {
        for key in ["DISPLAY", "XAUTHORITY"] {
            if let Some(value) = data[key].as_str() {
                env.insert(key.into(), value.to_owned());
            }
        }
    }
    env
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        catalog_store::CatalogStore, handoff::ConsoleHandoff, tests::moonlight_pairing_fixture,
    };
    use std::os::unix::{fs::symlink, net::UnixListener};

    #[test]
    fn dispatch_only_on_authorized_owner_socket_with_unchanged_selection() {
        let _guard = library::lock_test_preparation();
        let (database, pairing) = moonlight_pairing_fixture();
        let handoff = Arc::new(ConsoleHandoff::new(|| {}));
        let pairing = Arc::new(
            Arc::try_unwrap(pairing)
                .ok()
                .unwrap()
                .for_paired_greeter()
                .with_console_handoff(handoff.clone()),
        );
        let device = b"greeter test device";
        pairing.host.trust(device, None).unwrap();
        let client = pairing
            .request_client(Some(device), "/launch", |_| None)
            .unwrap();
        let session = Arc::new(stream::Session::new(client, Arc::default()));
        session.connected.store(true, Ordering::Release);
        let store = CatalogStore::new(pairing.host.database.clone());
        let dir = database.0.with_extension("login");
        std::fs::create_dir(&dir).unwrap();
        let name = "a".repeat(32);
        let generation = [b'a'; 32];
        let _socket = UnixListener::bind(dir.join(&name)).unwrap();
        symlink(&name, dir.join("current")).unwrap();
        let marker = dir.join("started");
        let record = serde_json::json!({"uuid":"defer-test", "name":"Test",
            "cmd":format!("printf '%s' \"$WAYLAND_DISPLAY\" > '{}' ; exec sleep 60",marker.display())});
        store.update(None, |_| Ok(vec![record.clone()])).unwrap();
        let id = crate::catalog_store::moonlight_app_id("defer-test");
        let app = library::find_app(&pairing, id).unwrap().unwrap();
        let launch = || {
            Job {
                pairing: pairing.clone(),
                app: app.clone(),
                generation,
                session: session.clone(),
                hooks: Default::default(),
                request: LaunchRequest::new(id, session.cancelled.clone()),
                logger: Logger::stderr("deferred test"),
                color: crate::frame_limiter::proton::LaunchColor::Sdr,
                fps: 60,
            }
            .start(&dir, || None)
        };
        let _play = handoff.begin().unwrap();
        assert!(launch().is_err());
        assert!(handoff.suspend());
        assert!(launch().is_err());
        assert!(handoff.approve(generation));
        assert!(owner_socket(&dir, &[b'b'; 32]).is_err());
        let mut changed = record.clone();
        changed["cmd"] = "different".into();
        store.update(None, |_| Ok(vec![changed.clone()])).unwrap();
        assert!(launch().is_err());
        store.update(None, |_| Ok(vec![])).unwrap();
        assert!(launch().is_err());
        store.update(None, |_| Ok(vec![record.clone()])).unwrap();
        session.client_disconnected.store(true, Ordering::Release);
        assert!(launch().is_err());
        session.client_disconnected.store(false, Ordering::Release);
        assert!(!marker.exists());
        let running = launch().unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        while std::fs::read_to_string(&marker)
            .unwrap_or_default()
            .is_empty()
            && Instant::now() < deadline
        {
            thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(
            std::fs::read_to_string(&marker).unwrap(),
            dir.join(name).to_str().unwrap()
        );
        drop(running);
        pairing.host.forget(device).unwrap();
        assert!(launch().is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
