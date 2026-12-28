//! Host-only selection for session plans. Build a fresh [Play] from the
//! authenticated connection on every attempt, including resume. Never
//! deserialize the subject from plugin input or send it to a worker.
use serde::{Deserialize, Deserializer, Serialize};
use streaming_host_sdk::session::StreamInfo;

/// Exact host identifiers. An absent identity cannot satisfy a selector.
#[derive(Clone, Default)]
pub struct Subject {
    pub client: Option<String>,
    pub seat: Option<String>,
}

/// The same immutable binding is used before dispatch and for the reply.
#[derive(Clone, Copy)]
pub struct Play<'a> {
    pub stream: &'a StreamInfo,
    pub subject: &'a Subject,
}

// Omission is permitted. Never interpret a malformed null as all identities.
fn present<'de, D: Deserializer<'de>, T: Deserialize<'de>>(d: D) -> Result<Option<T>, D::Error> {
    T::deserialize(d).map(Some)
}

/// A registration may narrow any of the host's existing permissions.
/// Absent lists add no constraint. An empty list matches nothing.
#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Scope {
    #[serde(deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub clients: Option<Vec<String>>,
    #[serde(deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub seats: Option<Vec<String>>,
    #[serde(deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub applications: Option<Vec<u32>>,
    #[serde(deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub gamepad_slots: Option<u16>,
}

impl Scope {
    /// Return the intersection with the incoming local slot mask. A zero
    /// mask disables gamepad plans only. None excludes the entire attempt.
    /// Fold this operation over the provider and all participating layers.
    pub fn narrow(&self, play: Play<'_>, slots: u16) -> Option<u16> {
        let matches = |list: &Option<Vec<String>>, id: &Option<String>| {
            list.as_ref().is_none_or(|ids| {
                id.as_ref()
                    .is_some_and(|v| !v.is_empty() && ids.contains(v))
            })
        };
        (matches(&self.clients, &play.subject.client)
            && matches(&self.seats, &play.subject.seat)
            && self
                .applications
                .as_ref()
                .is_none_or(|apps| apps.contains(&play.stream.app_id)))
        .then_some(slots & self.gamepad_slots.unwrap_or(u16::MAX))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use streaming_host_sdk::encoder::{BitDepth, Chroma, Codec};

    #[test]
    fn scopes_intersect_and_missing_identifiers_never_match() {
        let stream = StreamInfo {
            session_id: 1,
            generation: 2,
            resuming: true,
            app_id: 42,
            width: 1280,
            height: 720,
            fps: 60,
            bitrate_bps: 2_000_000,
            codec: Codec::H264,
            bit_depth: BitDepth::Eight,
            chroma: Chroma::Yuv420,
            hdr_requested: false,
            audio: true,
            audio_duration_ms: 5,
            controller: true,
            haptics_pcm: false,
        };
        let mut subject = Subject::default();
        let provider = Scope {
            clients: Some(vec!["a".into(), "b".into()]),
            applications: Some(vec![42]),
            gamepad_slots: Some(0b011),
            ..Default::default()
        };
        let layer = Scope {
            seats: Some(vec!["primary".into()]),
            gamepad_slots: Some(0b110),
            ..Default::default()
        };
        let slots = |subject: &Subject, mask| {
            let play = Play {
                stream: &stream,
                subject,
            };
            layer.narrow(play, provider.narrow(play, mask)?)
        };
        assert_eq!(slots(&subject, 7), None);
        subject.client = Some("b".into());
        assert_eq!(slots(&subject, 7), None);
        subject.seat = Some("primary".into());
        assert_eq!(slots(&subject, 7), Some(2));
        assert_eq!(slots(&subject, 1), Some(0));
        let play = Play {
            stream: &stream,
            subject: &subject,
        };
        for apps in [vec![], vec![43]] {
            assert_eq!(
                Scope {
                    applications: Some(apps),
                    ..provider.clone()
                }
                .narrow(play, 7),
                None
            );
        }
        subject.client = Some("c".into());
        assert_eq!(slots(&subject, 7), None);
    }
}
