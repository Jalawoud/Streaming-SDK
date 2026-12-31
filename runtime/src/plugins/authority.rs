//! Authorize host dispatch independently of the execution mode. The SDK
//! sandbox is the process boundary. Only native mode loads package code in the player.
use super::packaged::{Provider, Slot};
use crate::control::Result;
use std::sync::OnceLock;
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
use std::sync::atomic::{AtomicU64, Ordering};
use streaming_security::{Mediator, Operation};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Command {
    Unprivileged,
    Host(String),
    Stream,
    Video,
    Audio,
    AudioFixture,
    Data,
    Input,
    CheckMedia,
    CheckPacing,
}

static ACTIVE: std::sync::Mutex<Option<Command>> = std::sync::Mutex::new(None);

// Worker registry keys include the actual activation, not just the provider
// path. A reconnect can leave a retiring observer alive in another thread.
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
static GENERATION: AtomicU64 = AtomicU64::new(0);

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
pub(crate) fn generation() -> u64 {
    GENERATION.load(Ordering::Acquire)
}

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
pub(crate) fn rotate() {
    GENERATION.fetch_add(1, Ordering::AcqRel);
}

/// A process can host one active viewer. End its grants and worker when the
/// blocking operation returns, including on early failure or a retry by an embedder.
pub(crate) struct Scope;

impl Drop for Scope {
    fn drop(&mut self) {
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        {
            super::sandbox::retire_local();
            rotate();
        }
        #[cfg(any(windows, target_os = "linux"))]
        super::sdk_worker::shutdown();
        ACTIVE.lock().unwrap().take();
    }
}

impl Command {
    fn select(args: &[&str]) -> Option<Self> {
        Some(match args {
            [op, ..] if crate::session::host_operation(op) => Self::Host((*op).into()),
            ["stream", ..] => Self::Stream,
            ["video-fixture" | "demo-video", ..] => Self::Video,
            ["--audio-worker" | "--local-audio-worker", ..]
            | ["data-stream-v1", "audio-output"] => Self::Audio,
            // Both forms delegate output to a separate audio worker. The
            // fixture process itself holds no package callbacks.
            ["audio-fixture"] | ["audio-fixture", "--channels=2"] => Self::AudioFixture,
            ["data-stream-v1", "data-output"] => Self::Data,
            ["input-status"] => Self::Input,
            ["plugins", "check-media"] => Self::CheckMedia,
            ["plugins", "check-pacing", ..] => Self::CheckPacing,
            _ => return None,
        })
    }

    pub(super) fn permits(&self, slot: Slot) -> bool {
        if *self == Self::CheckMedia {
            return Slot::MEDIA.contains(&slot);
        }
        match slot {
            Slot::LauncherUi | Slot::ClientProtocol => false,
            Slot::Pacing => matches!(self, Self::Stream | Self::Video | Self::CheckPacing),
            Slot::Host => matches!(self, Self::Host(_) | Self::Stream),
            Slot::Decoder
            | Slot::Renderer
            | Slot::VideoFilter
            | Slot::VideoRepair
            | Slot::VideoDraw
            | Slot::VideoSource => matches!(self, Self::Stream | Self::Video),
            Slot::Controllers => matches!(self, Self::Stream | Self::Input),
            Slot::Audio => matches!(self, Self::Stream | Self::Audio),
            Slot::Data => matches!(self, Self::Stream | Self::Data),
            Slot::Desktop | Slot::Session | Slot::SessionHooks => *self == Self::Stream,
        }
    }

    #[cfg(test)]
    fn callbacks(&self, slot: Slot, id: &str, settings: bool) -> Result<Mediator> {
        self.binding_callbacks(slot, id, settings, false)
    }

    fn binding_callbacks(
        &self,
        slot: Slot,
        id: &str,
        settings: bool,
        planning: bool,
    ) -> Result<Mediator> {
        if !self.permits(slot) {
            return Err(format!("no permission to load {id} for this command").into());
        }
        let mut callbacks = vec!["inspect"];
        if *self != Self::CheckMedia {
            if !matches!(self, Self::CheckPacing) {
                callbacks.push("open");
            }
            if settings {
                callbacks.push("settings");
            }
            match slot {
                Slot::Controllers if *self == Self::Stream => {
                    // Each sample still requires a visible, live attachment.
                    // Telemetry also requires its own device + revision grant.
                    callbacks.extend(["map", "telemetry", "feedback_at"]);
                }
                Slot::Renderer => callbacks.push("window"),
                Slot::Decoder if planning => callbacks.push("decoder-plan"),
                Slot::VideoDraw if planning => callbacks.push("effect-plan"),
                Slot::VideoDraw | Slot::VideoRepair | Slot::VideoSource => callbacks.push("device"),
                Slot::Host => callbacks.push(match self {
                    Self::Host(op) => op,
                    Self::Stream => "authorize",
                    _ => unreachable!(),
                }),
                _ => (),
            }
        }
        Ok(Mediator::callbacks(
            id,
            callbacks.into_iter().map(|name| Operation {
                interface: slot.interface().into(),
                major: 1,
                operation: name.into(),
            }),
        )?)
    }
}

