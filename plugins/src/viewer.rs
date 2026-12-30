//! Session-hooks/1 local viewer proposals. Parsing is not authorization.
//! See runtime/viewer.md for the per-activation grants and receipt semantics.
pub use crate::plugins::live::{Current, Delivery, Live, LiveField, LiveRequest};
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const REQUEST_LIMIT: usize = 1024;
pub const REPLY_LIMIT: usize = 128 * 1024;

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
#[serde(tag = "op", rename_all = "lowercase", deny_unknown_fields)]
pub enum Proposal {
    Snapshot {},
    Monochrome {
        enabled: bool,
    },
    FrameInfo {},
    FrameRead {
        sequence: u64,
        offset: usize,
        length: usize,
    },
    FrameWrite {
        sequence: u64,
        kind: String,
        offset: usize,
        data: Vec<u8>,
        repeat: usize,
        commit: bool,
    },
    /// Request a separate launcher confirmation for a logical player (2–16).
    /// This never selects a physical device or changes another player's policy.
    Player {
        player: u8,
        observe: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        deadzone: Option<u8>,
        #[serde(skip_serializing_if = "Option::is_none")]
        rumble: Option<u8>,
    },
    /// Consume this hook's latest approved sample for a secondary player.
    Activity {
        player: u8,
    },
    /// Confirm a player-one stick radius or scalar motor limit in percent.
    /// Omitted fields leave this hook's existing limit unchanged.
    Controller {
        #[serde(skip_serializing_if = "Option::is_none")]
        deadzone: Option<u8>,
        #[serde(skip_serializing_if = "Option::is_none")]
        rumble: Option<u8>,
    },
    /// Local gain and stereo balance in percent. The ceiling is an absolute
    /// signed PCM magnitude, with 32768 leaving the entire range intact.
    Mix {
        gain: u8,
        balance: i8,
        mono: bool,
        ceiling: u16,
    },
    /// Percentage gains for three fixed bands, plus stereo crossfeed.
    Equalizer {
        bass: u8,
        mid: u8,
        treble: u8,
        crossfeed: u8,
    },
    /// One percentage per set speaker bit, in ascending order.
    Trim {
        speaker_mask: u16,
        gains: Vec<u8>,
    },
    Contribute {
        id: String,
        label: String,
    },
    /// Atomically replace this hook's menu rows, in display order.
    Contributions {
        items: Vec<(String, String)>,
    },
    Withdraw {},
    Activate {
        revision: String,
    },
    Visibility {
        revision: u64,
        visible: bool,
    },
    Set {
        handle: usize,
        revision: String,
        value: Value,
    },
    Settings {
        patch: Value,
    },
    /// Request a one-session pacing horizon within the operator-approved range.
    Horizon {
        horizon_us: u64,
    },
    /// Lower a reviewed transport ceiling through a confirmed reconnect.
    Rate {
        kbps: u64,
    },
    Reconnect {
        patch: Value,
    },
    Disconnect {},
    End {},
}

fn valid_item(id: &str, label: &str) -> bool {
    streaming_client_sdk::launch::identifier(id)
        && !label.is_empty()
        && label.len() <= 96
        && label.trim() == label
        && label
            .chars()
            .all(|c| c.is_alphanumeric() || " -_.+!?,()".contains(c))
}

