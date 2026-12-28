//! Run with STREAMING_TEST_PLUGINS pointing to the six packages' build/out.
//! The WARP presenter uses only the player-owned proxies returned by bridge.
use super::{abi, bridge};
use std::{ffi::c_void, path::PathBuf};

unsafe extern "C" {
    fn streaming_test_external_draw(
        mode: u32,
        draw: *const c_void,
        draw_channel: abi::Context,
        aux: *const c_void,
        aux_channel: abi::Context,
    ) -> i32;
}

#[test]
#[ignore = "requires Windows AppContainer, WARP and the external tsuki-plugins fixture"]
fn isolated_draw_windows() -> crate::control::Result<()> {
    let root = PathBuf::from(
        std::env::var_os("STREAMING_TEST_PLUGINS").ok_or("set STREAMING_TEST_PLUGINS")?,
    );
    for (mode, folder, library, name) in [
        (0, "scaler", "video-draw.xanderfrangos.scaler", "scaler"),
        (
            1,
            "controllers",
            "controller-source.xanderfrangos.pads",
            "moonlight-menu",
        ),
        (2, "graphs", "video-draw.xanderfrangos.graphs", "graphs"),
    ] {
        let path = root
            .join(folder)
            .join("core-plugins")
            .join(format!("core.{library}.dll"));
        let draw = bridge(
            &format!("core.video-draw.xanderfrangos.{name}"),
            "video-draw/1",
            &path,
        )?;
        let role = if mode == 0 {
            "video-filter"
        } else {
            "desktop-input"
        };
        let aux = bridge(
            &format!("core.{role}.xanderfrangos.{name}"),
            &format!("{role}/1"),
            &path,
        )?;
        // SAFETY: both tables and contexts remain live until the presenter
        // has released its two instances and all of the WARP resources.
        let line = unsafe {
            streaming_test_external_draw(
                mode,
                draw.table.cast(),
                draw.context,
                aux.table.cast(),
                aux.context,
            )
        };
        assert_eq!(line, 0, "{folder} failed at external_draw_warp.cpp:{line}");
    }
    Ok(())
}
