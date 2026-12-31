use super::*;
use rustix::fs::{MemfdFlags, SealFlags, fcntl_add_seals, memfd_create};
use rustix::net::{SendAncillaryBuffer, SendAncillaryMessage, SendFlags, sendmsg};
use std::{
    fs::File,
    io::{IoSlice, Read, Seek, Write},
    mem::MaybeUninit,
    os::fd::{AsFd, OwnedFd},
    path::Path,
    process::{Command, Stdio},
};
#[cfg(feature = "native")]
#[path = "native_linux.rs"]
mod native;

fn sealed_image(bytes: &[u8]) -> Result<File, Error> {
    // Give the launcher the verified image as sealed data. A later rename
    // or edit of the original package cannot change the running code.
    let mut image = File::from(memfd_create(
        "streaming-worker",
        MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING,
    )?);
    image.write_all(bytes)?;
    image.rewind()?;
    fcntl_add_seals(
        &image,
        SealFlags::SHRINK | SealFlags::GROW | SealFlags::WRITE | SealFlags::SEAL,
    )?;
    Ok(image)
}

fn send_fd(host: &UnixStream, tag: &[u8; 1], fd: std::os::fd::BorrowedFd<'_>) -> Result<(), Error> {
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
    let mut control = SendAncillaryBuffer::new(&mut space);
    let fds = [fd];
    if !control.push(SendAncillaryMessage::ScmRights(&fds))
        || sendmsg(
            host,
            &[IoSlice::new(tag)],
            &mut control,
            SendFlags::NOSIGNAL,
        )? != 1
    {
        return Err("could not transfer worker descriptor".into());
    }
    Ok(())
}

// The bootstrap may spend time resolving runtime files. Require a new
// host decision after preparation. Never expose this socket to a worker.
fn release(mut gate: UnixStream, approved: impl FnOnce() -> bool) -> std::io::Result<()> {
    let mut marker = [0];
    gate.set_read_timeout(Some(Duration::from_secs(1)))?;
    gate.read_exact(&mut marker)?;
    if marker != *b"?" || !approved() {
        return Err(std::io::ErrorKind::PermissionDenied.into());
    }
    gate.write_all(b"+")
}

