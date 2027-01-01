//! freedesktop.org notifications, including Plasma's negotiated inline reply.
use super::*;
use futures_lite::{StreamExt, future::poll_once};
use std::{collections::HashMap, future::Future, time::Duration};
use tokio::runtime::Runtime;
use zbus::{Connection, Proxy, proxy::SignalStream, zvariant::Value};

const SERVICE: &str = "org.freedesktop.Notifications";
const PATH: &str = "/org/freedesktop/Notifications";

pub(super) struct Native {
    name: String,
    caps: Capabilities,
    active: HashMap<u32, Id>,
    signals: Option<SignalStream<'static>>,
    proxy: Proxy<'static>,
    rt: Runtime,
}

fn call<T>(rt: &Runtime, f: impl Future<Output = zbus::Result<T>>) -> Result<T> {
    Ok(rt.block_on(async { tokio::time::timeout(Duration::from_secs(2), f).await })??)
}

impl Native {
    pub fn open(_: &str, name: &str) -> Result<Self> {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let (proxy, signals, caps) = call(&rt, async {
            let bus = Connection::session().await?;
            // Bind both calls and signals to one unique owner. A replacement
            // daemon may allocate the same numeric IDs for another client.
            let hello = bus
                .call_method(Some(SERVICE), PATH, Some(SERVICE), "GetCapabilities", &())
                .await?;
            let flags: Vec<String> = hello.body().deserialize()?;
            let owner = hello
                .header()
                .sender()
                .ok_or(zbus::Error::MissingField)?
                .to_owned();
            let proxy = Proxy::new(&bus, owner, PATH, SERVICE).await?;
            let signals = proxy.receive_all_signals().await?;
            let actions = flags.iter().any(|s| s == "actions");
            Ok((
                proxy,
                signals,
                Capabilities {
                    actions,
                    text_input: actions && flags.iter().any(|s| s == "inline-reply"),
                },
            ))
        })?;
        Ok(Self {
            name: name.into(),
            caps,
            active: HashMap::new(),
            signals: Some(signals),
            proxy,
            rt,
        })
    }

    pub fn capabilities(&self) -> Capabilities {
        self.caps
    }

    pub fn show(&mut self, id: Id, note: Notification<'_>) -> Result<()> {
        let mut buttons = Vec::new();
        if self.caps.actions {
            buttons.extend(["default".to_string(), String::new()]);
        }
        for (index, label) in note.actions.iter().enumerate() {
            buttons.extend([index.to_string(), label.to_string()]);
        }
        let mut hints = HashMap::new();
        if let Some(input) = note.input {
            buttons.extend(["inline-reply".into(), input.submit.to_string()]);
            hints.insert(
                "x-kde-reply-placeholder-text",
                Value::from(input.placeholder),
            );
            hints.insert("x-kde-reply-submit-button-text", Value::from(input.submit));
        }
        let body = note
            .body
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;");
        let number: u32 = call(
            &self.rt,
            self.proxy.call(
                "Notify",
                &(
                    &self.name, 0u32, "", note.title, body, buttons, hints, -1i32,
                ),
            ),
        )?;
        self.active.insert(number, id);
        Ok(())
    }

    pub fn poll(&mut self) -> Option<(Id, Response)> {
        // Progress the private session bus without blocking on the next signal.
        self.rt.block_on(async {
            tokio::task::yield_now().await;
            for _ in 0..MAX_PENDING {
                let msg = poll_once(self.signals.as_mut()?.next()).await??;
                let header = msg.header();
                let body = msg.body();
                let Some((number, response)) = (match header.member()?.as_str() {
                    "ActionInvoked" => {
                        body.deserialize::<(u32, &str)>().ok().and_then(|(n, key)| {
                            Some((
                                n,
                                if key == "default" {
                                    Response::Activated
                                } else {
                                    Response::Action(key.parse().ok()?)
                                },
                            ))
                        })
                    }
                    "NotificationReplied" => body
                        .deserialize::<(u32, &str)>()
                        .ok()
                        .filter(|(_, text)| text.len() <= MAX_REPLY)
                        .map(|(n, text)| (n, Response::Reply(text.into()))),
                    "NotificationClosed" => body
                        .deserialize::<(u32, u32)>()
                        .ok()
                        .map(|(n, _)| (n, Response::Closed)),
                    _ => None,
                }) else {
                    continue;
                };
                if let Some(&id) = self.active.get(&number) {
                    if response == Response::Closed {
                        self.active.remove(&number);
                    }
                    return Some((id, response));
                }
            }
            None
        })
    }

    pub fn close(&mut self, id: Id) {
        if let Some(number) = self
            .active
            .iter()
            .find_map(|(n, i)| (*i == id).then_some(*n))
        {
            self.active.remove(&number);
            // Never wait on a reply per notification during shutdown.
            let _ = self.rt.block_on(async {
                tokio::time::timeout(
                    Duration::from_millis(50),
                    self.proxy.call_noreply("CloseNotification", &(number,)),
                )
                .await
            });
        }
    }
}

impl Drop for Native {
    fn drop(&mut self) {
        // zbus queues RemoveMatch on the current executor at stream drop.
        let _guard = self.rt.enter();
        drop(self.signals.take());
    }
}
