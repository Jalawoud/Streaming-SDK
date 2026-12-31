//! Windows worker transport. Only stdio, diagnostics and the optional private
//! broker pipes are passed across the OS boundary. No inherited environment.
use super::*;
use std::{
    io::{self, PipeReader, PipeWriter},
    os::windows::io::{AsRawHandle, OwnedHandle},
};
use streaming_host_sdk::{
    encoder::worker::{MEDIA_READ_ENV, MEDIA_WRITE_ENV},
    network::streaming,
    privileges::{EFFECTIVE_GRANTS_ENV, NATIVE_APPROVAL_ENV},
};

// Stage only the desktop runtime's known SDL binaries, never an
// installation tree or an arbitrary package-selected dependency path.
fn client_files(
    plugin: ClientPlugin<'_>,
    profile: ClientProfile,
    launcher: Option<&str>,
    pack: Option<super::ShaderPack<'_>>,
) -> Result<streaming_worker_windows::ClientFiles, Error> {
    use std::io::Read;
    use streaming_worker_windows::{ClientFiles, ClientImage, SdlFiles, open_package_file};

    let sdl = if plugin.media {
        let proxy = plugin.sdl_proxy.ok_or("missing media adapter")?;
        if proxy.is_empty() || proxy.len() > 64 << 20 {
            return Err("invalid media adapter size".into());
        }
        let sdl = streaming_worker_windows::desktop_sdl()?;
        let read = |name, optional| -> Result<Option<Vec<u8>>, Error> {
            let path = sdl.with_file_name(name);
            let file = match open_package_file(&path) {
                Ok(owned) => owned,
                Err(e) if optional && e.kind() == io::ErrorKind::NotFound => return Ok(None),
                Err(e) => return Err(format!("opening desktop runtime {name}: {e}").into()),
            };
            let mut bytes = Vec::new();
            file.take((64 << 20) + 1).read_to_end(&mut bytes)?;
            if bytes.is_empty() || bytes.len() > 64 << 20 {
                return Err("invalid desktop runtime size".into());
            }
            Ok(Some(bytes))
        };
        // MinGW's SDL2 compatibility runtime loads SDL3, which can import
        // libiconv. Resolve this fixed dependency beside the player runtime
        // using the same bounded snapshot, never PATH or a plugin directory.
        let sdl3 = read("SDL3.dll", true)?;
        let iconv = if sdl3.is_some() {
            read("libiconv-2.dll", true)?
        } else {
            None
        };
        Some(SdlFiles {
            proxy: proxy.to_vec(),
            real: read("SDL2.dll", false)?.ok_or("SDL2 runtime unavailable")?,
            sdl3,
            iconv,
        })
    } else if let Some(proxy) = plugin.sdl_proxy {
        // No desktop runtime is needed for the host-built virtual audio
        // facade. There is no provider-selected DLL or installation path.
        if plugin.stock_vrr.is_some() || proxy.is_empty() || proxy.len() > 64 << 20 {
            return Err("invalid headless audio adapter".into());
        }
        Some(SdlFiles {
            proxy: proxy.to_vec(),
            real: Vec::new(),
            sdl3: None,
            iconv: None,
        })
    } else {
        None
    };
    Ok(ClientFiles {
        provider: plugin.library.to_vec(),
        overlay_launcher: launcher.map(str::to_owned),
        shader_pack: pack.map(|p| p.data.to_vec()),
        image: match profile {
            ClientProfile::General => ClientImage::Provider,
            ClientProfile::GpuEffect => ClientImage::GpuEffect,
            ClientProfile::AudioOutput => ClientImage::AudioOutput,
        },
        stock_vrr: plugin.stock_vrr.map(<[u8]>::to_vec),
        sdl,
        stats: plugin.stats,
    })
}

