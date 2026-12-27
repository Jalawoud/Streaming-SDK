//! Only trusted, immutable native registrations select the application,
//! interactive profile, identity, worker and placement. No wire command.
use super::*;
use crate::{Bytes, session};
use host::{
    application::windows::{
        ClientDesktop, ClientDesktopFactory, DesktopLaunch, DesktopLaunchOptions, DesktopProfile,
        WindowPlacement,
    },
    session::StreamInfo,
    stream::{FeedbackHooks, InputEvent, InputHooks},
};
use std::{
    ffi::c_void, num::NonZeroU8, os::windows::io::FromRawHandle, sync::atomic::Ordering,
    time::Duration,
};

#[repr(C)]
struct Table {
    version: u32,
    size: u32,
    context: *mut c_void,
    policy: Bytes,
    create: Option<unsafe extern "C" fn(*mut c_void, u32, Bytes, Bytes) -> *mut c_void>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Pairing {
    id: String,
    label: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Placement {
    watch_ms: u64,
    attempts: NonZeroU8,
    retry_ms: u64,
    fit_fullscreen: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Policy {
    target: String,
    shell_pid: u32,
    stream: StreamInfo,
    pairing: Option<Pairing>,
    #[serde(default)]
    current_process: bool,
    #[serde(default)]
    defaults: Vec<String>,
    placement: Option<Placement>,
}

impl Policy {
    fn options(&self) -> Result<Vec<u8>> {
        if !launch::identifier(&self.target)
            || self.shell_pid == 0
            || self.stream.width == 0
            || self.stream.height == 0
            || self.stream.fps == 0
            || self.pairing.as_ref().is_some_and(|p| {
                self.current_process
                    || p.id.is_empty()
                    || p.id.chars().any(char::is_control)
                    || p.label.chars().any(char::is_control)
            })
            || (!self.current_process && !self.defaults.is_empty())
            || self
                .defaults
                .iter()
                .any(|key| key.is_empty() || key.contains('=') || key.chars().any(char::is_control))
        {
            return Err(Error::invalid("invalid verified desktop launch policy"));
        }
        // The native owner supplies any additional default *names* at call
        // time. Never promote dynamic values to static lifetimes or read the
        // host process environment here.
        let options = DesktopLaunchOptions {
            profile: if self.current_process {
                DesktopProfile::CurrentProcess { defaults: &[] }
            } else {
                DesktopProfile::Interactive
            },
            placement: self
                .placement
                .as_ref()
                .map(|p| WindowPlacement {
                    watch: Duration::from_millis(p.watch_ms),
                    attempts: p.attempts,
                    retry_interval: Duration::from_millis(p.retry_ms),
                    fit_fullscreen: p.fit_fullscreen,
                })
                .unwrap_or_default(),
        };
        let placement = options.placement;
        json(serde_json::json!({
            "target":self.target,
            "shell_pid":self.shell_pid,
            "current_process":matches!(options.profile, DesktopProfile::CurrentProcess { .. }),
            "defaults":self.defaults,
            "placement":{
                "watch_ms":placement.watch.as_millis(),
                "attempts":placement.attempts.get(),
                "retry_ms":placement.retry_interval.as_millis(),
                "fit_fullscreen":placement.fit_fullscreen,
            }
        }))
    }
}

fn table(pin: &Resource) -> Result<&Table> {
    let ptr = std::ptr::with_exposed_provenance::<Table>(pin.address().get());
    if pin.len() != size_of::<Table>() || !ptr.is_aligned() {
        return Err(Error::invalid("invalid desktop launch registration"));
    }
    // SAFETY: win32.launch requires an immutable, initialized
    // streaming_application_launch table and transitive pins for its spans,
    // context and callback through the final registration release.
    let t = unsafe { &*ptr };
    if t.version != 1
        || t.size as usize != size_of::<Table>()
        || t.create.is_none()
        || t.policy.len > 65536
    {
        return Err(Error::invalid("incompatible desktop launch registration"));
    }
    Ok(t)
}

struct Grant {
    pin: Resource,
    options: Vec<u8>,
    request: LaunchRequest,
    consumed: AtomicBool,
}

pub(super) fn cancelled(request: &LaunchRequest, method: &str, input: &[u8]) -> Result<Vec<u8>> {
    if method != "is_cancelled" {
        return Err(Error::unsupported());
    }
    parse::<Empty>(input)?;
    json(request.is_cancelled())
}

impl Grant {
    fn create(&self, rendezvous: &str) -> io::Result<OwnedHandle> {
        let t = table(&self.pin).map_err(io::Error::other)?;
        if self.request.is_cancelled() || self.consumed.swap(true, Ordering::AcqRel) {
            return Err(io::Error::other("desktop launch no longer available"));
        }
        let mut query = |method: &str, input: &[u8]| cancelled(&self.request, method, input);
        // SAFETY: only the pinned host registration can provide the function
        // and context. It owns the authorization check, job and identity.
        // On success it transfers exactly one owned non-pseudo HANDLE.
        let raw = scoped(&[], Some(&mut query), || unsafe {
            t.create.unwrap()(
                t.context,
                self.request.app_id,
                rendezvous.as_bytes().into(),
                self.options.as_slice().into(),
            )
        });
        if raw.is_null() || raw.expose_provenance() == usize::MAX {
            return Err(io::Error::other("desktop launch rejected by host"));
        }
        Ok(unsafe { OwnedHandle::from_raw_handle(raw) })
    }
}

pub(super) struct Running {
    pub(super) process: OwnedHandle,
    pub(super) limiter: JobLimiter,
    input: InputHooks,
    feedback: FeedbackHooks,
}

impl Running {
    pub(super) fn filter(&mut self, method: &str, data: &[u8]) -> Result<Vec<u8>> {
        if method == "input" && parse::<InputEvent>(data)?.controller_slot().is_none() {
            return Err(Error::invalid("a gamepad event is required"));
        }
        session::gamepad_call(&mut self.input, &mut self.feedback, method, data)
    }
}

pub(super) fn start(
    pin: Resource,
    request: &LaunchRequest,
    context: &ProviderContext,
    peer: &Peer,
) -> Result<Running> {
    let t = table(&pin)?;
    // SAFETY: table() checks length and the trusted host lends the policy for
    // the registration lifetime. Deserialize into owned, typed fields.
    let policy: Policy = parse(unsafe { t.policy.read()? })
        .map_err(|_| Error::invalid("invalid desktop launch policy"))?;
    if policy.stream.app_id != request.app_id {
        return Err(Error::invalid(
            "desktop registration belongs to a different application",
        ));
    }
    let grant = Arc::new(Grant {
        pin,
        options: policy.options()?,
        request: request.clone(),
        consumed: AtomicBool::new(false),
    });
    let mut input = InputHooks::default();
    let mut feedback = FeedbackHooks::default();
    let (process, limiter) = if let Some(pair) = policy.pairing {
        let bound = peer.prefixed("application.windows.");
        let acknowledged = Arc::new(AtomicBool::new(false));
        let ack = acknowledged.clone();
        let peer_for_limit = peer.clone();
        let factory: ClientDesktopFactory = Arc::new(move |id, label| {
            let worker = grant.clone();
            let owner = bound.clone();
            let id = id.to_owned();
            let label = label.to_owned();
            let ack = ack.clone();
            let prep = Peer::new(move |op, bytes| {
                if op == "session.application" {
                    let info = json(serde_json::json!({"id":id,"label":label}))?;
                    parse::<()>(&owner.invoke("client", &info)?)?;
                    let response = owner.invoke(op, bytes)?;
                    ack.store(response.is_empty(), Ordering::Release);
                    Ok(response)
                } else {
                    owner.invoke(op, bytes)
                }
            });
            ClientDesktop {
                worker: Arc::new(move |_, nonce| worker.create(nonce)),
                preparation: Arc::new(session::preparation_hooks(prep)),
                gamepads: Arc::new(session::gamepad_hooks(bound.clone())),
                limiter: limit(peer_for_limit.clone()),
            }
        });
        let desktop = factory(&pair.id, &pair.label);
        desktop.preparation.application(&policy.stream, context);
        if !acknowledged.load(Ordering::Acquire) {
            return Err(Error::failed("desktop preparation not confirmed"));
        }
        if policy.stream.controller {
            desktop
                .gamepads
                .input(&policy.stream, context, &mut input, &mut feedback);
        }
        let mut nonce = [0u8; 16];
        getrandom::fill(&mut nonce).map_err(Error::failed)?;
        let rendezvous = format!("{:032x}", u128::from_le_bytes(nonce));
        let process = (desktop.worker)(context.logger(), &rendezvous)?;
        (process, desktop.limiter)
    } else {
        // A fixed linked selector replaces the command line. Only the host
        // can map it to an executable. No caller-provided target is accepted.
        let adapter = DesktopLaunch {
            handles: launch::identifier,
            launch: |_, _, target, create| create(target, target),
        };
        let target = &policy.target;
        if !(adapter.handles)(target) {
            return Err(Error::invalid("invalid desktop target"));
        }
        let process = (adapter.launch)(
            context.logger(),
            policy.shell_pid,
            target,
            Box::new(|exe, line| {
                if exe != target || line != target {
                    return Err(io::Error::other("desktop launch target changed"));
                }
                grant.create("")
            }),
        )?;
        (process, limit(peer.clone()))
    };
    Ok(Running {
        process,
        limiter,
        input,
        feedback,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json as value};

    fn policy() -> Value {
        value!({
            "target":"studio", "shell_pid":3,
            "stream":{"session_id":1,"generation":4,"resuming":false,"app_id":7,
                "width":640,"height":480,"fps":60,"bitrate_bps":1000000,
                "codec":"H264","bit_depth":"Eight","chroma":"Yuv420","hdr_requested":false,
                "audio":true,"audio_duration_ms":5,"controller":true,"haptics_pcm":false}
        })
    }

    #[test]
    fn registered_profiles_are_checked_before_owner_dispatch() {
        let mut p = policy();
        p["current_process"] = value!(true);
        p["defaults"] = value!(["STEAM_INPUT"]);
        let options = serde_json::from_value::<Policy>(p.clone())
            .unwrap()
            .options()
            .unwrap();
        let options: Value = parse(&options).unwrap();
        assert_eq!(options["placement"]["watch_ms"], 8000);
        assert_eq!(options["defaults"][0], "STEAM_INPUT");
        p["pairing"] = value!({"id":"7","label":"Desk"});
        assert!(
            serde_json::from_value::<Policy>(p.clone())
                .unwrap()
                .options()
                .is_err()
        );
        p["command"] = value!("unexpected");
        assert!(serde_json::from_value::<Policy>(p).is_err());
    }

    #[test]
    fn a_denied_worker_grant_releases_preparation_and_never_replays() {
        use std::sync::atomic::AtomicUsize;
        struct Observation(AtomicUsize);
        unsafe extern "C" fn deny(
            context: *mut c_void,
            id: u32,
            nonce: Bytes,
            opts: Bytes,
        ) -> *mut c_void {
            // SAFETY: with_test_resource below lends the immutable table, its
            // observation and byte spans for this synchronous callback.
            let observed = unsafe { &*context.cast::<Observation>() };
            let valid = id == 7
                && nonce.len == 32
                && opts.len > 0
                && service("is_cancelled", b"{}").is_ok_and(|data| data == b"false");
            observed
                .0
                .fetch_add(if valid { 1 } else { 10 }, Ordering::SeqCst);
            std::ptr::null_mut()
        }
        let cleanup = Arc::new(AtomicBool::new(false));
        let done = cleanup.clone();
        let peer = Peer::new(move |method, _| match method {
            "application.windows.client" | "application.cleanup" => json(()),
            "application.windows.session.application" => Ok(vec![]),
            "application.windows.session.application.cleanup" => {
                done.store(true, Ordering::SeqCst);
                Ok(vec![])
            }
            _ => panic!("unexpected callback {method}"),
        });
        let mut app = open(b"{}", Some(peer)).unwrap();
        let mut config = policy();
        config["pairing"] = value!({"id":"user","label":"Desk"});
        let policy = json(config).unwrap();
        let observed = Observation(AtomicUsize::new(0));
        let table = Table {
            version: 1,
            size: size_of::<Table>() as u32,
            context: std::ptr::from_ref(&observed).cast_mut().cast(),
            policy: policy.as_slice().into(),
            create: Some(deny),
        };
        // The denied creation never reaches an OS API using the job marker.
        let addr = NonZeroUsize::new(std::ptr::from_ref(&table).expose_provenance()).unwrap();
        with_test_resource(
            "application.launch",
            "win32.launch",
            addr,
            size_of::<Table>(),
            (),
            || {
                with_test_resource(
                    "application.job",
                    "win32.job",
                    NonZeroUsize::new(8).unwrap(),
                    0,
                    (),
                    || {
                        for _ in 0..2 {
                            app.call("prepare_launch", br#"{"app_id":7}"#).unwrap();
                            assert!(
                                app.call("windows.launch", br#"{"command":"unexpected"}"#)
                                    .is_err()
                            );
                            assert!(app.call("windows.launch", b"{}").is_err());
                            app.call("cleanup", b"{}").unwrap();
                        }
                    },
                )
            },
        );
        assert_eq!(observed.0.load(Ordering::SeqCst), 1);
        assert!(cleanup.load(Ordering::SeqCst));
    }
}
