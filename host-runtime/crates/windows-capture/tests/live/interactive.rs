#![allow(unsafe_code)]
use ed25519_dalek::{Signer, SigningKey, pkcs8::EncodePublicKey};
use streaming_host_module_state::{
    Database, Error, VerifiedModule,
    interfaces::assigned::{Assignment, Config},
    package_worker,
    permissions::{self, Action},
    signing_message,
};
use streaming_host_sdk::{
    gpu,
    isolated::{self, Format, Layout, Picture},
    lifecycle::ProviderScope,
    logging::Logger,
    outcome::Decision,
    privileges::{EffectiveGrants, Level, Operation},
    stream::CaptureProvider,
};
use streaming_host_windows_capture::{CaptureOutput, DesktopPictures};
use windows::Win32::Graphics::{Direct3D11::*, Dxgi::Common::*};

fn verify(device: &ID3D11Device, ctx: &ID3D11DeviceContext, p: &Picture) -> Result<(), Error> {
    let layout = p.layout;
    if layout.format != Format::Bgra8 || p.pixels.len() != layout.size()? {
        return Err("invalid picture".into());
    }
    let stride = layout.width * 4;
    let mut desc = D3D11_TEXTURE2D_DESC {
        Width: layout.width,
        Height: layout.height,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
        ..Default::default()
    };
    let initial = D3D11_SUBRESOURCE_DATA {
        pSysMem: p.pixels.as_ptr().cast(),
        SysMemPitch: stride,
        SysMemSlicePitch: 0,
    };
    let (mut source, mut target) = (None, None);
    // SAFETY: validated BGRA extent covers the initialization buffer. The
    // staging copy has the same device, dimensions and format as the source.
    unsafe {
        device.CreateTexture2D(&desc, Some(&initial), Some(&mut source))?;
        desc.Usage = D3D11_USAGE_STAGING;
        desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
        desc.BindFlags = 0;
        device.CreateTexture2D(&desc, None, Some(&mut target))?;
        let source = source.ok_or("missing D3D11 texture")?;
        let target = target.ok_or("missing staging texture")?;
        ctx.CopyResource(&target, &source);
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        ctx.Map(&target, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
        let pitch = mapped.RowPitch as usize;
        let matches = !mapped.pData.is_null()
            && mapped.RowPitch >= stride
            && pitch
                .checked_mul(layout.height as usize)
                .is_some_and(|n| n <= isize::MAX as usize)
            && p.pixels
                .chunks_exact(stride as usize)
                .enumerate()
                .all(|(i, row)| {
                    let ptr = mapped.pData.cast::<u8>().add(i * pitch);
                    std::slice::from_raw_parts(ptr, row.len()) == row
                });
        ctx.Unmap(&target, 0);
        if !matches {
            return Err("D3D11 pixel mismatch".into());
        }
    }
    Ok(())
}

pub fn run() -> Result<(), Error> {
    if let Some(grants) = EffectiveGrants::from_env()? {
        let op = match grants.level() {
            Level::User => "capture.read",
            Level::Admin => "capture.read.admin",
            Level::Root => return Err("unexpected root".into()),
        };
        if !grants.allows("streaming.worker", 1, op) {
            return Err("missing capture permission".into());
        }
        let (device, context) = gpu::d3d11()?;
        isolated::publish_observer(|p, d| {
            verify(&device, &context, p)?;
            d.fulfill(());
            Ok(())
        })?;
        return Ok(());
    }
    if std::env::var("STREAMING_TEST_LIVE_DESKTOP").as_deref() != Ok("1") {
        println!("Skipped. Set STREAMING_TEST_LIVE_DESKTOP=1 on an unlocked Windows user desktop.");
        return Ok(());
    }
    let log = Logger::stderr("desktop-test");
    let output = CaptureOutput::select(None, &log)?;
    let gpu = output.native_adapter()?;
    let layout = Layout {
        width: 640,
        height: 360,
        format: Format::Bgra8,
    };
    let mut scope = ProviderScope::new(log);
    assert!(
        DesktopPictures::open(
            &output,
            layout,
            Some("dxgi:ffffffff:ffffffff"),
            &scope.context()
        )
        .is_err()
    );
    let mut capture = DesktopPictures::open(&output, layout, Some(&gpu), &scope.context())?;
    scope.started();
    let test = (|| -> Result<(), Error> {
        let mut random = [0; 32];
        getrandom::fill(&mut random)?;
        let key = SigningKey::from_bytes(&random);
        let public = key.verifying_key().to_public_key_pem(Default::default())?;
        struct Temp(std::path::PathBuf);
        impl Drop for Temp {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let dir = std::env::temp_dir().join(format!("desktop-{:x}", getrandom::u64()?));
        std::fs::create_dir(&dir)?;
        let temp = Temp(dir);
        let db = Database::open(&temp.0.join("permissions.sqlite"))?;
        for (level, assignment, op) in [
            (Level::User, Assignment::Observe(layout), "capture.read"),
            (
                Level::Admin,
                Assignment::AdminObserve(layout),
                "capture.read.admin",
            ),
        ] {
            let id = format!("test.{op}");
            let required = [op, "gpu"].map(|name| Operation {
                interface: "streaming.worker".into(),
                major: 1,
                operation: name.into(),
            });
            let manifest = serde_json::json!({"version":3,"drivers":[],"privileges":{"level":level,"required":required}});
            let bytes = package_worker(
                std::fs::read(std::env::current_exe()?)?,
                &serde_json::to_vec(&manifest)?,
            )?;
            let sig = key.sign(&signing_message(&id, &bytes)?).to_bytes();
            let module = VerifiedModule::verify(&id, &public, bytes, &sig)?;
            let cfg = Config {
                target: None,
                assignment,
                resource: "test.desktop".into(),
                gpu: Some(gpu.clone().into()),
                account: None,
                peers: vec![],
            };
            let review = cfg.review(&module, &db)?;
            let decide = |revision, action| {
                permissions::decide_local(
                    &db,
                    permissions::Decision {
                        owner: review.owner.clone(),
                        artifact: review.artifact.clone(),
                        scope: review.scope.clone(),
                        revision,
                        action,
                        optional: vec![],
                        confirm_combinations: vec![],
                    },
                )
            };
            assert!(cfg.open(&module, &db).is_err());
            let approved = decide(review.revision, Action::Approve)?;
            let worker = cfg.open(&module, &db)?;
            let mut previous = None;
            for _ in 0..3 {
                let mut d = Decision::default();
                let mut frame = capture.capture(&mut d)?.ok_or("no desktop picture")?;
                d.check_result(true)?;
                if !frame
                    .pixels
                    .chunks_exact(4)
                    .any(|px| px[..3] != frame.pixels[..3])
                {
                    return Err("uniform desktop picture".into());
                }
                if previous.is_some_and(|s| frame.stamp.sequence <= s) {
                    return Err("stale desktop frame".into());
                }
                previous = Some(frame.stamp.sequence);
                let mut d = Decision::default();
                worker.frame(&mut frame, &mut d)?;
                d.check_result(true)?;
                if d.explanation().is_some() {
                    return Err("worker reported a degraded frame".into());
                }
            }
            decide(approved.revision, Action::Revoke)?;
            assert!(cfg.open(&module, &db).is_err());
            println!(
                "{level:?} {op} {gpu} verified 3 nonuniform 640x360 desktop frames through D3D11 copy and readback"
            );
        }
        Ok(())
    })();
    scope.finish_with(|| capture.cleanup());
    test
}
