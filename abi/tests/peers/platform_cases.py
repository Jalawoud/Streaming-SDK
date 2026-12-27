"""Linux consumers must recognize methods from other platforms as unsupported."""
from pathlib import Path
from tempfile import TemporaryDirectory


def run(Scenario):
    with TemporaryDirectory(dir=Path.cwd()) as root:
        configs = {
            "native": dict(id="org.example.check", version="1.0.0",
                           private_data=str(root), bundled_plugins=str(root)),
            "output": dict(target="seat.test"),
        }
        for domain, methods in (
            ("application", "windows.connected windows.generation windows.handoff windows.limit "
                            "windows.launch windows.input windows.feedback"),
            ("broker", "display.targets"),
            ("codecs", "windows_adapter.resolve"),
            ("devices", "provider.desktop_available provider.macusbip_available provider.position"),
            ("display", "windows.outputs windows.bindings windows.prepare windows.virtual.prepare "
                        "windows.driver.supports_owned_leases windows.driver.inspect "
                        "windows.remote.active windows.remote.snapshot windows.remote.matches "
                        "windows.remote.prepare_hdr windows.service.run windows.remote.activate_hdr "
                        "macos.clock_ns macos.access macos.outputs macos.select macos.input macos.open"),
            ("hdr", "windows_open windows_prepare windows_wait windows_retire"),
            ("native", "draw.d3d11"),
            ("output", "desktop.submit vhf.select vhf.is_updated vhf.candidate vhf.exchange vhf.close"),
            ("packages", "display.active_targets"),
            ("sandbox", "native_account"),
        ):
            s = Scenario(domain, configs.get(domain), peer=domain != "codecs")
            table = Path(__file__).resolve().parents[2] / "contracts" / f"{domain}.tsv"
            formats = dict(line.split("\t", 2)[:2] for line in table.read_text().splitlines())
            for method in methods.split():
                # Availability must be checked before a payload can trigger
                # platform-specific validation, callbacks or state changes.
                data = {} if formats[method] == "json" else b""
                s.error(method, data, 3, b"unsupported operation")
            s.run(subset=True)
