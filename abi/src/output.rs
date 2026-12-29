//! Supplied-value conversions and, only in host-modules, seat-authorized native output.
//! Never pass the native endpoint to a viewer or plugin.
use crate::common::*;
use serde::Deserialize;
use streaming_host_device_output as sdk;

#[cfg(all(feature = "host-modules", any(windows, target_os = "linux")))]
mod native;
#[cfg(all(test, feature = "host-modules"))]
mod tests;
#[cfg(any(windows, target_os = "linux"))]
mod values;
#[cfg(all(windows, feature = "host-modules"))]
mod windows;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    #[cfg(feature = "host-modules")]
    target: Option<String>,
    bounds: Option<[i32; 4]>,
}

#[derive(Deserialize)]
#[serde(remote = "sdk::Phase", rename_all = "snake_case")]
enum Phase {
    Hover,
    Down,
    Up,
    Move,
    Cancel,
    Buttons,
    Leave,
    CancelAll,
}

#[derive(Deserialize)]
#[serde(transparent)]
struct PhaseValue(#[serde(with = "Phase")] sdk::Phase);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Angles {
    rotation: Option<u16>,
    tilt: Option<u8>,
}

struct Output {
    #[cfg(all(feature = "host-modules", any(windows, target_os = "linux")))]
    host: native::Host,
    #[cfg(all(not(feature = "host-modules"), any(windows, target_os = "linux")))]
    bounds: Option<[i32; 4]>,
}

pub fn open(config: &[u8], peer: Option<Peer>) -> Result<Box<dyn Endpoint>> {
    #[cfg(not(feature = "host-modules"))]
    if !config.trim_ascii_start().starts_with(b"{") {
        return Err(Error::invalid("expected device output settings object"));
    }
    let config: Config = parse(config)?;
    #[cfg(feature = "host-modules")]
    if let Some(target) = &config.target
        && (target.is_empty()
            || target.len() > 128
            || !target
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_' | b'/')))
    {
        return Err(Error::invalid("invalid device output target"));
    }
    if let Some([left, top, right, bottom]) = config.bounds
        && (!matches!(right.checked_sub(left), Some(1..))
            || !matches!(bottom.checked_sub(top), Some(1..)))
    {
        return Err(Error::invalid("invalid monitor bounds"));
    }
    #[cfg(not(all(feature = "host-modules", any(windows, target_os = "linux"))))]
    drop(peer);
    Ok(Box::new(Output {
        #[cfg(all(feature = "host-modules", any(windows, target_os = "linux")))]
        host: native::Host::new(config, peer),
        #[cfg(all(not(feature = "host-modules"), any(windows, target_os = "linux")))]
        bounds: config.bounds,
    }))
}

impl Endpoint for Output {
    #[cfg(all(feature = "host-modules", any(windows, target_os = "linux")))]
    fn share(&self, name: &str) -> Result<Shared> {
        use crate::updates::ModuleGrant;
        match name {
            "module_pointer" => ModuleGrant::share(sdk::POINTER.id, "host", |_| Ok(sdk::POINTER)),
            "module_desktop" => ModuleGrant::share(sdk::DESKTOP.id, "host", |_| Ok(sdk::DESKTOP)),
            #[cfg(windows)]
            "module_vhf" => ModuleGrant::share(sdk::VHF.id, "host", |_| Ok(sdk::VHF)),
            _ => Err(Error::unsupported()),
        }
    }

    fn call(&mut self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        match method {
            "phase.ends" => json(parse::<PhaseValue>(input)?.0.ends()),
            "sample.tilt_axes" => {
                let Angles { rotation, tilt } = parse(input)?;
                json(
                    sdk::Sample {
                        rotation,
                        tilt,
                        ..Default::default()
                    }
                    .tilt_axes(),
                )
            }
            #[cfg(all(feature = "host-modules", any(windows, target_os = "linux")))]
            _ => self.host.call(method, input),
            #[cfg(all(not(feature = "host-modules"), any(windows, target_os = "linux")))]
            "pointer.request" | "pointer.convert" | "pointer.bundled" => {
                values::pointer(method, input, self.bounds, |request| {
                    sdk::Pointer::default().convert(request)
                })
            }
            #[cfg(all(not(feature = "host-modules"), any(windows, target_os = "linux")))]
            "desktop.event" => json(values::desktop(input)?.1),
            #[cfg(not(all(feature = "host-modules", any(windows, target_os = "linux"))))]
            _ => Err(Error::unsupported()),
        }
    }
}