pub(crate) fn spawn<A: Supervision>(
    module: Image<'_>,
    account: Option<WorkerAccount>,
    mut resources: Resources<'_>,
    activation: Option<A>,
    input: Stdio,
    output: Stdio,
) -> Result<WorkerProcess<A>, Error> {
    #[cfg(feature = "native")]
    if let Some(approval) = activation.as_ref().filter(|a| a.level() == Level::Root) {
        return native::spawn(module, approval, resources, input, output);
    }
    // A native-only graph can exist without a sandbox account. Never let
    // that placeholder reach the launcher, even on a misrouted call.
    let account = WorkerAccount::select(account)?;
    let image = sealed_image(module.artifact)?;
    let trace = Trace::bind(module.owner);
    let starting = trace.action("worker.spawn", Duration::from_secs(1));
    let _scope = starting.enter();
    let mut launch = Command::new("/usr/bin/python3");
    launch.args([
        "-I",
        "-S",
        "-c",
        concat!(
            include_str!("encoder.py"),
            "\n",
            include_str!("process_filter.py"),
            "\n",
            include_str!("client_plugin.py"),
            "\n",
            include_str!("launch.py")
        ),
    ]);
    launch.args([
        "--account",
        &account.uid.to_string(),
        &account.gid.to_string(),
    ]);
    if module.broker_only {
        let count = module.unit.as_ref().map_or(0, |unit| unit.images.len());
        launch.arg("--broker-only").arg(count.to_string());
    }
    if let Some(package) = &resources.client_plugin {
        launch.arg("--client-plugin").arg(
            if resources.client_profile == ClientProfile::GpuEffect {
                match resources.shader_pack {
                    Some(pack) if pack.translator.is_some() => "effect-translated",
                    Some(_) => "effect-pack",
                    None => "effect",
                }
            } else if resources.client_profile == ClientProfile::AudioOutput {
                "audio-output"
            } else if resources.gpu.is_some() {
                "draw"
            } else if package.media {
                "media"
            } else if resources.pacing_display.is_some() {
                "timing-display"
            } else if package.stock_vrr.is_some() {
                "timing"
            } else {
                "library"
            },
        );
    }
    if let Some(node) = resources.processor {
        launch.arg("--processor").arg(node);
    }
    if let Some(node) = resources.gpu.filter(|_| resources.client_plugin.is_some()) {
        launch.arg(node);
    } else if let Some(node) = resources.gpu {
        let device = EncoderDevice {
            render_node: node.into(),
            libraries: resources
                .encoder
                .map(|d| d.libraries.clone())
                .unwrap_or_default(),
        };
        launch.arg("--gpu").arg(serde_json::to_string(&device)?);
    } else if let Some(encoder) = resources.encoder {
        launch.arg("--encoder").arg(serde_json::to_string(encoder)?);
    }
    launch.env_clear().current_dir("/").args([
        "--unshare-all",
        "--unshare-user",
        "--unshare-pid",
        "--unshare-net",
        "--disable-userns",
        "--die-with-parent",
        "--new-session",
        "--cap-drop",
        "ALL",
        "--clearenv",
        "--setenv",
        "STREAMING_STRUCTURED_WARNINGS",
        "1",
        "--setenv",
        "STREAMING_LOG_LEVELS",
        "1",
        "--setenv",
        "STREAMING_TRACE_STAGES",
        "1",
        "--perms",
        "0500",
        "--ro-bind-data",
        "3",
        "/worker",
    ]);
    if let Some(id) = resources.overlay_launcher {
        launch.args(["--setenv", "STREAMING_LAUNCHER_UI", id]);
    }
    if let Some(approval) = &activation {
        launch.args([
            "--setenv",
            streaming_host_sdk::privileges::EFFECTIVE_GRANTS_ENV,
            &serde_json::to_string(&approval.snapshot())?,
        ]);
    }
    // Make only individual system runtime files available, never a host directory.
    // Statically linked workers need no additional files.
    #[cfg(target_arch = "x86_64")]
    let multiarch = "/lib/x86_64-linux-gnu";
    #[cfg(target_arch = "aarch64")]
    let multiarch = "/lib/aarch64-linux-gnu";
    #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
    let multiarch = "/lib";
    for base in ["/lib", "/lib64", "/usr/lib", multiarch] {
        for name in [
            "ld-linux-x86-64.so.2",
            "ld-linux-aarch64.so.1",
            "libc.so.6",
            "libm.so.6",
            "libdl.so.2",
            "libpthread.so.0",
            "librt.so.1",
            "libgcc_s.so.1",
            "libstdc++.so.6",
        ] {
            let path = Path::new(base).join(name);
            if path.is_file() {
                launch.arg("--ro-bind").arg(&path).arg(&path);
            }
        }
    }
    if let Some(node) = resources.gpu {
        launch
            .args(["--setenv", streaming_host_sdk::gpu::SELECTOR_ENV])
            .arg(node);
    }
    let (host, diagnostics) = UnixStream::pair()?;
    send_fd(&host, b"I", image.as_fd())?;
    let membership = module.unit.as_ref().map(|unit| unit.membership.clone());
    let gate = if module.broker_only {
        if let Some(unit) = &module.unit {
            for bytes in &unit.images {
                send_fd(&host, b"L", sealed_image(bytes)?.as_fd())?;
            }
        }
        let (gate, endpoint) = UnixStream::pair()?;
        send_fd(&host, b"A", endpoint.as_fd())?;
        Some(gate)
    } else {
        None
    };
    if let Some(package) = &resources.client_plugin {
        send_fd(&host, b"P", sealed_image(package.library)?.as_fd())?;
        if let Some(bridge) = package.stock_vrr {
            send_fd(&host, b"V", sealed_image(bridge)?.as_fd())?;
            if let Some(reader) = resources.pacing_display {
                send_fd(&host, b"X", sealed_image(reader)?.as_fd())?;
            }
            let mut args = b"example-client\0".to_vec();
            if let Some(profile) = resources.pacing_profile {
                args.extend_from_slice(b"--profile=");
                args.extend_from_slice(profile.as_bytes());
                args.push(0);
            }
            send_fd(&host, b"C", sealed_image(&args)?.as_fd())?;
        }
        if package.media {
            // Expose the single public HUD flag to existing overlay APIs,
            // without mounting procfs or revealing backend arguments.
            let args: &[u8] = if package.stats {
                b"example-client\0--stats\0"
            } else {
                b"example-client\0"
            };
            send_fd(&host, b"C", sealed_image(args)?.as_fd())?;
        }
        if let Some(pack) = resources.shader_pack {
            send_fd(&host, b"R", sealed_image(pack.data)?.as_fd())?;
            if let Some(helper) = pack.translator {
                send_fd(&host, b"T", sealed_image(helper)?.as_fd())?;
            }
        }
    }
    let mut media = None;
    if let Some(network) = resources.network.take() {
        let (broker, endpoint) = UnixStream::pair()?;
        send_fd(&host, b"N", endpoint.as_fd())?;
        launch.args([
            "--setenv",
            streaming_host_sdk::network::streaming::STREAMING_ENV,
            "1",
            "--setenv",
            streaming_host_sdk::network::streaming::RECEIVE_ENV,
            "1",
        ]);
        if resources.scoped_calls {
            launch.args([
                "--setenv",
                streaming_host_sdk::network::streaming::SCOPED_NETWORK_ENV,
                "1",
            ]);
        }
        media = Some((broker, network));
    }
    if let Some(endpoint) = resources.encoder_channel {
        send_fd(&host, b"E", endpoint.as_fd())?;
        launch.args(["--setenv", "STREAMING_ENCODER_CHANNEL", "1"]);
    }
    // Settings and independent outbound calls share a single serialized channel.
    // Never grant the ordinary store or interface access on the basis of a
    // settings registration alone.
    if resources.scoped_calls {
        launch.args(["--setenv", worker::DEFERRED_RPC_ENV, "1"]);
        launch.args([
            "--setenv",
            streaming_host_sdk::interfaces::worker::SCOPED_CALLS_ENV,
            "1",
        ]);
    }
    let private_rpc =
        resources.files.is_some() || resources.services.is_some() || resources.state.is_some();
    let capabilities = if resources.settings.is_some() || private_rpc {
        let (broker, endpoint) = UnixStream::pair()?;
        send_fd(&host, b"S", endpoint.as_fd())?;
        if resources.settings.is_some() {
            launch.args(["--setenv", "STREAMING_SETTINGS_CHANNEL", "1"]);
        }
        if private_rpc {
            launch.args(["--setenv", worker::PRIVATE_RPC_ENV, "1"]);
        }
        Some(broker)
    } else {
        None
    };
    if resources.observer_error_replies {
        launch.args([
            "--setenv",
            streaming_host_sdk::interfaces::capture_observer::ERROR_REPLIES_ENV,
            "1",
        ]);
    }
    if resources.stdio_settings {
        if activation
            .as_ref()
            .is_none_or(|a| a.allows_worker("settings"))
        {
            launch.args(["--setenv", worker::STDIO_SETTINGS_ENV, "1"]);
        }
        launch.args([
            "--setenv",
            worker::COMPLETION_ENV,
            "2",
            "--setenv",
            worker::INTERFACE_OUTCOMES_ENV,
            "1",
        ]);
    }
    host.shutdown(Shutdown::Write)?;
    launch
        .args(["--remount-ro", "/", "--chdir", "/", "--", "/worker"])
        .stdin(input)
        .stdout(output)
        .stderr(OwnedFd::from(diagnostics));
    match resources.client_profile {
        ClientProfile::GpuEffect => {
            launch.arg("--isolated-gpu-effect");
        }
        ClientProfile::AudioOutput => {
            launch.arg("--isolated-audio-output");
        }
        ClientProfile::General => {}
    }
    let (mut process, watch) = start(module, trace, activation.clone(), host, move || {
        launch.spawn()
    })?;
    let owner = process.owner.as_mut().unwrap();
    if let Some((broker, network)) = media {
        owner.media_revocation = Some(network.retire);
        let retired = activation.clone();
        let log = owner.logger.clone();
        let stop = broker.try_clone()?;
        let thread = thread::Builder::new()
            .name("plugin-network".into())
            .spawn(move || {
                if let Err(error) =
                    streaming_host_sdk::network::streaming::serve(broker, network.handler.as_ref())
                    && retired.as_ref().is_none_or(Supervision::active)
                {
                    let _ = log.log_warning(
                        "Lost the worker streaming channel",
                        &format!("The packet exchange failed ({})", error.kind()),
                        "This worker cannot send more stream data through this channel.",
                    );
                }
            })?;
        owner.channels.push(("media", stop, thread));
    }
    serve_capabilities(
        owner,
        capabilities,
        resources,
        activation.as_ref(),
        membership.clone(),
    )?;
    let process = supervise(process, watch)?;
    if let Some(gate) = gate {
        release(gate, || {
            activation.as_ref().is_some_and(Supervision::refresh)
                && membership.as_ref().is_none_or(unit::Membership::refresh)
        })?;
    }
    starting.finish(Outcome::Completed);
    Ok(process)
}

