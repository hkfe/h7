"""The plugin directory (devtools/docs/h7docs/plugins.py): index formats,
the manifest reader, escaping, and the pages for this repo's registry."""

import json
import shutil
import sys
import tempfile
import unittest
from pathlib import Path

DOCS = Path(__file__).resolve().parents[1]
ROOT = DOCS.parents[1]
sys.path.insert(0, str(DOCS))

from h7docs import model, plugins, render  # noqa: E402


class Fixture:
    def __init__(self, index, manifests=None):
        self.root = Path(tempfile.mkdtemp())
        reg = self.root / "plugin-registry"
        reg.mkdir()
        (reg / "index.json").write_text(json.dumps(index), encoding="utf-8")
        folders = self.root / "plugins"
        folders.mkdir()
        for name, text in (manifests or {}).items():
            (folders / name).mkdir()
            (folders / name / "plugin.toml").write_text(text, encoding="utf-8")

    def close(self):
        shutil.rmtree(self.root)


class PluginsTest(unittest.TestCase):
    def fixture(self, index, manifests=None):
        f = Fixture(index, manifests)
        self.addCleanup(f.close)
        return f

    def test_format_1_keys_are_names_and_default_is_false_when_missing(self):
        f = self.fixture({"format": 1, "plugins": {"b": {"version": "1"}, "a": {"version": "2", "default": True}}})
        index = plugins.load_index(f.root / "plugin-registry")
        self.assertEqual(index["b"]["default"], False)
        section = plugins.load_plugins(f.root)
        # The directory first, then the defaults, then the rest.
        self.assertEqual([p.slug for p in section.pages], ["directory", "a", "b"])
        self.assertEqual(section.pages[0].url, "/docs/plugins/directory")

    def test_a_list_of_entries_with_names(self):
        f = self.fixture({"format": 2, "plugins": [{"name": "x", "version": "1"}]})
        self.assertEqual(list(plugins.load_index(f.root / "plugin-registry")), ["x"])

    def test_schema_2_plugins_come_from_index_v2(self):
        f = self.fixture({"format": 1, "plugins": {"old": {"version": "1"}}})
        v2 = {
            "format": 2,
            "plugins": {
                "old": {"latest": "9", "versions": {"9": {}}},
                "new": {
                    "latest": "0.2.0",
                    "default": True,
                    "description": "New things",
                    "authors": ["a", "b"],
                    "versions": {
                        "0.1.0": {},
                        "0.2.0": {"dependencies": {"motion": "^0.3"}, "h7": {"min": "0.3.0"}},
                    },
                },
                "gone": {"latest": "1.0.0", "versions": {"1.0.0": {"yanked": "broken"}}},
            },
        }
        (f.root / "plugin-registry" / "index.v2.json").write_text(json.dumps(v2), encoding="utf-8")
        index = plugins.load_index(f.root / "plugin-registry")
        self.assertEqual(sorted(index), ["new", "old"])
        # index.json's entry stays as it is.
        self.assertEqual(index["old"]["version"], "1")
        new = index["new"]
        self.assertEqual(
            (new["version"], new["default"], new["requires"], new["min_h7"], new["author"]),
            ("0.2.0", True, ["motion"], "0.3.0", "a, b"),
        )

    def test_the_manifest_reader(self):
        f = self.fixture(
            {"format": 1, "plugins": {}},
            {"p": 'name = "p"\npermissions = ["model", "run"]  # why\nrun = ["gh"]\n[settings]\npermissions = ["no"]\n'},
        )
        m = plugins.read_manifest(f.root / "plugins" / "p" / "plugin.toml")
        self.assertEqual(m, {"name": "p", "permissions": ["model", "run"], "run": ["gh"]})

    def test_permissions_requires_and_newer_fields_show(self):
        f = self.fixture(
            {
                "format": 1,
                "plugins": {
                    "dep": {"version": "1"},
                    "p": {
                        "version": "1",
                        "requires": ["dep", "gone"],
                        "settings": {"every": {"description": "turns between checks"}},
                        "errors": ["E_NO_GH"],
                    },
                },
            },
            {"p": 'permissions = ["run"]\nrun = ["git"]\n'},
        )
        page = {p.slug: p for p in plugins.load_plugins(f.root).pages}["p"]
        self.assertIn('<a href="/docs/plugins/dep">dep</a>', page.body)
        self.assertIn("<li>gone</li>", page.body)
        self.assertIn("<code>run</code>", page.body)
        self.assertIn("<code>git</code>", page.body)
        self.assertIn("turns between checks", page.body)
        self.assertIn("E_NO_GH", page.body)

    def test_a_plugin_named_like_a_docs_page_is_refused_by_name(self):
        f = self.fixture({"format": 1, "plugins": {"directory": {"version": "1.0.0"}}})
        with self.assertRaisesRegex(model.DocsError, "the plugin directory would be at /docs/plugins/directory"):
            plugins.load_plugins(f.root)

    def test_permission_note_follows_the_server(self):
        note = plugins.permission_note
        self.assertIn("without asking", note(["model", "notify"], True))
        self.assertIn("same name", note(["model"], True))
        self.assertNotIn("without asking", note(["model"], False))
        self.assertIn("asks you once before the plugin", note(["model"], False))
        self.assertIn("even its own copy may use <code>history</code>", note(["history"], True))
        self.assertNotIn("without asking", note(["history"], True))
        self.assertIn("<code>index</code> is never asked for", note(["index"], False))
        self.assertNotIn("asks you once", note(["index"], False))
        self.assertIn("<code>manage</code> is never asked for in the app", note(["manage"], True))

    def test_registry_text_is_escaped(self):
        evil = '<script>alert(1)</script>" onmouseover="x'
        f = self.fixture({"format": 1, "plugins": {"p": {"version": evil, "description": evil, "author": evil}}})
        section = plugins.load_plugins(f.root)
        out = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, out)
        render.write_site(out, [section], "1.0.0")
        for path in out.rglob("*.html"):
            text = path.read_text(encoding="utf-8")
            self.assertNotIn("<script>", text, path)
            self.assertNotIn('" onmouseover="', text, path)

    def test_this_registry(self):
        section = plugins.load_plugins(ROOT)
        slugs = [p.slug for p in section.pages]
        self.assertIn("motion", slugs)
        self.assertIn("dispatch", slugs)
        guide = model.load_guide(ROOT)
        out = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, out)
        render.write_site(out, [guide, section], "1.0.0")
        self.assertTrue((out / "plugins" / "directory.html").is_file())
        text = (out / "plugins" / "dispatch.html").read_text(encoding="utf-8")
        self.assertIn("h7 plugin install dispatch", text)
        self.assertIn('<section class="table" data-label="Plugin facts"><table><tbody>', text)
        # A v1 plugin's page lists its permissions; the plugin API v2 ports
        # (M8) drop them, so take any plugin that still has them.
        v1 = [name for name in slugs
               if "permissions" in plugins.read_manifest(ROOT / "plugins" / name / "plugin.toml")]
        if v1:
            text = (out / "plugins" / f"{v1[0]}.html").read_text(encoding="utf-8")
            self.assertIn('<h2 id="permissions">Permissions</h2>', text)


if __name__ == "__main__":
    unittest.main()
