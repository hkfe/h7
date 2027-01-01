"""The plugin library, h7.adam.lol/plugins (devtools/docs/h7docs/library.py):
the pages built from a format-3 index, escaping, the screenshots, and the
link check over the result. Python 3.9: the index for this repo is built
only where tomllib exists."""

import json
import re
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

DOCS = Path(__file__).resolve().parents[1]
ROOT = DOCS.parents[1]
sys.path.insert(0, str(DOCS))

from h7docs import library  # noqa: E402

PNG = b"\x89PNG\r\n\x1a\n" + b"\0" * 16


def version(**keys):
    entry = {
        "description": "",
        "authors": ["h7"],
        "keywords": [],
        "license": "MIT",
        "repository": None,
        "dependencies": {},
        "optional": {},
        "conflicts": {},
        "permissions": {},
        "notes": None,
        "files": ["plugin.toml"],
        "hash": "x",
        "signature": None,
        "h7": {},
    }
    entry.update(keys)
    return entry


def plugin(latest, versions, **keys):
    entry = {"tier": "community", "default": False, "yanked": {}, "latest": latest, "versions": versions}
    entry.update(keys)
    return entry


def index(**plugins):
    return {"format": 3, "plugins": plugins, "signature": None}


class Fixture:
    def __init__(self):
        self.root = Path(tempfile.mkdtemp())
        self.out = self.root / "site" / "plugins"

    def folder(self, name, files):
        for path, data in files.items():
            target = self.root / "plugins" / name / path
            target.parent.mkdir(parents=True, exist_ok=True)
            if isinstance(data, bytes):
                target.write_bytes(data)
            else:
                target.write_text(data, encoding="utf-8")

    def page(self, rel):
        return (self.out / rel).read_text(encoding="utf-8")

    def close(self):
        shutil.rmtree(self.root)


def sample():
    return index(
        git=plugin(
            "0.4.0",
            {"0.4.0": version(description="The folder's git branch", keywords=["branch"], categories=["git"])},
            tier="official",
            default=True,
        ),
        ghpr=plugin(
            "1.2.0",
            {
                "1.0.0": version(description="old", notes="First."),
                "1.1.0": version(description="old", notes="Broke things."),
                "1.2.0": version(
                    description="Your pull requests in a panel",
                    keywords=["github", "review"],
                    categories=["git", "review"],
                    notes="### Added\n\n- A **panel**.",
                    files=["plugin.toml", "README.md", "assets/panel.png"],
                    dependencies={"git": "^0.4"},
                    services={
                        "ui": "^2.0",
                        "net": {"version": "^2.0", "hosts": ["api.github.com"], "why": "reads your PRs"},
                        "exec": {"version": "^2.0", "programs": ["gh"]},
                        "sessions": {"version": "^2.0", "scopes": ["read"]},
                    },
                ),
            },
            tier="verified",
            yanked={"1.1.0": "broke the panel"},
        ),
        presence=plugin(
            "0.2.0",
            {"0.2.0": version(description="Discord", permissions={"presence": True, "run": {"programs": ["discord"]}})},
            tier="official",
        ),
        old={"removed": "superseded", "latest": "0.1.0", "versions": {"0.1.0": version(description="gone")}},
    )


