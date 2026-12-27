//! Trusted, process-owned SDL streaming client. Cancellation is a separate handle.
use crate::common::*;
use serde::Deserialize;
use serde_json::{Value, json as object};
use std::{
    cell::RefCell,
    path::PathBuf,
    process::ExitCode,
    sync::{
        Arc, Mutex, OnceLock, Weak,
        atomic::{AtomicBool, Ordering},
    },
};
use streaming_client::{
    Application, ApplicationPaths, Catalog, Client, Discovery, HostStatus, Server,
};
mod clock;
mod linked;
mod options;
use options::{Options, Video};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    #[serde(default)]
    android: bool,
    #[serde(default)]
    linked: linked::Linked,
    #[serde(default)]
    providers: Vec<Provider>,
    name: String,
    id: String,
    version: Option<String>,
    windows_launcher: Option<String>,
    usbip_env: Option<String>,
    haptics_probe_env: Option<String>,
    private_data: Option<PathBuf>,
    bundled_plugins: Option<PathBuf>,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Provider {
    Media(Value),
    Pacing(Value),
}

// The runtime keeps the successful manager, including native callbacks, in a
// process-wide OnceLock. Give native code owners exactly that same lifetime.
static PINS: OnceLock<Vec<Resource>> = OnceLock::new();
static IDENTITY: OnceLock<Identity> = OnceLock::new();
#[derive(PartialEq)]
struct Identity {
    name: String,
    id: String,
    version: Option<String>,
    windows_launcher: Option<String>,
    usbip_env: Option<String>,
    haptics_probe_env: Option<String>,
}
struct Setup {
    peer: Option<Peer>,
    player: Option<Box<dyn Endpoint>>,
}
impl Endpoint for Setup {
    fn share(&self, name: &str) -> Result<Shared> {
        self.player
            .as_ref()
            .ok_or_else(|| Error::invalid("call initialize first"))?
            .share(name)
    }
    fn call(&mut self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        if let Some(player) = &mut self.player {
            return player.call(method, input);
        }
        if method != "initialize" {
            return Err(Error::invalid("call initialize first"));
        }
        self.player = Some(initialize(parse(input)?, self.peer.clone())?);
        self.peer = None;
        json(())
    }
}

static STOP: Mutex<Weak<AtomicBool>> = Mutex::new(Weak::new());
struct Cancellation;
impl Endpoint for Cancellation {
    fn call(&mut self, method: &str, _: &[u8]) -> Result<Vec<u8>> {
        if method != "stop" {
            return Err(Error::unsupported());
        }
        let stop = STOP
            .lock()
            .map_err(|_| Error::failed("stop unavailable"))?
            .upgrade()
            .ok_or_else(|| Error::invalid("no client"))?;
        stop.store(true, Ordering::Release);
        json(())
    }
}

pub fn open(config: &[u8], peer: Option<Peer>) -> Result<Box<dyn Endpoint>> {
    let selector: Value = parse(config)?;
    if selector == object!({"clock":true}) {
        return Ok(Box::new(clock::Clock));
    }
    if selector == object!({"cancellation":true}) {
        return Ok(Box::new(Cancellation));
    }
    if selector == object!({"deferred":true}) {
        return Ok(Box::new(Setup { peer, player: None }));
    }
    let config: Config = parse(config)?;
    if !config.providers.is_empty() {
        return Err(Error::invalid(
            "native providers require deferred initialization",
        ));
    }
    initialize(config, peer)
}

