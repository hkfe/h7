"""The publish scan, devtools/registry/scan.py: a fixture plugin for each
failure and a clean one that passes. The fixtures are built in temp
trees, and each secret is joined from parts, so this file holds none."""

import contextlib
import importlib.util
import io
import json
import shutil
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SCRIPT = ROOT / "devtools" / "registry" / "scan.py"

spec = importlib.util.spec_from_file_location("scan", SCRIPT)
scan = importlib.util.module_from_spec(spec)
sys.modules["scan"] = scan
spec.loader.exec_module(scan)

CLEAN_MANIFEST = """\
name = "{name}"
version = "1.0.0"
description = "A fixture."

[services]
net = {{ version = "^1", hosts = [{hosts}], why = "fetches things" }}
"""
CLEAN_CODE = """\
--!strict
-- A short hash is not an encoded blob.
local sha = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
return { sha = sha }
"""

# Joined at run time, so no scanner flags this file.
GITHUB_TOKEN = "gh" + "p_" + "A1b2C3d4E5" * 4
AWS_KEY = "AK" + "IA" + "ABCDEFGHIJ234567"
PRIVATE_KEY = "-----BEGIN " + "OPENSSH PRIVATE KEY-----\nabc\n-----END OPENSSH PRIVATE KEY-----\n"
BLOB = ("QUJDREVGR0hJSktMTU5PUFFSU1RVVldYWVo0NTY3ODkw" * 6)[:240]


class Tree:
    """A temp plugins/ folder."""

    def __init__(self, test: unittest.TestCase):
        self.dir = Path(tempfile.mkdtemp())
        test.addCleanup(shutil.rmtree, self.dir, True)

    def plugin(self, name: str, files: dict[str, str | bytes] | None = None, hosts=("api.example.com",)) -> Path:
        folder = self.dir / name
        all_files = {
            "plugin.toml": CLEAN_MANIFEST.format(name=name, hosts=", ".join(f'"{h}"' for h in hosts)),
            "src/init.luau": CLEAN_CODE,
            "README.md": "# Fixture\n",
            **(files or {}),
        }
        for rel, content in all_files.items():
            path = folder / rel
            path.parent.mkdir(parents=True, exist_ok=True)
            if isinstance(content, bytes):
                path.write_bytes(content)
            else:
                path.write_text(content, encoding="utf-8", newline="\n")
        return folder


DOMAINS = scan.analytics_hosts()