class LibraryTest(unittest.TestCase):
    def setUp(self):
        self.f = Fixture()
        self.addCleanup(self.f.close)
        self.f.folder("ghpr", {"README.md": "# ghpr\n\nShows PRs.\n\n![the panel](assets/panel.png)\n\nSee [the log](CHANGELOG.md).\n", "assets/panel.png": PNG})

    def build(self, idx=None):
        return library.write_site(self.f.out, idx or sample(), self.f.root)

    def test_the_index_lists_every_plugin_but_removed_ones_with_tier_badges(self):
        self.build()
        page = self.f.page("index.html")
        for name in ("git", "ghpr", "presence"):
            self.assertIn(f'href="/plugins/{name}"', page)
        self.assertNotIn("/plugins/old", page)
        self.assertIn('<span class="pl-tier official"', page)
        self.assertIn('<span class="pl-tier verified"', page)
        self.assertIn('data-status="default"', page)
        self.assertIn("Ships with H7", page)
        # Each card says how to get it: a plugin in the library has its install line.
        self.assertIn('data-copy="h7 plugin install ghpr"', page)
        self.assertIn('class="pl-card"', page)
        # Official first.
        self.assertLess(page.index('href="/plugins/git"'), page.index('href="/plugins/ghpr"'))

    def test_search_covers_name_description_and_keywords(self):
        self.build()
        page = self.f.page("index.html")
        self.assertIn('data-search="ghpr your pull requests in a panel github review"', page)
        self.assertIn('<script src="/plugins.js" defer></script>', page)
        self.assertIn('id="q"', page)

    def test_categories_get_pages_and_plugins_without_one_are_other(self):
        self.build()
        git = self.f.page("category/git.html")
        self.assertIn('href="/plugins/git"', git)
        self.assertIn('href="/plugins/ghpr"', git)
        self.assertNotIn('href="/plugins/presence"', git)
        review = self.f.page("category/review.html")
        self.assertIn('href="/plugins/ghpr"', review)
        self.assertNotIn('href="/plugins/git"', review)
        self.assertIn('href="/plugins/presence"', self.f.page("category/other.html"))
        nav = self.f.page("index.html")
        self.assertLess(nav.index("/plugins/category/review"), nav.index("/plugins/category/other"))

    def test_a_plugin_page_has_install_services_readme_screenshots_and_versions(self):
        self.build()
        page = self.f.page("ghpr.html")
        self.assertIn("h7 plugin install ghpr", page)
        self.assertIn('<span class="pl-tier verified"', page)
        self.assertIn("<strong>net</strong>: connects to the internet; only these hosts: <code>api.github.com</code>", page)
        self.assertIn("(reads your PRs)", page)
        self.assertIn("<strong>exec</strong>: runs programs on your computer; only these programs: <code>gh</code>", page)
        self.assertIn("<strong>sessions</strong>: sees your Claude sessions; reads them", page)
        self.assertIn("<strong>ui</strong>: shows its own text in H7", page)
        self.assertIn('<img src="/plugins/ghpr/assets/panel.png"', page)
        self.assertTrue((self.f.out / "ghpr" / "assets" / "panel.png").is_file())
        self.assertIn("Shows PRs.", page)
        self.assertIn('<a href="/plugins/ghpr/assets/panel.png">the panel</a>', page)
        self.assertIn('href="https://github.com/hkfe/h7/blob/staging/plugins/ghpr/CHANGELOG.md"', page)
        self.assertNotIn("<h1>ghpr</h1>", page.split('id="readme"', 1)[1])
        self.assertIn('href="/plugins/git">git</a>', page)
        # Versions newest first, the yanked one marked with its reason.
        self.assertLess(page.index("<code>1.2.0</code>"), page.index("<code>1.1.0</code>"))
        self.assertLess(page.index("<code>1.1.0</code>"), page.index("<code>1.0.0</code>"))
        self.assertIn("Yanked: broke the panel", page)
        self.assertIn("<strong>panel</strong>", page)

    def test_a_plugin_page_shows_its_trust_card(self):
        idx = sample()
        idx["plugins"]["ghpr"]["trust_card"] = {
            "name": "ghpr",
            "version": "1.2.0",
            "can_do": ["Send HTTP requests to the hosts it lists."],
            "network": ["api.github.com"],
            "programs": ["gh", "kiro-cli"],
            "outside_sandbox": ["kiro-cli acp"],
            "hooks": [{"label": "tool_check", "detail": "Stops <pushes>."}],
            "tools": [],
            "jobs": [],
            "since": "",
            "adds": [],
            "drops": [],
            "authors": ["Ann"],
            "verified": True,
            "scan": "passed",
            "quality": "gold",
            "works_with": ["0.6.0"],
            "commit": "0123456789abcdef0123456789abcdef01234567",
            "attestation": "42",
            "labels": [],
        }
        self.build(idx)
        page = self.f.page("ghpr.html")
        self.assertIn('id="trust">Trust card</h2>', page)
        self.assertIn("<dt>What it can do</dt><dd>Send HTTP requests to the hosts it lists.</dd>", page)
        self.assertIn("<dt>Network</dt><dd><code>api.github.com</code></dd>", page)
        self.assertIn("<dt>Outside the sandbox</dt><dd><code>kiro-cli acp</code></dd>", page)
        self.assertIn("<code>tool_check</code> Stops &lt;pushes&gt;.", page)
        self.assertIn("<dt>Author</dt><dd>Ann, verified</dd>", page)
        self.assertIn(
            "<dt>Checks</dt><dd>scan passed; gold; works with H7 0.6.0; built by H7 CI from "
            f'<a href="{library.GITHUB}/commit/0123456789abcdef0123456789abcdef01234567"><code>0123456789ab</code></a></dd>',
            page,
        )
        self.assertNotIn("<dt>Labels</dt>", page)
        # A plugin without a card shows none.
        self.assertNotIn("Trust card", self.f.page("git.html"))

    def test_each_plugin_has_a_health_tab(self):
        self.build()
        page = self.f.page("ghpr.html")
        self.assertIn('<a href="#overview">Overview</a>', page)
        self.assertIn('<a href="/plugins/ghpr/health">Health</a>', page)
        health = self.f.page("ghpr/health.html")
        self.assertIn('<a href="/plugins/ghpr/health" aria-current="page">Health</a>', health)
        self.assertIn('<a href="/plugins/ghpr#permissions">Permissions</a>', health)
        self.assertIn('<div id="health" class="pl-prose" data-plugin="ghpr">', health)
        self.assertIn('href="https://h7.adam.lol/api/plugin-reports/ghpr"', health)
        self.assertIn('<script src="/plugins.js" defer></script>', health)
        self.assertFalse((self.f.out / "old" / "health.html").exists())

    def test_the_index_has_search_sort_and_filters(self):
        self.build()
        page = self.f.page("index.html")
        self.assertIn('<select id="sort">', page)
        self.assertIn('<option value="az">Name, A to Z</option>', page)
        self.assertIn('data-show="default"', page)
        self.assertIn('data-show="library"', page)
        self.assertIn('<a href="/plugins/category/git">git<span>2</span></a>', page)
        self.assertIn('id="count" role="status">3 plugins</p>', page)
        # A card's name is its link; a powerful service is marked.
        self.assertIn('<h3><a href="/plugins/ghpr">ghpr</a></h3>', page)
        self.assertIn('<span class="pl-svc hot">exec</span>', page)
        self.assertIn('<link rel="stylesheet" href="/plugins.css">', page)
        git = self.f.page("category/git.html")
        self.assertIn('<a href="/plugins/category/git" aria-current="page">', git)

    def test_the_pager_sits_after_the_columns_not_inside_them(self):
        self.build()
        # The library's order: git, presence (official), then ghpr.
        page = self.f.page("presence.html")
        grid = page.index('<div class="wrap pl-page">')
        side = page.index('<aside class="pl-side"')
        pager = page.index('<nav class="pl-pager wrap"')
        self.assertLess(grid, side)
        self.assertLess(side, pager)
        # The grid (main and side) is closed before the pager opens.
        self.assertEqual(page[page.index("</aside>", side) : pager], "</aside>\n</div>\n")
        self.assertIn('<a class="prev" href="/plugins/git" rel="prev">', page)
        self.assertIn('<a class="next" href="/plugins/ghpr" rel="next">', page)
        self.assertNotIn("position: sticky", (ROOT / "site" / "plugins.css").read_text(encoding="utf-8"))

    def test_a_plugin_page_shows_what_it_adds_and_its_changelog(self):
        idx = index(
            p=plugin(
                "1.0.0",
                {
                    "1.0.0": version(
                        description="A plugin",
                        files=["plugin.toml", "CHANGELOG.md"],
                        commands={"go": {"description": "Goes"}},
                        keys={"open": {"keys": "ctrl+o", "description": "Opens it"}},
                        settings={"on": {"title": "Turned on", "type": "bool", "default": True, "help": "Whether it runs"}},
                        hooks={"tool_check": {"why": "Checks tools"}},
                    )
                },
            )
        )
        self.f.folder("p", {"CHANGELOG.md": "# Changelog\n\n## 1.0.0\n\n- First.\n"})
        self.build(idx)
        page = self.f.page("p.html")
        self.assertIn('<a href="#adds">What it adds</a>', page)
        self.assertIn("<dt><code>/go</code></dt><dd>Goes</dd>", page)
        self.assertIn("<kbd>ctrl+o</kbd>", page)
        self.assertIn("<strong>Turned on</strong><br>Whether it runs", page)
        self.assertIn("Default: <code>true</code>", page)
        self.assertIn("<code>tool_check</code>", page)
        self.assertIn('id="changelog"', page)
        self.assertIn('id="changelog--1-0-0"', page)
        self.assertIn("First.", page)
        # No licence on the site.
        self.assertNotIn("MIT", page)
        # Without a CHANGELOG.md, or anything it adds, those sections are left out.
        self.build()
        ghpr = self.f.page("ghpr.html")
        self.assertNotIn('id="changelog"', ghpr)
        self.assertNotIn('href="#adds"', ghpr)

    def test_a_default_plugin_says_it_ships_with_h7(self):
        self.build()
        page = self.f.page("git.html")
        self.assertIn("Installed with H7", page)
        self.assertIn("h7 plugin reset-defaults git", page)
        self.assertNotIn("h7 plugin install git", page)
        self.assertIn("asks for no services", page)

    def test_a_plugin_for_an_older_h7_says_so(self):
        idx = sample()
        idx["plugins"]["presence"]["h7"] = "<0.6.0"
        self.build(idx)
        page = self.f.page("presence.html")
        self.assertIn('<span class="pl-chip old" title="Runs on H7 &lt;0.6.0 only"><i></i>for H7 0.5</span>', page)
        self.assertIn("<b>For H7 0.5.</b> Built on that H7's services, it does not start on other H7s", page)
        self.assertIn("<i></i>For H7 0.5</span>", self.f.page("index.html"))
        self.assertIn('data-status="old"', self.f.page("index.html"))
        self.assertNotIn("pl-chip old", self.f.page("git.html"))
        self.assertEqual(library.built_for("<1.0.0"), "H7 <1.0.0")

    def test_a_v1_plugin_shows_its_permissions(self):
        self.build()
        page = self.f.page("presence.html")
        self.assertIn("<strong>presence</strong>: shows your activity on Discord", page)
        self.assertIn("<strong>run</strong>: runs programs, only those it names: <code>discord</code>", page)

    def test_registry_and_readme_text_is_escaped(self):
        idx = index(
            evil=plugin(
                "1.0.0",
                {
                    "1.0.0": version(
                        description='<script>alert(1)</script>"',
                        keywords=["<b>"],
                        categories=["<i>"],
                        notes="<img src=x onerror=alert(1)>",
                        services={"net": {"version": "^2", "hosts": ["<x>"], "why": "<y>"}},
                        repository="javascript:alert(1)",
                    )
                },
            )
        )
        self.f.folder("evil", {"README.md": "<script>x</script>\n\n[a](javascript://x%0Aalert) [b](JavaScript:x) [c](data:text/html,x)\n"})
        self.build(idx)
        for rel in ("index.html", "evil.html"):
            page = self.f.page(rel)
            self.assertNotIn("<script>alert", page)
            self.assertNotIn("<script>x", page)
            self.assertNotIn("<img src=x", page)
            self.assertNotIn("<b>", page)
        hrefs = re.findall(r'href="([^"]*)"', self.f.page("evil.html"))
        self.assertTrue(hrefs)
        for href in hrefs:
            self.assertFalse(href.lower().startswith(("javascript:", "data:")), href)
        self.assertIn(f'href="{library.GITHUB}/blob/staging/plugins/evil/javascript://x%0Aalert"', self.f.page("evil.html"))

    def test_readme_and_notes_links_go_where_they_exist(self):
        idx = index(
            p=plugin(
                "1.0.0",
                {
                    "1.0.0": version(
                        files=["plugin.toml", "README.md", "assets/a.png"],
                        notes="See [the log](CHANGELOG.md), [the shot](assets/a.png), [old](assets/old.png),"
                        " [docs](/docs/guide.md), [site](https://h7.dev/) and [top](#versions).",
                    )
                },
            )
        )
        self.f.folder("p", {"README.md": "[log](CHANGELOG.md) [root](/LICENSE) [shot](./assets/a.png)\n", "assets/a.png": PNG})
        self.build(idx)
        page = self.f.page("p.html")
        blob = f"{library.GITHUB}/blob/staging"
        readme, notes = page.split('id="versions"', 1)
        self.assertIn(f'href="{blob}/plugins/p/CHANGELOG.md"', readme)
        self.assertIn(f'href="{blob}/LICENSE"', readme)
        self.assertIn('href="/plugins/p/assets/a.png"', readme)
        self.assertIn(f'href="{blob}/plugins/p/CHANGELOG.md"', notes)
        self.assertIn('href="/plugins/p/assets/a.png"', notes)
        self.assertIn(f'href="{blob}/plugins/p/assets/old.png"', notes)
        self.assertIn(f'href="{blob}/docs/guide.md"', notes)
        self.assertIn('href="https://h7.dev/"', notes)
        self.assertIn('href="#versions"', notes)

    def test_an_upper_case_scheme_is_kept_in_lower_case(self):
        idx = index(p=plugin("1.0.0", {"1.0.0": version(notes="[a](HTTPS://h7.dev/X) [b](Mailto:a@b.c) [c](Http://h7.dev)")}))
        self.f.folder("p", {"README.md": "[d](HTTPS://h7.dev/Y) [e](MAILTO:A@B.C)\n"})
        self.build(idx)
        page = self.f.page("p.html")
        for href in ('href="https://h7.dev/X"', 'href="mailto:a@b.c"', 'href="http://h7.dev"', 'href="https://h7.dev/Y"', 'href="mailto:A@B.C"'):
            self.assertIn(href, page)
        for bad in ('href="HTTPS', 'href="Http', 'href="Mailto', 'href="MAILTO'):
            self.assertNotIn(bad, page)

    def test_categories_with_one_slug_share_one_page(self):
        idx = index(
            a=plugin("1.0.0", {"1.0.0": version(categories=["C++"])}),
            b=plugin("1.0.0", {"1.0.0": version(categories=["c", "C"])}),
        )
        self.build(idx)
        self.assertEqual(library.by_category(library.listed(idx)), {"C": ["a", "b"]})
        self.assertEqual(sorted(p.name for p in (self.f.out / "category").iterdir()), ["c.html"])
        page = self.f.page("category/c.html")
        self.assertIn('href="/plugins/a"', page)
        self.assertIn('href="/plugins/b"', page)
        self.assertEqual(self.f.page("index.html").count('href="/plugins/category/c"'), 1)

    def test_library_page_names_are_reserved(self):
        for name in ("index", "category"):
            with self.subTest(name=name), self.assertRaises(library.LibraryError):
                self.build(index(**{name: plugin("1.0.0", {"1.0.0": version()})}))

    def test_a_listed_screenshot_that_is_missing_fails(self):
        idx = index(p=plugin("1.0.0", {"1.0.0": version(files=["assets/a.png"])}))
        with self.assertRaises(library.LibraryError):
            self.build(idx)

    def test_a_bad_index_fails(self):
        for bad in ({"format": 2, "plugins": {}}, {"format": 3}, index(**{"../x": plugin("1.0.0", {"1.0.0": version()})}), index(p=plugin("2.0.0", {"1.0.0": version()}))):
            with self.subTest(bad=bad), self.assertRaises(library.LibraryError):
                self.build(bad)

    def test_a_rebuild_empties_the_folder(self):
        self.f.out.mkdir(parents=True)
        (self.f.out / "stale.html").write_text("x", encoding="utf-8")
        self.build()
        self.assertFalse((self.f.out / "stale.html").exists())

    def test_version_order_is_semver(self):
        found = sorted(["1.10.0", "1.2.0", "1.2.0-beta.1", "0.9.9", "junk"], key=library.version_key)
        self.assertEqual(found, ["junk", "0.9.9", "1.2.0-beta.1", "1.2.0", "1.10.0"])
        found = sorted(["1.0.0", "1.0.0-rc.10", "1.0.0-rc.2", "1.0.0-rc", "1.0.0-rc.a"], key=library.version_key)
        self.assertEqual(found, ["1.0.0-rc", "1.0.0-rc.2", "1.0.0-rc.10", "1.0.0-rc.a", "1.0.0"])

    def test_readme_and_notes_headings_do_not_reuse_the_pages_ids(self):
        notes = "## Install\n\nSee [install](#install) and [top](#versions)."
        idx = index(p=plugin("1.1.0", {"1.0.0": version(notes=notes), "1.1.0": version(notes=notes)}))
        self.f.folder("p", {"README.md": "## Install\n[go](#install)\n"})
        self.build(idx)
        page = self.f.page("p.html")
        ids = re.findall(r'\bid="([^"]+)"', page)
        self.assertEqual(len(ids), len(set(ids)), ids)
        for scoped in ("readme--install", "v1-0-0--install", "v1-1-0--install"):
            self.assertIn(f'id="{scoped}"', page)
            self.assertIn(f'href="#{scoped}"', page)
        self.assertEqual(page.count('id="install"'), 1)
        self.assertIn('href="#versions"', page)

    def test_versions_with_the_same_slug_get_different_ids(self):
        notes = "## Fixes\n"
        idx = index(p=plugin("1.0.0-rc.1", {"1.0.0-rc.1": version(notes=notes), "1.0.0-rc-1": version(notes=notes)}))
        self.build(idx)
        page = self.f.page("p.html")
        ids = re.findall(r'\bid="([^"]+)"', page)
        self.assertEqual(len(ids), len(set(ids)), ids)

    def test_readme_images_in_code_stay_as_written(self):
        readme = "![shot](assets/a.png)\n\n```\n![img](assets/a.png)\n```\n\nUse `![x](y)` here.\n"
        self.f.folder("p", {"README.md": readme})
        self.build(index(p=plugin("1.0.0", {"1.0.0": version()})))
        page = self.f.page("p.html")
        self.assertIn('<code><span class="ln"><span class="nw">![img](assets/a.png)</span></span></code></pre>', page)
        self.assertIn("<code>![x](y)</code>", page)
        self.assertNotIn("![shot]", page)

    def test_mixed_case_readme_anchors_are_scoped(self):
        self.f.folder("p", {"README.md": "# Install\n[see](#Install)\n"})
        self.build(index(p=plugin("1.0.0", {"1.0.0": version()})))
        page = self.f.page("p.html")
        self.assertIn('id="readme--install"', page)
        self.assertIn('<a href="#readme--install">see</a>', page)

    # The site builds on Linux (Vercel, site.yml); a Windows runner's bash
    # may be the WSL stub with no distribution.
    @unittest.skipIf(sys.platform == "win32" or not shutil.which("bash"), "the link check needs a Unix bash")
    def test_the_built_pages_pass_the_link_check(self):
        site = self.f.root / "site"
        (site / "docs" / "guide").mkdir(parents=True)
        for name in ("favicon.svg", "plugins.js", "plugins.css"):
            shutil.copyfile(ROOT / "site" / name, site / name)
        # The design's stylesheets, which the overlay puts at the root.
        for name in ("home.css", "pages.css"):
            shutil.copyfile(ROOT / "site-next" / name, site / name)
        # The pages the library links to outside itself.
        for rel in (
            "index.html",
            "docs/index.html",
            "docs/guide/plugins.html",
            "docs/guide/privacy/index.html",
            "docs/plugins/first-plugin.html",
            "roadmap/index.html",
            "changelog/index.html",
            "status/index.html",
        ):
            (site / rel).parent.mkdir(parents=True, exist_ok=True)
            (site / rel).write_text("x", encoding="utf-8")
        self.build()
        # Through stdin, so a checkout with CRLF line ends runs it too.
        # Bytes, so Windows does not turn the line ends back into CRLF.
        script = (ROOT / "devtools" / "scripts" / "check-site-links.sh").read_bytes().replace(b"\r", b"")
        run = subprocess.run(["bash", "-s", "."], input=script, cwd=site, capture_output=True)
        self.assertEqual(run.returncode, 0, (run.stderr + run.stdout).decode("utf-8", "replace"))
        self.assertIn(b"0 broken", run.stdout)

    def test_long_changelogs_and_version_lists_fold_all_but_the_newest_three(self):
        many = {f"1.{n}.0": version(description="A plugin", notes=f"Change {n}.", files=["plugin.toml", "CHANGELOG.md"]) for n in range(7)}
        self.f.folder("p", {"CHANGELOG.md": "# Changelog\n\n" + "".join(f"## 1.{n}.0\n\n- Change {n}.\n\n" for n in reversed(range(7)))})
        self.build(index(p=plugin("1.6.0", many)))
        page = self.f.page("p.html")
        log = page[page.index('id="changelog"') : page.index('id="versions"')]
        versions = page[page.index('id="versions"') :]
        for part in (log, versions):
            self.assertEqual(part.count('<details class="pl-fold">'), 1)
            self.assertIn('<span class="pl-fold-n">4 older versions</span>', part)
            # The newest three come before the fold, the oldest inside it.
            fold = part.index('<details class="pl-fold">')
            self.assertLess(part.index("1.4.0"), fold)
            self.assertGreater(part.index("1.3.0"), fold)
            self.assertGreater(part.index("1.0.0"), fold)
        # A deep link into the fold still finds its heading.
        self.assertIn('id="changelog--1-0-0"', log)
        # Four versions or fewer are not folded.
        self.build(index(p=plugin("1.3.0", {f"1.{n}.0": version(description="A plugin") for n in range(4)})))
        self.assertNotIn("pl-fold", self.f.page("p.html"))

    def test_every_card_has_one_footer_line_and_one_tile_style(self):
        self.build()
        page = self.f.page("index.html")
        # A library plugin's footer holds its status and a copy button, not
        # a block with the whole command; a default plugin's just its status.
        ghpr = page[page.index('data-name="ghpr"') :]
        ghpr = ghpr[: ghpr.index("</li>")]
        self.assertIn('<button type="button" class="pl-copy pl-copy-s" data-copy="h7 plugin install ghpr"', ghpr)
        self.assertNotIn('class="pl-cmd"', ghpr)
        git = page[page.index('data-name="git"') :]
        self.assertNotIn("pl-copy", git[: git.index("</li>")])
        # Every tile looks the same: no per-name shade.
        self.assertEqual(re.findall(r'class="pl-icon[^"]*"', page), ['class="pl-icon"'] * 3)
        # The head is the site's page head, so its rule sits inside the wrap.
        self.assertIn('<div class="page-head pl-hero"><div class="wrap">', page)

    def test_stylesheets_and_scripts_get_the_files_hash(self):
        (self.f.root / "site").mkdir(parents=True, exist_ok=True)
        (self.f.root / "site" / "plugins.css").write_bytes(b"a{}\r\n")
        (self.f.root / "site-next").mkdir()
        (self.f.root / "site-next" / "home.css").write_bytes(b"b{}\n")
        self.build()
        page = self.f.page("index.html")
        import hashlib

        # As LF: a CRLF file hashes like its LF copy.
        css = hashlib.sha256(b"a{}\n").hexdigest()[:10]
        home = hashlib.sha256(b"b{}\n").hexdigest()[:10]
        self.assertIn(f'href="/plugins.css?v={css}"', page)
        self.assertIn(f'href="/home.css?v={home}"', page)
        # A file that is in neither folder is left alone.
        self.assertIn('href="/pages.css"', page)
        self.assertIn('<script src="/plugins.js" defer></script>', page)


@unittest.skipUnless(sys.version_info >= (3, 11), "build_index.py needs tomllib")

class RepoTest(unittest.TestCase):
    def test_this_repos_registry_builds_a_library(self):
        sys.path.insert(0, str(ROOT / "devtools" / "registry"))
        import build_index

        self.assertEqual(build_index.problems(ROOT), [])
        out = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, out)
        idx = json.loads(build_index.render(build_index.build(ROOT)))
        library.write_site(out, idx, ROOT)
        self.assertIn('href="/plugins/git"', (out / "index.html").read_text(encoding="utf-8"))
        self.assertTrue((out / "git.html").is_file())
        # Built on H7 0.5 services, they say so (registry.toml h7).
        for name in ("agents", "backend", "groups", "models", "thinking"):
            self.assertIn("for H7 0.5</span>", (out / f"{name}.html").read_text(encoding="utf-8"), name)


if __name__ == "__main__":
    unittest.main()
