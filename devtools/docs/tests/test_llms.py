"""llms.txt and the plain text pages (devtools/docs/llms.py, plugin API v3
16.4). Python 3.9, standard library only."""

import shutil
import sys
import tempfile
import unittest
from pathlib import Path

DOCS = Path(__file__).resolve().parents[1]
ROOT = DOCS.parents[1]
sys.path.insert(0, str(DOCS))

import build  # noqa: E402
import llms  # noqa: E402
from h7docs.model import Page, Section  # noqa: E402

GOLDEN = """# H7 plugins

> H7 plugins are Luau. Each one declares the services it uses in plugin.toml and gets them with h7:GetService. These are the plugin guides, the manifest and the plugin API reference of H7 1.2.3, each page as plain text (Markdown).

## Writing plugins

- [Writing plugins](https://h7.adam.lol/docs/plugins/index.md): Build, test and publish a plugin for H7.
- [Your first plugin](https://h7.adam.lol/docs/plugins/first-plugin.md): Make a plugin with a command.

## Plugin API

- [Hooks](https://h7.adam.lol/docs/plugins/api/hooks.md): Hook points: fixed moments of a turn.

## Manifest and contract

- [Plugin manifest](https://h7.adam.lol/docs/api/manifest.md): Every plugin folder has a plugin.toml.
"""


def sections():
    guide = Section("guide", "Guide", [Page("guide", "install", "Install", 1, "Run the script.")])
    index = Page(
        "plugins",
        "index",
        "Writing plugins",
        0,
        '<p>Start here.</p><ul class="pages"><li><a href="/docs/plugins/first-plugin">Your first plugin</a> <span>Make one.</span></li></ul>',
        description="Build, test and publish a plugin for H7.",
        html=True,
    )
    first = Page("plugins", "first-plugin", "Your first plugin", 1, "Text.\n", description="Make a plugin with a command.")
    hooks = Page(
        "plugins/api",
        "hooks",
        "Hooks",
        1000,
        "Hook points: fixed moments of a turn. Runs inside the plugin runtime.\n\n## Points\n\n### tool.check\n",
    )
    manifest = Page("api", "manifest", "Plugin manifest", 2, "Every plugin folder has a plugin.toml. H7 reads it first.\n")
    # The site lists the manifest section first; llms.txt lists it last.
    return [
        guide,
        Section("api", "Plugin API", [manifest]),
        Section("plugins", "Writing plugins", [index, first]),
        Section("api", "Plugin API", [hooks]),
    ]


class LlmsTest(unittest.TestCase):
    def test_llms_txt_lists_every_plugin_page_as_plain_text(self):
        self.assertEqual(llms.llms_txt(sections(), "1.2.3"), GOLDEN)

    def test_each_plugin_page_gets_a_plain_text_copy(self):
        out = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, out)
        written = llms.write(out, sections(), "1.2.3")
        self.assertEqual(
            sorted(p.relative_to(out).as_posix() for p in written),
            ["api/manifest.md", "llms.txt", "plugins/api/hooks.md", "plugins/first-plugin.md", "plugins/index.md"],
        )
        self.assertFalse((out / "guide").exists())
        self.assertEqual(
            (out / "plugins" / "api" / "hooks.md").read_text(encoding="utf-8"),
            "# Hooks\n\nHook points: fixed moments of a turn. Runs inside the plugin runtime.\n\n## Points\n\n### tool.check\n",
        )
        # An HTML page loses its tags and keeps its links.
        self.assertEqual(
            (out / "plugins" / "index.md").read_text(encoding="utf-8"),
            "# Writing plugins\n\nStart here.\n- [Your first plugin](https://h7.adam.lol/docs/plugins/first-plugin): Make one.\n",
        )

    def test_a_page_without_a_description_gives_its_first_sentence(self):
        page = Page("plugins/api", "ui", "UI", 1, "| a | b |\n\nThe plugin's UI. More.\n")
        self.assertEqual(llms.first_sentence(page), "The plugin's UI.")


class RepoTest(unittest.TestCase):
    def test_the_repo_lists_the_guides_and_the_reference(self):
        text = llms.llms_txt(build.sections(ROOT), "dev")
        for url in [
            "/docs/plugins/index.md",
            "/docs/plugins/first-plugin.md",
            "/docs/plugins/api/index.md",
            "/docs/plugins/api/hooks.md",
            "/docs/plugins/api/events.md",
            "/docs/plugins/api/error-classes.md",
            "/docs/api/manifest.md",
        ]:
            self.assertIn(f"({llms.SITE}{url})", text)
        # Only plugin pages: not the guide, nor the older API's reference.
        self.assertNotIn("/docs/guide/", text)
        self.assertNotIn("/docs/api/reference", text)


if __name__ == "__main__":
    unittest.main()
