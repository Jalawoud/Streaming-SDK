//! Linked viewer extension points. Install only approved bindings. These
//! callbacks execute in the application or its audio process, not a sandbox.
use crate::cooperative::{Constraints, Limits, Observers, Point, Transform};
use std::sync::Arc;

#[derive(Clone, Copy, Default, Debug, Eq, PartialEq)]
pub struct Controller {
    pub buttons: u32,
    pub lt: u8,
    pub rt: u8,
    pub lx: i16,
    pub ly: i16,
    pub rx: i16,
    pub ry: i16,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PcmFormat {
    pub channels: u32,
    pub rate: u32,
    pub speaker_mask: u64,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Picture {
    pub width: u32,
    pub height: u32,
    pub format: i32,
    pub hdr: bool,
    pub frame: u32,
    pub rtp: u32,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Arrival {
    pub frame: u32,
    pub rtp: u32,
    pub bytes: usize,
    pub first_us: u64,
    pub assembled_us: u64,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Timing {
    Submitted {
        id: u64,
        frame: u32,
        rtp: u32,
        accepted: bool,
    },
    Feedback {
        id: u64,
        kind: u32,
        time_us: u64,
        observed_us: u64,
    },
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Pointer {
    Motion,
    Scroll,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Shortcut {
    pub scancode: i32,
    pub modifiers: i8,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Listing {
    pub title: String,
    pub order: i32,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Element {
    pub id: String,
    pub label: String,
}
impl Element {
    fn valid(&self) -> bool {
        crate::launch::identifier(&self.id)
            && !self.label.is_empty()
            && self.label.len() <= 128
            && !self.label.chars().any(char::is_control)
    }
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct View {
    pub source: [f32; 4],
    pub destination: [f32; 4],
}
impl View {
    pub fn valid(self) -> bool {
        [self.source, self.destination]
            .into_iter()
            .all(|[x, y, w, h]| {
                x >= 0. && y >= 0. && w > 0. && h > 0. && x + w <= 1. && y + h <= 1.
            })
    }
}
/// Keys on transforms can contain negotiated facts. Use an unscoped binding
/// for all formats, and abstain for unsupported ones. No caller owns a sink.
#[derive(Default)]
pub struct ViewerHooks {
    pub audio_filter: Transform<PcmFormat, Vec<i16>>,
    pub audio_observe: Observers<PcmFormat, Arc<[i16]>>,
    pub controller_transform: Transform<u8, Controller>,
    pub controller_observe: Observers<u8, Controller>,
    pub feedback_transform: Transform<u32, [u16; 2]>,
    /// Keyed by original virtual key. The runtime retains the accepted
    /// destination for the entire press, even after a registration is revoked.
    pub key_transform: Transform<u8, u8>,
    pub input_transform: Transform<Pointer, [i16; 2]>,
    pub input_shortcut: Point<Shortcut, (), ()>,
    pub video_transform: Transform<Picture, Vec<u8>>,
    pub video_observe: Observers<Picture, Arc<[u8]>>,
    pub video_compose: Transform<Picture, Vec<u8>>,
    /// Return both redrawn pixels and a relative mapping as a single edit.
    pub viewport_transform: Point<Picture, Vec<u8>, (Vec<u8>, View)>,
    /// Propose one picture halfway through an unclaimed display interval.
    pub frame_proposal: Point<Picture, Vec<u8>, Vec<u8>>,
    pub pacing_constraints: Constraints<(), u64, u64>,
    pub pacing_observe: Observers<(), Timing>,
    pub transport_constraints: Constraints<u32, u64, u64>,
    pub transport_observe: Observers<(), Arrival>,
    pub library_enrich: Transform<u32, Listing>,
    pub library_filter: Point<u32, Listing, bool>,
    pub ui_contribute: Point<String, (), Element>,
    pub ui_action: Point<String, String, ()>,
}
impl ViewerHooks {
    pub fn needs_pixels(&self, info: &Picture) -> bool {
        self.video_transform.active(info)
            || self.video_observe.active(info)
            || self.viewport_transform.active(info)
            || self.video_compose.active(info)
            || self.frame_proposal.active(info)
    }
    /// Preserve each stopped motor even while the other channel runs.
    pub fn motors(&self, kind: u32, mut values: [u16; 2]) -> [u16; 2] {
        if values != [0; 2] {
            self.feedback_transform
                .apply(&kind, &mut values, |old, new| {
                    old.iter()
                        .zip(new)
                        .all(|(&before, &after)| before != 0 || after == 0)
                });
        }
        values
    }
    pub fn controller(&self, slot: u8, state: &mut Controller) {
        self.controller_observe.publish(&slot, state);
        self.controller_transform.apply(&slot, state, |_, _| true);
    }
    pub fn audio(&self, format: PcmFormat, samples: &mut Vec<i16>) {
        if format.channels == 0
            || format.rate == 0
            || !samples.len().is_multiple_of(format.channels as usize)
        {
            return;
        }
        if self.audio_observe.active(&format) {
            self.audio_observe
                .publish(&format, &Arc::from(samples.as_slice()));
        }
        self.audio_filter
            .apply(&format, samples, |a, b| a.len() == b.len());
    }
    pub fn picture(&self, info: Picture, pixels: &mut Vec<u8>, mut map: impl FnMut(View)) {
        if pixels.is_empty() {
            return;
        }
        if self.video_observe.active(&info) {
            self.video_observe
                .publish(&info, &Arc::from(pixels.as_slice()));
        }
        self.video_transform
            .apply(&info, pixels, |a, b| a.len() == b.len());
        self.viewport_transform
            .cascade(&info, pixels, |old, (new, view)| {
                if new.len() != old.len() || !view.valid() {
                    return None;
                }
                map(view);
                Some(new)
            });
        self.video_compose
            .apply(&info, pixels, |a, b| a.len() == b.len());
    }
    pub fn horizon_us(&self, current: u64) -> u64 {
        self.horizon_us_with(current, None)
    }
    /// Intersect the application's constraints first, then the optional
    /// attempt-local contributions. An incompatible addition has no effect.
    pub fn horizon_us_with(&self, current: u64, additional: Option<&Self>) -> u64 {
        if self.pacing_constraints.is_empty()
            && additional.is_none_or(|h| h.pacing_constraints.is_empty())
        {
            return current;
        }
        let mut allowed = Limits {
            min: 0,
            max: 25_000,
            preferred: None,
        };
        for hooks in std::iter::once(self).chain(additional) {
            allowed = hooks.pacing_constraints.limits(&(), &current, allowed);
        }
        allowed.resolve(current)
    }
    /// Never exceed the approved rate or undo the protocol floor.
    pub fn bitrate_kbps(&self, app: u32, minimum: u64, approved: u64) -> u64 {
        self.bitrate_kbps_with(app, minimum, approved, None)
    }
    /// Apply attempt-local bounds within the same feasible set as linked
    /// policy. Round once after all compatible constraints are known.
    pub fn bitrate_kbps_with(
        &self,
        app: u32,
        minimum: u64,
        approved: u64,
        additional: Option<&Self>,
    ) -> u64 {
        if minimum == 0 || approved < minimum {
            return approved;
        }
        let mut accepted = Limits {
            min: minimum,
            max: approved,
            preferred: None,
        };
        for hooks in std::iter::once(self).chain(additional) {
            accepted = hooks.transport_constraints.fold(
                &app,
                &approved,
                accepted,
                |mut limits, _, proposal| {
                    let mut candidate = limits;
                    if candidate.include(proposal) {
                        let lower = candidate.min.div_ceil(minimum);
                        let upper = candidate.max / minimum;
                        if lower <= upper || candidate.max == approved {
                            limits = candidate
                        }
                    }
                    limits
                },
            );
        }
        let desired = accepted.resolve(approved);
        if desired == approved {
            return approved;
        }
        let rounded = (desired / minimum).max(accepted.min.div_ceil(minimum));
        rounded
            .checked_mul(minimum)
            .filter(|v| *v <= accepted.max)
            .unwrap_or(approved)
    }
    pub fn listing(&self, app: u32, title: String) -> Option<Listing> {
        let mut item = Listing { title, order: 0 };
        self.library_enrich.apply(&app, &mut item, |_, v| {
            !v.title.is_empty() && v.title.len() <= 512 && !v.title.chars().any(char::is_control)
        });
        self.library_filter
            .fold(&app, &item, true, |keep, _, v| keep && v)
            .then_some(item)
    }
    /// Invoke only a currently visible contribution in the selected surface.
    pub fn activate(&self, surface: &str, qualified_id: &str) -> bool {
        let Some((owner, action)) = qualified_id.split_once('/') else {
            return false;
        };
        let key = surface.to_owned();
        let Some(element) = self.ui_contribute.invoke(owner, &key, &()) else {
            return false;
        };
        element.valid()
            && action == element.id
            && self.ui_action.invoke(owner, &key, &element.id).is_some()
    }
    /// Stable, contributor-qualified IDs. Rendering stays with the shell.
    pub fn elements(&self, surface: &str) -> Vec<Element> {
        self.ui_contribute.fold(
            &surface.to_owned(),
            &(),
            Vec::new(),
            |mut out, owner, mut item| {
                if item.valid() {
                    item.id = format!("{owner}/{}", item.id);
                    out.push(item)
                }
                out
            },
        )
    }
}
