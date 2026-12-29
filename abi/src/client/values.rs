//! Shared conversion and session decision code. Only a full player holds
//! a network-derived server. The standalone projection cannot start a session.
use crate::common::*;
use serde::Deserialize;
use serde_json::json as object;

#[cfg(feature = "client")]
use streaming_client_runtime as playback;
#[cfg(feature = "client")]
pub(crate) use streaming_client_runtime::RUNTIME_VERSION;
#[cfg(not(feature = "client"))]
#[allow(unused_imports, dead_code)] // Remaining helpers belong to the standalone player model.
#[path = "../../../runtime/src/model.rs"]
mod playback;
#[cfg(not(feature = "client"))]
pub(crate) const RUNTIME_VERSION: &str = env!("STREAMING_CLIENT_MODEL_VERSION");

#[cfg(not(feature = "client"))]
pub fn open(config: &[u8], _peer: Option<Peer>) -> Result<Box<dyn Endpoint>> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Config {
        snapshot: Option<Snapshot>,
    }
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Snapshot {
        state: String,
        app: u32,
        paired_session_control: bool,
    }

    struct Model(Option<playback::Server>);
    impl Endpoint for Model {
        fn call(&mut self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
            call(method, input, self.0.as_ref())
        }
    }

    if !config.trim_ascii_start().starts_with(b"{") {
        return Err(Error::invalid("expected client values settings object"));
    }
    let Config { snapshot } = parse(config)?;
    // Only public status fields affect the calculation. No host identity,
    // address, credentials or paired state can be supplied or inferred.
    let server = snapshot.map(|status| playback::Server {
        state: status.state,
        app: status.app,
        paired_session_control: status.paired_session_control,
        fields: None,
        run: None,
        name: String::new(),
        id: String::new(),
        version: String::new(),
        gfe_version: None,
        codecs: 0,
        https_port: 0,
        sleep_supported: false,
        legacy_pyrowave: false,
        addresses: Default::default(),
        paired: false,
    });
    Ok(Box::new(Model(server)))
}

pub(super) fn call(
    method: &str,
    input: &[u8],
    server: Option<&playback::Server>,
) -> Result<Vec<u8>> {
    match method {
        "version" => json(RUNTIME_VERSION),
        "mode" => {
            let mode = playback::Mode::parse(&parse::<String>(input)?).map_err(Error::invalid)?;
            json(
                object!({"width":mode.width,"height":mode.height,"fps":mode.fps,"pixels":mode.pixels()}),
            )
        }
        "presentation" => presentation(input),
        "session_action" => {
            let server = server.ok_or_else(|| {
                Error::invalid(if cfg!(feature = "client") {
                    "probe or library required"
                } else {
                    "read-only snapshot required at open"
                })
            })?;
            let (app, resume) = parse::<(u32, Option<bool>)>(input)?;
            let action = server.session_action(app, resume).map_err(Error::failed)?;
            json(object!({"action":format!("{action:?}"),"resume":action.is_resume()}))
        }
        _ => Err(Error::unsupported()),
    }
}

fn presentation(input: &[u8]) -> Result<Vec<u8>> {
    use playback::{Presentation, Ullm, WindowMode};
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Policy {
        presentation: String,
        #[serde(default)]
        vrr: bool,
        latency: Option<String>,
    }
    let policy: Policy = parse(input)?;
    let p = Presentation::parse(&policy.presentation).map_err(Error::invalid)?;
    let latency = match policy.latency {
        Some(v) => Ullm::parse(&v).ok_or_else(|| Error::invalid("unknown low-latency flag"))?,
        None => Ullm::Off,
    };
    latency
        .validate(p.vsync, policy.vrr)
        .map_err(Error::invalid)?;
    let window = |mode| match mode {
        WindowMode::Borderless => "borderless",
        WindowMode::Fullscreen => "fullscreen",
        WindowMode::Windowed => "windowed",
    };
    json(
        object!({"window":window(p.window),"effective_window":window(p.effective_window(policy.vrr)),"vsync":p.vsync,"pacing":p.pacing,"latency":latency as i32}),
    )
}
