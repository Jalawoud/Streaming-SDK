//! Typed session-hooks/1 ABI. A fresh instance and queues per connection.
use super::*;
use std::sync::mpsc::SyncSender;

pub(crate) use streaming_client_plugins::native::hooks::{
    Arrival, Clock, Counters, Decoded, Presentation,
};
use streaming_client_plugins::native::hooks::{Callbacks, Proposal};

#[derive(Clone)]
pub(crate) enum Event {
    Presentation(Presentation),
    Block([u32; 8]),
    Arrival(Arrival, Vec<u8>),
    Decoded(Decoded),
    Clock(Clock),
    Message(u16, Vec<u8>),
    Sent(u32, bool),
}
pub(crate) struct Send {
    pub tag: u32,
    pub kind: u32,
    pub body: Vec<u8>,
}

#[cfg(any(target_os = "linux", windows))]
impl Instance<Stream> {
    pub(crate) fn open_control(selection: Selection) -> Result<Self> {
        if selection.provider.control_peer.is_none() {
            return Err("expected a dedicated control hook".into());
        }
        let hook =
            Factory::<Stream>::prepare(Slot::SessionHooks, selection)?.open(Open::default())?;
        if hook.cb().poll.is_none() || hook.cb().result.is_none() {
            return Err("control hook requires poll and result".into());
        }
        Ok(hook)
    }

    /// Identity is obtained from the host's pinned activation. A native
    /// library or linked callback has no isolated snapshot to authenticate.
    pub(crate) fn control_identity(&self) -> Option<streaming_plugin_groups::MessageIdentity> {
        let module = self.module();
        Some(streaming_plugin_groups::MessageIdentity {
            id: module.id.clone(),
            contract: module.contract.clone(),
            release: module.binding_version().map(str::to_owned),
            image_sha256: super::external::image_digest(module)?,
            activation: authority::generation(),
        })
    }

    /// A dedicated hook never enters the ordinary message, viewer or
    /// authenticated host request handlers. Fail unsupported kinds locally.
    pub(crate) fn control_poll(&mut self, now: u64, buf: &mut [u8; 8192]) -> Option<(u32, usize)> {
        let poll = self.cb().poll?;
        let mut out = Proposal::default();
        // SAFETY: The callback borrows only the supplied fixed-size buffer.
        let kind = unsafe {
            poll(
                self.raw().as_ptr(),
                now,
                &mut out,
                buf.as_mut_ptr(),
                buf.len() as u32,
            )
        };
        if kind == 0 {
            return None;
        }
        if kind == 4 && out.message == 0 && (1..=8192).contains(&out.length) {
            return Some((out.tag, out.length as usize));
        }
        self.result(out.tag, false, &[]);
        None
    }
}

impl Instance<Stream> {
    #[cfg(all(test, any(target_os = "linux", all(windows, target_env = "gnu"))))]
    pub(crate) fn isolated_fixture(
        selection: Selection,
        mode: Mode,
        profile: Profile,
    ) -> Result<Self> {
        // SAFETY: force the real isolated adapter in the unit-test build.
        let factory =
            unsafe { abi::Factory::prepare_with(Slot::SessionHooks, selection, Some(isolated))? };
        assert!(super::external::image_digest(factory.module()).is_some());
        Factory::<Stream>(factory, PhantomData).open(video_open(mode, profile))
    }

    pub fn start(selection: Selection, mode: Mode, profile: Profile) -> Result<Self> {
        Factory::<Stream>::prepare(Slot::SessionHooks, selection)?.open(video_open(mode, profile))
    }
    fn cb(&self) -> Callbacks {
        self.module().extensions.hooks.unwrap().cb
    }
    pub fn can_prepare(&self) -> bool {
        self.module()
            .extensions
            .hooks
            .unwrap()
            .facts
            .prepare
            .is_some()
    }
    pub fn prepare(&mut self, reply: &[u8]) -> i32 {
        let f = self
            .module()
            .extensions
            .hooks
            .unwrap()
            .facts
            .prepare
            .unwrap();
        unsafe { f(self.raw().as_ptr(), reply.as_ptr(), reply.len()) }
    }
    pub fn counters(&mut self, snapshot: impl FnOnce() -> Counters) {
        if let Some(f) = self.module().extensions.hooks.unwrap().facts.counters {
            unsafe { f(self.raw().as_ptr(), &snapshot()) }
        }
    }
    pub fn connected(&mut self, context: &[u8]) {
        if let Some(f) = self.cb().connected {
            unsafe { f(self.raw().as_ptr(), context.as_ptr(), context.len()) }
        }
    }
    pub fn viewer_scope(
        &self,
        viewer: std::sync::Arc<crate::viewer::Viewer>,
        plan: &streaming_client_plugins::negotiation::Plan,
    ) -> crate::viewer::Scope {
        #[cfg(any(target_os = "linux", windows, target_os = "macos"))]
        let digest = super::external::image_digest(self.module());
        #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
        let digest = None;
        #[cfg(any(target_os = "linux", windows, target_os = "macos"))]
        let automatic_playback =
            super::external::private_session_hooks(self.module()) && plan.automatic_playback();
        #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
        let automatic_playback = false;
        crate::viewer::Scope::new(
            viewer,
            self.module().id.clone(),
            digest,
            plan.viewer.clone(),
            plan.viewer_fields.clone(),
            self.module().activation_guard(),
        )
        .with_surface(plan.viewer_surface.clone())
        .with_automatic_playback(automatic_playback)
    }