impl Proposal {
    pub fn parse(input: &[u8]) -> Option<Self> {
        if input.len() > REQUEST_LIMIT {
            return None;
        }
        let proposal: Self = serde_json::from_slice(input).ok()?;
        match &proposal {
            Self::Activity { player } if !(2..=16).contains(player) => None,
            Self::Player {
                player,
                observe,
                deadzone,
                rumble,
            } if !(2..=16).contains(player)
                || (!observe && deadzone.is_none() && rumble.is_none())
                || deadzone.is_some_and(|n| n > 25)
                || rumble.is_some_and(|n| n > 100) =>
            {
                None
            }
            Self::Controller { deadzone, rumble }
                if (deadzone.is_none() && rumble.is_none())
                    || deadzone.is_some_and(|n| n > 25)
                    || rumble.is_some_and(|n| n > 100) =>
            {
                None
            }
            Self::Mix {
                gain,
                balance,
                ceiling,
                ..
            } if *gain > 100 || !(-100..=100).contains(balance) || *ceiling > 32768 => None,
            Self::Equalizer {
                bass,
                mid,
                treble,
                crossfeed,
            } if *bass > 100 || *mid > 100 || *treble > 100 || *crossfeed > 50 => None,
            Self::Trim {
                speaker_mask,
                gains,
            } if !(1..=8).contains(&gains.len())
                || gains.len() != speaker_mask.count_ones() as usize
                || gains.iter().any(|n| *n > 100 || n % 2 != 0) =>
            {
                None
            }
            Self::Contribute { id, label } if !valid_item(id, label) => None,
            Self::Contributions { items }
                if !(1..=4).contains(&items.len())
                    || items.iter().enumerate().any(|(i, (id, label))| {
                        !valid_item(id, label)
                            || items[..i]
                                .iter()
                                .any(|(other, text)| other == id || text == label)
                    }) =>
            {
                None
            }
            Self::Activate { revision }
                if revision.len() != 64 || !revision.bytes().all(|c| c.is_ascii_hexdigit()) =>
            {
                None
            }
            Self::Rate { kbps }
                if !(500..=3_000_000).contains(kbps) || !kbps.is_multiple_of(500) =>
            {
                None
            }
            Self::FrameRead { length, .. } if *length == 0 || *length > 16_384 => None,
            Self::FrameWrite {
                kind, data, repeat, ..
            } if !matches!(kind.as_str(), "write" | "transform" | "generate")
                || data.is_empty()
                || data.len() > 192
                || *repeat == 0
                || data
                    .len()
                    .checked_mul(*repeat)
                    .is_none_or(|n| n > 16 * 1024 * 1024) =>
            {
                None
            }
            Self::Settings { patch } | Self::Reconnect { patch } if !valid_patch(patch) => None,
            Self::Set {
                handle,
                revision,
                value,
            } if !(1..=16).contains(handle)
                || revision.len() != 64
                || !revision.bytes().all(|c| c.is_ascii_hexdigit())
                || !(value.is_boolean()
                    || value.is_i64()
                    || value
                        .as_str()
                        .is_some_and(|s| s.len() <= 128 && !s.chars().any(char::is_control))) =>
            {
                None
            }
            _ => Some(proposal),
        }
    }
}

