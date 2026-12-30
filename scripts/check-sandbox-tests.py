#!/usr/bin/env python3
"""Mutation checks for the source inventory, review ledger and observation rules."""
from dataclasses import replace
import hashlib
import json
from pathlib import Path
from tempfile import TemporaryDirectory
import tomllib
import unittest
from unittest.mock import patch

from sandbox_check import abi, explorer, operations, review


class SandboxChecks(unittest.TestCase):
    def test_overlap_compares_declarations_and_evidence_on_one_platform(self):
        rows = {
            key: dict(audience="plugin", linux_trusted="verified",
                      linux_third_party="partial" if key == "subset" else "verified")
            for key in ("pair", "different", "subset", "other_platform")
        }
        fixture = ("native fixture", "test.py:1", "run.log", "digest", "first", "target")
        results = {(key, "linux_trusted"): fixture for key in rows}
        results["pair", "linux_third_party"] = ("isolated worker", *fixture[1:4], "next", "observed")
        results["different", "linux_third_party"] = ("isolated worker", "test.py:2", *fixture[2:])
        results["subset", "linux_third_party"] = fixture
        results["other_platform", "windows_third_party"] = fixture
        self.assertEqual(review.observed_overlap(rows, results, "plugin", "linux", "third_party"),
                         (4, 2, 2, 1))

    def test_partial_counts_require_the_exact_environment_and_role(self):
        rows = {key: dict(audience="plugin", linux_third_party="partial")
                for key in ("declined", "narrower", "other_platform", "other_mode", "no_evidence")}
        rows["worker"] = dict(audience="worker", linux_third_party="partial")
        rows["complete"] = dict(audience="plugin", linux_third_party="verified")
        results = {(key, "linux_third_party"): () for key in ("declined", "narrower", "worker", "complete")}
        results["other_platform", "windows_third_party"] = ()
        results["other_mode", "linux_stock"] = ()
        self.assertEqual(review.partial_totals(rows, results, "plugin", "linux", "third_party"),
                         (2, 3))

    def test_amaterasu_application_follows_shared_declaration(self):
        base = self.root / "crates/vibeshine-host/src"
        base.mkdir(parents=True)
        main = base / "main.rs"
        shared = base / "application.rs"
        self.addCleanup(abi.source.cache_clear)
        self.addCleanup(abi.token_index.cache_clear)

        def application():
            abi.source.cache_clear()
            abi.token_index.cache_clear()
            with patch.dict(abi.SOURCES, {"Amaterasu": self.root}, clear=True):
                return next(operations.manifests())

        main.write_text('id: "original",')
        self.assertEqual(application().name, "original")
        shared.write_text('id: "amaterasu",')
        with self.assertRaisesRegex(ValueError, "missing reviewed source anchor"):
            application()
        main.write_text("mod application; fn main() { application::host().run() }")
        self.assertEqual(application().key, "amaterasu.application/amaterasu")
        shared.write_text("// missing declaration")
        with self.assertRaisesRegex(ValueError, "expected a nonempty table"):
            application()

    def test_reviewed_code_anchors_follow_tokens_across_reformatting(self):
        sample = self.root / "command.rs"
        sample.write_text(
            '// fn authorize()\n/* fn authorize() */\n'
            'const MESSAGE: &str = r#"fn authorize()"#;\n'
            'fn authorize_more() { println!("fn authorize()"); }\n'
            '["peers-v1",\n   "stream"]\n'
        )
        with self.assertRaisesRegex(ValueError, "missing reviewed source anchor"):
            abi.code_anchor(str(sample), "fn authorize()")
        self.assertEqual(abi.code_anchor(str(sample), '"peers-v1", "stream"'), f"{sample}:5")
        with self.assertRaisesRegex(ValueError, "missing reviewed source anchor"):
            abi.code_anchor(str(sample), '"peers-v1", "str eam"')

    def setUp(self):
        temporary = TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        self.operation = abi.Entry("abi.native", "media.example", "declaration:1", "bytes", "Value changed")
        self.trace = review.Trace("provider", "plugin", "Test", "caller → provider",
                                  "a", "a", "a", "a", "a", "selected sample", "result", "limit",
                                  "untested", "UUUUPR")
        self.ledger = self.root / "observations.tsv"
        self.log = self.root / "effect.log"
        self.log.write_bytes(b"round trip left=20 right=30\n")
        self.proof = dict(
            operation=self.operation.key, cell="linux_third_party", outcome="verified",
            evidence="isolated worker", test="scripts/check-sandbox-tests.py#class SandboxChecks",
            marker="round trip left=20 right=30", sha256=hashlib.sha256(self.log.read_bytes()).hexdigest(),
            log=self.log.name, effect="Value changed from 20 to 30 in a synthetic round trip.",
        )

    def test_same_domain_and_known_alias_need_individual_review(self):
        for family, name, strategy in [
            ("abi.native", "media.example.new", ""),
            ("rust.base", "client::method", "adapter"),
            ("rust.base", "client::method", "owner"),
            ("native.callbacks", "OptionalV2.new_method", "callback"),
            ("worker.grant", "network.new_permission", ""),
        ]:
            new = replace(self.operation, family=family, name=name, strategy=strategy,
                          routes="native.media.example")
            rows = review.index([self.operation, new])
            with self.subTest(family=family, strategy=strategy), self.assertRaisesRegex(ValueError, new.key):
                review.routes_for(rows, {self.operation.key: "provider"})

    def test_new_selector_and_reverse_call_are_distinct(self):
        sample = """
            "media.example" => self.run(),
            "media.unknown" => self.call_impl(),
            peer.invoke("media.example", b"request")?;
            peer.invoke("media.unknown", b"request")?;
            let name = format!("media.{id}.read");
        """
        with patch.object(abi, "files", return_value=["source.rs"]), \
                patch.object(operations, "source", return_value=sample), \
                patch.object(abi, "source", return_value=sample):
            contracts = {"native": [abi.catalog.Contract("media.example", "bytes", "bytes", "ok")]}
            found = review.index(operations.abi_selectors(contracts))
        self.assertEqual(set(found), {
            "selector.native/media.unknown", "peer.native/media.example",
            "peer.native/media.unknown", "template.native/media.{id}.read",
        })

    def test_session_worker_selectors_can_share_a_validator_name(self):
        text = """
            "normal" => self.validate(input),
            "audio_plan" => self.check_plan(input),
            "audio_plan" => add!(AUDIO_PLAN, "audio_plan"),
            "other_plan" =>
                add!(OTHER_PLAN, "other_plan"),
        """
        methods = [abi.catalog.Contract(key, "json", "json", "ok")
                   for key in ("normal", "audio_plan", "other_plan")]
        with patch.object(abi, "files", return_value=["worker.rs"]), \
                patch.object(operations, "source", return_value=text), \
                patch.object(abi, "source", return_value=text):
            rows = operations.abi_selectors({"session": methods})
            self.assertEqual({row.key for row in rows}, {
                "selector.session/audio_plan", "selector.session/other_plan",
            })

    def test_dispatch_must_be_live_code(self):
        sample = '''
            /* fn open() {} "stale" => old(), */
            const TEXT: &str = r#""obsolete" => old()"#;
            fn open() {}
            "present" => self.call(),
        '''
        with patch.object(abi, "files", return_value=["dispatch.rs"]), \
                patch.object(abi, "source", return_value=sample):
            self.assertEqual(abi.dispatch("probe", "@open"), "dispatch.rs:4")
            self.assertEqual(abi.dispatch("probe", "present"), "dispatch.rs:5")
            for name in ("stale", "obsolete"):
                with self.assertRaisesRegex(ValueError, "no source selector"):
                    abi.dispatch("probe", name)

    def test_endpoint_table_ignores_decoys_and_preserves_profile_selection(self):
        text = '''
            // endpoints!(stale);
            const NOTE: &str = r#"endpoints!(fake);"#;
            endpoints! (
                #[cfg(all(
                    feature = "host-api", /* obsolete, */ feature="host-values"
                ))]
                output, transport,
            );
        '''
        self.assertEqual(abi.endpoint_gates(text), {
            "bridge": "all", "transport": "all",
            "output": 'all(feature = "host-api", feature = "host-values")',
        })
        for invalid in ("/* endpoints!(output); */", "endpoints!(output output);",
                        "endpoints!(output, output);", "endpoints!(output); endpoints!(new);"):
            with self.subTest(invalid=invalid), self.assertRaises(ValueError):
                abi.endpoint_gates(invalid)

    def test_client_values_cannot_route_a_player_operation(self):
        methods = ("@open", "version", "mode", "presentation", "session_action", "stream")
        records = [(name, (name, "shared" if name != "stream" else "client")) for name in methods]
        roles = abi.role_table("client", methods, records)
        self.assertEqual(roles["stream"], "client")
        for method, role in (("stream", "shared"), ("mode", "client"), ("version", "unknown")):
            changed = records.copy()
            changed[methods.index(method)] = (method, (method, role))
            with self.subTest(method=method), self.assertRaises(ValueError):
                abi.role_table("client", methods, changed)
        for changed in (records[:-1], records[::-1], records + records[:1],
                        records + [("install", ("install", "shared"))]):
            with self.subTest(records=changed), self.assertRaises(ValueError):
                abi.role_table("client", methods, changed)
        with self.assertRaises(ValueError):
            abi.role_table("output", ("stream",), records[-1:])

    def test_log_parser_does_not_select_a_writer_or_owner(self):
        methods = ("@open", "@share.logger", "parse_log_level", "record")
        roles = ("shared", "host-managers", "shared", "host-managers")
        records = [(method, (method, role)) for method, role in zip(methods, roles)]
        self.assertEqual(abi.role_table("logs", methods, records), dict(zip(methods, roles)))
        for index, name in enumerate(methods):
            changed = records.copy()
            changed[index] = (name, (name, "shared" if roles[index] != "shared" else "host-managers"))
            with self.subTest(method=name), self.assertRaises(ValueError):
                abi.role_table("logs", methods, changed)

    def test_standalone_value_profiles_are_opt_in(self):
        features = tomllib.loads(abi.source("abi/Cargo.toml"))["features"]
        self.assertEqual(features["client-values"], ["client-api"])
        self.assertEqual(features["host-log-values"], [])
        seen = set()
        pending = ["default"]
        while pending:
            feature = pending.pop()
            if feature not in seen:
                seen.add(feature)
                pending.extend(features.get(feature, ()))
        self.assertFalse(seen & {"client", "client-values", "host-log-values", "dep:streaming-client-runtime"})
        self.assertIn("host-managers", seen)

    def test_value_profiles_filter_only_their_own_catalog(self):
        root = abi.ROOT / "abi"
        for domain, (owner, _, expected) in abi.VALUE_PROFILES.items():
            with self.subTest(domain=domain):
                full = abi.inventory.linked_contract(root, domain, None)
                reduced = abi.inventory.linked_contract(root, domain, {"shared"})
                self.assertEqual({row.split(b"\t")[0].decode() for row in reduced.splitlines()}, expected)
                self.assertNotEqual(reduced, full)
                combined = abi.inventory.linked_contract(root, domain, {"shared", owner})
                self.assertEqual(combined, full)

    def test_viewer_version_records_the_additional_player_or_model_requirement(self):
        calls = {"viewer": [abi.catalog.Contract("runtime.version", "empty", "json", "version")]}
        gates = {"viewer": 'feature = "client-api"',
                 "client": 'any(feature = "client", feature = "client-values")'}
        with patch.object(abi, "registration", return_value=(gates, {})), \
                patch.object(abi, "dispatch", return_value="test.rs:1"):
            method, close = abi.abi_entries(calls)
        self.assertIn(f'[{gates["viewer"]}, requires {gates["client"]}]', method.signature)
        self.assertIn(f'[{gates["viewer"]}]', close.signature)

    def test_shared_method_retains_the_parent_endpoint_feature_gate(self):
        calls = {"output": [abi.catalog.Contract("convert", "json", "json", "ok")]}
        gate = 'all(feature = "host-api", feature = "host-values")'
        roles = {"output": {"convert": "shared"}}
        with patch.object(abi, "registration", return_value=({"output": gate}, roles)), \
                patch.object(abi, "dispatch", return_value="test.rs:1"):
            method, close = abi.abi_entries(calls)
        self.assertIn(f"[{gate}, role shared]", method.signature)
        self.assertIn(f"[{gate}]", close.signature)

    def test_operation_table_handles_fields_attributes_and_compact_enums(self):
        text = '''
            // enum Call { Decoy }
            enum Call {
                #[serde(rename = "audio.samples")]
                Samples { data: Vec<(u8, u8)>,
                          enabled: bool }, Read, /* Extra, */ Reply(Result<u8, E>)
            }
        '''
        with patch.object(operations, "source", return_value=text), \
                patch.object(abi, "source", return_value=text):
            entries = list(operations.rust_enum("file.rs", "channel", "Call"))
        self.assertEqual([row.name for row in entries], ["Samples", "Read", "Reply"])
        self.assertIn("enabled: bool", entries[0].signature)

    def test_empty_registration_and_unknown_callbacks_are_errors(self):
        with patch.object(operations, "source", return_value="enum Request {\n}\n"):
            with self.assertRaisesRegex(ValueError, "nonempty"):
                list(operations.rust_enum("source.rs", "worker.request", "Request"))
        with patch.object(operations, "source", return_value="enum Request {\n    Extra,\n}\n"), \
                patch.object(abi, "source", return_value="enum Request {\n    Extra,\n}\n"):
            data = review.index(operations.rust_enum("source.rs", "worker.request", "Request"))
            with self.assertRaisesRegex(ValueError, "worker.request/Extra"):
                review.routes_for(data, {})

    def test_new_typed_app_method_requires_a_separate_review(self):
        sample = '''
            // Method::new("streaming.test", 1, 0, "retired")
            const INFO: &str = r#"Method::new("streaming.test", 1, 0, "example")"#;
            const CALL: Method<Query, Reply> =
                Method::new("streaming.test", 2, 4, "new_action");
        '''
        source = self.root / "runtime/src/lib.rs"
        source.parent.mkdir(parents=True)
        source.write_text(sample, encoding="utf-8")
        with patch.object(operations, "ROOT", self.root), \
                patch.object(operations, "source", return_value=sample), \
                patch.object(abi, "source", return_value=sample):
            data = review.index(operations.group_methods())
            self.assertEqual(set(data), {"group.test/new_action"})
            with self.assertRaisesRegex(ValueError, "group.test/new_action"):
                review.routes_for(data, {})

    def test_unknown_endpoint_registration_fails(self):
        with patch.object(abi, "source", return_value="endpoints!(\n    new_endpoint,\n);"):
            with self.assertRaisesRegex(ValueError, "registered endpoint drift"):
                abi.registration({"bridge": []})

    def test_ledger_rejects_duplicate_stale_or_unreferenced_routes(self):
        operation = [("file:1", ["abi.native", "provider", self.operation.name])]
        traces = {"provider": self.trace}
        for rows, names, trace_set, message in [
            (operation * 2, [self.operation.key], traces, "duplicate"),
            (operation, [], traces, "stale"),
            (operation, [self.operation.key], {}, "unknown trace"),
            ([], [self.operation.key], traces, "unused trace"),
        ]:
            with self.subTest(error=message), self.assertRaisesRegex(ValueError, message):
                review.process_routes(rows, names, trace_set)
        with self.assertRaisesRegex(ValueError, "duplicate source"):
            review.index([self.operation, self.operation])

    def test_static_disposition_cannot_verify_or_elevate_an_owner(self):
        self.trace.validate("file:1", {"a"})
        for change in (dict(status="UUUUUV"), dict(status="UUUUU"), dict(role="application"),
                       dict(handler="absent"), dict(role="unknown")):
            with self.subTest(change=change), self.assertRaises(ValueError):
                replace(self.trace, **change).validate("file:1", {"a"})

    def test_windows_capture_attempt_has_a_separate_owner_mapping(self):
        contracts = abi.catalog.read_contracts()
        symbol = "streaming_host_plugins::interfaces::encoder::SignedEncoderProvider::playback_attempt_for_capture"
        key = ("host-plugins", symbol)
        baseline, _ = abi.catalog.read_parity(contracts, True)
        self.assertNotIn(key, baseline)
        lease = abi.catalog.target_mappings(contracts, True)["windows"][key]
        self.assertEqual((lease.strategy, lease.route), ("owner", "broker.encoder.attempt"))
        abi.code_anchor("host-plugins/src/interfaces/encoder/startup.rs",
                        "#[cfg(windows)] pub fn playback_attempt_for_capture(")

    def test_platform_restriction_takes_precedence_over_role(self):
        win = replace(self.operation, platform="windows")
        self.assertEqual(review.platform_status(win, self.trace)["linux_trusted"], "intentionally restricted")
        other = replace(self.operation, platform="macos")
        self.assertEqual(set(review.platform_status(other, self.trace).values()), {"intentionally restricted"})

    def observe(self, **changes):
        proof = dict(self.proof, **changes)
        header = review.OBSERVATION_COLUMNS
        self.ledger.write_text(header.replace(" ", "\t") + "\n" +
                               "\t".join(proof[name] for name in header.split()) + "\n", encoding="utf-8")
        data = dict(review.platform_status(self.operation, self.trace), evidence="Source only", audience="plugin")
        review.observations({self.operation.key: data}, self.ledger)
        return data

    def test_conformance_is_complete_but_does_not_change_any_worker_status(self):
        rows = {self.operation.key: dict(family=self.operation.family, linux_third_party="untested")}
        header = "domain\tmethod_or_prefix\tok\texpected_error\n"
        body = "native\tmedia.example\t2\t1\n"
        self.ledger.write_text(header + body)
        review.conformance(rows, self.ledger)
        result = rows[self.operation.key]
        self.assertEqual(result["linux_third_party"], "untested")
        self.assertIn("2 successful C status", result["linux_conformance"])
        self.ledger.write_text(header + body.replace("2\t1", "0\t0"))
        review.conformance(rows, self.ledger, platform="windows")
        self.assertIn("Omitted", result["windows_conformance"])
        self.assertIn("2 successful C status", result["linux_conformance"])
        for bad in ["", body * 2, body.replace("2\t1", "0\t0"),
                    body.replace("example", "other"), body.replace("2\t1", "-1\t1")]:
            self.ledger.write_text(header + bad)
            with self.subTest(bad=bad), self.assertRaises(ValueError):
                review.conformance(rows, self.ledger)

    def test_report_preserves_cell_identity_and_escapes_html(self):
        rows = {self.operation.key: {**review.platform_status(self.operation, self.trace),
                                     "declaration": "</script><b>&"}}
        cell = "linux_third_party"
        proof = ("isolated worker", "test:1", "output.log", "0" * 64, "</script>", "changed")
        proofs = {(self.operation.key, cell): proof}
        text = explorer.payload(rows, review.CELLS, proofs, "../evidence/")
        self.assertNotIn("<", text)
        data = json.loads(text)
        self.assertEqual(data["observations"], {"0": {cell: list(proof)}})
        self.assertEqual(data["strings"][data["records"][0][-1]], "</script><b>&")
        self.assertEqual(explorer.log_prefix(self.root / "reports", self.root / "evidence/table.tsv"),
                         "../evidence/")
        self.assertIsNone(explorer.log_prefix(self.root / "outputs/reports",
                                               self.root / "private/build/logs/table.tsv"))

    def test_restriction_proof_records_denial_without_reclassifying(self):
        result = self.observe(cell="windows_third_party", outcome="intentionally restricted",
                              effect="Approved peer succeeded while the unrelated observer was refused")
        self.assertEqual(result["windows_third_party"], "intentionally restricted")
        self.assertIn("observer was refused", result["evidence"])
        with self.assertRaisesRegex(ValueError, "restricted"):
            self.observe(outcome="intentionally restricted")
        with self.assertRaisesRegex(ValueError, "restricted"):
            self.observe(cell="windows_third_party", outcome="partial")

    def test_observation_changes_only_the_requested_cell(self):
        result = self.observe()
        self.assertEqual(result["linux_third_party"], "verified")
        self.assertEqual(result["linux_stock"], "untested")
        self.assertEqual(result["windows_stock"], "partial")
        self.assertIn(self.proof["sha256"], result["evidence"])
        self.assertEqual(self.observe(cell="windows_stock", outcome="partial")["windows_stock"], "partial")

    def test_no_proof_from_wrong_mode_missing_artifact_or_stale_log(self):
        for change in [
            dict(evidence="native fixture"), dict(evidence="unit test"),
            dict(cell="linux_trusted"), dict(cell="windows_stock"),
            dict(cell="windows_third_party"), dict(cell="macos_trusted"),
            dict(operation="abi.native/missing"), dict(log="../effect.log"),
            dict(test="scripts/check-sandbox.py#absent test anchor"),
            dict(marker="other effect"), dict(sha256="000"), dict(effect=""),
        ]:
            with self.subTest(change=change), self.assertRaises(ValueError):
                self.observe(**change)
        self.log.write_bytes(b"different run\n")
        with self.assertRaisesRegex(ValueError, "stale"):
            self.observe()


if __name__ == "__main__":
    unittest.main()
