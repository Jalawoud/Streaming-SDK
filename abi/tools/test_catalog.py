"""Regression checks for the operation catalogs and platform inventories."""
import argparse
import json
from pathlib import Path
from tempfile import TemporaryDirectory
from unittest import TestCase, main

import catalog
import inventory
import check_outcomes
import check_bindings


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

    def test_reduced_contract_uses_explicit_roles_and_exact_row_order(self):
        folder = self.root / "contracts/roles"
        folder.mkdir()
        mapping = folder / "bridge.tsv"
        rows = self.path.read_bytes().splitlines(keepends=True)
        valid = "@open\tshared\nconstants\tclient\nsend.*\thost-modules\n"
        mapping.write_text(valid, encoding="utf-8")
        for role, expected in (("shared", rows[:1]), ("client", rows[:2]),
                               ("host-modules", rows[::2]), ("client,host-modules", rows)):
            with self.subTest(role=role):
                self.assertEqual(inventory.linked_contract(self.root, "bridge", inventory.catalog_roles(role)),
                                 b"".join(expected))
        self.assertEqual(inventory.linked_contract(self.root, "bridge", None), b"".join(rows))
        for bad in ("", "client,client", "typo"):
            with self.assertRaises(argparse.ArgumentTypeError):
                inventory.catalog_roles(bad)
        for malformed in (valid.replace("client", "other"), valid.replace("@open", "send.*"),
                          valid + "extra\tshared\n", valid.split("send.*")[0]):
            mapping.write_text(malformed, encoding="utf-8")
            with self.assertRaises(ValueError):
                inventory.linked_contract(self.root, "bridge", {"shared"})

    def test_owner_operations_need_a_real_route_and_an_explanation(self):
        path = self.root / "bridge.tsv"
        prefix = "client\tclient::install\towner\t"
        path.write_text(prefix + "bridge.constants\tRead the activation limit.\n")
        routes, counts = catalog.read_mapping_files(self.contracts, True, [path])
        self.assertEqual(counts["owner"], 1)
        self.assertEqual(routes["client", "client::install"].strategy, "owner")
        for suffix in ("-\tNot a method.", "bridge.no_such_call\tGone.", "bridge.constants\t"):
            path.write_text(prefix + suffix + "\n")
            with self.subTest(suffix=suffix), self.assertRaises(ValueError):
                catalog.read_mapping_files(self.contracts, True, [path])

    def test_rust_wrapper_has_no_implementation_dependencies(self):
        dependency = dict(version="1", optional=True)
        check_bindings.check_wrapper({"dependencies": {"serde": dependency}})
        for package in [
            {"dependencies": {"serde": dict(dependency, package="streaming-abi")}},
            {"build-dependencies": {"host": "1"}},
            {"target": {"cfg(windows)": {"dependencies": {"streaming-client-sdk": {"path": "../client"}}}}},
            {"dependencies": {"serde_json": dict(dependency, path="local")}},
        ]:
            with self.subTest(package=package), self.assertRaisesRegex(ValueError, "unexpected Rust"):
                check_bindings.check_wrapper(package)

    def test_generated_identifiers_are_unique(self):
        with self.path.open("a") as table:
            table.write("a-b\tbytes\tbytes\tFirst.\na.b\tbytes\tbytes\tSecond.\n")
        with self.assertRaisesRegex(ValueError, "colliding STREAMING_METHOD_BRIDGE_A_B"):
            catalog.read_contracts(self.root)

    def test_conformance_requires_every_service_and_method(self):
        with self.path.open("a") as table:
            table.write("@share.store\tempty\tempty\tShare.\n")
        contracts = catalog.read_contracts(self.root)
        calls = [("bridge", "constants", "ok"), ("bridge", "send.42", "error")]
        with self.assertRaisesRegex(ValueError, "missing calls.*@share.store"):
            check_outcomes.classify(contracts, calls)
        calls.extend([("bridge", "@share.store", "ok"), ("bridge", "send.7", "ok")])
        counts = check_outcomes.classify(contracts, calls)
        self.assertEqual(counts["bridge", "send.*"], {"ok": 1, "error": 1})
        for extra in [("bridge", "send.", "ok"), ("bridge", "missing", "ok"),
                      ("bridge", "constants", "skipped")]:
            with self.subTest(record=extra), self.assertRaises(ValueError):
                check_outcomes.classify(contracts, [*calls, extra])

    def test_conformance_rejects_language_drift(self):
        for name in ("C", "Rust"):
            for suite in ("peers", "portable", "repair"):
                (self.root / f"{name}.{suite}.tsv").write_text("bridge\tconstants\tok\n")
        self.assertEqual(len(list(check_outcomes.read_reports(self.root, ["C", "Rust"]))), 3)
        (self.root / "Rust.repair.tsv").write_text("bridge\tconstants\terror\n")
        with self.assertRaisesRegex(ValueError, "different transcripts"):
            list(check_outcomes.read_reports(self.root, ["C", "Rust"]))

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

    def test_shared_vectors_obey_their_wire_contracts(self):
        contracts = catalog.read_contracts()

        def check(format, value):
            if value == "@empty":
                payload = b""
            elif value.startswith("@hex:"):
                payload = bytes.fromhex(value[5:])
            else:
                payload = value.encode("utf-8")
            if format == "empty":
                self.assertEqual(payload, b"")
            elif format == "text":
                payload.decode("utf-8")
            elif format == "json":
                json.loads(payload.decode("utf-8"))
            else:
                # Mixed framing is specific to each domain, as are raw bytes.
                self.assertIn(format, ("bytes", "mixed"))

        for location, fields in catalog.rows(catalog.ROOT / "tests/vectors.tsv", 5):
            domain, config, method, request, reply = fields
            with self.subTest(location=location, domain=domain, method=method):
                group = contracts[domain]
                candidates = [row for row in group if row.method == method]
                if not candidates:
                    candidates = [row for row in group if row.method.endswith("*")
                                  and method.startswith(row.method[:-1])
                                  and len(method) >= len(row.method)]
                self.assertEqual(len(candidates), 1)
                self.assertFalse(method.startswith("@"))
                check(group[0].request, config)
                check(candidates[0].request, request)
                check(candidates[0].reply, reply)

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
