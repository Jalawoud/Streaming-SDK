"""Regression checks for the operation catalogs and platform inventories."""
import json
from pathlib import Path
from tempfile import TemporaryDirectory
from unittest import TestCase, main

import catalog


class CatalogTests(TestCase):
    def setUp(self):
        tmp = TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        (self.root / "contracts").mkdir()
        self.path = self.root / "contracts/bridge.tsv"
        self.path.write_text("@open\tjson\tempty\tOpen.\n"
                             "constants\ttext\tjson\tRead.\n"
                             "send.*\tbytes\tbytes\tSend.\n")
        self.contracts = catalog.read_contracts(self.root)
        self.route = catalog.Mapping("bridge.tsv:1", "direct", "bridge.constants", "Read.")

    def test_generated_identifiers_are_unique(self):
        with self.path.open("a") as table:
            table.write("a-b\tbytes\tbytes\tFirst.\na.b\tbytes\tbytes\tSecond.\n")
        with self.assertRaisesRegex(ValueError, "colliding STREAMING_METHOD_BRIDGE_A_B"):
            catalog.read_contracts(self.root)

    def test_mapping_checks_literal_and_dynamic_names(self):
        path = self.root / "bridge.tsv"
        for strategy, route, error in [
            ("direct", "bridge.constants", None),
            ("direct", "bridge.constant", "unknown route"),
            ("adapter", "bridge.send.1", None),
            ("adapter", "bridge.send.", "unknown route"),
            ("adapter", "bridge.send2.1", "unknown route"),
            ("gap", "-", "unmapped"),
        ]:
            with self.subTest(strategy=strategy, route=route):
                path.write_text(f"core\tcore::name\t{strategy}\t{route}\tRoute.\n")
                if error:
                    with self.assertRaisesRegex(ValueError, error):
                        catalog.read_mapping_files(self.contracts, True, [path])
                else:
                    mappings, _ = catalog.read_mapping_files(self.contracts, True, [path])
                    self.assertEqual(mappings["core", "core::name"].route, route)

    def test_target_inventory_and_values_must_be_complete(self):
        path = self.root / "inventory.json"
        data = {"crates": {"core": {"target": "aarch64-linux-android"}},
                "operations": [{"crate": "core", "operation": "core::android"}],
                "values": [{"crate": "core", "symbol": "core::VALUE"}]}
        android = {("core", "core::android"): self.route}
        values = {("core", "core::VALUE"): self.route}

        def check():
            path.write_text(json.dumps(data))
            catalog.check_inventory([path], {}, self.contracts, {"android": android},
                                    {"public": {}, "android": values})

        check()
        data["crates"]["core"]["target"] = "x86_64-pc-windows-msvc"
        with self.assertRaisesRegex(ValueError, "Missing windows mapping"):
            check()
        data["crates"]["core"]["target"] = "aarch64-linux-android"
        data["values"] = []
        with self.assertRaisesRegex(ValueError, "absent from android values"):
            check()
        del data["values"]
        with self.assertRaisesRegex(ValueError, "values list"):
            check()
        data["values"] = [{}]
        with self.assertRaisesRegex(ValueError, r"invalid values\[0\]"):
            check()

    def test_delegated_methods_preserve_request_and_reply_formats(self):
        tables = catalog.read_contracts()

        def formats(domain, prefix=""):
            return {r.method.removeprefix(prefix): (r.request, r.reply)
                    for r in tables[domain] if r.method.startswith(prefix)}

        service = formats("broker", "service.")
        del service["default"]  # Broker-only deadline shortcut.
        self.assertEqual(formats("packages", "session.service."), service)
        for method, wire in service.items():
            self.assertEqual(formats("interfaces")[method], wire, method)
        encoder = formats("encoder")
        for domain in ("sandbox", "broker"):
            delegated = formats(domain, "encoder.")
            self.assertTrue({"poll", "drain"} <= delegated.keys())
            for method in encoder.keys() & delegated.keys():
                self.assertEqual(delegated[method], encoder[method], f"{domain}.encoder.{method}")


if __name__ == "__main__":
    main()