fn initialize(config: Config, peer: Option<Peer>) -> Result<Box<dyn Endpoint>> {
    let Config {
        android,
        linked,
        providers,
        name,
        id,
        version,
        windows_launcher,
        usbip_env,
        haptics_probe_env,
        private_data,
        bundled_plugins,
    } = config;
    let lifetime = linked.prepare(peer.as_ref())?;
    if android {
        if !cfg!(target_os = "android") {
            return Err(Error::unsupported());
        }
        if private_data.is_some() || !providers.is_empty() || lifetime.is_some() {
            return Err(Error::invalid(
                "SDLActivity supplies private storage and accepts only bundled providers",
            ));
        }
    }
    // Application and its native process-wide registries require static strings.
    let identity = Identity {
        name,
        id,
        version,
        windows_launcher,
        usbip_env,
        haptics_probe_env,
    };
    if let Err(retry) = IDENTITY.set(identity)
        && IDENTITY.get() != Some(&retry)
    {
        return Err(Error::failed(
            "another application identity owns this process",
        ));
    }
    let c = IDENTITY.get().unwrap();
    let mut app = Application::new(&c.name, &c.id);
    if let Some(v) = &c.version {
        app = app.version(v)
    }
    if let Some(v) = &c.windows_launcher {
        app = app.windows_launcher(v)
    }
    if let Some(v) = &c.usbip_env {
        app = app.usbip_from_env(v)
    }
    if let Some(v) = &c.haptics_probe_env {
        app = app.haptics_probe_from_env(v)
    }
    let mut pins = Vec::new();
    let client = if android {
        #[cfg(target_os = "android")]
        {
            app.initialize_android(bundled_plugins)
        }
        #[cfg(not(target_os = "android"))]
        {
            return Err(Error::unsupported());
        }
    } else {
        app.initialize_with_plugins(
            ApplicationPaths {
                private_data,
                bundled_plugins,
            },
            |manager| {
                for provider in providers {
                    let (method, req) = match provider {
                        Provider::Media(v) => ("register.media", v),
                        Provider::Pacing(v) => ("register.pacing", v),
                    };
                    crate::registration::register(manager, &mut pins, method, &json(req)?)?;
                }
                linked.register(manager, lifetime.as_ref())
            },
        )
    }
    .map_err(Error::failed)?;
    // Only a successful process singleton installation reaches here.
    PINS.get_or_init(|| pins);
    let stop = Arc::new(AtomicBool::new(false));
    *STOP.lock().map_err(|_| Error::failed("stop unavailable"))? = Arc::downgrade(&stop);
    Ok(Box::new(Player {
        _lifetime: lifetime,
        client: Some(client),
        peer,
        stop,
        catalog: None,
        generation: 0,
        server: None,
        video: None,
    }))
}
struct Player {
    _lifetime: Option<Arc<Peer>>,
    client: Option<Client>,
    peer: Option<Peer>,
    stop: Arc<AtomicBool>,
    catalog: Option<Catalog>,
    generation: u64,
    server: Option<Server>,
    video: Option<streaming_client::FixtureOptions>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Selection {
    generation: u64,
    id: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Play {
    app: String,
    address: String,
    #[serde(default)]
    options: Options,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PlaySelected {
    selection: Selection,
    #[serde(default)]
    options: Options,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Pair {
    address: String,
    host_id: String,
    fingerprint: String,
}

fn selected<'a>(
    catalog: &'a Option<Catalog>,
    generation: u64,
    s: &Selection,
) -> Result<&'a Catalog> {
    catalog
        .as_ref()
        .filter(|_| s.generation == generation)
        .ok_or_else(|| Error::invalid("missing or stale catalog"))
}
fn server(s: &Server) -> Value {
    object!({"fields":s.fields,"run":s.run,"name":s.name,"id":s.id,"state":s.state,"app":s.app,"version":s.version,"gfe_version":s.gfe_version,"codecs":s.codecs,"https_port":s.https_port,"sleep_supported":s.sleep_supported,"paired_session_control":s.paired_session_control,"legacy_pyrowave":s.legacy_pyrowave,"addresses":s.addresses,"paired":s.paired,"activity":format!("{:?}",s.activity())})
}

impl Endpoint for Player {
    fn share(&self, name: &str) -> Result<Shared> {
        if name != "viewer" {
            return Err(Error::unsupported());
        }
        let client = self
            .client
            .as_ref()
            .ok_or_else(|| Error::invalid("client already consumed"))?;
        let pins = PINS
            .get()
            .ok_or_else(|| Error::failed("runtime registrations unavailable"))?;
        Ok(Shared::new((client.plugins().clone(), pins.clone())))
    }
    fn call(&mut self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        let c = self
            .client
            .as_mut()
            .ok_or_else(|| Error::invalid("client already consumed"))?;
        match method {
            "frame_clock" | "capture_clock" => return clock::Clock.call(method, input),
            "version" => return json(streaming_client::RUNTIME_VERSION),
            "worker" => return json(c.worker().map(|code| code == ExitCode::SUCCESS)),
            "main" => return json(self.client.take().unwrap().main() == ExitCode::SUCCESS),
            "interrupt_flag" => {
                self.stop = c.interrupt_flag().map_err(Error::failed)?;
                *STOP.lock().map_err(|_| Error::failed("stop unavailable"))? =
                    Arc::downgrade(&self.stop);
            }
            "reset_stop" => self.stop.store(false, Ordering::Release),
            "stopped" => return json(self.stop.load(Ordering::Acquire)),
            "mode" => {
                let mode = streaming_client::Mode::parse(&parse::<String>(input)?)
                    .map_err(Error::invalid)?;
                return json(
                    object!({"width":mode.width,"height":mode.height,"fps":mode.fps,"pixels":mode.pixels()}),
                );
            }
            "presentation" => return options::presentation(input),
            "browse" => {
                let candidates = c
                    .browse(std::time::Duration::from_millis(parse(input)?))
                    .map_err(Error::failed)?;
                return json(
                    candidates
                        .into_iter()
                        .map(|h| object!({"address":h.address,"name":h.name}))
                        .collect::<Vec<_>>(),
                );
            }
            "discover" => {
                return json(match c.discover().map_err(Error::failed)? {
                    Discovery::Service(s) => object!({"service":s}),
                    Discovery::Hosts(h) => {
                        object!({"hosts":h.into_iter().map(|x|object!({"address":x.address,"name":x.name})).collect::<Vec<_>>()})
                    }
                });
            }
            "host_status" => {
                return json(
                    match c
                        .host_status(&parse::<String>(input)?)
                        .map_err(Error::failed)?
                    {
                        HostStatus::Candidate => object!({"status":"candidate"}),
                        HostStatus::Unverified => object!({"status":"unverified"}),
                        HostStatus::Unsupported(reason) => {
                            object!({"status":"unsupported","reason":reason})
                        }
                        HostStatus::Paired(identity) => {
                            object!({"status":"paired","identity":identity})
                        }
                    },
                );
            }
            "probe" | "library" => {
                self.server = None;
                let address = parse::<String>(input)?;
                let (info, apps) = if method == "library" {
                    c.library(&address).map_err(Error::failed)?
                } else {
                    (c.probe(&address).map_err(Error::failed)?, vec![])
                };
                let reply = object!({"server":server(&info),"apps":apps.iter().map(|a|object!({"id":a.id,"identity":a.identity,"title":a.title,"details":a.details})).collect::<Vec<_>>()});
                self.server = Some(info);
                return json(reply);
            }
            "session_action" | "require_idle" => {
                let info = self
                    .server
                    .as_ref()
                    .ok_or_else(|| Error::invalid("probe or library required"))?;
                if method == "require_idle" {
                    info.require_idle().map_err(Error::failed)?;
                } else {
                    let (app, resume) = parse::<(u32, Option<bool>)>(input)?;
                    let action = info.session_action(app, resume).map_err(Error::failed)?;
                    return json(
                        object!({"action":format!("{action:?}"),"resume":action.is_resume()}),
                    );
                }
            }
            "pair_host" | "pair" => {
                let peer = self
                    .peer
                    .as_ref()
                    .ok_or_else(|| Error::invalid("pairing requires a PIN callback"))?;
                let failure = RefCell::new(None);
                let show = |pin: &str| {
                    if peer.invoke("client.pin", pin.as_bytes()).is_err() {
                        *failure.borrow_mut() = Some(Error::failed("PIN display callback failed"))
                    }
                };
                let outcome = if method == "pair_host" {
                    c.pair_host(&parse::<String>(input)?, show)
                } else {
                    let args: Pair = parse(input)?;
                    c.pair(&args.address, &args.host_id, &args.fingerprint, show)
                };
                if let Some(err) = failure.into_inner() {
                    return Err(err);
                }
                outcome.map_err(Error::failed)?;
            }
            "catalog" => {
                self.catalog = None;
                let catalog = c.catalog(&parse::<String>(input)?).map_err(Error::failed)?;
                self.generation = self
                    .generation
                    .checked_add(1)
                    .ok_or_else(|| Error::failed("catalog generation exhausted"))?;
                let reply = object!({"generation":self.generation,"address":catalog.address(),"identity":catalog.identity(),"name":catalog.name(),"idle":catalog.idle(),"apps":catalog.apps().iter().map(|a|object!({"id":a.id,"title":a.title,"running":a.running})).collect::<Vec<_>>()});
                self.catalog = Some(catalog);
                return json(reply);
            }
            "cover" | "quit_app" => {
                let s: Selection = parse(input)?;
                let catalog = selected(&self.catalog, self.generation, &s)?;
                if method == "cover" {
                    return c.cover(catalog, &s.id).map_err(Error::failed);
                }
                c.quit_app(catalog, &s.id).map_err(Error::failed)?;
                self.catalog = None;
            }
            "stream_app" => {
                let p: PlaySelected = parse(input)?;
                let catalog = selected(&self.catalog, self.generation, &p.selection)?;
                c.stream_app(
                    catalog,
                    &p.selection.id,
                    p.options.stream(self.peer.as_ref())?,
                    &self.stop,
                )
                .map_err(Error::failed)?;
            }
            "stream" => {
                let p: Play = parse(input)?;
                c.stream(
                    &p.address,
                    &p.app,
                    p.options.stream(self.peer.as_ref())?,
                    &self.stop,
                )
                .map_err(Error::failed)?;
            }
            "fixture_options" => self.video = Some(parse::<Video>(input)?.options()?),
            "play_fixture" => c
                .play_fixture_with_options(
                    &parse::<PathBuf>(input)?,
                    self.video.take().unwrap_or_default(),
                    &self.stop,
                )
                .map_err(Error::failed)?,
            "play_fixture_bytes" => c
                .play_fixture_bytes(input, self.video.take().unwrap_or_default(), &self.stop)
                .map_err(Error::failed)?,
            method if method.starts_with("plugins.") => {
                return plugins(c.plugins(), &method[8..], input);
            }
            _ => return Err(Error::unsupported()),
        }
        json(())
    }
}

fn plugins(
    manager: &streaming_client::PluginManager,
    method: &str,
    input: &[u8],
) -> Result<Vec<u8>> {
    match method {
        "identity" => {
            return json(
                object!({"id":manager.id(),"version":manager.version(),"private_data":manager.paths().private_data,"bundled_plugins":manager.paths().bundled_plugins}),
            );
        }
        "request" => {
            let args: Vec<String> = parse(input)?;
            return manager
                .request(&args.iter().map(String::as_str).collect::<Vec<_>>())
                .map_err(Error::failed);
        }
        _ => {}
    }
    let arg = || parse::<String>(input);
    let pair = || parse::<(String, String)>(input);
    json(
        match method {
            "state" => manager.state(),
            "preview_repository" => manager.preview_repository(&arg()?),
            "trust_repository" => {
                let (a, f) = pair()?;
                manager.trust_repository(&a, &f)
            }
            "refresh_repository" => manager.refresh_repository(&arg()?),
            "remove_repository" => manager.remove_repository(&arg()?),
            "install" => {
                let (a, id) = pair()?;
                manager.install(&a, &id)
            }
            "update" => manager.update(&arg()?),
            "uninstall" => manager.uninstall(&arg()?),
            "set_enabled" => {
                let (id, on) = parse::<(String, bool)>(input)?;
                manager.set_enabled(&id, on)
            }
            "save_settings" => {
                let (owner, revision, settings) = parse::<(String, String, _)>(input)?;
                manager.save_settings(&owner, &revision, &settings)
            }
            "choose" => {
                let (claim, id) = pair()?;
                manager.choose(&claim, &id)
            }
            _ => return Err(Error::unsupported()),
        }
        .map_err(Error::failed)?,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(not(target_os = "android"))]
    #[test]
    fn android_initialization_requires_android() {
        let config = br#"{"android":true,"name":"Android test","id":"org.example.android"}"#;
        assert_eq!(
            open(config, None).err().unwrap().code,
            Error::unsupported().code
        );
    }
    #[test]
    fn player_uses_real_runtime_and_distinct_cancellation_handle() {
        let root =
            std::env::temp_dir().join(format!("streaming-client-abi-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let config=json(object!({"name":"ABI viewer","id":"org.example.abi","private_data":root,"bundled_plugins":root})).unwrap();
        let mut player = open(br#"{"deferred":true}"#, None).unwrap();
        assert!(player.call("version", b"").is_err());
        assert!(player.share("viewer").is_err());
        let mut attempt: Value = parse(&config).unwrap();
        attempt["providers"] = object!([{"media":{"binding":{},"entry":"missing"}}]);
        assert!(
            player
                .call("initialize", &json(attempt).unwrap())
                .unwrap_err()
                .message
                .contains("missing resource")
        );
        player.call("initialize", &config).unwrap();
        assert!(player.call("initialize", &config).is_err());
        assert!(open(&config, None).is_err());
        assert!(player.share("other").is_err());
        with_shared(&[player.share("viewer").unwrap()], || {
            let manager = shared::<(streaming_client::PluginManager, Vec<Resource>)>().unwrap();
            assert_eq!(manager.0.id(), "org.example.abi");
            assert_eq!(
                manager.0.paths().private_data.as_ref(),
                Some(&root.canonicalize().unwrap())
            );
        });
        let identity: Value = parse(&player.call("plugins.identity", b"").unwrap()).unwrap();
        assert_eq!(identity["id"], "org.example.abi");
        let state: Value = parse(&player.call("plugins.state", b"").unwrap()).unwrap();
        assert!(state.is_object());
        assert!(player.call("discover", b"").is_ok());
        assert_eq!(player.call("browse", b"0").unwrap(), b"[]");
        assert!(player.call("mode", br#""256x10x60""#).is_err());
        let mode: Value = parse(&player.call("mode", br#""1920x1080x120""#).unwrap()).unwrap();
        assert_eq!(mode["pixels"], 1920 * 1080);
        assert!(player.call("presentation",br#"{"presentation":"windowed,1,1","vrr":true,"latency":"--fixed-composition-control"}"#).is_err());
        let policy:Value=parse(&player.call("presentation",br#"{"presentation":"windowed,1,1","vrr":true,"latency":"--ultra-low-latency"}"#).unwrap()).unwrap();
        assert_eq!(policy["effective_window"], "borderless");
        assert_eq!(policy["latency"], 1);
        assert_eq!(
            player.call("version", b"").unwrap(),
            json(streaming_client::RUNTIME_VERSION).unwrap()
        );
        assert_eq!(player.call("worker", b"").unwrap(), b"null");
        assert!(
            player
                .call("pair_host", br#""invalid""#)
                .unwrap_err()
                .message
                .contains("PIN")
        );
        assert!(
            player
                .call("cover", br#"{"generation":0,"id":"1"}"#)
                .is_err()
        );
        assert!(
            player
                .call("fixture_options", br#"{"mode":"broken"}"#)
                .is_err()
        );
        player
            .call(
                "fixture_options",
                br#"{"mode":"1280x720x60","decoder":"software"}"#,
            )
            .unwrap();
        std::thread::spawn(|| {
            let mut cancel = open(br#"{"cancellation":true}"#, None).unwrap();
            assert!(cancel.call("main", b"").is_err());
            cancel.call("stop", b"").unwrap();
        })
        .join()
        .unwrap();
        assert_eq!(player.call("stopped", b"").unwrap(), b"true");
        assert!(
            player
                .call("play_fixture_bytes", &[])
                .unwrap_err()
                .message
                .contains("cancelled")
        );
        player.call("reset_stop", b"").unwrap();
        assert_eq!(player.call("stopped", b"").unwrap(), b"false");
        assert!(
            player
                .call("play_fixture", br#""/missing-client-abi-clip""#)
                .is_err()
        );
        drop(player);
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn options_reject_unknown_fields_and_keep_stream_settings() {
        assert!(parse::<Options>(br#"{"unknown":1}"#).is_err());
        let request: Options=parse(br#"{"video":{"decoder":"software","overlay":true},"bitrate_kbps":12000,"controller":"1,0,1,0","desktop":"1,0,0,2,0","resume":false}"#).unwrap();
        let stream = request.stream(None).unwrap();
        assert!(stream.overlay && stream.controller.background && stream.desktop.absolute);
        assert_eq!(stream.bitrate_kbps, Some(12000));
        assert_eq!(stream.resume, Some(false));
    }
}
