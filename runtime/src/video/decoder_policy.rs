//! The stock policy first limits the decoder candidates to the caller's
//! choices and negotiated profile. A package can only narrow that list.
use super::*;
use streaming_client_plugins::viewer::Current;

#[cfg(all(
    test,
    streaming_media,
    any(target_os = "linux", all(windows, target_env = "gnu"))
))]
mod tests;

pub(super) struct Selection {
    _provider: Instance<VideoDecoder>,
    current: Current,
}

fn class(backend: u8) -> u32 {
    // STREAMING_DECODE_SOFTWARE and STREAMING_DECODE_HARDWARE.
    if backend == codec::SOFTWARE { 1 } else { 2 }
}

impl Selection {
    pub(super) fn apply(
        factory: Factory<VideoDecoder>,
        mode: Mode,
        profile: Profile,
        order: &mut Vec<u8>,
    ) -> Result<Self> {
        let offered = order.iter().fold(0, |mask, &backend| mask | class(backend));
        let provider = factory.decoder(mode, profile)?;
        let chosen = provider.decoder_plan(offered)?;
        order.retain(|&backend| chosen & class(backend) != 0);
        if order.is_empty() {
            return Err("decoder policy selected no available backend".into());
        }
        println!(
            "[decode] {} offered classes {offered}, selected {chosen} (software=1 hardware=2)",
            provider.module().id
        );
        Ok(Self {
            current: provider.module().activation_guard(),
            _provider: provider,
        })
    }

    /// A queued packet or recovery cannot outlive approval. This checks
    /// only local activation state and never enters the worker.
    pub(super) fn check(&self) -> Result<()> {
        if !(self.current)() {
            return Err("decoder plan activation expired".into());
        }
        Ok(())
    }
}
