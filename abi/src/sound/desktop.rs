use super::*;
use host::{
    lifecycle::{Cancellation, ProviderContext},
    logging::{FailureAction, Warning},
    session::processing::AudioPlan,
};
use streaming_host_audio::AudioProcessing;

pub(super) fn effect(
    peer: &Peer,
    logger: &Logger,
    plan: AudioPlan,
    cancellation: Cancellation,
) -> Result<AudioProcessing> {
    let request = json(plan)?;
    let host = peer.clone();
    Ok(AudioProcessing::new(
        plan,
        move || {
            !cancellation.is_cancelled()
                && host
                    .invoke("sound.plan_active", &request)
                    .and_then(|reply| parse::<bool>(&reply))
                    .unwrap_or(false)
        },
        logger.clone(),
    ))
}

pub(super) fn apply(effect: &mut AudioProcessing, input: &[u8]) -> Result<Vec<u8>> {
    let (frames, tail) = input.as_chunks::<4>();
    if !tail.is_empty() {
        return Err(Error::invalid(
            "expected complete signed 16-bit stereo frames",
        ));
    }
    let mut pcm: Vec<_> = frames
        .iter()
        .map(|&[a, b, c, d]| [i16::from_le_bytes([a, b]), i16::from_le_bytes([c, d])])
        .collect();
    effect.apply(&mut pcm);
    Ok(pcm
        .into_flattened()
        .into_iter()
        .flat_map(i16::to_le_bytes)
        .collect())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    duration_ms: u32,
    plan: Option<AudioPlan>,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Source {
    Default,
    Sink(String),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Approval {
    source: Source,
    #[cfg(windows)]
    require_session_audio: bool,
}

#[derive(Deserialize)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
enum Authorization {
    Approved(Approval),
    Denied {
        reason: String,
        audit_id: Option<u64>,
    },
}

pub(super) fn start(peer: &Peer, context: &ProviderContext, input: &[u8]) -> Result<Opening> {
    let Request { duration_ms, plan } = parse(input)?;
    if !matches!(duration_ms, 5 | 10) {
        return Err(Error::invalid("expected 5 or 10 ms Opus packets"));
    }
    #[cfg(target_os = "macos")]
    if plan.is_some() {
        return Err(Error::unsupported());
    }
    let request = json(serde_json::json!({
        "platform":std::env::consts::OS, "duration_ms":duration_ms, "plan":plan
    }))?;
    let approval = match parse(&peer.invoke("sound.authorize", &request)?)? {
        Authorization::Approved(approval) => approval,
        Authorization::Denied { reason, audit_id } => {
            let mut warning = Warning::new(
                "Desktop audio denied",
                &reason,
                "The host did not start capture",
            )
            .for_operation("audio.open", FailureAction::FailOperation);
            warning.audit_id = audit_id;
            return Ok(Completion {
                result: Err(io::ErrorKind::PermissionDenied.into()),
                decision: Decision::explained(context.logger(), warning),
            });
        }
    };
    let sink = match approval.source {
        Source::Default => None,
        Source::Sink(name) => Some(name),
    };
    #[cfg(target_os = "linux")]
    if sink.is_none()
        && std::env::var_os("STREAMING_AUDIO_MONITOR_SOURCE")
            .is_some_and(|value| value != "@DEFAULT_MONITOR@")
    {
        return Err(Error::failed("approve the overridden output sink by name"));
    }

    #[cfg(any(target_os = "linux", windows))]
    let processing = plan
        .map(|plan| effect(peer, context.logger(), plan, context.cancellation()))
        .transpose()?;
    Ok(Completion::run(|decision| {
        #[cfg(target_os = "linux")]
        {
            use streaming_host_audio::{LinuxDesktopAudio, LinuxDesktopAudioProvider};
            if processing.is_some() {
                return LinuxDesktopAudioProvider { duration_ms, sink }
                    .open_with_processing(decision, processing);
            }
            let opened = match sink.as_deref() {
                Some(name) => LinuxDesktopAudio::start_with_sink(duration_ms, Some(name)),
                None => LinuxDesktopAudio::start(duration_ms),
            };
            *decision = if opened.is_ok() {
                Decision::fulfilled()
            } else {
                Decision::explained(
                    context.logger(),
                    Warning::new(
                        "Desktop audio unavailable",
                        "The monitor or Opus encoder could not start",
                        "This audio provider cannot supply the stream",
                    )
                    .for_operation("audio.open", FailureAction::FailOperation),
                )
            };
            opened.map(|s| Box::new(s) as Box<dyn AudioStream>)
        }
        #[cfg(windows)]
        {
            streaming_host_audio::WindowsDesktopAudioProvider { duration_ms, sink }
                .open_with_processing(
                    context.logger(),
                    decision,
                    approval.require_session_audio,
                    processing,
                )
        }
        #[cfg(target_os = "macos")]
        {
            streaming_host_audio::MacDesktopAudioProvider { duration_ms, sink }
                .open_with_context(context, decision)
        }
    }))
}

#[cfg(windows)]
pub(super) fn inspect(peer: &Peer, input: &[u8]) -> Result<Vec<u8>> {
    if !input.is_empty() {
        return Err(Error::invalid("desktop.inspect takes no input"));
    }
    if !parse::<bool>(&peer.invoke("sound.authorize_inspection", b"{}")?)? {
        return Err(Error::failed("desktop audio inspection denied"));
    }
    json(streaming_host_audio::WindowsDesktopAudioProvider::inspect_desktop_endpoint()?)
}
