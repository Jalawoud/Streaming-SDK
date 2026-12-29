//! Exercise real role contracts with bounded synthetic data. No live session,
//! credentials, devices, desktop or transport grants are required.
use super::{decoder, desktop, grayscale, host, renderer, session, shared::Channel, transport};
use crate::control::Result;

pub(super) fn check(owner: &str, channel: &mut Channel) -> Result<()> {
    let mut run = |data: &[u8], size: usize| -> Result<Vec<u8>> {
        let result = channel.call(data, size)?;
        if result.len() != size {
            return Err(format!("{owner}: unexpected reply length").into());
        }
        Ok(result)
    };
    match owner {
        "core.launcher-ui" => {
            let layout = run(b"launcher-ui/1\n", 40)?;
            if !layout.starts_with(b"STUI1") {
                return Err("invalid launcher layout".into());
            }
        }
        "core.launcher-input" => {
            let mut buttons = run(b"launcher-input/1\n", 10)?;
            buttons.sort_unstable();
            if !buttons.into_iter().eq(0..10) {
                return Err("invalid launcher mapping".into());
            }
        }
        "core.input-policy" => {
            streaming_client_input::policy::MotionPolicy::parse(&run(b"input-policy/1\n", 6)?)
                .ok_or("invalid mouse policy")?;
        }
        "core.hud" => {
            streaming_client_sdk::timing_feed::StatsLayout::parse(
                &channel.call(b"stats-layout/1\n", 4096)?,
            )?;
        }
        "core.video-decoder" => {
            run(&[decoder::PLAN, decoder::SOFTWARE, decoder::AUTO], 1)?;
        }
        "core.sdl-render" => {
            run(&[renderer::GRAPH], renderer::GRAPH_BYTES)?;
        }
        "core.dxgi-render" => {
            run(
                &[
                    renderer::DXGI_MODE,
                    1,
                    1,
                    1,
                    1,
                    1,
                    1,
                    1,
                    116,
                    0,
                    0,
                    0,
                    120,
                    0,
                    0,
                    0,
                ],
                3,
            )?;
        }
        "core.grayscale" => {
            run(&[42], grayscale::TABLE_BYTES)?;
        }
        "core.sdl-desktop" => {
            run(&[1, 1, 0, 1], desktop::BYTES)?;
        }
        "core.sdl-gamepad" => {
            run(b"sdl-gamepad/1\x00\x03", 530)?;
        }
        "core.xinput" => {
            run(b"xinput/1\x0a", 1)?;
        }
        "core.opus-sdl" | "core.stereo-worker" => {
            if run(&[b'F', 0x80, 0xbb, 0, 0, 240, 0, 240, 0, 1, 1, 0, 1], 1)? != [1]
                || run(b"P", 964)?[..4] != 240_i32.to_le_bytes()
            {
                return Err("Opus concealment failed".into());
            }
        }
        "core.host-provider.gamestream" => {
            run(&[host::ACTION, host::RUNNING, 1, 1, host::RESUME], 1)?;
        }
        "core.session-provider.gamestream" => {
            let offer = session::Offer {
                eligible: 1,
                pyro: false,
                pace: 0,
                bitrate: Some(12000),
                mapped: false,
                stereo: true,
            };
            offer.selection(&run(&offer.encode(), 7)?)?;
        }
        "core.common-c" => {
            let caps = transport::Capabilities {
                sunshine: true,
                pyro: false,
                extensions: [true; 7],
                audio: true,
                mapped: false,
            };
            caps.plan(&run(&caps.encode(), 2)?)
                .ok_or("invalid transport plan")?;
        }
        "core.multiseat" => {
            let reply = channel.call(br#"{"Lookup":"Unpaired"}"#, 512)?;
            serde_json::from_slice::<serde_json::Value>(&reply)?;
        }
        "core.video-repair.fsr3" => {
            // core-repair/wire.h, serial zero ABI probe.
            let mut hello = [0; 144];
            hello[..4].copy_from_slice(&0x46535201u32.to_le_bytes());
            if run(&hello, 40)?[..8] != hello[..8] {
                return Err("invalid repair ABI".into());
            }
        }
        "core.vrr" => {
            // core-vrr/rpc.h, Hello exchanges the wire version.
            let version = 0x56525205u32;
            let hello: Vec<_> = [version, 0, 4, 4, 0, 0, version]
                .into_iter()
                .flat_map(u32::to_le_bytes)
                .collect();
            if run(&hello, hello.len())? != hello {
                return Err("invalid pacing ABI".into());
            }
        }
        _ => return Err("missing worker check".into()),
    }
    Ok(())
}
