//! One host-owned PCM effect for a single approved capture stream.
use streaming_host_sdk::{logging::Logger, session::processing::AudioPlan};

/// Created by the host when opening a desktop stream. The authorization
/// callback sees no PCM, cannot select a device and must never block.
pub struct AudioProcessing {
    filter: Option<Box<dyn FnMut(&mut [[i16; 2]]) + Send>>,
    observer: Option<Box<dyn Fn(&[[i16; 2]]) + Send>>,
    active: Option<Box<dyn Fn() -> Option<AudioPlan> + Send>>,
    logger: Logger,
}

impl AudioProcessing {
    pub fn new(
        plan: AudioPlan,
        active: impl Fn() -> bool + Send + 'static,
        logger: Logger,
    ) -> Self {
        Self::from_live_plans(move || active().then_some(plan), logger)
    }
    pub fn from_live_plans(
        active: impl Fn() -> Option<AudioPlan> + Send + 'static,
        logger: Logger,
    ) -> Self {
        Self {
            filter: None,
            observer: None,
            active: Some(Box::new(active)),
            logger,
        }
    }

    /// Install the host's nonblocking, equal-length filter before any
    /// channel limits. This callback stays in the trusted audio owner.
    pub fn filter(mut self, replace: impl FnMut(&mut [[i16; 2]]) + Send + 'static) -> Self {
        self.filter = Some(Box::new(replace));
        self
    }

    /// Attach a trusted, nonblocking copy sink to the post-effect mix. The
    /// borrowed buffer cannot escape this call. Observation never edits audio.
    pub fn observe(mut self, offer: impl Fn(&[[i16; 2]]) + Send + 'static) -> Self {
        self.observer = Some(Box::new(offer));
        self
    }

    /// Apply once to each newly captured stereo block before Opus encoding.
    /// A withdrawn lease can never be reactivated on this capture thread.
    pub fn apply(&mut self, pcm: &mut [[i16; 2]]) {
        if let Some(filter) = &mut self.filter {
            filter(pcm);
        }
        self.effects(pcm);
        if let Some(offer) = &self.observer {
            offer(pcm);
        }
    }

    fn effects(&mut self, pcm: &mut [[i16; 2]]) {
        let Some(active) = &self.active else {
            return;
        };
        let Some(plan) = active() else {
            self.active = None;
            let _ = self.logger.log_warning(
                "Desktop audio effect stopped",
                "The approved audio plan is no longer active",
                "The stream returns to the original channel levels",
            );
            return;
        };
        plan.apply(pcm);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    };
    use streaming_host_sdk::logging::Diagnostic;

    #[test]
    fn withdrawal_restores_this_stream_once_even_if_logging_fails() {
        let active = Arc::new(AtomicBool::new(true));
        let warnings = Arc::new(AtomicUsize::new(0));
        let logger = Logger::with_diagnostics({
            let warnings = warnings.clone();
            move |event| {
                if matches!(event, Diagnostic::Warning(_)) {
                    warnings.fetch_add(1, Ordering::Relaxed);
                }
                Err(std::io::ErrorKind::BrokenPipe.into())
            }
        });
        let plan = AudioPlan::new(50, 100).unwrap();
        let bind = || {
            let active = active.clone();
            AudioProcessing::new(plan, move || active.load(Ordering::Acquire), logger.clone())
        };
        let mut first = bind();
        let mut independent =
            AudioProcessing::new(AudioPlan::new(100, 0).unwrap(), || true, logger.clone());
        let original = [[i16::MIN, i16::MAX], [i16::MAX, i16::MIN]];
        let mut pcm = original;
        first.apply(&mut pcm);
        assert_eq!(pcm, [[-16384, i16::MAX], [16383, i16::MIN]]);
        active.store(false, Ordering::Release);
        for _ in 0..3 {
            let mut pcm = original;
            first.apply(&mut pcm);
            assert_eq!(pcm, original);
        }
        let mut pcm = original;
        independent.apply(&mut pcm);
        assert_eq!(pcm, [[i16::MIN, 0], [i16::MAX, 0]]);
        assert_eq!(warnings.load(Ordering::Relaxed), 1);

        // Only a fresh stream can pick up a new approval.
        active.store(true, Ordering::Release);
        let mut pcm = original;
        first.apply(&mut pcm);
        assert_eq!(pcm, original);
        bind().apply(&mut pcm);
        assert_eq!(pcm[0], [-16384, i16::MAX]);
    }

    #[test]
    fn crossfeed_is_stream_local_and_withdrawal_restores_original_pcm() {
        let active = Arc::new(AtomicBool::new(true));
        let logger = Logger::stderr("audio crossfeed test");
        let plan = AudioPlan::IDENTITY.with_crossfeed(25).unwrap();
        let mut first = AudioProcessing::new(
            plan,
            {
                let active = active.clone();
                move || active.load(Ordering::Acquire)
            },
            logger.clone(),
        );
        let mut independent = AudioProcessing::new(AudioPlan::IDENTITY, || true, logger);
        let original = [[i16::MAX, 0], [i16::MIN, 0]];
        let mut mixed = original;
        first.apply(&mut mixed);
        assert_eq!(mixed, [[24575, 8191], [-24576, -8192]]);
        let mut untouched = original;
        independent.apply(&mut untouched);
        assert_eq!(untouched, original);
        active.store(false, Ordering::Release);
        let mut restored = original;
        first.apply(&mut restored);
        assert_eq!(restored, original);
    }
}
