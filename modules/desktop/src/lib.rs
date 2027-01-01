//! Trusted desktop UI for hosts and clients. Tray menus and notifications can
//! be used independently. Run the tray on the main thread (required by AppKit);
//! own `Notifications` on a synchronous worker, not a capture or async thread.
//! OS callbacks are untrusted UI input, never proof of operator authority.

/// Native status icons, menus, event loop and thread-safe update handle.
pub mod tray {
    pub use ldtray::{Error, Event, Icon, Menu, MenuId, MenuItem, Tray, TrayConfig, TrayHandle};
}

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};

#[cfg(target_os = "linux")]
#[path = "linux.rs"]
mod platform;
#[cfg(windows)]
#[path = "windows.rs"]
mod platform;
#[cfg(target_os = "macos")]
#[path = "macos.rs"]
mod platform;
#[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
#[path = "unsupported.rs"]
mod platform;
#[cfg(any(windows, test))]
mod toast;

pub type Error = Box<dyn std::error::Error + Send + Sync>;
type Result<T> = std::result::Result<T, Error>;
const MAX_PENDING: usize = 32;
const MAX_REPLY: usize = 1024;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Capabilities {
    pub actions: bool,
    pub text_input: bool,
}

#[derive(Clone, Copy)]
pub struct TextInput<'a> {
    pub placeholder: &'a str,
    pub submit: &'a str,
}

/// Provide a useful body even without actions, and a regular action as the
/// fallback for desktops without inline replies. Never request secrets.
#[derive(Clone, Copy, Default)]
pub struct Notification<'a> {
    pub title: &'a str,
    pub body: &'a str,
    /// Up to three buttons; returned by zero-based index.
    pub actions: &'a [&'a str],
    pub input: Option<TextInput<'a>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Id(u64);

#[derive(PartialEq, Eq)]
pub enum Response {
    Activated,
    Action(usize),
    Reply(String),
    Closed,
}

fn text(value: &str, limit: usize) -> bool {
    !value.trim().is_empty() && value.len() <= limit && !value.chars().any(char::is_control)
}

struct Pending {
    actions: usize,
    reply: bool,
}

impl Pending {
    fn prepare(note: &mut Notification<'_>, caps: Capabilities) -> Result<Self> {
        if !text(note.title, 256)
            || note.body.len() > 2048
            || note.body.chars().any(|c| c.is_control() && c != '\n')
            || note.actions.len() > 3
            || note.actions.iter().any(|label| !text(label, 128))
            || note
                .input
                .is_some_and(|i| !text(i.placeholder, 128) || !text(i.submit, 128))
        {
            return Err("invalid notification content".into());
        }
        if !caps.actions {
            note.actions = &[];
        }
        if !caps.text_input {
            note.input = None;
        }
        Ok(Self {
            actions: note.actions.len(),
            reply: note.input.is_some(),
        })
    }

    fn accepts(&self, response: &Response) -> bool {
        match response {
            Response::Activated | Response::Closed => true,
            Response::Action(index) => *index < self.actions,
            Response::Reply(value) => self.reply && text(value, MAX_REPLY),
        }
    }
}

pub struct Notifications {
    native: platform::Native,
    pending: BTreeMap<Id, Pending>,
}

impl Notifications {
    /// Open the signed-in user's notification service. On Windows `app_id` is
    /// the stable per-user AppUserModelID, on macOS the bundle owns identity.
    pub fn open(app_id: &str, name: &str) -> Result<Self> {
        if app_id.is_empty()
            || app_id.len() > 128
            || !app_id
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b".-_".contains(&c))
            || !text(name, 128)
        {
            return Err("invalid desktop application identity".into());
        }
        Ok(Self {
            native: platform::Native::open(app_id, name)?,
            pending: BTreeMap::new(),
        })
    }

    pub fn capabilities(&self) -> Capabilities {
        self.native.capabilities()
    }

    /// Success means submitted, not displayed (focus mode, OS policy, etc.).
    pub fn show(&mut self, mut note: Notification<'_>) -> Result<Id> {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let pending = Pending::prepare(&mut note, self.capabilities())?;
        if self.pending.len() >= MAX_PENDING {
            return Err("too many outstanding notifications".into());
        }
        let id = Id(NEXT.fetch_add(1, Ordering::Relaxed));
        self.native.show(id, note)?;
        self.pending.insert(id, pending);
        Ok(id)
    }

    /// At most one terminal event per notification. Ignore delayed callbacks,
    /// unsolicited input and actions that weren't actually offered.
    pub fn poll(&mut self) -> Option<(Id, Response)> {
        for _ in 0..MAX_PENDING {
            let (id, response) = self.native.poll()?;
            if self.pending.get(&id).is_some_and(|p| p.accepts(&response)) {
                self.close(id);
                return Some((id, response));
            }
        }
        None
    }

    /// Invalidate immediately and request removal from the OS.
    pub fn close(&mut self, id: Id) {
        if self.pending.remove(&id).is_some() {
            self.native.close(id);
        }
    }
}

