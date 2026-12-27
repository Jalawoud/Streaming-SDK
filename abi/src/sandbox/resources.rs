//! Configure only host-selected resources and preserve the SDK's final
//! platform, device, account, and per-operation checks.
use super::*;
use ::sandbox::Sandbox;
use host::{
    lifecycle::ResourceReuse,
    logging::{Diagnostic, Logger},
};
use serde::Serialize;
#[cfg(target_os = "linux")]
use std::path::{Path, PathBuf};
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
};

#[derive(Default, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Reuse {
    #[default]
    Independent,
    Shared(String),
    AfterRelease(String),
}

impl Reuse {
    pub(super) fn select(&self) -> Result<ResourceReuse> {
        let valid = |key: &str| {
            !key.trim().is_empty() && key.len() <= 256 && !key.chars().any(char::is_control)
        };
        Ok(match self {
            Self::Independent => ResourceReuse::Independent,
            Self::Shared(key) if valid(key) => ResourceReuse::Shared(key.clone()),
            Self::AfterRelease(key) if valid(key) => ResourceReuse::AfterRelease(key.clone()),
            _ => return Err(Error::invalid("invalid resource key")),
        })
    }
}

#[cfg(target_os = "linux")]
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Channel {
    pub timeout_ms: u32,
}

#[cfg(target_os = "linux")]
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Processor {
    pub render_node: PathBuf,
    pub format: host::frame_processor::Format,
    pub timeout_ms: u32,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub(super) struct Resources {
    #[cfg(target_os = "linux")]
    pub network: Vec<::sandbox::peers::PeerGrant>,
    #[cfg(target_os = "linux")]
    pub gpu: Option<PathBuf>,
    #[cfg(target_os = "linux")]
    pub encoder: Option<::sandbox::EncoderDevice>,
    #[cfg(target_os = "linux")]
    pub encoder_channel: Option<Channel>,
    #[cfg(target_os = "linux")]
    pub processor: Option<Processor>,
    pub stdio_settings: bool,
    pub observer_error_replies: bool,
    pub file_check: bool,
}

#[cfg(target_os = "linux")]
fn render_node(path: &Path) -> Result<()> {
    let valid = path
        .to_str()
        .and_then(|p| p.strip_prefix("/dev/dri/renderD"))
        .is_some_and(|n| {
            n.bytes().all(|b| b.is_ascii_digit())
                && n.parse::<u32>().is_ok_and(|minor| minor >= 128)
        });
    if !valid {
        return Err(Error::invalid("expected a DRM render node under /dev/dri"));
    }
    Ok(())
}

impl Resources {
    pub(super) fn validate(&self, scoped: bool, files: bool) -> Result<()> {
        if scoped && (!self.operations().is_empty() || self.file_check) {
            return Err(Error::invalid(
                "scoped RPC requires caller-checked resources",
            ));
        }
        if self.file_check && !files {
            return Err(Error::invalid("file check requested without pinned files"));
        }
        #[cfg(target_os = "linux")]
        {
            ::sandbox::peers::PeerGrant::operations(&self.network).map_err(Error::invalid)?;
            if let Some(node) = self.gpu.as_deref() {
                render_node(node)?;
            }
            if let Some(device) = &self.encoder {
                if !device.render_node.as_os_str().is_empty() {
                    render_node(&device.render_node)?;
                    if self.gpu.is_some() {
                        return Err(Error::invalid("select one GPU binding"));
                    }
                }
                if device.libraries.iter().any(|p| {
                    p.as_os_str().is_empty()
                        || p.to_str().is_none_or(|s| s.chars().any(char::is_control))
                }) {
                    return Err(Error::invalid("expected installed encoder libraries"));
                }
            }
            if let Some(processor) = &self.processor {
                render_node(&processor.render_node)?;
                processor.format.validate().map_err(Error::invalid)?;
                if self.gpu.is_some()
                    || self.encoder.is_some()
                    || self.encoder_channel.is_some()
                    || processor.timeout_ms == 0
                {
                    return Err(Error::invalid("invalid or conflicting processor binding"));
                }
            }
            if self
                .encoder_channel
                .as_ref()
                .is_some_and(|c| c.timeout_ms == 0)
            {
                return Err(Error::invalid("positive encoder timeout required"));
            }
        }
        Ok(())
    }

    pub(super) fn operations(&self) -> Vec<Operation> {
        let mut ops = Vec::new();
        let mut require = |name: &str| {
            ops.push(Operation {
                interface: WORKER_INTERFACE.into(),
                major: WORKER_MAJOR,
                operation: name.into(),
            })
        };
        if self.stdio_settings {
            require("settings");
        }
        if self.observer_error_replies {
            require("observe");
        }
        #[cfg(target_os = "linux")]
        {
            if !self.network.is_empty() {
                require("network");
            }
            if self.gpu.is_some() {
                require("gpu");
            }
            if self.encoder.is_some() || self.encoder_channel.is_some() {
                require("encoder");
            }
            if self.processor.is_some() {
                require(host::frame_processor::OPERATION);
            }
        }
        ops
    }

    pub(super) fn check(&self, approval: &Supervisor) -> Result<()> {
        for op in self.operations() {
            if !approval.allows_worker(&op.operation) {
                return Err(Error::failed(format!(
                    "missing worker grant for {}",
                    op.operation
                )));
            }
        }
        Ok(())
    }

    pub(super) fn configure<'a>(
        &'a self,
        launch: &mut Sandbox<'a, Supervisor>,
        peer: &Peer,
        approval: &Supervisor,
    ) -> Result<()> {
        launch.resources.stdio_settings = self.stdio_settings;
        launch.resources.observer_error_replies = self.observer_error_replies;
        if self.file_check {
            if launch.resources.scoped_calls {
                return Err(Error::invalid("cannot replace the scoped file authorizer"));
            }
            let peer = peer.clone();
            let approval = approval.clone();
            let files = launch
                .resources
                .files
                .take()
                .ok_or_else(|| Error::invalid("missing file bindings"))?;
            launch.resources.files = Some(files.with_authorizer(move |op| {
                let request = json(json!({"activation":approval.status(),"operation":op}));
                approval.active()
                    && request
                        .and_then(|bytes| peer.invoke("sandbox.file_check", &bytes))
                        .and_then(|reply| parse::<bool>(&reply))
                        .is_ok_and(|v| v)
                    && approval.active()
            }));
        }
        #[cfg(target_os = "linux")]
        {
            launch.resources.gpu = self.gpu.as_deref();
            launch.resources.encoder = self.encoder.as_ref();
            launch.resources.processor = self.processor.as_ref().map(|p| p.render_node.as_path());
        }
        Ok(())
    }
}

#[derive(Default)]
struct Queue {
    entries: VecDeque<Diagnostic>,
    dropped: u64,
}

#[derive(Default, Clone)]
pub(super) struct Log(Arc<Mutex<Queue>>);

impl Log {
    pub(super) fn logger(&self, owner: &str) -> Logger {
        let sink = self.clone();
        Logger::with_diagnostics(move |record| {
            let mut queue = sink.0.lock().unwrap_or_else(|e| e.into_inner());
            if queue.entries.len() == 256 {
                queue.entries.pop_front();
                queue.dropped = queue.dropped.saturating_add(1);
            }
            queue.entries.push_back(record.clone());
            Ok(())
        })
        .with_owner(owner)
    }
    pub(super) fn drain(&self) -> Result<Vec<u8>> {
        let mut queue = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let result = json(json!({"entries":queue.entries, "dropped":queue.dropped}))?;
        *queue = Queue::default();
        Ok(result)
    }
}
