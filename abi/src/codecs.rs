//! First-party encoder construction and stateless codec queries.
//! All provider operations, worker handoff, diagnostics and retirement stay in encoder.
use crate::{common::*, encoder::Installed};
use host::encoder::{EncoderConfig, EncoderProvider, FrameKind};
use serde::Deserialize;
use std::sync::{Arc, OnceLock};
use streaming_host_encode::FfmpegProvider;
use streaming_host_encode_pyrowave::PyroWaveProvider;

impl Installed for FfmpegProvider {
    fn scales(&self, config: &EncoderConfig, _: (u32, u32)) -> bool {
        match config.input {
            FrameKind::Cpu(_) => true,
            #[cfg(any(target_os = "linux", target_os = "freebsd"))]
            FrameKind::DmaBuf => true,
            #[cfg(windows)]
            FrameKind::Native(host::encoder::NativeFormat::D3d11Texture(_)) => true,
            _ => false,
        }
    }
}

#[cfg(windows)]
fn d3d11_rgb(kind: FrameKind) -> bool {
    use host::encoder::{NativeFormat, PixelFormat::*};
    matches!(
        kind,
        FrameKind::Native(NativeFormat::D3d11Texture(
            Bgra8 | Rgba8 | Rgb10a2 | Rgba16Float
        ))
    )
}

#[cfg(windows)]
impl Installed for streaming_host_encode::amf::NativeAmf {
    fn scales(&self, config: &EncoderConfig, _: (u32, u32)) -> bool {
        d3d11_rgb(config.input)
    }
}

#[cfg(all(target_pointer_width = "64", any(target_os = "linux", windows)))]
impl Installed for streaming_host_encode::NvencProvider {
    fn scales(&self, config: &EncoderConfig, _: (u32, u32)) -> bool {
        #[cfg(target_os = "linux")]
        return config.input == FrameKind::DmaBuf;
        #[cfg(windows)]
        return d3d11_rgb(config.input);
    }
}

#[cfg(any(target_os = "linux", windows))]
impl Installed for PyroWaveProvider {
    fn scales(&self, config: &EncoderConfig, capture: (u32, u32)) -> bool {
        #[cfg(target_os = "linux")]
        return config.input == FrameKind::DmaBuf
            && Self::supports_dmabuf_size(capture, (config.width, config.height));
        #[cfg(windows)]
        {
            let (width, height) = capture;
            d3d11_rgb(config.input)
                && (1..=16384).contains(&width)
                && (1..=16384).contains(&height)
                && u64::from(width) * u64::from(height) <= 8192 * 4320
        }
    }
}

// The SDK requires a static slice. Intern only subsets of the closed family
// catalog, never caller strings. Ordering and platform aliases belong to FFmpeg.
fn ffmpeg(backends: Option<&[String]>) -> Result<FfmpegProvider> {
    const FAMILIES: &[&str] = &[
        "nvenc",
        "nvenc_legacy",
        "quicksync",
        "amdvce_ffmpeg",
        "mediafoundation",
        "vulkan",
        "vaapi",
        "videotoolbox",
        "mediacodec",
        "software",
    ];
    static SETS: [OnceLock<Box<[&str]>>; 1 << FAMILIES.len()] =
        [const { OnceLock::new() }; 1 << FAMILIES.len()];
    let Some(names) = backends else {
        return Ok(FfmpegProvider::default());
    };
    let mut key = 0usize;
    for name in names {
        let index = FAMILIES
            .iter()
            .position(|&id| id == name)
            .ok_or_else(|| Error::invalid("Unknown FFmpeg backend family"))?;
        key |= 1 << index;
    }
    let ids = SETS[key].get_or_init(|| {
        FAMILIES
            .iter()
            .enumerate()
            .filter_map(|(i, &id)| (key & (1 << i) != 0).then_some(id))
            .collect()
    });
    Ok(FfmpegProvider::for_backends(ids))
}

#[cfg(any(target_os = "linux", windows))]
fn custom_pyrowave(peer: Option<&Peer>) -> Result<PyroWaveProvider> {
    use host::encoder::{EncoderError, EncoderErrorKind};
    use std::path::Path;
    #[derive(Deserialize)]
    #[serde(rename_all = "snake_case", deny_unknown_fields)]
    enum Selection {
        AllowLoad(String),
        Deny { reason: String, audit_id: u64 },
    }

    let peer = peer.ok_or_else(|| Error::invalid("A trusted PyroWave startup peer is required"))?;
    let reply = peer
        .invoke(
            "encoder.authorize_pyrowave_library",
            br#"{"api":"1.0.0","action":"load_native_library"}"#,
        )
        .map_err(|_| Error::failed("PyroWave library authorization failed"))?;
    match parse(&reply).map_err(|_| Error::invalid("Invalid PyroWave authorization"))? {
        Selection::AllowLoad(path) if Path::new(&path).is_absolute() && !path.contains('\0') => {
            Ok(PyroWaveProvider::new(path.into()))
        }
        Selection::AllowLoad(_) => Err(Error::invalid(
            "An absolute PyroWave library path is required",
        )),
        Selection::Deny { reason, audit_id } => Err(Error::failed(
            EncoderError::new(EncoderErrorKind::Unavailable, reason).with_audit_id(audit_id),
        )),
    }
}