// Ordinary library tests use synthetic native fixtures. Permit a serial
// regression test to exercise the full stock worker startup on its own
// thread without changing a process environment or any command grants.
#[cfg(all(
    test,
    any(
        target_os = "linux",
        target_os = "macos",
        all(windows, target_env = "gnu")
    )
))]
std::thread_local! {
    static TEST_WORKER: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[cfg(all(
    test,
    any(
        target_os = "linux",
        target_os = "macos",
        all(windows, target_env = "gnu")
    )
))]
pub(crate) fn test_in_worker<T>(run: impl FnOnce() -> T) -> T {
    struct Restore(bool);
    impl Drop for Restore {
        fn drop(&mut self) {
            TEST_WORKER.set(self.0);
        }
    }
    let _restore = Restore(TEST_WORKER.replace(true));
    run()
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum PackageMode {
    LinkedOnly,
    Workers,
    Native,
}

fn package_mode(available: bool, setting: Option<&std::ffi::OsStr>) -> PackageMode {
    if !available {
        PackageMode::LinkedOnly
    } else if setting == Some("off".as_ref()) {
        PackageMode::Native
    } else {
        PackageMode::Workers
    }
}

// Freeze the launcher preference before the first provider call. A missing
// worker backend never implies permission to execute downloaded code.
fn mode() -> PackageMode {
    #[cfg(all(
        test,
        any(
            target_os = "linux",
            target_os = "macos",
            all(windows, target_env = "gnu")
        )
    ))]
    if TEST_WORKER.get() {
        return PackageMode::Workers;
    }
    static MODE: OnceLock<PackageMode> = OnceLock::new();
    *MODE.get_or_init(|| {
        if cfg!(test) {
            return PackageMode::Native;
        }
        package_mode(
            cfg!(any(target_os = "linux", windows, target_os = "macos")),
            std::env::var_os("STREAMING_CORE_SANDBOX").as_deref(),
        )
    })
}

pub(crate) fn isolated() -> bool {
    mode() == PackageMode::Workers
}

pub(crate) fn native_packages() -> bool {
    mode() == PackageMode::Native
}

pub(crate) fn playback(live: bool, managed: bool) -> Result<Scope> {
    let scope = enter(&[if live { "stream" } else { "video-fixture" }])?;
    #[cfg(any(target_os = "linux", windows, target_os = "macos"))]
    if managed {
        super::sandbox::prepare_managed();
    }
    #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
    let _ = managed;
    Ok(scope)
}

pub(crate) fn enter(args: &[&str]) -> Result<Scope> {
    if native_packages() && !cfg!(test) {
        eprintln!("[plugins] WARNING: native core plugins have full client access");
    }
    #[cfg(target_os = "macos")]
    if isolated() && !cfg!(test) {
        eprintln!(
            "[plugins] App Sandbox required for external media, application built-ins remain linked"
        );
    }
    super::native::install_frame_clock();
    let mut active = ACTIVE.lock().unwrap();
    if active.is_some() {
        return Err("another client command is active".into());
    }
    #[cfg(any(target_os = "linux", windows, target_os = "macos"))]
    super::sandbox::prepare_local(args);
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    rotate();
    // An operation with no grants still owns its scope until it exits.
    *active = Some(Command::select(args).unwrap_or(Command::Unprivileged));
    Ok(Scope)
}

// The active operation may authorize provider calls from a presentation thread.
pub(super) fn active() -> Result<Command> {
    let selected = ACTIVE.lock().unwrap().clone();
    #[cfg(test)]
    return Ok(selected.unwrap_or(Command::Stream));
    #[cfg(not(test))]
    selected.ok_or_else(|| "package plugin policy was not initialized".into())
}