    pub fn active(&self) -> bool {
        if !self.module().allows("open") {
            return false;
        }
        #[cfg(any(target_os = "linux", windows, target_os = "macos"))]
        return super::external::current_activation(self.module());
        #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
        true
    }

    pub fn result(&mut self, tag: u32, ok: bool, body: &[u8]) {
        if let Some(f) = self.cb().result {
            unsafe {
                f(
                    self.raw().as_ptr(),
                    tag,
                    ok.into(),
                    body.as_ptr(),
                    body.len(),
                )
            }
        }
    }
    pub fn gap(&mut self, count: u64) {
        if count > 0
            && let Some(f) = self.cb().gap
        {
            unsafe { f(self.raw().as_ptr(), count) }
        }
    }
    pub fn dispatch(&mut self, event: Event) {
        let c = self.raw().as_ptr();
        let cb = self.cb();
        // SAFETY: all referenced values live through their synchronous callbacks.
        unsafe {
            match event {
                Event::Block(v) => {
                    if let Some(f) = cb.block {
                        f(c, &v)
                    }
                }
                Event::Arrival(v, data) => {
                    if let Some(f) = cb.arrival {
                        f(
                            c,
                            &v,
                            if data.is_empty() || data.len() != v.bytes as usize {
                                ptr::null()
                            } else {
                                data.as_ptr()
                            },
                        )
                    }
                }
                Event::Decoded(v) => {
                    if let Some(f) = cb.decoded {
                        f(c, &v)
                    }
                }
                Event::Presentation(v) => {
                    if (v.kind < 3 || self.module().extensions.hooks.unwrap().extended)
                        && let Some(f) = cb.presentation
                    {
                        f(c, &v)
                    }
                }
                Event::Clock(v) => {
                    if let Some(f) = cb.clock {
                        f(c, &v)
                    }
                }
                Event::Message(id, data) => {
                    if let Some(f) = cb.message {
                        f(c, id.into(), data.as_ptr(), data.len())
                    }
                }
                Event::Sent(tag, ok) => self.result(tag, ok, &[]),
            }
        }
    }
    pub fn poll(
        &mut self,
        now: u64,
        buf: &mut [u8],
        tx: &SyncSender<Send>,
        permit: impl FnOnce(u32, usize) -> bool,
        call: impl FnOnce(&[u8]) -> Result<Vec<u8>>,
        viewer: impl FnOnce(u32, &[u8]) -> Result<Option<Vec<u8>>>,
    ) {
        let Some(f) = self.cb().poll else { return };
        let mut out = Proposal::default();
        let kind = unsafe {
            f(
                self.raw().as_ptr(),
                now,
                &mut out,
                buf.as_mut_ptr(),
                buf.len() as u32,
            )
        };
        if kind == 0 {
            return;
        }
        if let Some(data) = buf.get(..out.length as usize) {
            match kind {
                1 if data.len() <= 65500 && permit(out.message, data.len()) => {
                    if tx
                        .try_send(Send {
                            tag: out.tag,
                            kind: out.message,
                            body: data.to_vec(),
                        })
                        .is_ok()
                    {
                        return;
                    }
                }
                3 if out.message == 0 => {
                    if let Ok(reply) = viewer(out.tag, data) {
                        if let Some(body) = reply {
                            self.result(out.tag, true, &body);
                        }
                        return;
                    }
                }
                2 => {
                    if let Ok(reply) = call(data) {
                        self.result(out.tag, true, &reply);
                        return;
                    }
                }
                _ => (),
            }
        }
        self.result(out.tag, false, &[]);
    }
}
