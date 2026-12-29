//! Test-only witness. A fresh process cannot open the encoder. A successful
//! picture requires one enumeration, one real probe and its release here.
#[path = "../src/main.rs"]
mod x264;

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use streaming_host_sdk::{
    encoder::*,
    lifecycle::{CleanupFailure, ProviderContext},
};
use x264::CpuProvider;

#[derive(Default)]
struct Witness {
    enumerated: AtomicBool,
    settled: Arc<AtomicBool>,
}

impl EncoderProvider for Witness {
    fn enumerate(&self) -> EncoderResult<Vec<EncoderCandidate>> {
        let candidates = CpuProvider.enumerate()?;
        self.enumerated.store(true, Ordering::Release);
        Ok(candidates)
    }

    fn probe(
        &self,
        name: &str,
        config: &EncoderConfig,
        context: &ProviderContext,
    ) -> EncoderResult<()> {
        if !self.enumerated.swap(false, Ordering::AcqRel) {
            return Err(EncoderError::new(
                EncoderErrorKind::Unavailable,
                "The probe worker did not enumerate this candidate",
            ));
        }
        CpuProvider.probe(name, config, context)?;
        let settled = self.settled.clone();
        let fail_release = config.input == FrameKind::Cpu(PixelFormat::Bgra8);
        context.defer_cleanup(move || {
            // Record the callback even for the negative case. Only a real
            // handoff exchange can tell the caller that cleanup failed.
            settled.store(true, Ordering::Release);
            if fail_release {
                Err(CleanupFailure::new("Synthetic BGRA probe release failed"))
            } else {
                Ok(())
            }
        });
        Ok(())
    }

    fn open(
        &self,
        name: &str,
        config: &EncoderConfig,
        context: &ProviderContext,
    ) -> EncoderResult<Box<dyn EncoderSession>> {
        if !self.settled.swap(false, Ordering::AcqRel) {
            return Err(EncoderError::new(
                EncoderErrorKind::Unavailable,
                "This worker never completed its own probe cleanup",
            ));
        }
        CpuProvider.open(name, config, context)
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    if std::env::args_os().len() == 1 {
        x264::publish(Witness::default())
    } else {
        x264::main()
    }
}
