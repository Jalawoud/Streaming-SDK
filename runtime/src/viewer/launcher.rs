//! This pipe is owned by the paired launcher and its single playback child.
//! Worker stdio belongs to its own supervisor. Authorizations are never
//! accepted through plugin payloads. EOF still means local disconnect.
use super::*;
use std::{
    io::{BufRead, Read},
    sync::{OnceLock, atomic::AtomicBool, mpsc},
};

static CURRENT: OnceLock<Arc<Launcher>> = OnceLock::new();
const EXPIRY: Duration = Duration::from_secs(30);

pub(super) fn current() -> Option<Arc<Launcher>> {
    CURRENT.get().cloned()
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Response {
    Allow,
    AllowFocusedMenu(MenuFocus),
    #[cfg(all(sdl_controllers, any(target_os = "linux", windows)))]
    AllowPanelKeys {
        companion: bool,
    },
    Deny,
    Applied,
    User(controls::Selection),
    Reconnect,
}

struct Slot {
    ticket: u64,
    reply: mpsc::SyncSender<Response>,
}

#[derive(Default)]
pub(super) struct Launcher {
    next: AtomicU64,
    nonce: OnceLock<String>,
    controls: AtomicBool,
    pub(super) revoked: Arc<AtomicBool>,
    slot: Mutex<Option<Slot>>,
    #[cfg(test)]
    lines: Mutex<Vec<String>>,
}

impl Launcher {
    pub(super) fn active(&self) -> bool {
        self.nonce.get().is_some() && !self.revoked.load(Ordering::Acquire)
    }

    fn send(&self, op: &str, body: &str) {
        if let Some(nonce) = self.nonce.get() {
            let line = format!("ui-viewer-{op} {nonce} {body}");
            #[cfg(test)]
            self.lines.lock().unwrap().push(line.clone());
            println!("{line}");
        }
    }

    pub(super) fn has_controls(&self) -> bool {
        self.active() && self.controls.load(Ordering::Acquire)
    }

    fn reserve(self: &Arc<Self>) -> Result<Question> {
        let mut slot = self.slot.lock().map_err(|_| "viewer unavailable")?;
        if !self.active() || slot.is_some() {
            return Err("viewer busy".into());
        }
        let ticket = self.next.fetch_add(1, Ordering::Relaxed) + 1;
        let (reply, answer) = mpsc::sync_channel(1);
        *slot = Some(Slot { ticket, reply });
        Ok(Question {
            owner: self.clone(),
            ticket,
            answer,
            at: Instant::now(),
            committing: false,
            menu_focus: None,
        })
    }

    // Only the local controls thread may wait for an answer. Selections
    // cannot satisfy a plugin request, and an "allow" cannot select a row.
    pub(super) fn choose(self: &Arc<Self>, mut menu: Value) -> Option<controls::Selection> {
        if !self.has_controls() {
            return None;
        }
        let question = self.reserve().ok()?;
        menu["ticket"] = Value::String(question.ticket.to_string());
        let body = menu.to_string();
        if body.len() > 4000 {
            return None;
        }
        self.send("controls", &body);
        match question.answer.recv_timeout(EXPIRY) {
            Ok(Response::Reconnect) if question.at.elapsed() < EXPIRY && self.active() => {
                // The launcher owns the game and its saved timing profile.
                // As with hook proposals, only commit on the original pipe.
                self.send("commit", &question.ticket.to_string());
                let _ = question
                    .answer
                    .recv_timeout(EXPIRY.saturating_sub(question.at.elapsed()));
                None
            }
            Ok(Response::User(selection)) if question.at.elapsed() < EXPIRY && self.active() => {
                Some(selection)
            }
            _ => None,
        }
    }

    pub(super) fn ask(
        self: &Arc<Self>,
        id: &str,
        digest: Option<&str>,
        proposal: Value,
    ) -> Result<Question> {
        let mut question = self.reserve()?;
        let ticket = question.ticket;
        // Offer a local input policy outside the plugin's requested scopes.
        // Older launchers can authorize navigation as before. Their ordinary
        // "allow" must never authorize suppression of other game controls.
        let offer = proposal["op"] == "access"
            && proposal["scopes"].as_array().is_some_and(|s| {
                s.iter().any(|v| v == "navigation.menu")
                    && !s
                        .iter()
                        .any(|v| v == "navigation.capture" || v == "navigation.buttons")
            });
        let mut body =
            json!({"ticket":ticket.to_string(),"id":id,"digest":digest,"proposal":proposal});
        if offer {
            body["protect_gamepad"] = Value::Bool(true);
            body["shared_navigation"] = Value::Bool(true);
        }
        self.send("ask", &body.to_string());
        question.menu_focus = offer.then_some(MenuFocus::Actions);
        Ok(question)
    }

    #[cfg(all(sdl_controllers, any(target_os = "linux", windows)))]
    pub(super) fn ask_panel_keys(
        self: &Arc<Self>,
        binding: &navigation::keyboard::Binding,
    ) -> Option<Question> {
        let question = self.reserve().ok()?;
        let mut body = json!({"ticket":question.ticket.to_string(),
            "id":format!("core.desktop-input{}",binding.suffix),
            "digest":hex::encode(binding.image),"panel_shortcut":binding.shortcut.name(),
            "proposal":{"op":"access","scopes":["navigation.menu"]}});
        if binding.companion {
            body["additional_controllers"] = Value::Bool(true);
        }
        self.send("ask", &body.to_string());
        Some(question)
    }

    pub(super) fn receive(&self, line: &str) -> bool {
        let Some(body) = line.strip_prefix("viewer ") else {
            return false;
        };
        if body == "revoke" {
            self.revoke();
            return true;
        }
        if let Some(nonce) = body.strip_prefix("hello ") {
            return nonce.len() == 32
                && nonce.bytes().all(|b| b.is_ascii_hexdigit())
                && self.nonce.set(nonce.to_owned()).is_ok();
        }
        if let Some(nonce) = body.strip_prefix("controls ") {
            if !self.active() || self.nonce.get().is_none_or(|n| n != nonce) {
                return false;
            }
            self.controls.store(true, Ordering::Release);
            return true;
        }
        let Some((ticket, command)) = body.split_once(' ') else {
            return false;
        };
        let Ok(ticket) = ticket.parse::<u64>() else {
            return false;
        };
        let reply = match command {
            "allow" => Response::Allow,
            #[cfg(all(sdl_controllers, any(target_os = "linux", windows)))]
            "allow-panel-keys" => Response::AllowPanelKeys { companion: false },
            #[cfg(all(sdl_controllers, any(target_os = "linux", windows)))]
            "allow-panel-shortcut" => Response::AllowPanelKeys { companion: true },
            "allow-focus" => Response::AllowFocusedMenu(MenuFocus::PlayerOne),
            "allow-controllers" => Response::AllowFocusedMenu(MenuFocus::All),
            "deny" => Response::Deny,
            "applied" => Response::Applied,
            "reconnect" if self.has_controls() => Response::Reconnect,
            other if self.has_controls() => match controls::Selection::parse(other) {
                Some(selection) => Response::User(selection),
                None => return false,
            },
            _ => return false,
        };
        if let Ok(guard) = self.slot.lock()
            && let Some(slot) = guard.as_ref().filter(|s| s.ticket == ticket)
        {
            let _ = slot.reply.try_send(reply);
        }
        true // Ignore an answer arriving after cancellation or timeout.
    }

    fn revoke(&self) {
        self.revoked.store(true, Ordering::Release);
        if let Ok(mut slot) = self.slot.lock() {
            slot.take();
        }
    }
}

pub(super) struct Question {
    owner: Arc<Launcher>,
    ticket: u64,
    answer: mpsc::Receiver<Response>,
    at: Instant,
    committing: bool,
    menu_focus: Option<MenuFocus>,
}

impl Question {
    #[cfg(all(sdl_controllers, any(target_os = "linux", windows)))]
    pub(super) fn panel_keys(&self, companion: bool) -> Option<bool> {
        if self.at.elapsed() >= EXPIRY || !self.owner.active() {
            return Some(false);
        }
        match self.answer.try_recv() {
            Ok(Response::AllowPanelKeys { companion: grant }) => Some(companion == grant),
            Err(mpsc::TryRecvError::Empty) => None,
            _ => Some(false),
        }
    }

    pub(super) fn menu_focus(&self) -> Option<MenuFocus> {
        self.menu_focus
    }

    pub(super) fn poll(&mut self, access: bool) -> Option<bool> {
        if self.at.elapsed() >= EXPIRY || !self.owner.active() {
            return Some(false);
        }
        match self.answer.try_recv() {
            Ok(Response::AllowFocusedMenu(focus))
                if access && !self.committing && self.menu_focus.is_some() =>
            {
                self.menu_focus = Some(focus);
                Some(true)
            }
            Ok(Response::Allow) if !self.committing && access => Some(true),
            Ok(Response::Allow) if !self.committing => {
                self.committing = true;
                self.owner.send("commit", &self.ticket.to_string());
                None
            }
            Ok(Response::Applied) if self.committing => Some(true),
            Err(mpsc::TryRecvError::Empty) => None,
            _ => Some(false),
        }
    }
}

impl Drop for Question {
    fn drop(&mut self) {
        if let Ok(mut slot) = self.owner.slot.lock()
            && slot.as_ref().is_some_and(|s| s.ticket == self.ticket)
        {
            slot.take();
        }
    }
}

pub(crate) fn listen(stop: Arc<AtomicBool>) -> Result<()> {
    let owner = Arc::new(Launcher::default());
    CURRENT
        .set(owner.clone())
        .map_err(|_| "launcher already connected")?;
    std::thread::Builder::new()
        .name("launcher-lifetime".into())
        .spawn(move || {
            let mut input = std::io::stdin().lock();
            println!("ui-viewer-ready");
            println!("ui-viewer-controls-ready");
            loop {
                let mut line = String::new();
                if !matches!(input.by_ref().take(64).read_line(&mut line), Ok(1..=63))
                    || !line
                        .strip_suffix('\n')
                        .is_some_and(|s| owner.receive(s.trim_end_matches('\r')))
                {
                    break;
                }
            }
            owner.revoke();
            stop.store(true, Ordering::Release);
        })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    const NONCE: &str = "0123456789abcdef0123456789abcdef";

    #[test]
    fn launcher_must_support_controls_and_a_selection_cannot_approve_a_hook() {
        let owner = Arc::new(Launcher::default());
        assert!(owner.receive(&format!("viewer hello {NONCE}")));
        assert!(!owner.receive("viewer controls invalid"));
        assert!(!owner.receive("viewer 1 guide"));
        assert!(owner.choose(json!({})).is_none());
        assert!(owner.receive(&format!("viewer controls {NONCE}")));
        let mut access = owner
            .ask("core.session-hooks.demo", None, json!({"op":"access"}))
            .unwrap();
        assert!(owner.receive("viewer 1 guide"));
        assert_eq!(access.poll(true), Some(false));
        drop(access);
        for invalid in [
            "field 0 1",
            "field 17 0",
            "field 1 -1",
            "field 5 65536",
            "guide 9",
        ] {
            assert!(!owner.receive(&format!("viewer 2 {invalid}")));
        }
        owner.revoke();
        assert!(!owner.has_controls());
    }

    #[test]
    fn control_reply_is_one_shot_and_never_uses_an_access_receipt() {
        let owner = Arc::new(Launcher::default());
        assert!(owner.receive(&format!("viewer hello {NONCE}")));
        assert!(owner.receive(&format!("viewer controls {NONCE}")));
        for (i, command) in [
            "allow",
            "allow-focus",
            "field 3 40",
            "deny",
            "guide",
            "allow-controllers",
        ]
        .iter()
        .enumerate()
        {
            owner.lines.lock().unwrap().clear();
            let selected = std::thread::scope(|scope| {
                let picker = scope.spawn(|| owner.choose(json!({"fields":[]})));
                let start = Instant::now();
                while owner.lines.lock().unwrap().is_empty() {
                    assert!(start.elapsed() < Duration::from_secs(2));
                    std::thread::yield_now();
                }
                assert!(owner.receive("viewer 0 mouse-on"));
                assert!(owner.receive(&format!("viewer {} {command}", i + 1)));
                picker.join().unwrap()
            });
            assert_eq!(
                selected,
                match i {
                    2 => Some(controls::Selection::Field(3, 40)),
                    4 => Some(controls::Selection::Pad(controls::PadAction::Guide)),
                    _ => None,
                }
            );
        }
    }
}

#[cfg(all(test, any(target_os = "linux", all(windows, target_env = "gnu"))))]
impl Viewer {
    pub(crate) fn test_reviewable() -> Arc<Self> {
        let launcher = Arc::new(Launcher::default());
        assert!(launcher.receive("viewer hello 0123456789abcdef0123456789abcdef"));
        Arc::new(Self {
            test_launcher: Some(launcher),
            ..Self::default()
        })
    }

    pub(crate) fn test_confirm_video(&self, id: &str) {
        let launcher = self.test_launcher.as_ref().unwrap();
        let start = Instant::now();
        loop {
            if let Some(line) = launcher.lines.lock().unwrap().pop() {
                let request: Value =
                    serde_json::from_str(line.splitn(3, ' ').nth(2).unwrap()).unwrap();
                assert_eq!(request["id"], id);
                assert_eq!(request["proposal"], json!({"op":"confirm-video-transfer"}));
                assert!(launcher.receive(&format!(
                    "viewer {} allow",
                    request["ticket"].as_str().unwrap()
                )));
                return;
            }
            assert!(
                start.elapsed() < Duration::from_secs(3),
                "no video confirmation"
            );
            std::thread::sleep(Duration::from_millis(2));
        }
    }
}
