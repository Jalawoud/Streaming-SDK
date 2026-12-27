use super::*;

fn descriptor(module: streaming_updates::Module<'_>) -> Value {
    object!({
        "id": module.id, "target": module.target, "contract": module.contract,
        "bundled": module.bundled, "limit": module.limit
    })
}

pub(super) fn add(out: &mut Values<'_>) -> Result<()> {
    #[cfg(feature = "host-console")]
    console(out)?;
    #[cfg(any(feature = "host-modules", feature = "viewer-modules"))]
    media(out)?;
    Ok(())
}

#[cfg(any(feature = "host-modules", feature = "viewer-modules"))]
fn media(out: &mut Values<'_>) -> Result<()> {
    values!(out, "streaming_usbip", streaming_usbip, MAX_TRANSFER);
    // Live selection is deliberately available only via keymap.keys. Loading
    // a constants table must never choose an update for the current process.
    out.put("streaming_input::host::KEYS", streaming_input::BUNDLED_KEYS)?;
    out.put(
        "streaming_input::managed::CLIENT",
        descriptor(streaming_input::CLIENT),
    )?;
    out.put(
        "streaming_input::managed::HOST",
        descriptor(streaming_input::HOST),
    )?;
    out.put(
        "streaming_input::package::PACKAGE",
        descriptor(streaming_input::package::PACKAGE),
    )?;
    out.put(
        "streaming_input::policy::MODULE",
        descriptor(streaming_input::policy::MODULE),
    )?;
    #[cfg(feature = "host-modules")]
    host_modules(out)?;
    #[cfg(feature = "viewer-modules")]
    {
        out.put(
            "streaming_decode::MODULE",
            descriptor(streaming_decode::MODULE),
        )?;
        out.put("streaming_hud::MODULE", descriptor(streaming_hud::MODULE))?;
        out.put(
            "streaming_redirection::client::MODULE",
            descriptor(streaming_redirection::client::MODULE),
        )?;
    }
    Ok(())
}

#[cfg(feature = "host-modules")]
fn host_modules(out: &mut Values<'_>) -> Result<()> {
    use vibeshine_remote_sessions::Control;
    values!(
        out,
        "vibeshine_apollo",
        vibeshine_apollo,
        CLIPBOARD,
        CLIPBOARD_PATH,
        COMMAND,
        FILE_NONCE,
        MODULE_ID
    );
    values!(
        out,
        "vibeshine_apollo::catalog",
        vibeshine_apollo,
        DESKTOP,
        DESKTOP_UUID,
        INPUT,
        INPUT_UUID,
        TERMINATE,
        TERMINATE_UUID,
        VIRTUAL,
        VIRTUAL_UUID
    );
    values!(
        out,
        "vibeshine_apollo::permissions",
        vibeshine_apollo,
        CONTROLLER,
        KEYBOARD,
        LAUNCH,
        LIST,
        MOUSE,
        NATIVE,
        PEN,
        READ_TEXT,
        SERVER_COMMAND,
        SUPPORTED,
        TOUCH,
        VIEW,
        WRITE_TEXT
    );
    values!(
        out,
        "vibeshine_desktop_clipboard",
        streaming_redirection::clipboard,
        ID,
        READ,
        TEXT_LIMIT,
        WRITE
    );
    values!(
        out,
        "vibeshine_display_engine",
        vibeshine_display_engine,
        MODULE_ID
    );
    values!(
        out,
        "vibeshine_virtual_screen::settings",
        vibeshine_virtual_screen::settings,
        MODULE_ID
    );
    values!(
        out,
        "vibeshine_remote_sessions",
        vibeshine_remote_sessions,
        MODULE_ID
    );
    out.put(
        "vibeshine_remote_sessions::Control::SYSTEM_APPS",
        Control::SYSTEM_APPS.map(|(name, action)| (name, action.id())),
    )?;
    values!(
        out,
        "vibeshine_encode_pyrowave::PyroWaveProvider",
        vibeshine_encode_pyrowave::PyroWaveProvider,
        CANDIDATE
    );
    #[cfg(target_os = "linux")]
    values!(
        out,
        "vibeshine_encode_pyrowave::PyroWaveProvider",
        vibeshine_encode_pyrowave::PyroWaveProvider,
        PREPARE_RTX_HDR
    );
    #[cfg(windows)]
    values!(out, "vibeshine_encode::amf", vibeshine_encode::amf, ID);
    values!(
        out,
        "vibeshine_input_devices",
        vibeshine_input_devices,
        SECOND_TOUCHPAD
    );
    values!(
        out,
        "vibeshine_input_devices::snapshot",
        vibeshine_input_devices::snapshot,
        BUTTONS
    );
    values!(
        out,
        "vibeshine_input_devices::dualsense_usb",
        vibeshine_input_devices::dualsense_report,
        DESCRIPTOR
    );
    out.put(
        "streaming_device_output::POINTER",
        descriptor(streaming_device_output::POINTER),
    )?;
    #[cfg(any(windows, target_os = "linux"))]
    out.put(
        "streaming_device_output::desktop::DESKTOP",
        descriptor(streaming_device_output::DESKTOP),
    )?;
    #[cfg(windows)]
    out.put(
        "streaming_device_output::VHF",
        descriptor(streaming_device_output::VHF),
    )?;
    if let Some(module) = vibeshine_encode::update_module() {
        out.put("vibeshine_encode::MODULE", descriptor(module))?;
    }
    Ok(())
}

#[cfg(feature = "host-console")]
fn console(out: &mut Values<'_>) -> Result<()> {
    out.put(
        "streaming_seat_helpers::MODULE",
        descriptor(streaming_seat_helpers::MODULE),
    )?;
    out.put(
        "streaming_web_console::MODULE",
        descriptor(streaming_web_console::MODULE),
    )?;
    let p = streaming_seat_helpers::PacingPolicy::BUNDLED;
    out.put(
        "streaming_seat_helpers::policy::PacingPolicy::BUNDLED",
        object!({
            "overload_samples": p.overload_samples, "contention_samples": p.contention_samples,
            "recovery_samples": p.recovery_samples, "overload_floor": p.overload_floor,
            "contention_floor": p.contention_floor, "recovery_multiplier": p.recovery_multiplier,
        }),
    )
}
