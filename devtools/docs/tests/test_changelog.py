"""The changelog page (devtools/docs/changelog.py, h7docs/changelog.py).
Python 3.9, standard library only."""

import shutil
import sys
import tempfile
import unittest
import xml.etree.ElementTree as ET
from pathlib import Path

DOCS = Path(__file__).resolve().parents[1]
ROOT = DOCS.parents[1]
sys.path.insert(0, str(DOCS))

from h7docs import changelog  # noqa: E402

NEW = """# Changelog

## [Unreleased]

### 2 January 2027

- **Not out yet.** Nobody sees this.
  Done by: Adam Bell (@hkfe)

## [0.6.3] - 2026-12-31

**Overall:** Plugins tell you when they are unwell. The desktop asks
before a looser mode.

### 30 December 2026

- **Desktop asks before a looser mode.** It says what changes.
  Done by: Ultan Breslin (@Bressie10)

### 31 December 2026

- **Plugins show their health.** The manager lists each plugin's problems
  and what to do about them.
  Technical: new `plugin.health()` call, `Plugin.health` in the
  state tree.
  Upgrading: restart the server once.
  Done by: Adam Bell (@hkfe), Ultan Breslin (@Bressie10)
- **See [the guide](docs/guide/plugins.md).** <script>alert(1)</script>
  Done by: @someone-else

### Upgrading

- Run `h7 update` twice.

## [0.6.2] - 2026-12-29

**Overall:** A smaller release.

### 29 December 2026

- **Faster start.** H7 opens in half the time.
  Done by: Adam Bell (@hkfe)
"""

OLD = """## [0.5.0] - 2026-12-24

### Added

- **Plugins get services.** Each one asks for what it uses.
- A second entry that wraps
  over two lines.

### Fixed

**Chats**

- The list scrolls again.

## [0.2.0] - 2026-12-18

Iteration 02: a new start.

### Added

- The first release.
"""


class Parse(unittest.TestCase):
    def test_released_only_newest_first(self):
        releases = changelog.parse(NEW + OLD)
        self.assertEqual([r.version for r in releases], ["0.6.3", "0.6.2", "0.5.0", "0.2.0"])

    def test_new_format(self):
        r = changelog.parse(NEW)[0]
        self.assertTrue(r.dated)
        self.assertEqual(r.overall, "Plugins tell you when they are unwell. The desktop asks before a looser mode.")
        # Days newest first, then the other headings.
        self.assertEqual([d.title for d in r.days], ["31 December 2026", "30 December 2026", ""])
        e = r.days[0].parts[0].blocks[0]
        self.assertEqual(e.text, "**Plugins show their health.** The manager lists each plugin's problems and what to do about them.")
        self.assertEqual(e.technical, "new `plugin.health()` call, `Plugin.health` in the state tree.")
        self.assertEqual(e.upgrading, "restart the server once.")
        self.assertEqual(e.done_by, "Adam Bell (@hkfe), Ultan Breslin (@Bressie10)")
        self.assertEqual(r.days[2].parts[0].label, "Upgrading")

    def test_old_format_goes_under_the_release_date(self):
        r = changelog.parse(OLD)[0]
        self.assertFalse(r.dated)
        self.assertEqual(r.overall, "")
        self.assertEqual(len(r.days), 1)
        self.assertEqual(r.days[0].title, "24 December 2026")
        self.assertEqual([p.label for p in r.days[0].parts], ["Added", "Fixed"])
        self.assertEqual(r.days[0].parts[0].blocks[1].text, "A second entry that wraps over two lines.")
        self.assertEqual(changelog.parse(OLD)[1].intro, ["Iteration 02: a new start."])

    def test_anchors(self):
        self.assertEqual(changelog.anchor("0.6.3"), "v0-6-3")
        self.assertEqual(changelog.anchor("1.0.0-rc.1"), "v1-0-0-rc-1")


