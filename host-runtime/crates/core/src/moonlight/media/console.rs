//! Preserve transport and encoder state across one authorized desktop change.
//! Never retain input or a frame request from the sign-in provider.
use super::*;
use crate::handoff::Phase;

#[derive(Default)]
pub(super) struct Transition {
    suspended: Option<Instant>,
    #[cfg(target_os = "linux")]
    applying: Option<mpsc::Receiver<bool>>,
    ready: bool,
    first_stamp: Option<u64>,
    visible: bool,
}

impl Transition {
    pub(super) fn suspended(&self) -> bool {
        self.suspended.is_some()
    }

    #[cfg(target_os = "linux")]
    pub(super) fn owner_visible(&self) -> bool {
        self.ready && self.visible
    }

    pub(super) fn input_enabled(&self) -> bool {
        !self.suspended() || self.visible
    }

    pub(super) fn suspend(&mut self, now: Instant) {
        self.suspended = Some(now);
    }

    pub(super) fn poll(&mut self, phase: Phase, desktop: &Desktop) -> io::Result<bool> {
        if !self.visible
            && self
                .suspended
                .is_some_and(|t| t.elapsed() > Duration::from_secs(40))
        {
            return Err(io::ErrorKind::TimedOut.into());
        }
        if self.ready {
            #[cfg(windows)]
            if !crate::capture::desktop::eligible_input_desktop() {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            return Ok(true);
        }
        let Phase::Approved(generation) = phase else {
            return Ok(false);
        };
        #[cfg(target_os = "linux")]
        {
            if let Some(reply) = &self.applying {
                match reply.try_recv() {
                    Ok(true) => self.ready = true,
                    Err(mpsc::TryRecvError::Empty) => (),
                    _ => return Err(io::ErrorKind::PermissionDenied.into()),
                }
            } else {
                let session = desktop
                    .display
                    .session
                    .clone()
                    .ok_or(io::ErrorKind::PermissionDenied)?;
                let (send, reply) = mpsc::sync_channel(1);
                thread::Builder::new()
                    .name("plasma-display-handoff".into())
                    .spawn(move || {
                        let prepared = std::str::from_utf8(&generation).is_ok_and(|name| {
                            session
                                .lock()
                                .is_ok_and(|mut s| s.handoff_to_owner(name).is_ok())
                        });
                        let _ = send.send(prepared);
                    })?;
                self.applying = Some(reply);
            }
        }
        #[cfg(not(target_os = "linux"))]
        let _ = (generation, desktop);
        #[cfg(windows)]
        {
            self.ready = crate::capture::desktop::eligible_input_desktop();
        }
        Ok(self.ready)
    }

    pub(super) fn submitted(&mut self, timestamp: u64) {
        if self.ready && self.first_stamp.is_none() {
            self.first_stamp = Some(timestamp);
        }
    }

    pub(super) fn filter(&mut self, mut units: Vec<AccessUnit>) -> Vec<AccessUnit> {
        if !self.input_enabled() {
            units.retain(|u| self.accept(u.timestamp_ns, u.keyframe || u.pyrowave.is_some()));
        }
        units
    }

    // Delayed output from the encoder may still belong to the old source.
    pub(super) fn accept(&mut self, timestamp: u64, independently_decodable: bool) -> bool {
        if self.input_enabled() {
            return true;
        }
        if independently_decodable && self.first_stamp.is_some_and(|start| timestamp >= start) {
            self.visible = true;
        }
        self.visible
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn discard_input_and_delayed_output_until_the_new_keyframe() {
        let mut state = Transition::default();
        assert!(state.input_enabled());
        state.suspend(Instant::now());
        assert!(!state.input_enabled());
        assert!(!state.accept(100, true));
        state.ready = true;
        state.submitted(200);
        assert!(!state.accept(101, true));
        assert!(!state.accept(201, false));
        #[cfg(target_os = "linux")]
        assert!(!state.owner_visible());
        assert!(!state.input_enabled());
        assert!(state.accept(203, true));
        assert!(state.input_enabled());
        #[cfg(target_os = "linux")]
        assert!(state.owner_visible());
        assert!(state.accept(204, false));
    }
}