pub(crate) fn provider(
    name: &str,
    backends: Option<&[String]>,
    peer: Option<&Peer>,
    diagnostics: bool,
) -> Result<Box<dyn Installed>> {
    if backends.is_some() && name != "ffmpeg" {
        return Err(Error::invalid("Only FFmpeg accepts backend filters"));
    }
    if peer.is_some() && !diagnostics && name != "pyrowave_custom" {
        return Err(Error::invalid("Built-in encoder peer requires diagnostics"));
    }
    match name {
        "ffmpeg" => Ok(Box::new(ffmpeg(backends)?)),
        #[cfg(all(target_pointer_width = "64", any(target_os = "linux", windows)))]
        "nvenc" => Ok(Box::new(streaming_host_encode::NvencProvider)),
        #[cfg(windows)]
        "amf" => Ok(Box::new(streaming_host_encode::amf::NativeAmf)),
        #[cfg(any(target_os = "linux", windows))]
        "pyrowave" => Ok(Box::new(PyroWaveProvider::installed())),
        #[cfg(any(target_os = "linux", windows))]
        "pyrowave_custom" => Ok(Box::new(custom_pyrowave(peer)?)),
        _ => Err(Error::unsupported()),
    }
}

/// Registry and desktop own their own diagnostic routing and video threads.
/// Only explicit custom startup selection consumes a host authorization peer.
pub(crate) fn builtin(
    name: &str,
    backends: Option<&[String]>,
    peer: Option<&Peer>,
) -> Result<Arc<dyn EncoderProvider>> {
    let peer = peer.filter(|_| name == "pyrowave_custom");
    let owned: Box<dyn EncoderProvider> = provider(name, backends, peer, false)?;
    Ok(Arc::from(owned))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Options {}

struct Codecs {
    #[cfg(windows)]
    peer: Option<Peer>,
}

pub fn open(config: &[u8], peer: Option<Peer>) -> Result<Box<dyn Endpoint>> {
    let _: Options = parse(config)?;
    #[cfg(not(windows))]
    if peer.is_some() {
        return Err(Error::invalid(
            "Only Windows adapter resolution accepts a peer",
        ));
    }
    Ok(Box::new(Codecs {
        #[cfg(windows)]
        peer,
    }))
}

#[cfg(windows)]
fn windows_adapter(peer: Option<&Peer>) -> Result<Vec<u8>> {
    use host::logging::Logger;
    use streaming_host_encode::windows_adapter;
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Settings {
        name: Option<String>,
        pnp_id: Option<String>,
    }
    let peer = peer.ok_or_else(|| Error::invalid("A trusted adapter settings peer is required"))?;
    let settings: Settings = parse(&peer.invoke("codecs.windows_adapter.settings", &[])?)?;
    let sink = peer.clone();
    let logger = Logger::with_diagnostics(move |diagnostic| {
        let data = serde_json::to_vec(diagnostic).map_err(std::io::Error::other)?;
        sink.invoke("codecs.diagnostic", &data)
            .map_err(std::io::Error::other)?;
        Ok(())
    });
    json(
        windows_adapter::resolve(
            settings.name.as_deref(),
            settings.pnp_id.as_deref(),
            &logger,
        )
        .map_err(|error| {
            serde_json::json!({
                "kind": format!("{error:?}"),
                "reason": error.reason(),
                "evidence_incomplete": error.evidence_incomplete()
            })
        }),
    )
}

impl Endpoint for Codecs {
    fn share(&self, name: &str) -> Result<Shared> {
        let module = streaming_host_encode::update_module()
            .filter(|m| m.id == name)
            .ok_or_else(Error::unsupported)?;
        crate::updates::ModuleGrant::share(module.id, "host", |_| {
            streaming_host_encode::update_module()
                .ok_or_else(|| "Encoder updates unavailable".into())
        })
    }

    fn call(&mut self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        match method {
            "av1_access_unit_is_framed" => {
                let Some((&keyframe @ (0 | 1), bytes)) = input.split_first() else {
                    return Err(Error::invalid(
                        "Expected a binary keyframe flag of zero or one",
                    ));
                };
                json(streaming_host_encode::av1_access_unit_is_framed(
                    bytes,
                    keyframe == 1,
                ))
            }
            #[cfg(target_os = "linux")]
            "pyrowave.supports_dmabuf_size" => {
                #[derive(Deserialize)]
                #[serde(deny_unknown_fields)]
                struct Sizes {
                    capture: (u32, u32),
                    output: (u32, u32),
                }
                let Sizes { capture, output } = parse(input)?;
                json(PyroWaveProvider::supports_dmabuf_size(capture, output))
            }
            "pyrowave.installed_library" | "update_module" | "windows_adapter.resolve"
                if !input.is_empty() =>
            {
                Err(Error::invalid("Expected empty input"))
            }
            "pyrowave.installed_library" => json(PyroWaveProvider::installed_library()),
            "update_module" => json(streaming_host_encode::update_module().map(|m| {
                serde_json::json!({
                    "id": m.id,
                    "target": m.target,
                    "contract": m.contract,
                    "bundled": m.bundled,
                    "limit": m.limit,
                    "validate": "library",
                })
            })),
            #[cfg(windows)]
            "windows_adapter.resolve" => windows_adapter(self.peer.as_ref()),
            _ => Err(Error::unsupported()),
        }
    }
}

#[cfg(test)]
mod tests;