/// The application also validates combinations against its current profile.
/// Never pass through raw CLI options, devices, credentials or host selectors.
fn valid_patch(patch: &Value) -> bool {
    let Some(fields) = patch.as_object() else {
        return false;
    };
    !fields.is_empty()
        && fields.iter().all(|(name, value)| match name.as_str() {
            "video" => value.as_object().is_some_and(|video| {
                !video.is_empty()
                    && video.contains_key("width") == video.contains_key("height")
                    && video.iter().all(|(key, v)| match key.as_str() {
                        "kbps" => v.as_u64().is_some_and(|n| n <= 3_000_000 && n % 500 == 0),
                        "fps" => v.as_u64().is_some_and(|n| (10..=9999).contains(&n)),
                        "width" | "height" => v.as_u64().is_some_and(|n| (256..=8192).contains(&n)),
                        "channels" => matches!(v.as_u64(), Some(2 | 6 | 8)),
                        "hdr" | "vsync" | "pacing" | "stats" | "muteInactive" => v.is_boolean(),
                        _ => false,
                    })
            }),
            "vrr" => value.as_str().is_some_and(|v| {
                v.len() <= 32
                    && v.bytes()
                        .all(|c| c.is_ascii_digit() || matches!(c, b',' | b'm' | b's'))
            }),
            "overlay" | "grayscale" => value.is_boolean(),
            _ => false,
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn viewer_proposals_have_a_closed_vocabulary() {
        for bad in [
            r#"{"op":"player","player":1,"observe":true}"#,
            r#"{"op":"player","player":17,"observe":true}"#,
            r#"{"op":"player","player":2,"observe":false}"#,
            r#"{"op":"player","player":2,"observe":true,"deadzone":26}"#,
            r#"{"op":"player","player":2,"observe":true,"rumble":101}"#,
            r#"{"op":"activity","player":0}"#,
            r#"{"op":"activity","player":17}"#,
            r#"{"op":"controller"}"#,
            r#"{"op":"controller","rumble":101}"#,
            r#"{"op":"controller","deadzone":26}"#,
            r#"{"op":"controller","deadzone":-1}"#,
            r#"{"op":"controller","deadzone":2.5}"#,
            r#"{"op":"controller","rumble":80,"slot":2}"#,
            r#"{"op":"equalizer","bass":101,"mid":100,"treble":100,"crossfeed":0}"#,
            r#"{"op":"equalizer","bass":50,"mid":101,"treble":100,"crossfeed":0}"#,
            r#"{"op":"equalizer","bass":50,"mid":100,"treble":101,"crossfeed":0}"#,
            r#"{"op":"equalizer","bass":50,"mid":100,"treble":99,"crossfeed":51}"#,
            r#"{"op":"equalizer","bass":50,"mid":100,"treble":99,"crossfeed":0,"path":"file"}"#,
            r#"{"op":"equalizer","bass":50,"mid":100,"treble":99}"#,
            r#"{"op":"trim","speaker_mask":0,"gains":[]}"#,
            r#"{"op":"trim","speaker_mask":3,"gains":[100]}"#,
            r#"{"op":"trim","speaker_mask":1,"gains":[102]}"#,
            r#"{"op":"trim","speaker_mask":1,"gains":[99]}"#,
            r#"{"op":"trim","speaker_mask":511,"gains":[10,10,10,10,10,10,10,10,10]}"#,
            r#"{"op":"mix","gain":101,"balance":0,"mono":false,"ceiling":32768}"#,
            r#"{"op":"mix","gain":100,"balance":-101,"mono":false,"ceiling":32768}"#,
            r#"{"op":"mix","gain":100,"balance":0,"mono":false,"ceiling":32769}"#,
            r#"{"op":"mix","gain":50,"balance":0,"mono":false,"ceiling":10000,"speaker":"system"}"#,
            r#"{"op":"snapshot","caller":"other"}"#,
            r#"{"op":"contribute","id":"other/row","label":"Spoof"}"#,
            r#"{"op":"contribute","id":"row","label":"<img>"}"#,
            r#"{"op":"contribute","id":"row","label":"first\nsecond"}"#,
            r#"{"op":"contribute","id":"row","label":"Bidi\u202e"}"#,
            r#"{"op":"contribute","id":"row","label":" "}"#,
            r#"{"op":"withdraw","owner":"other"}"#,
            r#"{"op":"activate","revision":"short"}"#,
            r#"{"op":"activate","id":"row","revision":"0000000000000000000000000000000000000000000000000000000000000000"}"#,
            r#"{"op":"end","host":4}"#,
            r#"{"op":"visibility","visible":true}"#,
            r#"{"op":"reconnect","patch":{}}"#,
            r#"{"op":"settings","patch":{"video":{"path":"/test"}}}"#,
            r#"{"op":"reconnect","patch":{"video":{"kbps":-500}}}"#,
            r#"{"op":"settings","patch":{"video":{"vsync":1}}}"#,
            r#"{"op":"reconnect","patch":{"video":{"width":1920}}}"#,
            r#"{"op":"horizon","horizon_us":12000,"approved":{"min":0,"max":25000}}"#,
        ] {
            assert!(Proposal::parse(bad.as_bytes()).is_none(), "{bad}");
        }
        assert!(
            Proposal::parse(br#"{"op":"reconnect","patch":{"video":{"kbps":24000,"vsync":true}}}"#)
                .is_some()
        );
        assert!(Proposal::parse(&[b' '; REQUEST_LIMIT + 1]).is_none());
        assert!(Proposal::parse(br#"{"op":"controller","deadzone":25,"rumble":0}"#).is_some());
        assert!(Proposal::parse(br#"{"op":"player","player":2,"observe":true}"#).is_some());
        assert!(
            Proposal::parse(br#"{"op":"player","player":2,"observe":false,"deadzone":25}"#)
                .is_some()
        );
        assert!(
            Proposal::parse(br#"{"op":"player","player":2,"observe":false,"rumble":40}"#).is_some()
        );
        assert!(
            Proposal::parse(
                br#"{"op":"mix","gain":100,"balance":-100,"mono":true,"ceiling":32768}"#
            )
            .is_some()
        );
        assert!(
            Proposal::parse(br#"{"op":"equalizer","bass":0,"mid":100,"treble":75,"crossfeed":50}"#)
                .is_some()
        );
        assert!(
            Proposal::parse(r#"{"op":"contribute","id":"row","label":"表示 1"}"#.as_bytes())
                .is_some()
        );
        assert!(Proposal::parse(br#"{"op":"horizon","horizon_us":12000}"#).is_some());
    }
}
