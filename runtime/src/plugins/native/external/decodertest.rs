use super::super::*;
use std::cell::RefCell;
use streaming_security::{Mediator, Operation};

thread_local! {
    static LEASE: RefCell<Option<Mediator>> = const { RefCell::new(None) };
}

#[test]
#[ignore = "requires separate SDK User processes and a GNU-compatible compiler"]
fn isolated_legacy_decoder_class() -> Result<()> {
    use std::{fs, process::Command};
    for hardware in [true, false] {
        let root = tempfile::tempdir()?;
        let file = root.path().join(format!(
            "core.video-decode.class.{}",
            std::env::consts::DLL_EXTENSION
        ));
        let mut cc = Command::new(std::env::var_os("CC").unwrap_or_else(|| "gcc".into()));
        cc.current_dir(env!("CARGO_MANIFEST_DIR")).args([
            "-std=c11",
            "-Wall",
            "-Wextra",
            "-Werror",
            "-shared",
            "-I../client/include",
        ]);
        #[cfg(target_os = "linux")]
        cc.arg("-fPIC");
        if hardware {
            cc.arg("-DCLAIM_HARDWARE");
        }
        assert!(
            cc.args(["native/tests/decoder_class.c", "-o"])
                .arg(&file)
                .status()?
                .success()
        );
        fs::write(
            root.path().join("video-decode.class.json"),
            r#"{"id":"core.video-decode.class","contract":"video-decode/1","name":"Planar marker"}"#,
        )?;
        eprintln!(
            "legacy decoder hardware={hardware} SHA256 {}",
            hex::encode(openssl::sha::sha256(&fs::read(file)?))
        );
        for sandbox in [false, true] {
            let slot = Slot::Decoder;
            let selection = slot
                .arranged(root.path(), &[])?
                .plugins
                .pop()
                .ok_or("missing decoder")?;
            let authorize: abi::Authorize = if sandbox { isolated } else { dispatch };
            // SAFETY: a trusted synthetic C fixture, or the broker's static
            // callback table. The worker never receives a graphics resource.
            let prepared = unsafe { abi::Factory::prepare_with(slot, selection, Some(authorize)) };
            if sandbox && hardware {
                let error = prepared.err().ok_or("worker accepted hardware claim")?;
                assert_eq!(
                    error.to_string(),
                    "isolated media preflight failed for core.video-decode.class (video-decode/1)"
                );
                eprintln!("SDK User refused STREAMING_HARDWARE_DECODER at inspection");
                continue;
            }
            let factory = Factory::<VideoDecoder>(prepared?, PhantomData);
            assert_eq!(factory.hardware(), hardware);
            assert!(!factory.policy_only());
            if hardware {
                eprintln!(
                    "trusted inspection recognized STREAMING_HARDWARE_DECODER, no device opened"
                );
                continue;
            }
            let mut decoder = factory.decoder(
                Mode {
                    width: 8,
                    height: 8,
                    fps: 60,
                },
                Profile::H264,
            )?;
            let unit = AccessUnit {
                data: vec![3, 72],
                pyro_packets: vec![],
                critical_packets: 0,
                sequence: 41,
                rtp: 61500,
                idr: true,
                source_us: 0,
                receive_us: 0,
                reassembled_us: 1,
                capture_host_us: 0,
                modeled_lead_us: 0,
                hdr: false,
                full_range: false,
                #[cfg(linux_pyrowave)]
                mastering: None,
                arrived: std::time::Instant::now(),
            };
            let sent = FrameMeta {
                tags: [unit.sequence, unit.rtp, 1, 0],
                reassembled_us: 1,
                ..Default::default()
            };
            decoder.send(&unit, &sent)?;
            let mut picture = [0; 96];
            let mut received = FrameMeta::default();
            assert!(decoder.receive(&mut picture, &mut received)?);
            assert_eq!(received.tags, sent.tags);
            assert_eq!(received.reassembled_us, sent.reassembled_us);
            assert_eq!(picture[..64], [72; 64]);
            assert_eq!(picture[64..], [128; 32]);
            assert!(!decoder.receive(&mut picture, &mut received)?);
            eprintln!(
                "sandbox={sandbox} software class delivered 96 YUV bytes and original frame identity once"
            );
        }
    }
    Ok(())
}

impl Factory<VideoDecoder> {
    pub(crate) fn policy_fixture(
        root: &Path,
        sandbox: bool,
        approve: bool,
    ) -> Result<(Self, Mediator)> {
        fn arrange<const SANDBOX: bool, const APPROVE: bool>(
            slot: Slot,
            provider: &Provider,
        ) -> Result<abi::Dispatch> {
            let mut result = if SANDBOX {
                isolated(slot, provider)?
            } else {
                dispatch(slot, provider)?
            };
            assert_eq!(result.external.is_some(), SANDBOX);
            assert_eq!(
                result.grants.allows("video-decode", 1, "decoder-plan"),
                provider.decoder_plan
            );
            for operation in ["window", "device", "effect-plan", "send", "receive"] {
                assert!(!result.grants.allows("video-decode", 1, operation));
            }
            assert!(!result.grants.allows_worker("gpu"));
            if !APPROVE {
                result.grants = Mediator::callbacks(
                    provider.id(),
                    ["inspect", "open", "settings", "device"]
                        .into_iter()
                        .map(|name| Operation {
                            interface: slot.interface().into(),
                            major: 1,
                            operation: name.into(),
                        }),
                )?;
            }
            LEASE.replace(Some(result.grants.clone()));
            Ok(result)
        }

        let slot = Slot::Decoder;
        let selected = slot
            .arranged(root, &[])?
            .plugins
            .pop()
            .ok_or("missing decoder policy fixture")?;
        let authorize: abi::Authorize = match (sandbox, approve) {
            (true, true) => arrange::<true, true>,
            (true, false) => arrange::<true, false>,
            (false, true) => arrange::<false, true>,
            (false, false) => arrange::<false, false>,
        };
        LEASE.take();
        // SAFETY: trusted fixtures use a locally compiled SDK test table.
        // Isolated fixtures use the host-owned, checked dispatch table.
        let factory = unsafe { abi::Factory::prepare_with(slot, selected, Some(authorize))? };
        Ok((Self(factory, PhantomData), LEASE.take().unwrap()))
    }
}