pub(crate) fn spawn<A: Supervision>(
    module: Image<'_>,
    account: Option<WorkerAccount>,
    resources: Resources<'_>,
    activation: Option<A>,
    input: PipeReader,
    output: PipeWriter,
) -> Result<WorkerProcess<A>, Error> {
    WorkerAccount::select(account)?;
    let activation = activation.ok_or("Windows workers require a current approval")?;
    if resources.encoder.is_some() {
        return Err("Windows worker device channels are unavailable".into());
    }
    let trace = Trace::bind(module.owner);
    let starting = trace.action("worker.spawn", Duration::from_secs(1));
    let _scope = starting.enter();
    let (host, diagnostics) = io::pipe()?;
    // Only the verified approval selects native execution. An isolated
    // startup failure never enters this branch or changes the contract.
    let native = activation.level() == Level::Root;
    let approval_env = if native {
        NATIVE_APPROVAL_ENV
    } else {
        EFFECTIVE_GRANTS_ENV
    };
    let mut env = vec![(
        approval_env.to_owned(),
        serde_json::to_string(&activation.snapshot())?,
    )];
    if let Some(node) = resources.gpu {
        let id = node
            .to_str()
            .filter(|id| streaming_host_sdk::gpu::valid_dxgi(id))
            .ok_or("invalid DXGI adapter")?;
        if native || !activation.allows_worker("gpu") {
            return Err("missing GPU approval".into());
        }
        env.push((streaming_host_sdk::gpu::SELECTOR_ENV.into(), id.into()));
    }
    let mut enable = |key: &str| env.push((key.into(), "1".into()));
    for k in [
        "STREAMING_STRUCTURED_WARNINGS",
        "STREAMING_LOG_LEVELS",
        "STREAMING_TRACE_STAGES",
    ] {
        enable(k);
    }
    if resources.observer_error_replies {
        enable(streaming_host_sdk::interfaces::capture_observer::ERROR_REPLIES_ENV);
    }
    if resources.stdio_settings {
        enable(worker::INTERFACE_OUTCOMES_ENV);
        if activation.allows_worker("settings") {
            enable(worker::STDIO_SETTINGS_ENV);
        }
    }
    if resources.scoped_calls {
        enable(worker::DEFERRED_RPC_ENV);
        enable(streaming_host_sdk::interfaces::worker::SCOPED_CALLS_ENV);
    }
    let rpc =
        resources.files.is_some() || resources.services.is_some() || resources.state.is_some();
    if rpc {
        enable(worker::PRIVATE_RPC_ENV);
    }
    if resources.settings.is_some() {
        enable("STREAMING_SETTINGS_CHANNEL");
    }
    let encoder = resources.encoder_channel.is_some();
    if encoder {
        enable("STREAMING_ENCODER_CHANNEL");
    }
    if resources.network.is_some() {
        enable(streaming::STREAMING_ENV);
        enable(streaming::RECEIVE_ENV);
        if resources.scoped_calls {
            enable(streaming::SCOPED_NETWORK_ENV);
        }
    }
    if resources.stdio_settings {
        env.push((worker::COMPLETION_ENV.to_owned(), "2".to_owned()));
    }
    let mut extra = Vec::<OwnedHandle>::new();
    if let Some((reader, writer)) = resources.encoder_channel {
        // Pass only the child ends through the same explicit handle list as
        // the private RPC channel. Never duplicate a host device handle.
        env.push((
            MEDIA_READ_ENV.into(),
            (reader.as_raw_handle() as usize).to_string(),
        ));
        env.push((
            MEDIA_WRITE_ENV.into(),
            (writer.as_raw_handle() as usize).to_string(),
        ));
        extra.push(reader.into());
        extra.push(writer.into());
    }
    // Keep the socket protocol separate from the settings and service RPC
    // stream. The AppContainer receives only the selected child pipe ends.
    let mut channel = |read: &str, write: &str| -> io::Result<(PipeReader, PipeWriter)> {
        let (reader, replies) = io::pipe()?;
        let (requests, writer) = io::pipe()?;
        env.push((read.into(), (reader.as_raw_handle() as usize).to_string()));
        env.push((write.into(), (writer.as_raw_handle() as usize).to_string()));
        extra.push(reader.into());
        extra.push(writer.into());
        Ok((requests, replies))
    };
    let private = (rpc || resources.settings.is_some())
        .then(|| channel(worker::PRIVATE_READ_ENV, worker::PRIVATE_WRITE_ENV))
        .transpose()?;
    let media = resources
        .network
        .map(|network| {
            channel(
                streaming::STREAMING_READ_ENV,
                streaming::STREAMING_WRITE_ENV,
            )
            .map(|pipes| (pipes, network))
        })
        .transpose()?;
    let permit = activation.clone();
    let image = module.artifact.to_vec();
    let logger = module.logger.clone();
    let package = resources
        .client_plugin
        .map(|plugin| {
            client_files(
                plugin,
                resources.client_profile,
                resources.overlay_launcher,
                resources.shader_pack,
            )
        })
        .transpose()?;
    let membership = module.unit.as_ref().map(|unit| unit.membership.clone());
    let launch_members = membership.clone();
    let broker_only = module.broker_only;
    let libraries = module.unit.as_ref().map(|unit| {
        env.push(("STREAMING_UNIT_COUNT".into(), unit.images.len().to_string()));
        unit.images
            .iter()
            .map(|bytes| bytes.to_vec())
            .collect::<Vec<_>>()
    });
    let (mut process, watch) = start(module, trace, Some(activation.clone()), host, move || {
        if broker_only {
            if native || package.is_some() {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            return streaming_worker_windows::spawn_broker_checked(
                &image,
                libraries.as_deref(),
                &env,
                input.into(),
                output.into(),
                diagnostics.into(),
                &extra,
                || {
                    permit.refresh()
                        && launch_members
                            .as_ref()
                            .is_none_or(unit::Membership::refresh)
                },
            );
        }
        if let Some(package) = package {
            if native {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            return streaming_worker_windows::spawn_package_checked(
                &image,
                Some(&package),
                &env,
                input.into(),
                output.into(),
                diagnostics.into(),
                &extra,
                || permit.refresh(),
            );
        }
        let spawn = if native {
            #[cfg(feature = "native")]
            {
                streaming_worker_windows::spawn_native_checked
            }
            #[cfg(not(feature = "native"))]
            {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
        } else {
            streaming_worker_windows::spawn_checked
        };
        spawn(
            &image,
            &env,
            input.into(),
            output.into(),
            diagnostics.into(),
            &extra,
            || permit.refresh() && (!encoder || permit.allows_worker("encoder")),
        )
    })
    .inspect_err(|_| {
        let _ = logger.log_warning(
            "Windows worker could not start",
            if native {
                "The host could not confirm the approved native launch"
            } else {
                "The isolated launch did not complete"
            },
            "This worker is unavailable. The host will not change its execution mode.",
        );
    })?;
    let owner = process.owner.as_mut().unwrap();
    if let Some(((requests, replies), network)) = media {
        owner.media_revocation = Some(network.retire);
        let permit = activation.clone();
        let log = logger.clone();
        let thread = thread::Builder::new()
            .name("plugin-network".into())
            .spawn(move || {
                if let Err(error) =
                    streaming::serve_split(requests, replies, network.handler.as_ref())
                    && permit.active()
                    && error.kind() != io::ErrorKind::BrokenPipe
                {
                    let _ = log.log_warning(
                        "Lost the worker streaming channel",
                        &format!("The packet exchange failed ({})", error.kind()),
                        "This worker cannot send more stream data through this channel.",
                    );
                }
            })?;
        owner.channels.push(("media", thread));
    }
    if let Some((requests, replies)) = private {
        let thread = thread::Builder::new()
            .name("plugin-capabilities".into())
            .spawn(move || {
                let broker = worker::Broker {
                    ordinary: resources.state.as_deref(),
                    protected: None,
                    services: resources.services.as_deref(),
                    settings: resources.settings.as_deref(),
                };
                let files = resources.files.as_ref().map(|files| files::Broker {
                    files,
                    approval: &activation,
                    membership: membership.as_ref(),
                });
                let active = || {
                    activation.active() && membership.as_ref().is_none_or(unit::Membership::active)
                };
                if let Err(e) = broker.serve_with_files(
                    requests,
                    replies,
                    active,
                    |access| active() && activation.permits(access),
                    files.as_ref().map(|f| f as &dyn worker::Files),
                ) && activation.active()
                    && e.kind() != io::ErrorKind::BrokenPipe
                {
                    let _ = logger.log_warning(
                        "Lost the Windows worker capability channel",
                        "The private pipe exchange failed",
                        "This worker can no longer access its private operations.",
                    );
                }
            })?;
        owner.channels.push(("capabilities", thread));
    }
    let process = supervise(process, watch)?;
    starting.finish(Outcome::Completed);
    Ok(process)
}
