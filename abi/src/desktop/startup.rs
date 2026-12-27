//! A cancelled attempt remains registered until its worker actually returns.
//! Closing a desktop never waits indefinitely on a foreign startup callback.
use super::*;
use services::stream_layers::{AudioLayer, AudioStartupCancel};
use std::sync::mpsc::{Receiver, TryRecvError, sync_channel};
type Ready = std::result::Result<AudioLayer, LayerError>;
pub(super) struct Startup {
    cancel: Option<AudioStartupCancel>,
    reply: Receiver<Ready>,
}
impl Startup {
    pub(super) fn start(source: Source) -> Result<Self> {
        let cancel = AudioStartupCancel::default();
        let lease = cancel.clone();
        let (tx, reply) = sync_channel(1);
        std::thread::Builder::new()
            .name("desktop-audio-start".into())
            .spawn(move || {
                let started = AudioLayer::start_on_background_thread(
                    logger(),
                    move |ctx| {
                        context::run_named(&source.0, "desktop.audio.init", &[], &ctx)?;
                        if ctx.cancellation().is_cancelled() {
                            source
                                .cleanup_for("desktop.audio.cleanup")
                                .map_err(|_| "cancelled audio cleanup failed")?;
                            return Err("cancelled audio startup".into());
                        }
                        Ok(source)
                    },
                    lease,
                );
                if let Err(std::sync::mpsc::SendError(Ok(live))) = tx.send(started) {
                    live.retire_async()
                }
            })?;
        Ok(Self {
            cancel: Some(cancel),
            reply,
        })
    }
    pub(super) fn cancel(&mut self) {
        if let Some(cancel) = self.cancel.take() {
            cancel.cancel()
        }
    }
    pub(super) fn poll(&mut self) -> Option<Result<AudioLayer>> {
        let result = match self.reply.try_recv() {
            Ok(reply) => reply,
            Err(TryRecvError::Empty) => return None,
            Err(TryRecvError::Disconnected) => Err(LayerError::Interrupted),
        };
        if self.cancel.take().is_none() {
            if let Ok(live) = result {
                live.retire_async()
            }
            return Some(Err(Error::failed("audio startup cancelled")));
        }
        Some(result.map_err(layer))
    }
}
impl Drop for Startup {
    fn drop(&mut self) {
        self.cancel()
    }
}
