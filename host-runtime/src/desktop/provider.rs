//! Bundled operator policy. The host gives this callback observations, never
//! the pairing store, a browser command line, or service handles.
use super::*;
use streaming_desktop::TextInput;

pub fn bundled(now: &Snapshot, previous: Option<&Snapshot>) -> View {
    let app = now.session.application.as_deref().unwrap_or("Desktop");
    let app: String = app.chars().filter(|c| !c.is_control()).take(64).collect();
    let (status, color) = if now.session.active_sessions > 0 {
        (format!("Streaming · {app}"), [40, 179, 120])
    } else if now.session.paused() {
        (format!("Paused · {app}"), [232, 155, 38])
    } else {
        ("Ready".to_owned(), [62, 124, 235])
    };
    let title = format!("{} — {status}", now.name);
    let mut menu = vec![
        (Command::Open, format!("Open {}", now.name)),
        (Command::Pair, "Pair a client…".into()),
        (Command::Library, "Manage applications…".into()),
        (
            Command::Check,
            if now.updates > 0 {
                format!("Review updates ({})…", now.updates)
            } else {
                "Check for updates…".into()
            },
        ),
        (
            Command::Mute,
            if now.muted {
                "Enable notifications"
            } else {
                "Mute notifications"
            }
            .into(),
        ),
        (Command::Restart, "Restart host…".into()),
    ];
    if !now.supervised {
        menu.push((Command::Quit, format!("Quit {}…", now.name)));
    }
    menu.push((Command::Hide, "Exit tray only".into()));

    let mut notices = Vec::new();
    if let Some(old) = previous
        && old.session != now.session
    {
        let body = match (&old.session.application, &now.session.application) {
            (Some(_), None) => "Streaming stopped. The host is ready.".to_owned(),
            _ => status.clone(),
        };
        notices.push(Notice {
            title: now.name.into(),
            body,
            page: Page::Home,
            button: "Open console",
            input: None,
        });
    }
    if now.updates > 0 && previous.is_none_or(|old| old.updates != now.updates) {
        notices.push(Notice {
            title: format!("{} updates available", now.name),
            body: "Review signed module updates in the console.".into(),
            page: Page::Updates,
            button: "Review",
            input: None,
        });
    }
    if let Some((ticket, peer)) = now.request
        && previous.and_then(|old| old.request) != now.request
    {
        notices.push(Notice {
            title: format!("{} pairing request", now.name),
            body: format!("Request from {peer}. Enter the PIN only in the local console."),
            page: Page::Pair(ticket),
            button: "Open pairing",
            input: Some(TextInput {
                placeholder: "Device name (not PIN)",
                submit: "Continue in console",
            }),
        });
    }
    View {
        title,
        icon: icon(color, now.session.paused()),
        menu,
        notices,
    }
}

// High-contrast play/pause glyphs stay legible in a 16-point menu bar.
fn icon(color: [u8; 3], paused: bool) -> Icon {
    let mut rgba = Vec::with_capacity(16 * 16 * 4);
    for y in 0i32..16 {
        for x in 0i32..16 {
            let dy = (2 * y - 15).abs();
            let white = if paused {
                matches!(x, 5 | 6 | 9 | 10) && dy < 8
            } else {
                x >= 6 && x + dy / 2 <= 10 && dy < 10
            };
            rgba.extend_from_slice(if white { &[255; 3] } else { &color });
            rgba.push(if (2 * x - 15).pow(2) + dy.pow(2) < 245 {
                255
            } else {
                0
            });
        }
    }
    Icon::from_rgba(16, 16, rgba).expect("fixed RGBA geometry")
}
