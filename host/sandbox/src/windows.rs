//! Windows worker transport. Only stdio, diagnostics and the optional private
//! broker pipes are passed across the OS boundary. No inherited environment.
use super::*;
use std::{
    io::{self, PipeReader, PipeWriter},
    os::windows::io::{AsRawHandle, OwnedHandle},
};
use vibeshine_sdk::{
    network::streaming,
    privileges::{EFFECTIVE_GRANTS_ENV, NATIVE_APPROVAL_ENV},
};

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
    if resources.gpu.is_some() || resources.encoder.is_some() {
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
    let mut enable = |key: &str| env.push((key.into(), "1".into()));
    for k in [
        "VIBESHINE_STRUCTURED_WARNINGS",
        "VIBESHINE_LOG_LEVELS",
        "VIBESHINE_TRACE_STAGES",
    ] {
        enable(k);
    }
    if resources.observer_error_replies {
        enable(vibeshine_sdk::interfaces::capture_observer::ERROR_REPLIES_ENV);
    }
    if resources.stdio_settings {
        enable(worker::INTERFACE_OUTCOMES_ENV);
        if activation.allows_worker("settings") {
            enable(worker::STDIO_SETTINGS_ENV);
        }
    }
    if resources.scoped_calls {
        enable(worker::DEFERRED_RPC_ENV);
        enable(vibeshine_sdk::interfaces::worker::SCOPED_CALLS_ENV);
    }
    let rpc =
        resources.files.is_some() || resources.services.is_some() || resources.state.is_some();
    if rpc {
        enable(worker::PRIVATE_RPC_ENV);
    }
    if resources.settings.is_some() {
        enable("VIBESHINE_SETTINGS_CHANNEL");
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
    let (mut process, watch) = start(module, trace, Some(activation.clone()), host, move || {
        let spawn = if native {
            #[cfg(feature = "native")]
            {
                vibeshine_worker_windows::spawn_native_checked
            }
            #[cfg(not(feature = "native"))]
            {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
        } else {
            vibeshine_worker_windows::spawn_checked
        };
        spawn(
            &image,
            &env,
            input.into(),
            output.into(),
            diagnostics.into(),
            &extra,
            || permit.refresh(),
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
                });
                if let Err(e) = broker.serve_with_files(
                    requests,
                    replies,
                    || activation.active(),
                    |access| activation.permits(access),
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
