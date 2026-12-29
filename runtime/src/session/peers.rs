//! Dedicated, unprivileged session-hooks/1 control loops. Only the application
//! sees the approved group. A library can propose one bounded JSON value at a
//! time for the selected peer method and receive its own result.
use super::*;
use crate::plugins::{
    authority,
    native::{Instance, Stream},
    packaged::{ControlPeer, Preferences, Slot},
};
use std::sync::mpsc;
use streaming_plugin_groups::{Group, MessageIdentity, MessagePort, Pending};

const DEADLINE: Duration = Duration::from_millis(500);
const MAX_HOOKS: usize = 16;

struct Listener {
    thread: thread::Thread,
    port: Option<Arc<MessagePort>>,
    done: mpsc::Receiver<()>,
}

pub(super) struct Controls {
    listeners: Vec<Listener>,
    stopped: Arc<AtomicBool>,
    group: Option<Group>,
}

fn resolve(
    group: Option<&Group>,
    identity: Option<MessageIdentity>,
    request: &ControlPeer,
) -> Option<Arc<MessagePort>> {
    let identity = identity?;
    if identity.contract != "session-hooks/1" || identity.activation != authority::generation() {
        return None;
    }
    let port = group?.message_port(identity.clone()).ok()?;
    let (api, major, minor, method) = port.descriptor();
    if !port.active()
        || port.identity() != &identity
        || api != request.interface
        || major != request.major
        || minor < request.min_minor
        || method != request.method
    {
        return None;
    }
    Some(Arc::new(port))
}

impl Controls {
    pub(super) fn start(
        preferences: &mut Preferences,
        group: Option<Group>,
        signal: &Arc<AtomicBool>,
    ) -> Result<Self> {
        let mut session = Self {
            group,
            listeners: Vec::new(),
            stopped: Arc::default(),
        };
        for selection in preferences.arrange(Slot::SessionHooks)?.plugins {
            let Some(request) = selection.provider.control_peer.clone() else {
                continue;
            };
            if signal.load(Ordering::Acquire) || session.listeners.len() == MAX_HOOKS {
                return Err("control hook limit reached or session cancelled".into());
            }
            let id = selection.provider.id().to_owned();
            let (ready, opened) = mpsc::sync_channel(1);
            let (start, wait) = mpsc::sync_channel(1);
            let (close, done) = mpsc::sync_channel(1);
            let generation = authority::generation();
            let stop = session.stopped.clone();
            let cancelled = signal.clone();
            let interval = Duration::from_millis(u64::from(request.poll_ms));
            let runner = thread::Builder::new()
                .name("session-control".into())
                .spawn(move || {
                    let mut hook = match Instance::<Stream>::open_control(selection) {
                        Ok(hook) => hook,
                        Err(e) => {
                            let _ = ready.send(Err(e));
                            return;
                        }
                    };
                    if ready.send(Ok(hook.control_identity())).is_err() {
                        return;
                    }
                    let Ok(port) = wait.recv() else { return };
                    let active = || {
                        generation == authority::generation()
                            && !stop.load(Ordering::Acquire)
                            && !cancelled.load(Ordering::Acquire)
                    };
                    run(&mut hook, port, interval, active);
                    drop(hook);
                    let _ = close.send(());
                })?;
            let identity = opened.recv_timeout(Duration::from_secs(5))??;
            let port = resolve(session.group.as_ref(), identity, &request);
            let admission = if port.is_some() {
                "approved"
            } else {
                "unavailable"
            };
            eprintln!("[plugins] {id}: dedicated control peer {admission}");
            session.listeners.push(Listener {
                thread: runner.thread().clone(),
                port: port.clone(),
                done,
            });
            start.send(port).map_err(|_| "control hook closed")?;
        }
        Ok(session)
    }
}

impl Drop for Controls {
    fn drop(&mut self) {
        self.stopped.store(true, Ordering::Release);
        for listener in &self.listeners {
            if let Some(port) = &listener.port {
                port.revoke();
            }
            listener.thread.unpark();
        }
        // One shared shutdown interval. A late worker has already lost its
        // port and cannot send into the successor's command or group.
        let until = Instant::now() + Duration::from_millis(150);
        for listener in &self.listeners {
            let _ = listener
                .done
                .recv_timeout(until.saturating_duration_since(Instant::now()));
        }
    }
}

fn run(
    hook: &mut Instance<Stream>,
    port: Option<Arc<MessagePort>>,
    interval: Duration,
    active: impl Fn() -> bool,
) {
    if !active() || !hook.active() {
        return;
    }
    let peer = port.as_ref().filter(|p| p.active()).map(|port| {
        let (interface, major, minor, method) = port.descriptor();
        serde_json::json!({"interface":interface, "major":major, "minor":minor, "method":method})
    });
    let context = serde_json::json!({"peer":peer}).to_string();
    hook.connected(context.as_bytes());
    let mut buffer = [0u8; 8192];
    let mut outstanding: Option<(u32, Pending)> = None;
    let mut next = Instant::now();
    let mut accepted = 0u64;
    let mut denied = 0u64;
    while active() && hook.active() {
        if let Some((tag, task)) = outstanding.as_mut() {
            let reply = if port.as_ref().is_some_and(|p| p.active()) {
                let Some(result) = task.try_take() else {
                    thread::park_timeout(Duration::from_millis(2));
                    continue;
                };
                result.ok().and_then(|r| r.result.ok())
            } else {
                None
            };
            if !active() || !hook.active() {
                break;
            }
            let answer = reply.filter(|body| {
                body.len() <= buffer.len() && port.as_ref().is_some_and(|p| p.active())
            });
            if answer.is_some() {
                accepted += 1
            } else {
                denied += 1
            }
            hook.result(
                *tag,
                answer.is_some(),
                answer.as_deref().unwrap_or_default().as_bytes(),
            );
            outstanding = None;
            continue;
        }
        let now = Instant::now();
        if now < next {
            thread::park_timeout((next - now).min(Duration::from_millis(20)));
            continue;
        }
        next = now + interval;
        // SAFETY: The linked monotonic clock is process-lifetime and
        // callable on the control thread.
        let Some((tag, len)) = hook.control_poll(unsafe { wire::ml_frame_clock() }, &mut buffer)
        else {
            continue;
        };
        if !active() || !hook.active() {
            break;
        }
        let pending = port.as_ref().and_then(|port| {
            let payload = std::str::from_utf8(&buffer[..len]).ok()?;
            port.submit(payload, DEADLINE).ok()
        });
        if let Some(task) = pending {
            outstanding = Some((tag, task));
        } else {
            denied += 1;
            hook.result(tag, false, &[]);
        }
    }
    drop(outstanding);
    if let Some(port) = port {
        port.revoke();
    }
    eprintln!("[plugins] dedicated control peer: {accepted} accepted, {denied} denied");
}