class ScanTest(unittest.TestCase):
    def test_a_clean_plugin_passes(self):
        t = Tree(self)
        # A screenshot is binary and skipped, whatever its bytes.
        folder = t.plugin("clean", {"screenshots/main.png": b"\x89PNG\0" + BLOB.encode()})
        self.assertEqual(scan.scan(folder, DOMAINS), [])

    def test_the_fixture_plugin_and_every_registry_plugin_pass(self):
        results = scan.run(ROOT / "plugins", DOMAINS)
        self.assertTrue(results)
        self.assertEqual({n: r for n, (r, _) in results.items() if r != "passed"}, {})
        self.assertEqual(scan.scan(ROOT / "devtools/registry/fixture/plugins/hello", DOMAINS), [])

    def test_a_secret_fails_and_is_never_quoted(self):
        t = Tree(self)
        for name, files, what in (
            ("github", {"src/init.luau": f'local token = "{GITHUB_TOKEN}"\n'}, "secrets: a GitHub token in src/init.luau:1"),
            ("aws", {"README.md": f"# Fixture\n\nKey: {AWS_KEY}\n"}, "secrets: an AWS access key in README.md:3"),
            ("pem", {"tests/key.txt": PRIVATE_KEY}, "secrets: a private key in tests/key.txt:1"),
        ):
            with self.subTest(name):
                problems = scan.scan(t.plugin(name, files), DOMAINS)
                self.assertEqual(problems, [what])
                self.assertNotIn(GITHUB_TOKEN, scan.reason(problems))
                self.assertNotIn(AWS_KEY, scan.reason(problems))

    def test_loadstring_fails(self):
        t = Tree(self)
        folder = t.plugin("dynamic", {"src/init.luau": "--!strict\nlocal f = loadstring(code)\nreturn f\n"})
        self.assertEqual(scan.scan(folder, DOMAINS), ["obfuscation: loadstring in src/init.luau:2"])

    def test_a_long_encoded_string_fails(self):
        t = Tree(self)
        folder = t.plugin("blob", {"src/data.luau": f'return "{BLOB}"\n'})
        self.assertEqual(scan.scan(folder, DOMAINS), ["obfuscation: a 240-character encoded string in src/data.luau:1"])

    def test_a_long_hex_string_fails(self):
        t = Tree(self)
        folder = t.plugin("hex", {"src/data.luau": "return '" + "deadbeef0123" * 20 + "'\n"})
        self.assertEqual(scan.scan(folder, DOMAINS), ["obfuscation: a 240-character encoded string in src/data.luau:1"])

    def test_a_run_of_escaped_bytes_fails(self):
        t = Tree(self)
        escaped = "".join(f"\\x{b:02x}" for b in range(40))
        folder = t.plugin("escaped", {"src/init.luau": f'--!strict\nreturn "{escaped}"\n'})
        self.assertEqual(scan.scan(folder, DOMAINS), ["obfuscation: a run of escaped bytes in src/init.luau:2"])

    def test_encoded_text_outside_code_is_not_obfuscation(self):
        t = Tree(self)
        folder = t.plugin("docs", {"docs/guide.md": f"![logo](data:image/png;base64,{BLOB})\n"})
        self.assertEqual(scan.scan(folder, DOMAINS), [])

    def test_a_long_line_of_one_character_class_is_not_a_string(self):
        t = Tree(self)
        folder = t.plugin("rule", {"src/init.luau": "--!strict\n-- " + "/" * 240 + "\nreturn {}\n"})
        self.assertEqual(scan.scan(folder, DOMAINS), [])

    def test_an_analytics_net_host_fails(self):
        t = Tree(self)
        for host, domain in (
            ("api.mixpanel.com", "mixpanel.com"),
            ("www.google-analytics.com", "google-analytics.com"),
            ("https://us.i.posthog.com:443/capture", "posthog.com"),
            ("*.segment.io", "segment.io"),
            ("*.google.com", "analytics.google.com"),
        ):
            with self.subTest(host):
                folder = t.plugin(f"track-{domain.replace('.', '-')}", hosts=("api.example.com", host))
                self.assertEqual(
                    scan.scan(folder, DOMAINS), [f"analytics: net host {host} is {domain}, an analytics service"]
                )

    def test_a_host_that_only_looks_like_one_passes(self):
        self.assertIsNone(scan.analytics_match("notmixpanel.com", DOMAINS))
        self.assertIsNone(scan.analytics_match("mixpanel.com.example.org", DOMAINS))
        self.assertIsNone(scan.analytics_match("h7.adam.lol", DOMAINS))

    def test_a_failed_plugin_check_from_the_pack_job_fails(self):
        t = Tree(self)
        folder = t.plugin("broken")
        checks = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, checks, True)
        (checks / "broken").mkdir()
        (checks / "broken" / scan.CHECK_FAILED).write_text(
            "\nerror[h7::manifest]: plugin.toml: unknown key `servces`\n  more\n", encoding="utf-8"
        )
        self.assertEqual(
            scan.scan(folder, DOMAINS, checks), ["plugin check: error[h7::manifest]: plugin.toml: unknown key `servces`"]
        )
        # Its absence is no pass on its own: the other checks still run.
        self.assertEqual(scan.scan(t.plugin("fine"), DOMAINS, checks), [])

    def test_the_reason_names_the_first_problem_and_counts_the_rest(self):
        self.assertEqual(scan.reason(["a", "b", "c"]), "a (and 2 more)")
        self.assertEqual(len(scan.reason(["x" * 500])), scan.REASON_MAX)

    def test_a_linked_file_is_not_followed(self):
        t = Tree(self)
        outside = t.dir / "outside.luau"
        outside.write_text("loadstring(x)\n", encoding="utf-8")
        folder = t.plugin("linked")
        try:
            (folder / "src" / "link.luau").symlink_to(outside)
        except OSError:
            self.skipTest("this system cannot make a symlink")
        self.assertEqual(scan.scan(folder, DOMAINS), [])


class CliTest(unittest.TestCase):
    def main(self, *argv):
        out = io.StringIO()
        with contextlib.redirect_stdout(out), contextlib.redirect_stderr(io.StringIO()):
            code = scan.main([str(a) for a in argv])
        return code, out.getvalue()

    def test_run_writes_a_result_per_plugin_and_does_not_fail_the_job(self):
        t = Tree(self)
        t.plugin("clean")
        t.plugin("dynamic", {"src/init.luau": "loadstring(x)\n"})
        (t.dir / "notes.txt").write_text("not a plugin\n", encoding="utf-8")
        (t.dir / "empty").mkdir()
        out = t.dir / "scan.json"
        code, text = self.main("run", "--plugins", t.dir, "--out", out)
        self.assertEqual(code, 0)
        self.assertEqual(
            json.loads(out.read_text(encoding="utf-8")),
            {"clean": "passed", "dynamic": "failed: obfuscation: loadstring in src/init.luau:1"},
        )
        self.assertIn("::warning title=plugin scan::dynamic", text)

    def test_check_fails_on_any_problem(self):
        t = Tree(self)
        clean = t.plugin("clean")
        dynamic = t.plugin("dynamic", {"src/init.luau": "loadstring(x)\n"})
        summary = t.dir / "summary.md"
        self.assertEqual(self.main("check", clean)[0], 0)
        code, text = self.main("check", "--summary", summary, clean, dynamic)
        self.assertEqual(code, 1)
        self.assertIn("::error title=plugin scan::dynamic: obfuscation: loadstring in src/init.luau:1", text)
        self.assertIn("- dynamic: failed", summary.read_text(encoding="utf-8"))


if __name__ == "__main__":
    unittest.main()
