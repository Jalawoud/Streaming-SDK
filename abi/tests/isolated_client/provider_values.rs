//! Host module identifiers, limits, declarations and the Rust log level parser.
//! No ABI dispatcher or provider is linked through a call from the worker.
mod auxiliary;
use serde_json::{Value, json};
use streaming_host_device_output as output;
use streaming_host_encode_pyrowave::PyroWaveProvider;
use streaming_host_input_devices as devices;
use streaming_host_plugins as plugins;
use streaming_redirection::clipboard;

fn module(value: streaming_updates::Module<'_>) -> Value {
    json!({"id":value.id, "contract":value.contract, "target":value.target,
           "bundled":value.bundled, "limit":value.limit})
}

fn constants() -> Value {
    let mut values = json!({
        "streaming_host_desktop_clipboard::ID":clipboard::ID,
        "streaming_host_desktop_clipboard::READ":clipboard::READ,
        "streaming_host_desktop_clipboard::WRITE":clipboard::WRITE,
        "streaming_host_desktop_clipboard::TEXT_LIMIT":clipboard::TEXT_LIMIT,
        "streaming_host_device_output::POINTER":module(output::POINTER),
        "streaming_host_device_output::desktop::DESKTOP":module(output::DESKTOP),
        "streaming_host_display_engine::MODULE_ID":streaming_host_display_engine::MODULE_ID,
        "streaming_host_virtual_screen::settings::MODULE_ID":streaming_host_virtual_screen::settings::MODULE_ID,
        "streaming_host_encode_pyrowave::PyroWaveProvider::CANDIDATE":PyroWaveProvider::CANDIDATE,
        "streaming_host_input_devices::SECOND_TOUCHPAD":devices::SECOND_TOUCHPAD,
        "streaming_host_input_devices::dualsense_usb::DESCRIPTOR":devices::dualsense_report::DESCRIPTOR,
        "streaming_host_input_devices::snapshot::BUTTONS":devices::snapshot::BUTTONS,
        "streaming_host_plugins::module::manifest::MAX_MANIFEST_BYTES":plugins::MAX_MANIFEST_BYTES,
        "streaming_host_plugins::updates::BUNDLE_ID":plugins::updates::BUNDLE_ID,
        "streaming_host_plugins::updates::MAX_RELEASE":plugins::updates::MAX_RELEASE,
    });
    #[cfg(windows)]
    {
        values["streaming_host_device_output::VHF"] = module(output::VHF);
        values["streaming_host_encode::amf::ID"] = json!(streaming_host_encode::amf::ID);
    }
    #[cfg(target_os = "linux")]
    {
        values["streaming_host_encode_pyrowave::PyroWaveProvider::PREPARE_RTX_HDR"] =
            json!(PyroWaveProvider::PREPARE_RTX_HDR);
        values["streaming_host_plugins::observers::MAX_CONFIG"] =
            json!(plugins::observers::MAX_CONFIG);
    }
    values
}

fn levels() -> Value {
    let probes = json!([
        "trace", "DEBUG", 2, "warning", "4", "fatal", "off", 7, "bad", false
    ]);
    let result: Vec<_> = probes
        .as_array()
        .unwrap()
        .iter()
        .map(plugins::parse_log_level)
        .collect();
    assert_eq!(
        json!(result),
        json!([0, 1, 2, 3, 4, 5, 6, null, null, null])
    );
    json!({"probes":probes,"parsed":result})
}

fn main() {
    auxiliary::activate(1);
    auxiliary::send(json!({"metadata":constants(),"levels":levels()}));
}
