//! Operator-selected CPU hooks. Only the authenticated PLAY selects a source.
//! Registration neither changes capture preference nor maps a native surface.
use super::{Bindings, Bound, Pairing};
use crate::Error;
use std::{
    path::Path,
    sync::{Arc, atomic::Ordering},
    time::Duration,
};
use streaming_host_module_state::{
    ConfiguredPackage, Database, VerifiedModule,
    interfaces::{
        WorkerAccount,
        cpu_processor::{Access, Config, Source},
    },
    read_regular_file,
};
use streaming_host_sdk::{
    cpu_processor::Format,
    encoder::{EncoderHooks, FrameKind, PixelFormat},
    lifecycle::ProviderContext,
    session::ColorMatrix,
};

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Selection {
    client: String,
    seat: String,
    app_id: u32,
    format: Format,
    access: Access,
    timeout_ms: u64,
    account: Option<WorkerAccount>,
}

#[derive(Clone)]
pub(super) struct Binding {
    selected: Arc<Selection>,
    module: Arc<VerifiedModule>,
    db: Database,
}

impl Pairing {
    /// Append one signed CPU filter in deployment order. The operator pins
    /// an authenticated client fingerprint, assigned channel and application.
    pub fn with_signed_cpu_processor(mut self, path: &Path) -> Result<Self, Error> {
        #[derive(serde::Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Registration {
            package: ConfiguredPackage,
            selection: Selection,
        }
        let Registration { package, selection } =
            serde_json::from_slice(&read_regular_file(path, 256 * 1024)?)?;
        let prior = &self.extensions.listeners.cpu;
        if selection.client.len() != 64
            || data_encoding::HEXLOWER
                .decode(selection.client.as_bytes())
                .is_err()
            || selection.seat.is_empty()
            || selection.seat.len() > 32
            || !selection
                .seat
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        {
            return Err(
                "CPU processing requires an exact paired client and assigned channel".into(),
            );
        }
        if selection.access == Access::Generate {
            return Err("Generate requires a source, not a desktop filter".into());
        }
        selection.format.byte_count()?;
        if !(1..=100).contains(&selection.timeout_ms)
            || prior.len() >= 8
            || prior.iter().map(|b| b.selected.timeout_ms).sum::<u64>() + selection.timeout_ms > 200
        {
            return Err("CPU filter count or processing time budget exceeded".into());
        }
        let module = package
            .verify(path.parent().unwrap_or(Path::new(".")))?
            .with_configured_drivers(package.drivers)?;
        let binding = Binding {
            selected: Arc::new(selection),
            module: Arc::new(module),
            db: self.plugin_settings().database().clone(),
        };
        self.extensions.media_sources.enable();
        Arc::make_mut(&mut self.extensions.listeners.cpu).push(binding);
        Ok(self)
    }
}

impl Binding {
    fn attach(
        &self,
        bound: &Bound,
        input: FrameKind,
        hooks: &mut EncoderHooks,
    ) -> Result<(), Error> {
        let s = &self.selected;
        let subject = &bound.listeners.subject;
        let info = bound.info;
        if subject.client.as_ref() != Some(&s.client)
            || subject.seat.as_ref() != Some(&s.seat)
            || info.app_id != s.app_id
        {
            return Ok(());
        }
        if input != FrameKind::Cpu(PixelFormat::Bgra8)
            || info.hdr_requested
            || (info.width, info.height) != (s.format.width, s.format.height)
        {
            return Err("The selected PLAY requires the reviewed SDR CPU BGRA8 layout".into());
        }
        let live = bound
            .media_source
            .as_ref()
            .ok_or("No source lease")?
            .current
            .clone();
        if !live.load(Ordering::Acquire) {
            return Err("The desktop is unavailable or retired".into());
        }
        let config = Config {
            application: format!("play.{}", s.seat),
            resource: format!("client.{}", s.client),
            source: Source::Desktop,
            app_id: info.app_id,
            session_id: info.session_id,
            generation: info.generation,
            format: s.format,
            account: s.account,
        };
        // The SDK includes access and format in the durable decision. Only
        // the fresh PLAY supplies the generation and revocable live flag.
        config.review_for(s.access, &self.module, &self.db)?;
        let processor =
            config.open_for(s.access, &self.module, &self.db, live.clone(), move || {
                #[cfg(windows)]
                if !crate::eligible_media_desktop() {
                    live.store(false, Ordering::Release);
                }
                live.load(Ordering::Acquire)
            })?;
        processor.attach_desktop(
            hooks,
            info.app_id,
            info.session_id,
            info.generation,
            Duration::from_millis(s.timeout_ms),
        )?;
        Ok(())
    }
}

impl Bindings {
    /// Runs on encoder setup after capture negotiation. Blank input-only
    /// streams and probe encoders never enter this path.
    pub(in crate::moonlight) fn desktop_encoder(
        &self,
        context: &ProviderContext,
        matrix: Option<ColorMatrix>,
        input: FrameKind,
    ) -> EncoderHooks {
        let mut hooks = self.picture_encoder(context, matrix);
        if let Some(bound) = &self.bound {
            for binding in bound.listeners.cpu.iter() {
                if let Err(error) = binding.attach(bound, input, &mut hooks) {
                    let _ = context.logger().log_warning(
                        "Signed CPU processor unavailable",
                        &error.to_string(),
                        "Other approved hooks continue without this processor.",
                    );
                }
            }
        }
        hooks
    }
}
