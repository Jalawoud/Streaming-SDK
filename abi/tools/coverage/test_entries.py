"""Run with python3 -B abi/tools/coverage/test_entries.py."""

from pathlib import Path
from tempfile import TemporaryDirectory
from unittest import TestCase, main
from unittest.mock import patch

from entries import Matcher, normalized, source_line
from verify import raw_profiles


class EntryTests(TestCase):
    def test_owners_and_closures(self):
        self.assertEqual(normalized("<a::T<Vec<u8>>>::f::<b::U>"), "a::T::f")
        self.assertEqual(normalized("<a::T<X> as b::Protocol<Y>>::f"), "b::Protocol::f")
        self.assertEqual(normalized("a::f::<b::T, a::g::{closure#0}>"), "a::f")
        self.assertIsNone(normalized("a::f::{closure#0}"))
        self.assertIsNone(normalized("<a::X as b::T::f"))

    def test_stale_doc(self):
        row = dict(begin=1, end=1, operation="a::f")
        with self.assertRaises(ValueError):
            source_line(["pub fn g() {}"], row)

    @patch("verify.raw_profile")
    def test_missing_mixed_and_empty_profiles(self, raw):
        with TemporaryDirectory() as temp:
            root = Path(temp)
            folder = root / "c" / "suite"
            folder.mkdir(parents=True)
            args = root, "c", ["suite"], "sdk", {}, []
            with self.assertRaisesRegex(ValueError, "Missing"):
                raw_profiles(*args)
            (folder / "one.profraw").touch()
            raw.return_value = "other", 1
            with self.assertRaisesRegex(ValueError, "different binary"):
                raw_profiles(*args)
            raw.return_value = "sdk", 0
            with self.assertRaisesRegex(ValueError, "No SDK dispatches"):
                raw_profiles(*args)

    @patch("entries.demangle", side_effect=lambda names: {name: name for name in names})
    def test_shared_source_and_macro(self, _):
        with TemporaryDirectory() as temp:
            root = Path(temp)
            source = root / "shared.rs"
            source.write_text("pub fn f() {}\nmacro_rules! make {\n"
                              "    pub fn g() {}\n}\nmake! {}\n")
            rows = [
                dict(operation=name, file="shared.rs", has_body=True,
                     begin=line, end=line, kind="free")
                for name, line in [("a::f", 1), ("b::f", 1), ("a::g", 5)]
            ]
            matcher = Matcher(root, {"domains": [], "operations": rows})

            def record(name, line, count):
                return dict(name=name, count=count, filenames=[str(source)],
                            regions=[[line, 1, line, 8, count, 0, 0, 0]])

            matcher.add("c", [record("a::f", 1, 2), record("b::f", 1, 0),
                              record("b::f::{closure#0}", 1, 9), record("a::g", 3, 4)])
            matcher.add("rust", [record("a::f", 2, 4), record("b::f", 1, 3)])
            self.assertEqual([r["entry_counts"] for r in rows],
                             [{"c": 2}, {"rust": 3}, {"c": 4}])
            self.assertEqual([r["llvm_records"] for r in rows], [1, 1, 1])
            self.assertEqual(rows[2]["entry_line"], 3)


if __name__ == "__main__":
    main()
