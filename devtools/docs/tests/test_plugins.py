"""The plugin directory (devtools/docs/h7docs/plugins.py): one page listing
the plugins in plugins/, linking to the library, with no page per plugin
and nothing from the frozen v1 index."""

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

REGISTRY = """# a comment
[plugins.a]
tier = "official"
default = true  # ships

[plugins.b]
tier = "community"

[plugins.c]
tier = "official"
default = false

[plugins.c.yanked]
"0.1.0" = "broken"
"""


class Fixture:
    def __init__(self, manifests, registry=REGISTRY, v1=None):
        self.root = Path(tempfile.mkdtemp())
        folders = self.root / "plugins"
        folders.mkdir()
        (folders / "registry.toml").write_text(registry, encoding="utf-8")
        for name, text in manifests.items():
            (folders / name).mkdir()
            (folders / name / "plugin.toml").write_text(text, encoding="utf-8")
        if v1 is not None:
            (self.root / "plugin-registry").mkdir()
            (self.root / "plugin-registry" / "index.json").write_text(json.dumps(v1), encoding="utf-8")

    def close(self):
        shutil.rmtree(self.root)


class PluginsTest(unittest.TestCase):
    def fixture(self, *args, **kwargs):
        f = Fixture(*args, **kwargs)
        self.addCleanup(f.close)
        return f

    def test_defaults_come_from_registry_toml(self):
        f = self.fixture({})
        self.assertEqual(plugins.defaults(f.root / "plugins" / "registry.toml"), ["a"])

    def test_one_page_listing_the_plugin_folders_defaults_first(self):
        f = self.fixture(
            {
                "b": 'schema = 3\nname = "b"\ndescription = "Bee"\n[services]\nui = "^2.0"\n',
                "a": 'name = "a"\ndescription = "Ay"\n',
            },
            v1={"format": 1, "plugins": {"gone": {"version": "0.4.0", "default": True}}},
        )
        (f.root / "plugins" / "not-a-plugin").mkdir()
        section = plugins.load_plugins(f.root)
        self.assertEqual([p.slug for p in section.pages], ["directory"])
        page = section.pages[0]
        self.assertEqual(page.url, "/docs/plugins/directory")
        body = page.body
        self.assertLess(body.index(">a</a>"), body.index(">b</a>"))
        self.assertIn('<a href="https://h7.adam.lol/plugins/a">a</a> <span class="tag">default</span>', body)
        self.assertIn('<a href="https://h7.adam.lol/plugins/b">b</a></td>', body)
        self.assertIn("Bee", body)
        self.assertIn('href="https://h7.adam.lol/plugins"', body)
        # The frozen v1 index is not read: its removed plugins never show.
        self.assertNotIn("gone", body)
        self.assertNotIn("not-a-plugin", body)

    def test_a_plugin_for_an_older_h7_is_marked_and_listed_last(self):
        registry = REGISTRY.replace('[plugins.b]\n', '[plugins.b]\nh7 = "<0.6.0"  # built on H7 0.5\'s services\n')
        f = self.fixture({n: f'name = "{n}"\n' for n in "abc"}, registry=registry)
        self.assertEqual(plugins.h7_ranges(f.root / "plugins" / "registry.toml"), {"b": "<0.6.0"})
        body = plugins.load_plugins(f.root).pages[0].body
        self.assertIn('<a href="https://h7.adam.lol/plugins/b">b</a> <span class="tag">for H7 0.5</span>', body)
        self.assertLess(body.index(">c</a>"), body.index(">b</a>"))
        self.assertIn("The ones marked for an older H7", body)

    def test_the_manifest_reader_stops_at_the_first_table(self):
        f = self.fixture({"p": 'name = "p"\nauthors = ["x", "y"]  # who\n[commands.p]\ndescription = "no"\n'})
        m = plugins.read_manifest(f.root / "plugins" / "p" / "plugin.toml")
        self.assertEqual(m, {"name": "p", "authors": ["x", "y"]})

    def test_manifest_text_is_escaped(self):
        evil = '<script>alert(1)</script>\\" onmouseover=\\"x'
        f = self.fixture({"p": f'name = "p"\ndescription = "{evil}"\n'})
        out = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, out)
        render.write_site(out, [plugins.load_plugins(f.root)], "1.0.0")
        for path in out.rglob("*.html"):
            text = path.read_text(encoding="utf-8")
            self.assertNotIn("<script>", text, path)
            self.assertNotIn('" onmouseover="', text, path)

    def test_this_repo(self):
        section = plugins.load_plugins(ROOT)
        guide = model.load_guide(ROOT)
        out = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, out)
        render.write_site(out, [guide, section], "1.0.0")
        text = (out / "plugins" / "directory.html").read_text(encoding="utf-8")
        for name in plugins.plugin_names(ROOT):
            self.assertIn(f'href="https://h7.adam.lol/plugins/{name}"', text)
        self.assertIn("motion", plugins.defaults(ROOT / "plugins" / "registry.toml"))
        # Plugins 0.5 removed (spec 16.3) are not listed, nor given pages.
        for gone in ["search", "timeline", "celebrate"]:
            self.assertNotIn(f"/plugins/{gone}\"", text)
            self.assertFalse((out / "plugins" / f"{gone}.html").exists(), gone)
        self.assertEqual(sorted(p.name for p in (out / "plugins").glob("*.html")), ["directory.html"])


if __name__ == "__main__":
    unittest.main()
