"""The apis/ reader and `--check` (devtools/apigen/gen.py)."""

import io
import os
import shutil
import stat
import sys
import tempfile
import unittest
from contextlib import redirect_stdout
from pathlib import Path

APIGEN = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(APIGEN))

import gen  # noqa: E402
from gen import ApiError, load  # noqa: E402

FIXTURES = Path(__file__).resolve().parent / "fixtures" / "apis"
REPO = APIGEN.parents[1]


def remove_tree(path):
    """shutil.rmtree that also removes read-only files (git's objects on Windows)."""
    def retry(func, target, _info):
        os.chmod(target, stat.S_IWRITE)
        func(target)

    if sys.version_info >= (3, 12):
        shutil.rmtree(path, onexc=retry)
    else:
        shutil.rmtree(path, onerror=retry)


class Temp(unittest.TestCase):
    """A writable copy of the fixture apis/ in self.apis."""

    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp())
        self.addCleanup(remove_tree, self.tmp)
        self.apis = self.tmp / "apis"
        shutil.copytree(FIXTURES, self.apis)

    def edit(self, rel, old, new):
        path = self.apis / rel
        text = path.read_text(encoding="utf-8")
        self.assertIn(old, text)
        path.write_text(text.replace(old, new), encoding="utf-8")

    def assertRefused(self, fragment):
        with self.assertRaises(ApiError) as ctx:
            load(self.apis)
        self.assertIn(fragment, str(ctx.exception))


class LoadTest(unittest.TestCase):
    def setUp(self):
        self.api = load(FIXTURES)

    def test_index(self):
        self.assertEqual(self.api.epoch, 2)
        self.assertEqual(self.api.bundle, "server/h7-api/types/h7.d.luau")
        self.assertEqual(self.api.sets, {"core": ["Alpha"], "extra": ["Beta"]})

    def test_services_in_index_order(self):
        self.assertEqual([s.name for s in self.api.services], ["Alpha", "Beta"])
        beta = self.api.service("Beta")
        self.assertEqual((beta.key, beta.version, beta.set, beta.stability), ("beta", (2, 1, 0), "extra", "preview"))
        self.assertEqual(beta.version_text, "2.1.0")
        self.assertEqual(beta.sensitivity, "sensitive")
        self.assertEqual(beta.plain, "Reaches {hosts}")
        self.assertEqual(sorted(beta.scopes), ["admin", "read", "write"])
        self.assertEqual(beta.scopes["write"]["implies"], ["read"])
        self.assertEqual(beta.params["hosts"]["type"], "hosts")
        self.assertEqual(beta.depends, [])
        self.assertIsNone(self.api.service("Gamma"))

    def test_main_file_first_then_by_name(self):
        beta = self.api.service("Beta")
        self.assertEqual([m.path for m in beta.modules], ["beta/Beta.d.luau", "beta/Item.d.luau"])
        self.assertEqual([t.name for t in beta.types], ["Item"])
        self.assertEqual([c.name for c in beta.classes], ["Beta"])

    def test_shared_and_test_files(self):
        self.assertEqual([m.path for m in self.api.shared], ["_shared/Core.d.luau", "_shared/Global.d.luau"])
        self.assertEqual([m.path for m in self.api.test], ["_test/Harness.d.luau"])

    def test_changelog_versions(self):
        self.assertEqual(self.api.service("Beta").changelog, {"2.1.0": "2026-12-10", "2.0.0": "2026-12-01"})


class RefuseTest(Temp):
    def test_missing_index(self):
        (self.apis / "apis.toml").unlink()
        self.assertRefused("apis.toml: missing")

    def test_bad_toml(self):
        (self.apis / "alpha" / "service.toml").write_text("name = \n", encoding="utf-8")
        self.assertRefused("alpha/service.toml: not valid TOML")

    def test_missing_key(self):
        self.edit("alpha/service.toml", 'plain = "Does alpha things"\n', "")
        self.assertRefused("alpha/service.toml: missing plain")

    def test_bad_version(self):
        self.edit("alpha/service.toml", '"2.0.0"', '"2.0"')
        self.assertRefused("alpha/service.toml: version 2.0 is not MAJOR.MINOR.PATCH")

    def test_name_must_match_the_index(self):
        self.edit("alpha/service.toml", 'name = "Alpha"', 'name = "Alfa"')
        self.assertRefused("alpha/service.toml: name Alfa, but apis.toml lists Alpha")

    def test_missing_main_file(self):
        (self.apis / "alpha" / "Alpha.d.luau").unlink()
        self.assertRefused("alpha/Alpha.d.luau: missing")

    def test_parse_error_names_the_file(self):
        self.edit("alpha/Alpha.d.luau", "end\n", "")
        self.assertRefused("alpha/Alpha.d.luau:12: unclosed")

    def test_service_file_cannot_declare_a_global(self):
        self.edit("alpha/Alpha.d.luau", "declare extern type Alpha", "declare later: number\n\ndeclare extern type Alpha")
        self.assertRefused("alpha/Alpha.d.luau:12: declare later: a service file cannot declare a global")