pub(crate) fn callbacks(slot: Slot, provider: &Provider) -> Result<Mediator> {
    let grants = active()?.binding_callbacks(
        slot,
        provider.id(),
        !provider.settings.is_empty(),
        provider.effect_plan || provider.decoder_plan,
    )?;
    let expected = format!("{}/1", slot.interface());
    if provider.descriptor.contract != expected || !grants.allows(slot.interface(), 1, "inspect") {
        return Err("package provider does not match the authorized role".into());
    }
    Ok(grants)
}

#[cfg(test)]
mod tests {
    use super::*;
    use streaming_security::Level;

    #[test]
    fn absent_worker_backend_never_selects_native_package_code() {
        for setting in [
            None,
            Some("on"),
            Some("off"),
            Some("false"),
            Some("OFF"),
            Some(""),
        ] {
            let value = setting.map(std::ffi::OsStr::new);
            assert_eq!(package_mode(false, value), PackageMode::LinkedOnly);
            assert_eq!(
                package_mode(true, value),
                if setting == Some("off") {
                    PackageMode::Native
                } else {
                    PackageMode::Workers
                }
            );
        }
    }

    #[test]
    fn only_the_selected_host_action_is_available() {
        let command = Command::select(&["probe", "127.0.0.1"]).unwrap();
        let grant = command
            .callbacks(Slot::Host, "core.host-provider", false)
            .unwrap();
        assert_eq!(grant.grants().level(), Level::User);
        assert!(grant.allows("host-provider", 1, "probe"));
        for name in ["pair", "authorize", "settings", "device"] {
            assert!(!grant.allows("host-provider", 1, name));
        }
        assert!(
            command
                .callbacks(Slot::Session, "core.session-provider", false)
                .is_err()
        );
        assert!(Command::select(&["plugins", "manage", "state"]).is_none());
    }

    #[test]
    fn preflight_cannot_open_and_lending_is_role_specific() {
        for &slot in Slot::MEDIA {
            let check = Command::CheckMedia
                .callbacks(slot, "core.test", true)
                .unwrap();
            assert_eq!(check.grants().operations().len(), 1);
            assert!(check.allows(slot.interface(), 1, "inspect"));
            let grant = Command::Stream.callbacks(slot, "core.test", true).unwrap();
            assert!(!grant.allows(slot.interface(), 1, "effect-plan"));
            assert!(!grant.allows(slot.interface(), 1, "decoder-plan"));
            assert_eq!(grant.grants().level(), Level::User);
            assert!(grant.allows(slot.interface(), 1, "open"));
            assert!(grant.allows(slot.interface(), 1, "settings"));
            assert_eq!(
                grant.allows(slot.interface(), 1, "window"),
                slot == Slot::Renderer
            );
            assert_eq!(
                grant.allows(slot.interface(), 1, "device"),
                matches!(
                    slot,
                    Slot::VideoRepair | Slot::VideoSource | Slot::VideoDraw
                )
            );
            for name in [
                "settings",
                "state",
                "network",
                "gpu",
                "encoder",
                "protected",
            ] {
                assert!(!grant.allows_worker(name));
            }
        }
        let plan = Command::Video
            .binding_callbacks(Slot::VideoDraw, "core.video-draw.plan", true, true)
            .unwrap();
        assert!(plan.allows("video-draw", 1, "effect-plan"));
        assert!(!plan.allows("video-draw", 1, "device"));
        assert!(!plan.allows_worker("gpu"));
        assert!(
            !Command::CheckMedia
                .binding_callbacks(Slot::VideoDraw, "core.video-draw.plan", true, true)
                .unwrap()
                .allows("video-draw", 1, "effect-plan")
        );
        let decoder = Command::Video
            .binding_callbacks(Slot::Decoder, "core.video-decode.policy", true, true)
            .unwrap();
        assert!(decoder.allows("video-decode", 1, "decoder-plan"));
        assert!(!decoder.allows("video-decode", 1, "device"));
        assert!(!decoder.allows_worker("gpu"));
        assert!(
            !Command::CheckMedia
                .binding_callbacks(Slot::Decoder, "core.video-decode.policy", true, true)
                .unwrap()
                .allows("video-decode", 1, "decoder-plan")
        );
        let pacing = Command::Video
            .callbacks(Slot::Pacing, "core.vrr", true)
            .unwrap();
        assert!(pacing.allows("video-pacing", 1, "settings"));
        assert!(!pacing.allows("video-pacing", 1, "device"));
        assert!(!pacing.allows("video-repair", 1, "open"));
        let check = Command::CheckPacing
            .callbacks(Slot::Pacing, "core.vrr", true)
            .unwrap();
        assert!(!check.allows("video-pacing", 1, "open"));
        assert!(check.allows("video-pacing", 1, "settings"));
        assert!(!Command::Audio.permits(Slot::Renderer));
        assert!(!Command::Data.permits(Slot::Audio));
    }