fn serve_capabilities<A: Supervision>(
    owner: &mut Owner,
    capabilities: Option<UnixStream>,
    resources: Resources<'_>,
    activation: Option<&A>,
    membership: Option<unit::Membership>,
) -> Result<(), Error> {
    if let Some(broker) = capabilities {
        let logger = owner.logger.clone();
        let stop = broker.try_clone()?;
        let requests = broker.try_clone()?;
        let permit = activation.cloned();
        let thread = thread::Builder::new()
            .name("plugin-capabilities".into())
            .spawn(move || {
                let host = worker::Broker {
                    ordinary: resources.state.as_deref(),
                    protected: None,
                    services: resources.services.as_deref(),
                    settings: resources.settings.as_deref(),
                };
                let active = || {
                    permit.as_ref().is_none_or(Supervision::active)
                        && membership.as_ref().is_none_or(unit::Membership::active)
                };
                let files =
                    resources
                        .files
                        .as_ref()
                        .zip(permit.as_ref())
                        .map(|(files, approval)| files::Broker {
                            files,
                            approval,
                            membership: membership.as_ref(),
                        });
                if let Err(error) = host.serve_with_files(
                    requests,
                    broker,
                    active,
                    |access| active() && permit.as_ref().is_none_or(|a| a.permits(access)),
                    files.as_ref().map(|f| f as &dyn worker::Files),
                ) {
                    let _ = logger.log_warning(
                        "Lost the worker capability channel",
                        &format!("The private exchange failed ({})", error.kind()),
                        "This worker can no longer use the capabilities on its private channel.",
                    );
                }
            })?;
        owner.channels.push(("capabilities", stop, thread));
    }
    Ok(())
}