impl Drop for Notifications {
    fn drop(&mut self) {
        for id in self.pending.keys() {
            self.native.close(*id);
        }
    }
}

/// Do not try to create desktop UI on the Windows service desktop.
#[cfg(windows)]
pub fn has_user_session() -> bool {
    let mut session = 0;
    // SAFETY: a valid output pointer for the current process's session ID.
    unsafe {
        windows::Win32::System::RemoteDesktop::ProcessIdToSessionId(
            std::process::id(),
            &mut session,
        )
        .is_ok()
            && session != 0
    }
}

/// Open a page on an already granted local HTTPS listener. Never pass a URL
/// through a command interpreter. The caller supplies the approved route.
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
pub fn open_local_page(address: std::net::SocketAddr, route: &str) -> Result<()> {
    if !address.ip().is_loopback()
        || !route.starts_with('/')
        || route.chars().any(|c| c.is_control() || c == '\\')
    {
        return Err("not a local console page".into());
    }
    let url = format!("https://{address}{route}");
    #[cfg(windows)]
    {
        use windows::{
            Win32::UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL},
            core::{HSTRING, w},
        };
        // SAFETY: strings are live and NUL-terminated for the synchronous call.
        let result = unsafe {
            ShellExecuteW(
                None,
                w!("open"),
                &HSTRING::from(url),
                None,
                None,
                SW_SHOWNORMAL,
            )
        };
        if result.0 as isize <= 32 {
            return Err("the desktop could not open the browser".into());
        }
    }
    #[cfg(unix)]
    {
        use std::process::{Command, Stdio};
        #[cfg(target_os = "linux")]
        let opener = "/usr/bin/xdg-open";
        #[cfg(target_os = "macos")]
        let opener = "/usr/bin/open";
        let mut child = Command::new(opener)
            .arg(url)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        std::thread::Builder::new()
            .name("desktop-open".into())
            .spawn(move || {
                let _ = child.wait();
            })?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn responses_require_an_offered_control_and_bounded_input() {
        for (actions, reply) in [(false, false), (true, false), (true, true)] {
            let mut note = Notification {
                title: "Test",
                body: "Message",
                actions: &["Open"],
                input: Some(TextInput {
                    placeholder: "Name",
                    submit: "Send",
                }),
            };
            let p = Pending::prepare(
                &mut note,
                Capabilities {
                    actions,
                    text_input: reply,
                },
            )
            .unwrap();
            assert_eq!(note.actions.len(), usize::from(actions));
            assert_eq!(note.input.is_some(), reply);
            assert_eq!(p.accepts(&Response::Action(0)), actions);
            assert!(!p.accepts(&Response::Action(1)));
            assert_eq!(p.accepts(&Response::Reply("café".into())), reply);
            for invalid in [" \t".into(), "a\0b".into(), "x".repeat(MAX_REPLY + 1)] {
                assert!(!p.accepts(&Response::Reply(invalid)));
            }
        }
    }

    #[test]
    fn reject_invalid_content_before_using_a_backend() {
        for mut note in [
            Notification {
                title: "\0",
                ..Default::default()
            },
            Notification {
                title: "Hello",
                actions: &["a", "b", "c", "d"],
                ..Default::default()
            },
            Notification {
                title: "Hello",
                input: Some(TextInput {
                    placeholder: "",
                    submit: "Send",
                }),
                ..Default::default()
            },
        ] {
            assert!(Pending::prepare(&mut note, Capabilities::default()).is_err());
        }
        assert!(Notifications::open("not\\an-id", "Test").is_err());
    }
}