    #[test]
    fn command_grants_are_exact_and_revocable() {
        use Slot::*;
        let all = [
            LauncherUi,
            ClientProtocol,
            Pacing,
            Host,
            Session,
            SessionHooks,
            Decoder,
            Renderer,
            VideoFilter,
            VideoRepair,
            VideoSource,
            VideoDraw,
            Controllers,
            Desktop,
            Audio,
            Data,
        ];
        let media = &all[3..];
        let video = [
            Pacing,
            Decoder,
            Renderer,
            VideoFilter,
            VideoRepair,
            VideoSource,
            VideoDraw,
        ];
        let cases: &[(&[&str], Command, &[Slot])] = &[
            (&["plugins", "manage", "state"], Command::Unprivileged, &[]),
            (
                &["probe", "127.0.0.1"],
                Command::Host("probe".into()),
                &[Host],
            ),
            (&["stream", "127.0.0.1", "game"], Command::Stream, &all[2..]),
            (&["video-fixture", "clip"], Command::Video, &video),
            (&["demo-video"], Command::Video, &video),
            (&["--audio-worker"], Command::Audio, &[Audio]),
            (&["--local-audio-worker", "2"], Command::Audio, &[Audio]),
            (
                &["data-stream-v1", "audio-output"],
                Command::Audio,
                &[Audio],
            ),
            (&["data-stream-v1", "data-output"], Command::Data, &[Data]),
            (&["audio-fixture"], Command::AudioFixture, &[]),
            (
                &["audio-fixture", "--channels=2"],
                Command::AudioFixture,
                &[],
            ),
            (&["input-status"], Command::Input, &[Controllers]),
            (&["plugins", "check-media"], Command::CheckMedia, media),
            (
                &["plugins", "check-pacing"],
                Command::CheckPacing,
                &[Pacing],
            ),
        ];
        for args in [
            &["audio-fixture", "--channels=6"][..],
            &["data-stream-v1", "video-render"],
            &["plugins", "check-media", "extra"],
        ] {
            assert!(Command::select(args).is_none());
        }
        let mut checks = 0;
        for (args, command, slots) in cases {
            let selected = Command::select(args).unwrap_or(Command::Unprivileged);
            assert_eq!(selected, *command, "{args:?}");
            for slot in all {
                for (settings, plan) in [(false, false), (true, false), (false, true), (true, true)]
                {
                    checks += 1;
                    let grant = selected.binding_callbacks(slot, "core.fixture", settings, plan);
                    if !slots.contains(&slot) {
                        assert!(grant.is_err(), "{args:?} {slot:?}");
                        continue;
                    }
                    let grant = grant.unwrap();
                    let mut expected = vec!["inspect"];
                    match command {
                        Command::CheckMedia => (),
                        Command::CheckPacing => {
                            if settings {
                                expected.push("settings");
                            }
                        }
                        _ => {
                            expected.push("open");
                            if settings {
                                expected.push("settings");
                            }
                            match slot {
                                Host => expected.push(if *command == Command::Stream {
                                    "authorize"
                                } else {
                                    "probe"
                                }),
                                Controllers if *command == Command::Stream => {
                                    expected.extend(["map", "telemetry", "feedback_at"]);
                                }
                                Renderer => expected.push("window"),
                                Decoder if plan => expected.push("decoder-plan"),
                                VideoDraw if plan => expected.push("effect-plan"),
                                VideoDraw | VideoRepair | VideoSource => expected.push("device"),
                                _ => (),
                            }
                        }
                    }
                    assert_eq!(grant.grants().level(), Level::User);
                    assert_eq!(grant.grants().operations().len(), expected.len());
                    for operation in &expected {
                        assert!(grant.allows(slot.interface(), 1, operation));
                        assert!(!grant.allows(slot.interface(), 2, operation));
                        assert!(!grant.allows_worker(operation));
                    }
                    grant.revoke();
                    for operation in expected {
                        assert!(!grant.allows(slot.interface(), 1, operation));
                    }
                }
            }
            eprintln!(
                "PASS {command:?} {args:?} across {} slots and four grant variants",
                all.len()
            );
        }
        assert_eq!(checks, 896);
    }
}
