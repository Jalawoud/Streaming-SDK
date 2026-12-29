//! A startup slot belongs to one PLAY registry. The host-wide provider
//! never retains an open session or an idle worker shared between streams.
use super::*;
use std::sync::{Arc, Mutex};
use streaming_host_services::plugin_cleanup::CLEANUP_GRACE;

impl SignedEncoderProvider {
    /// Allocate a fresh startup handoff for one playback registry. Only the
    /// exact successful probe can transfer this worker to an active session.
    /// Reopens and fallback candidates retain ordinary independent launches.
    pub fn playback_attempt(self: &Arc<Self>) -> Arc<dyn EncoderProvider> {
        Arc::new(Attempt {
            provider: self.clone(),
            #[cfg(windows)]
            source_active: None,
            stage: Arc::new(Mutex::new(Stage::New)),
        })
    }

    /// Trusted hosts bind a Windows desktop route to one live, non-secure
    /// capture generation. Reopening an encoder cannot revive a stale source.
    #[cfg(windows)]
    pub fn playback_attempt_for_capture(
        self: &Arc<Self>,
        active: impl Fn() -> bool + Send + Sync + 'static,
    ) -> Option<Arc<dyn EncoderProvider>> {
        if !self.playback
            || !streaming_sandbox::windows::eligible_user_session().unwrap_or(false)
            || !active()
        {
            return None;
        }
        Some(Arc::new(Attempt {
            provider: self.clone(),
            source_active: Some(Arc::new(active)),
            stage: Arc::new(Mutex::new(Stage::New)),
        }))
    }
}

struct Attempt {
    provider: Arc<SignedEncoderProvider>,
    #[cfg(windows)]
    source_active: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
    stage: Arc<Mutex<Stage>>,
}

enum Stage {
    New,
    Enumerated(Box<Connection>),
    Probing,
    Ready(Box<Connection>, String, Box<EncoderConfig>),
    Closed,
}

impl Attempt {
    fn provider(&self) -> EncoderResult<&SignedEncoderProvider> {
        if !self.provider.playback {
            let reason = "Playback requires a provider bound to the live encoder role";
            warn(&self.provider.logger, "encoder.startup", reason);
            return Err(EncoderError::new(EncoderErrorKind::Unavailable, reason));
        }
        Ok(&self.provider)
    }

    fn launch(&self) -> EncoderResult<Connection> {
        #[cfg(windows)]
        if self.source_active.as_ref().is_some_and(|active| !active()) {
            return Err(EncoderError::new(
                EncoderErrorKind::Interrupted,
                "The approved capture source was retired",
            ));
        }
        let connection = self.provider()?.launch()?;
        #[cfg(windows)]
        let connection = Connection {
            source_active: self.source_active.clone(),
            ..connection
        };
        Ok(connection)
    }

    // No child I/O or retirement under the lock. Abandon an unused worker
    // even while a different provider remains selected for the full stream.
    fn stage(&self, connection: Connection) {
        let mut slot = self.stage.lock().unwrap_or_else(|e| e.into_inner());
        if !matches!(*slot, Stage::New) {
            return;
        }
        let pending = Arc::downgrade(&self.stage);
        if std::thread::Builder::new()
            .name("encoder-startup-expiry".into())
            .spawn(move || {
                std::thread::sleep(CONTROL_TIMEOUT);
                if let Some(pending) = pending.upgrade() {
                    let expired = std::mem::replace(
                        &mut *pending.lock().unwrap_or_else(|e| e.into_inner()),
                        Stage::Closed,
                    );
                    drop(expired);
                }
            })
            .is_err()
        {
            *slot = Stage::Closed;
            drop(slot);
            let _ = self.provider.logger.log_warning(
                "Encoder startup reuse is unavailable",
                "The host could not bound the lifetime of an unused worker",
                "Probe and open will start independent workers.",
            );
            return;
        }
        *slot = Stage::Enumerated(Box::new(connection));
    }

    fn revalidate(&self, connection: &Connection) -> EncoderResult<()> {
        if !connection
            .worker
            .activation()
            .is_some_and(|grant| grant.refresh())
            || !matches!(
                self.provider
                    .module
                    .prepare_launch(None, &self.provider.logger),
                Ok(Some(_))
            )
        {
            let reason = "The staged encoder no longer has current approval or its required driver";
            warn(&self.provider.logger, "encoder.startup", reason);
            return Err(EncoderError::new(EncoderErrorKind::Interrupted, reason));
        }
        Ok(())
    }
}

impl EncoderProvider for Attempt {
    fn enumerate(&self) -> EncoderResult<Vec<EncoderCandidate>> {
        // A rediscovery invalidates an earlier, unconsumed inventory. Close
        // that process before retrying an exclusive worker.
        let unused = {
            let mut slot = self.stage.lock().unwrap_or_else(|e| e.into_inner());
            if matches!(*slot, Stage::Enumerated(_) | Stage::Ready(..)) {
                std::mem::replace(&mut *slot, Stage::Closed)
            } else {
                Stage::Closed
            }
        };
        drop(unused);
        let mut connection = self.launch()?;
        let candidates = connection.enumerate()?;
        if connection.handoff && !candidates.is_empty() {
            self.stage(connection);
        }
        Ok(candidates)
    }

    fn probe(
        &self,
        candidate: &str,
        config: &EncoderConfig,
        _: &ProviderContext,
    ) -> EncoderResult<()> {
        let staged = {
            let mut slot = self.stage.lock().unwrap_or_else(|e| e.into_inner());
            let next = if matches!(*slot, Stage::Enumerated(_)) {
                Stage::Probing
            } else {
                Stage::Closed
            };
            std::mem::replace(&mut *slot, next)
        };
        let Stage::Enumerated(mut connection) = staged else {
            drop(staged);
            return self.launch()?.probe(candidate, config);
        };
        self.revalidate(&connection)?;
        connection.probe(candidate, config)?;
        // A cleanup timeout must not invalidate a successful probe. No open
        // has been dispatched yet, so a fresh worker remains a safe fallback.
        let deadline = Instant::now() + CLEANUP_GRACE;
        if let Err(error) = connection
            .try_exchange(
                "encoder.handoff",
                Duration::from_millis(150),
                |client, stream, _| client.handoff(stream),
            )
            .and_then(|result| result)
        {
            connection.shutdown();
            connection.worker.retire_by(false, deadline);
            let _ = self.provider.logger.log_warning(
                "Could not confirm encoder probe cleanup",
                error.reason(),
                "The probe succeeded. Open will use an independently authorized worker.",
            );
            return Ok(());
        }
        let mut slot = self.stage.lock().unwrap_or_else(|e| e.into_inner());
        if matches!(*slot, Stage::Probing) {
            *slot = Stage::Ready(connection, candidate.into(), Box::new(config.clone()));
        }
        Ok(())
    }

    fn open(
        &self,
        candidate: &str,
        config: &EncoderConfig,
        _: &ProviderContext,
    ) -> EncoderResult<Box<dyn EncoderSession>> {
        let staged = std::mem::replace(
            &mut *self.stage.lock().unwrap_or_else(|e| e.into_inner()),
            Stage::Closed,
        );
        match staged {
            Stage::Ready(connection, name, expected)
                if name == candidate && *expected == *config =>
            {
                self.revalidate(&connection)?;
                connection.open(candidate, config)
            }
            unused => {
                drop(unused);
                self.launch()?.open(candidate, config)
            }
        }
    }
}
