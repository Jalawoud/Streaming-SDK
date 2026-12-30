//! Per-hook review of the scopes actually presented to the launcher.
use super::{Grant, ViewerLinks};
use streaming_security::matches_pair;

pub(super) fn review(scopes: &[Grant], links: ViewerLinks) -> Vec<&'static str> {
    use Grant::*;
    let mut risks = Vec::new();
    let publishing = [MenuContribute, SurfaceContribute];
    if links.send {
        if scopes.contains(&FieldRead) {
            risks.push("send-fields");
        }
        if scopes.contains(&Navigation) {
            risks.push("send-navigation");
        }
        if scopes.contains(&MenuRead) || scopes.contains(&SurfaceRead) {
            risks.push("send-labels");
        }
    }
    if links.receive && publishing.iter().any(|scope| scopes.contains(scope)) {
        risks.push("receive-labels");
    }
    if matches_pair(scopes, &[FieldRead], &publishing) {
        risks.push("publish-fields");
    }
    risks
}

use super::{Cancellation, Scope};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

impl Scope {
    /// Compressed units arrive through callbacks even without a snapshot.
    pub(crate) fn review_units(&mut self, enabled: Arc<AtomicBool>) {
        if !self.links.send {
            enabled.store(true, Ordering::Release);
            return;
        }
        enabled.store(false, Ordering::Release);
        if let Some(launcher) = &self.launcher
            && let Ok(question) = launcher.ask(
                &self.id,
                self.digest.map(hex::encode).as_deref(),
                serde_json::json!({"op":"confirm-video-transfer"}),
            )
        {
            self.unit_review = Some((question, enabled));
        }
    }

    pub(crate) fn poll_units(&mut self, stop: &Cancellation) {
        if self.unit_review.is_none() {
            return;
        }
        if !self.live(stop) {
            self.unit_review = None;
            return;
        }
        if let Some((question, enabled)) = self.unit_review.as_mut()
            && let Some(accepted) = question.poll(true)
        {
            enabled.store(accepted, Ordering::Release);
            self.unit_review = None;
        }
    }

    pub(crate) fn units_live(&self, stop: &Cancellation) -> bool {
        !self.links.send || self.live(stop)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Grant::*;

    #[test]
    fn distinguish_reading_sending_and_local_playback() {
        let send = ViewerLinks {
            send: true,
            receive: false,
        };
        let receive = ViewerLinks {
            send: false,
            receive: true,
        };
        assert!(review(&[FieldRead, MenuRead, Navigation], receive).is_empty());
        assert_eq!(
            review(&[FieldRead, MenuRead, Navigation], send),
            ["send-fields", "send-navigation", "send-labels"]
        );
        assert_eq!(
            review(&[FieldRead, SurfaceContribute], receive),
            ["receive-labels", "publish-fields"]
        );
        assert!(
            review(
                &[FrameTransform, AudioSamples, AudioMix, Pacing],
                ViewerLinks::default()
            )
            .is_empty()
        );
        assert!(review(&[Audio, Pacing], send).is_empty());
    }
}
