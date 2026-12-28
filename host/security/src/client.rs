//! Authorize the effect a client protocol returned against the original
//! host-bound route. Payload limits, device identity, resource grants and
//! the live session still have to be verified at the point of use.
use streaming_host_sdk::client::{Action, Target};

pub fn permits_action(target: &Target, action: &Action, frame_observer: bool) -> bool {
    use Target::*;
    match action {
        Action::Invalid | Action::Denied | Action::Unavailable | Action::Idle => true,
        _ if frame_observer => false,
        Action::Forward => matches!(target, Service { .. }),
        Action::Shortcut(_) => matches!(target, ConfiguredShortcut),
        Action::Adjust(value)
        | Action::AdjustAndRespond {
            adjustment: value, ..
        } => matches!(target, Adjust(kind) if *kind == value.kind()),
        Action::Cover(_) => matches!(target, Cover),
        Action::Emit { .. } => matches!(target, Handler | Packet { .. }),
        Action::Reply(_) => matches!(
            target,
            Handler | Availability | LiveStreams | Catalog { .. } | ShortcutNames
        ),
        Action::Respond(_) => matches!(
            target,
            Handler
                | Availability
                | LiveStreams
                | Catalog { .. }
                | ShortcutNames
                | Object { .. }
                | Library { .. }
                | Adjust(_)
        ),
        Action::Problem { .. } => matches!(
            target,
            Handler
                | Availability
                | LiveStreams
                | Catalog { .. }
                | Cover
                | Adjust(_)
                | Object { .. }
                | Library { .. }
        ),
        // Internal framing is never an actionable provider response.
        Action::Download { .. } | Action::PacketDownload { .. } => false,
    }
}