class Page(unittest.TestCase):
    def setUp(self):
        self.page = changelog.page(changelog.parse(NEW + OLD))

    def test_never_shows_unreleased(self):
        self.assertNotIn("Unreleased", self.page)
        self.assertNotIn("Not out yet", self.page)

    def test_versions_days_and_links(self):
        p = self.page
        self.assertIn('id="v0-6-3"', p)
        self.assertIn('id="v0-6-3-2026-12-31"', p)
        self.assertIn('href="#v0-6-3-2026-12-31"', p)
        self.assertIn('<li><a href="#v0-6-2">0.6.2</a></li>', p)
        self.assertIn('href="https://github.com/hkfe/h7/releases/tag/v0.6.3"', p)
        self.assertIn('<time datetime="2026-12-31">31 December 2026</time>', p)
        self.assertLess(p.index('id="v0-6-3-2026-12-31"'), p.index('id="v0-6-3-2026-12-30"'))
        self.assertLess(p.index('id="v0-6-3"'), p.index('id="v0-6-2"'))
        # Only the newest release is open.
        self.assertEqual(p.count("<details class=\"cl-more\" open>"), 1)
        # The fold's line says what it holds, with no "+"/"-" marker that
        # would read as a Markdown bullet.
        self.assertIn('<summary><span class="cl-sum">', p)
        self.assertNotRegex(p, r"<summary>\s*[-+*] ")

    def test_overall_technical_and_credit(self):
        p = self.page
        self.assertIn('<p class="cl-label">Overall</p><p>Plugins tell you when they are unwell.', p)
        self.assertIn('<span class="cl-tag">Technical</span> new <code>plugin.health()</code>', p)
        self.assertIn('<span class="cl-tag">Upgrading</span> restart the server once.', p)
        self.assertIn(
            'Done by Adam Bell (<a href="https://github.com/hkfe">@hkfe</a>), '
            'Ultan Breslin (<a href="https://github.com/Bressie10">@Bressie10</a>)',
            p,
        )
        self.assertIn('<a href="https://github.com/someone-else">@someone-else</a>', p)

    def test_escapes_and_resolves_links(self):
        self.assertNotIn("<script>alert", self.page)
        self.assertIn("&lt;script&gt;", self.page)
        self.assertIn('href="https://github.com/hkfe/h7/blob/staging/docs/guide/plugins.md"', self.page)

    def test_headings_after_the_days(self):
        p = self.page
        self.assertIn('<a href="#v0-6-3-more">Upgrading</a>', p)
        self.assertIn('<a href="#v0-6-3-more">Upgrading <i>1</i></a>', p)
        self.assertNotIn("Also in this release", p)

    def test_old_sections(self):
        p = self.page
        self.assertIn('<ul class="rl-kinds" aria-label="Kinds of change in 0.5.0">', p)
        self.assertIn('<a href="#v0-5-0-2026-12-24-added">Added <i>2</i></a>', p)
        self.assertIn('<a href="#v0-5-0-2026-12-24-fixed">Fixed <i>1</i></a>', p)
        self.assertIn('id="v0-5-0-2026-12-24"', p)
        self.assertIn('<h4 class="cl-part" id="v0-5-0-2026-12-24-added">Added</h4>', p)
        self.assertIn('<p class="cl-intro">Iteration 02: a new start.</p>', p)
        self.assertNotIn('<p class="cl-label">Overall</p><p>Iteration', p)

    def test_copy_rules(self):
        for word in ("MIT", "open source", "Open source", "\u2014", "@users.noreply"):
            self.assertNotIn(word, self.page)

    def test_the_repo_changelog_builds(self):
        text = (ROOT / "CHANGELOG.md").read_text(encoding="utf-8")
        releases = changelog.parse(text)
        self.assertTrue(releases)
        page = changelog.page(releases)
        self.assertNotIn('id="vunreleased"', page)


class Site(unittest.TestCase):
    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp())

    def tearDown(self):
        shutil.rmtree(self.tmp)

    def test_write_site(self):
        site = self.tmp / "site"
        site.mkdir()
        (site / "pages.css").write_text("a{}", encoding="utf-8")
        written = changelog.write_site(site / "changelog", NEW, site)
        names = sorted(p.name for p in written)
        self.assertEqual(names, ["changelog.css", "changelog.js", "feed.xml", "index.html"])
        page = (site / "changelog" / "index.html").read_text(encoding="utf-8")
        self.assertRegex(page, r'href="/pages\.css\?v=[0-9a-f]{10}"')
        self.assertRegex(page, r'href="/changelog/changelog\.css\?v=[0-9a-f]{10}"')
        self.assertIn('href="/home.css"', page)  # not in this site: left alone
        self.assertIn('href="/changelog/feed.xml"', page)

    def test_feed(self):
        changelog.write_site(self.tmp, NEW + OLD)
        root = ET.parse(self.tmp / "feed.xml").getroot()
        ns = {"a": "http://www.w3.org/2005/Atom"}
        entries = root.findall("a:entry", ns)
        self.assertEqual([e.find("a:title", ns).text for e in entries], ["H7 0.6.3", "H7 0.6.2", "H7 0.5.0", "H7 0.2.0"])
        self.assertEqual(entries[0].find("a:id", ns).text, "https://h7.adam.lol/changelog#v0-6-3")
        self.assertEqual(root.find("a:updated", ns).text, "2026-12-31T00:00:00Z")
        self.assertIn("Plugins show their health", entries[0].find("a:content", ns).text)
        self.assertEqual(
            entries[0].find("a:summary", ns).text,
            "Plugins tell you when they are unwell. The desktop asks before a looser mode.",
        )


if __name__ == "__main__":
    unittest.main()
