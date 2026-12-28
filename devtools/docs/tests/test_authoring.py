"""h7.adam.lol/docs/plugins (devtools/docs/h7docs/authoring.py): the guides, the
reference per service and the components gallery. Python 3.9, standard
library only."""

import re
import shutil
import sys
import tempfile
import unittest
from pathlib import Path

DOCS = Path(__file__).resolve().parents[1]
ROOT = DOCS.parents[1]
sys.path.insert(0, str(DOCS))

import build  # noqa: E402
from h7docs import authoring, model, render  # noqa: E402

FIXTURES = Path(__file__).resolve().parent / "fixtures"
APIGEN_GOLDEN = ROOT / "devtools/apigen/tests/golden/apis-ui/docs/plugins/api"

GUIDES = ["first-plugin", "reactive-ui", "testing", "publishing", "editors", "migrating"]

GALLERY = """# Components gallery, 40 columns

## Text
main 3

## Box
\u256d\u2500 git \u2500\u256e
\u2570\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u256f

# Without colour

## Text
main <3

## Box
\u256d\u2500 git \u2500\u256e
\u2570\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u256f
"""


class Fixture:
    def __init__(self):
        self.root = Path(tempfile.mkdtemp())

    def write(self, rel, text):
        path = self.root / rel
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, encoding="utf-8")
        return path

    def close(self):
        shutil.rmtree(self.root)