class CheckTest(Temp):
    def run_main(self, *args, emitters=None, owned=None):
        out = io.StringIO()
        saved = gen.EMITTERS, gen.OWNED
        if emitters is not None:
            gen.EMITTERS = emitters
        if owned is not None:
            gen.OWNED = owned
        try:
            with redirect_stdout(out):
                code = gen.main([*args, "--apis", str(self.apis), "--root", str(self.tmp)])
        finally:
            gen.EMITTERS, gen.OWNED = saved
        return code, out.getvalue()

    @staticmethod
    def names(api):
        return {"out/names.txt": "".join(f"{s.name}\n" for s in api.services)}

    def test_list_prints_every_output_and_writes_nothing(self):
        code, out = self.run_main("--list", emitters=[self.names, lambda api: {"a/first.rs": "x\n"}])
        self.assertEqual(code, 0)
        self.assertEqual(out.splitlines(), ["a/first.rs", "out/names.txt"])
        self.assertFalse((self.tmp / "out").exists())

    def test_check_with_no_emitters_only_loads(self):
        self.assertEqual(self.run_main("--check", emitters=[]), (0, ""))

    def test_check_fails_on_a_broken_apis(self):
        self.edit("alpha/Alpha.d.luau", "end\n", "")
        code, out = self.run_main("--check", emitters=[])
        self.assertEqual(code, 1)
        self.assertIn("alpha/Alpha.d.luau:12: unclosed", out)

    def test_write_then_check(self):
        code, out = self.run_main("--check", emitters=[self.names])
        self.assertEqual(code, 1)
        self.assertIn("out/names.txt is out of date: run devtools/apigen/gen.py", out)
        self.assertEqual(self.run_main(emitters=[self.names]), (0, ""))
        self.assertEqual((self.tmp / "out" / "names.txt").read_bytes(), b"Alpha\nBeta\n")
        self.assertEqual(self.run_main("--check", emitters=[self.names]), (0, ""))
        self.edit("alpha/service.toml", 'name = "Alpha"', 'name = "Alpha"')
        (self.tmp / "out" / "names.txt").write_text("Alpha\n", encoding="utf-8")
        self.assertEqual(self.run_main("--check", emitters=[self.names])[0], 1)

    def test_crlf_checkout_is_up_to_date(self):
        out = self.tmp / "out"
        out.mkdir()
        (out / "names.txt").write_bytes(b"Alpha\r\nBeta\r\n")
        self.assertEqual(self.run_main("--check", emitters=[self.names]), (0, ""))

    def test_a_stray_file_in_an_owned_folder_is_stale(self):
        self.assertEqual(self.run_main(emitters=[self.names], owned=["out"]), (0, ""))
        stray = self.tmp / "out" / "old" / "gone.md"
        stray.parent.mkdir()
        stray.write_text("<!-- @generated by devtools/apigen from apis/old/. Do not edit. -->\n", encoding="utf-8")
        code, out = self.run_main("--check", emitters=[self.names], owned=["out"])
        self.assertEqual(code, 1)
        self.assertIn("out/old/gone.md is no longer generated", out)
        self.assertTrue(stray.is_file())
        self.assertEqual(self.run_main(emitters=[self.names], owned=["out"]),
                         (0, "removed out/old/gone.md: no longer generated\n"))
        self.assertFalse(stray.exists())
        self.assertTrue((self.tmp / "out" / "names.txt").is_file())
        self.assertEqual(self.run_main("--check", emitters=[self.names], owned=["out"]), (0, ""))

    def test_a_hand_written_file_in_an_owned_folder_is_kept(self):
        hand = self.tmp / "out" / "mod.rs"
        hand.parent.mkdir()
        hand.write_text("pub mod registry;\n", encoding="utf-8")
        for args in [(), ("--check",)]:
            code, out = self.run_main(*args, emitters=[self.names], owned=["out"])
            self.assertEqual(code, 1)
            self.assertIn("apigen: out/mod.rs: not generated by apigen, but its folder is", out)
            self.assertEqual(hand.read_text(encoding="utf-8"), "pub mod registry;\n")
            # Refused before writing anything.
            self.assertFalse((self.tmp / "out" / "names.txt").exists())

    def test_a_fixture_apis_does_not_sweep_the_root(self):
        root = self.tmp / "root"
        page = root / "out" / "real.md"
        page.parent.mkdir(parents=True)
        page.write_text("<!-- @generated by devtools/apigen from apis/real/. Do not edit. -->\n", encoding="utf-8")
        saved = gen.EMITTERS, gen.OWNED
        gen.EMITTERS, gen.OWNED = [self.names], ["out"]
        out = io.StringIO()
        try:
            with redirect_stdout(out):
                code = gen.main(["--apis", str(self.apis), "--root", str(root)])
        finally:
            gen.EMITTERS, gen.OWNED = saved
        self.assertEqual(code, 0, out.getvalue())
        self.assertIn("not removing stale files", out.getvalue())
        self.assertTrue(page.is_file())

    def test_default_owned_folders(self):
        self.assertEqual(gen.default_owned(),
                         ["docs/plugins/api", "server/h7-manifest/src/gen", "server/h7-api/src/gen"])

    def test_two_emitters_cannot_write_one_file(self):
        code, out = self.run_main(emitters=[self.names, self.names])
        self.assertEqual(code, 1)
        self.assertIn("out/names.txt: written by two emitters", out)


class RealApisTest(unittest.TestCase):
    def test_repo_apis_loads(self):
        api = load(REPO / "apis")
        self.assertEqual(api.epoch, 2)
        self.assertEqual(len(api.services), 27)
        tasks = api.service("Tasks")
        self.assertEqual([m.name for m in tasks.classes[0].members],
                         ["Delay", "Every", "Spawn", "Sleep", "Debounce", "Now"])
        self.assertEqual(tasks.changelog.get("2.0.0"), "unreleased")

    def test_repo_check_is_clean(self):
        out = io.StringIO()
        with redirect_stdout(out):
            self.assertEqual(gen.main(["--check"]), 0, out.getvalue())


if __name__ == "__main__":
    unittest.main()