class AuthoringTest(unittest.TestCase):
    def fixture(self):
        f = Fixture()
        self.addCleanup(f.close)
        return f

    def test_guides_are_ordered_and_live_under_docs_plugins(self):
        f = self.fixture()
        f.write("docs/plugins/guide/b.md", "---\ntitle: B\norder: 2\n---\nb\n")
        f.write("docs/plugins/guide/a.md", "---\ntitle: A\norder: 1\n---\na\n")
        section = authoring.load_authoring(f.root)
        self.assertEqual([p.slug for p in section.pages], ["index", "a", "b"])
        self.assertEqual([p.url for p in section.pages], ["/docs/plugins", "/docs/plugins/a", "/docs/plugins/b"])
        self.assertEqual(section.pages[1].repo_path, "docs/plugins/guide/a.md")

    def test_the_gallery_is_a_page_when_the_snapshot_exists(self):
        f = self.fixture()
        f.write(authoring.GALLERY_SNAPSHOT, GALLERY)
        section = authoring.load_authoring(f.root)
        page = next(p for p in section.pages if p.slug == "components")
        self.assertEqual(page.url, "/docs/plugins/components")
        self.assertTrue(page.html)
        self.assertIn('<h2 id="text">Text</h2>', page.body)
        self.assertIn('<h2 id="box">Box</h2>', page.body)
        # The render is kept verbatim, escaped.
        self.assertIn('<pre class="render"><code>main &lt;3</code></pre>', page.body)
        self.assertIn("\u256d\u2500 git \u2500\u256e\n\u2570", page.body)
        # The colourless repeat is not shown twice.
        self.assertEqual(page.body.count('<h2 id="text">'), 1)

    def test_gallery_parsing(self):
        parts = authoring.parse_gallery(GALLERY)
        self.assertEqual([name for name, _ in parts], ["Text", "Box"])
        self.assertEqual(parts[0][1], "main <3")

    def test_the_gallery_shows_the_renders_without_colour(self):
        # The coloured half draws Badge as " dev   ok"; only the plain half
        # has the brackets a client without colour shows.
        parts = dict(authoring.parse_gallery((ROOT / authoring.GALLERY_SNAPSHOT).read_text(encoding="utf-8")))
        self.assertIn("[dev]", parts["Badge"])
        self.assertIn("[Save]", parts["Form"])

    def test_a_gallery_without_a_plain_part_uses_its_first_part(self):
        parts = authoring.parse_gallery("# Gallery\n\n## Text\nmain\n")
        self.assertEqual(parts, [("Text", "main")])

    def test_no_reference_without_generated_pages(self):
        f = self.fixture()
        self.assertEqual(authoring.load_reference(f.root), [])

    def test_reference_pages_follow_the_apis_order(self):
        f = self.fixture()
        f.write("apis/apis.toml", 'epoch = 2\n[sets]\ncore = ["UI", "Sessions"]\nextra = ["Git"]\n[sensitivity]\nbasic = "x"\n')
        f.write("docs/plugins/api/git.md", "# Git\n\nReads git.\n\n## Methods\n")
        f.write("docs/plugins/api/ui.md", "# UI\n\nDraws.\n")
        f.write("docs/plugins/api/sessions.md", "---\ntitle: Sessions\ndescription: Threads.\n---\nbody\n")
        pages = authoring.load_reference(f.root)
        self.assertEqual([p.slug for p in pages], ["index", "ui", "sessions", "git"])
        git = pages[3]
        self.assertEqual((git.title, git.url), ("Git", "/docs/plugins/api/git"))
        # The H1 is the page's title, not a second heading in its body.
        self.assertNotIn("# Git", git.body)
        self.assertEqual(git.repo_path, "docs/plugins/api/git.md")
        self.assertIn('href="/docs/plugins/api/git"', pages[0].body)

    def apigen_root(self, api):
        """A repo whose docs/plugins/api is apigen's output in `api`."""
        f = self.fixture()
        shutil.copytree(api, f.root / authoring.API_FOLDER)
        f.write(authoring.GALLERY_SNAPSHOT, GALLERY)
        return f.root

    def check_apigen_pages(self, root):
        pages = authoring.load_reference(root)
        slugs = [p.slug for p in pages]
        # apigen's index.md is the section index, not a second page there.
        self.assertEqual(slugs.count("index"), 1)
        index = pages[0]
        self.assertEqual((index.slug, index.title, index.url), ("index", "Plugin API reference", "/docs/plugins/api"))
        ui = next(p for p in pages if p.slug == "ui")
        self.assertEqual(ui.title, "UI")
        # apigen's pages are not edited by hand: "edit this page" opens apis/.
        self.assertEqual(ui.repo_path, "apis/ui/")
        self.assertEqual(index.repo_path, "apis/")
        self.assertIsNone(re.search(r"^# UI$", ui.body, re.M))
        for page in pages:
            self.assertNotIn("@generated", page.body)
        # The site builds with them (one page per URL), and the index's links resolve.
        out = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, out)
        sections = [authoring.load_authoring(root)]
        model.check_unique_urls(sections)
        written = {p.relative_to(out).as_posix(): p for p in render.write_site(out, sections, "9.9.9")}
        index_html = written["plugins/api/index.html"].read_text(encoding="utf-8")
        self.assertIn('href="/docs/plugins/api/ui"', index_html)
        self.assertNotIn("&lt;!--", written["plugins/api/ui.html"].read_text(encoding="utf-8"))

    def test_apigen_pages_build(self):
        # A copy of apigen's golden docs/plugins/api (PR #738,
        # devtools/apigen/tests/golden/apis-ui).
        self.check_apigen_pages(self.apigen_root(FIXTURES / "apigen-api"))

    @unittest.skipUnless(APIGEN_GOLDEN.is_dir(), "apigen is not on this branch yet")
    def test_apigen_golden_pages_build(self):
        self.check_apigen_pages(self.apigen_root(APIGEN_GOLDEN))

    def test_the_overview_links_every_page(self):
        f = self.fixture()
        f.write("docs/plugins/guide/a.md", "---\ntitle: A\n---\na\n")
        f.write(authoring.GALLERY_SNAPSHOT, GALLERY)
        section = authoring.load_authoring(f.root)
        index = section.pages[0].body
        self.assertIn('href="/docs/plugins/a"', index)
        self.assertIn('href="/docs/plugins/components"', index)


class RepoTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.out = Path(tempfile.mkdtemp())
        cls.sections = build.sections(ROOT)
        cls.written = render.write_site(cls.out, cls.sections, "9.9.9")

    @classmethod
    def tearDownClass(cls):
        shutil.rmtree(cls.out)

    def page(self, rel):
        return (self.out / rel).read_text(encoding="utf-8")

    def test_every_guide_the_spec_names_is_there(self):
        section = next(s for s in self.sections if s.key == "plugins")
        slugs = [p.slug for p in section.pages]
        for slug in GUIDES:
            self.assertIn(slug, slugs)
        self.assertIn("components", slugs)

    def test_pages_are_written_at_their_urls(self):
        for rel in ["plugins/index.html", "plugins/first-plugin.html", "plugins/components.html", "plugins/directory.html"]:
            self.assertTrue((self.out / rel).is_file(), rel)
        # No page per plugin: the library has them (plugins.py).
        self.assertFalse((self.out / "plugins" / "git.html").exists())

    def test_plugin_docs_are_one_section(self):
        self.assertEqual([s.key for s in self.sections], ["guide", "plugins", "directory"])
        slugs = [p.url.replace("/docs/plugins", "") for p in self.sections[1].pages]
        guides = [f"/{g}" for g in GUIDES]
        self.assertEqual(slugs[: len(GUIDES) + 5], ["", *guides, "/components", "/manifest", "/core-and-plugins", "/api"])
        self.assertTrue(all(s.startswith("/api/") for s in slugs[len(GUIDES) + 5 :]))

    def test_the_site_pages_are_reserved_plugin_names(self):
        for name in ("manifest", "core-and-plugins"):
            self.assertIn(name, authoring.reserved_names(ROOT))

    def test_the_directory_moved_off_the_overview(self):
        overview = self.page("plugins/index.html")
        self.assertIn("<h1>Writing plugins</h1>", overview)
        self.assertIn('href="/docs/plugins/directory"', overview)
        self.assertIn('href="https://h7.adam.lol/plugins"', overview)
        self.assertIn("<h1>Plugin directory</h1>", self.page("plugins/directory.html"))

    def test_edit_links_name_the_source(self):
        self.assertIn("/edit/staging/docs/plugins/guide/first-plugin.md", self.page("plugins/first-plugin.html"))
        self.assertIn("/edit/staging/docs/guide/keys.md", self.page("guide/keys.html"))

    def test_links_between_guides_use_site_urls(self):
        text = self.page("plugins/first-plugin.html")
        self.assertIn('href="/docs/plugins/testing"', text)
        self.assertEqual(re.findall(r'href="(?!https://github.com/)[^"]*\.md[#"]', text), [])

    def test_box_glyphs_only_inside_renders(self):
        for path in self.written:
            text = path.read_text(encoding="utf-8")
            outside = re.sub(r'<pre class="render"><code>.*?</code></pre>', "", text, flags=re.S)
            self.assertIsNone(re.search("[\u2500-\u257f]", outside), path)

    def test_urls_are_unique(self):
        urls = [p.url for s in self.sections for p in s.pages]
        self.assertEqual(len(urls), len(set(urls)))


    def test_no_guide_is_named_after_a_plugin(self):
        guides = {p.stem for p in (ROOT / authoring.GUIDE_FOLDER).glob("*.md")}
        plugins = {p.name for p in (ROOT / "plugins").iterdir() if p.is_dir()}
        self.assertEqual(sorted(guides & plugins), [])


class UniqueUrlTest(unittest.TestCase):
    def test_two_pages_at_one_url_is_an_error(self):
        a = model.Page(section="plugins", slug="git", title="Git", order=1, body="", source=Path("docs/plugins/guide/git.md"))
        b = model.Page(section="plugins", slug="git", title="git", order=1, body="")
        with self.assertRaises(model.DocsError) as caught:
            model.check_unique_urls([model.Section("plugins", "Writing plugins", [a]), model.Section("directory", "Plugin directory", [b])])
        self.assertIn("/docs/plugins/git", str(caught.exception))


if __name__ == "__main__":
    unittest.main()
