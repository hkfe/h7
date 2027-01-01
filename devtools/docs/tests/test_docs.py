"""The docs generator (devtools/docs): the Markdown subset, front matter,
the nav order, escaping, the built site and the palette's contrast.
Python 3.9, standard library only."""

import re
import shutil
import sys
import tempfile
import unittest
from pathlib import Path

DOCS = Path(__file__).resolve().parents[1]
ROOT = DOCS.parents[1]
sys.path.insert(0, str(DOCS))

from h7docs import chrome, markdown, model, plugins, render  # noqa: E402


class MarkdownTest(unittest.TestCase):
    def html(self, text):
        return markdown.render(text)[0]

    def test_headings_get_unique_ids(self):
        body, heads = markdown.render("## The server\n\n## The server\n### `h7 stop` & more")
        self.assertIn('<h2 id="the-server">', body)
        self.assertIn('<h2 id="the-server-1">', body)
        self.assertEqual([h[1] for h in heads], ["the-server", "the-server-1", "h7-stop-more"])

    def test_paragraphs_join_lines(self):
        self.assertEqual(self.html("one\ntwo\n\nthree"), "<p>one two</p>\n<p>three</p>")

    def test_inline(self):
        self.assertEqual(
            markdown.inline("**bold** *it* `a<b` [x](http://e/?a=1&b=2)"),
            '<strong>bold</strong> <em>it</em> <code>a&lt;b</code> <a href="http://e/?a=1&amp;b=2">x</a>',
        )

    def test_long_inline_code_may_wrap(self):
        self.assertEqual(markdown.inline("`--no-path`"), "<code class=\"nw\">--no-path</code>")
        self.assertEqual(
            markdown.inline("`~/.h7/versions/<version>-<commit>/`"),
            '<code class="long">~/<wbr>.h7/<wbr>versions/<wbr>&lt;version&gt;-&lt;commit&gt;/</code>',
        )

    def test_code_blocks_are_escaped_and_kept_verbatim(self):
        out = self.html("```toml\na = \"<b>\"  # **not bold**\n```")
        # One line (a command) is marked to wrap rather than scroll.
        self.assertEqual(
            out,
            '<pre class="shell" tabindex="0" aria-label="Command"><code class="lang-toml"><span class="ln">a = &quot;&lt;b&gt;&quot;  # **not bold**</span></code></pre>',
        )

    def test_shell_blocks_wrap_at_spaces_and_slashes(self):
        out = self.html("```\ngit clone https://github.com/hkfe/h7.git\ncd h7\n```\n\nrun `~/.h7/bin`")
        self.assertIn(
            '<pre class="shell" tabindex="0" aria-label="Commands"><code><span class="ln">git clone https://<wbr>github.com/<wbr>hkfe/<wbr>h7.git</span>\n'
            '<span class="ln">cd h7</span></code></pre>',
            out,
        )
        self.assertIn('<code class="nw">~/.h7/bin</code>', out)
        # Code in a language keeps its layout and scrolls.
        self.assertIn("<pre tabindex=\"0\"><code class=\"lang-toml\">a = 1\nb = 2</code></pre>", self.html("```toml\na = 1\nb = 2\n```"))

    def test_slash_commands_and_short_code_never_split(self):
        # No break after a leading "/", nor inside "//".
        self.assertEqual(self.html("`/usage`"), '<p><code class="nw">/usage</code></p>')
        self.assertNotIn("<wbr>", self.html("type `/plugin install <name>` here"))
        # Short code with no space stays on one line (no break at "-" either).
        self.assertEqual(self.html("`--resume`"), '<p><code class="nw">--resume</code></p>')
        self.assertEqual(self.html("`h7 --resume`"), '<p><code>h7 <span class="nw">--resume</span></code></p>')
        self.assertIn(
            '<span class="ln">h7 plugin <span class="nw">reset-defaults</span> x</span>',
            self.html("```\nh7 plugin reset-defaults x\n```"),
        )
        # Long paths and URLs still break after each inner "/".
        self.assertEqual(
            self.html("`https://a.com/some/long/path/x`"),
            "<p><code class=\"long\">https://<wbr>a.com/<wbr>some/<wbr>long/<wbr>path/<wbr>x</code></p>",
        )

    def test_a_long_host_and_a_file_name(self):
        # A long host breaks after its dots; a file name never breaks at "-".
        self.assertIn("https://<wbr>raw.<wbr>githubusercontent.<wbr>com/<wbr>x", self.html("```\ncurl https://raw.githubusercontent.com/x\n```"))
        self.assertEqual(self.html("`h7-<version>-<target>.zip`"), '<p><code class="nw">h7-&lt;version&gt;-&lt;target&gt;.zip</code></p>')

    def test_prose_quotes_are_curly_and_code_keeps_its_own(self):
        self.assertEqual(
            self.html("Claude Code's \"trust\" check, `a = 'b'`"),
            "<p>Claude Code\u2019s \u201ctrust\u201d check, <code>a = &#x27;b&#x27;</code></p>",
        )

    def test_command_lists_on_a_page_share_one_width(self):
        out = self.html("```commands\nh7  a\n```\n\n```commands\n--channel nightly, -Channel nightly  b\n```")
        self.assertEqual(out.count('<dl class="commands w-36">'), 2)

    def test_a_table_is_named_after_its_heading(self):
        out = self.html("## The `[keys]` table\n\n| a | `b` |\n| --- | --- |\n| 1 | 2 |")
        self.assertIn('<section class="table" data-label="The [keys] table"><table><thead>', out)
        # docs.js names it and makes it focusable only when it scrolls.
        self.assertNotIn("role=", out)
        self.assertNotIn("tabindex", out.split("</h2>")[1])

    def test_table_names_on_a_page_are_unique_and_never_empty(self):
        row = "| a | b |\n| --- | --- |\n| 1 | 2 |\n\n"
        out = self.html(row + "## Keys\n\n" + row + row + "## Other\n\n" + row + "## Keys\n\n" + row)
        names = re.findall(r'<section class="table" data-label="([^"]*)">', out)
        self.assertEqual(names, ["Table", "Keys", "Keys (2)", "Other", "Keys (3)"])

    def test_every_built_page_has_unique_table_names(self):
        sections = [model.load_guide(ROOT), plugins.load_plugins(ROOT)]
        out = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, out)
        render.write_site(out, sections, "1.0.0")
        pages = list(out.rglob("*.html"))
        self.assertTrue(pages)
        for page in pages:
            text = page.read_text(encoding="utf-8")
            names = re.findall(r'class="table" data-label="([^"]*)"', text)
            self.assertTrue(all(n.strip() for n in names), page)
            self.assertEqual(len(names), len(set(names)), page)
            self.assertNotIn('role="region"', text, page)

    def test_a_commands_block_is_a_list_of_commands(self):
        out = self.html("```commands\nh7 stop     stop the <server>\nh7 --resume <id>   continue it\nh7\n```")
        self.assertEqual(
            out,
            '<dl class="commands w-16"><div><dt><code>h7 stop</code></dt><dd>stop the &lt;server&gt;</dd></div>'
            '<div><dt><code>h7 --resume &lt;id&gt;</code></dt><dd>continue it</dd></div>'
            "<div><dt><code>h7</code></dt><dd></dd></div></dl>",
        )

    def test_a_fence_takes_its_first_word_as_the_language(self):
        out = self.html("```luau title\nx()\ny()\n```\n\nafter\n\n```\nz()\n```")
        self.assertEqual(
            out,
            '<pre tabindex="0"><code class="lang-luau">x()\ny()</code></pre>\n<p>after</p>\n'
            '<pre class="shell" tabindex="0" aria-label="Command"><code><span class="ln">z()</span></code></pre>',
        )

    def test_lists(self):
        self.assertEqual(self.html("- a\n- b\n  more"), "<ul><li>a</li><li>b more</li></ul>")
        self.assertEqual(self.html("1. a\n2. b"), "<ol><li>a</li><li>b</li></ol>")

    def test_tables(self):
        out = self.html("| A | B |\n| --- | --- |\n| `x\\|y` | 2 |")
        self.assertIn("<th>A</th><th>B</th>", out)
        self.assertIn("<td><code>x|y</code></td><td>2</td>", out)

    def test_blockquote_and_rule(self):
        self.assertEqual(self.html("> said\n\n---"), "<blockquote><p>said</p></blockquote>\n<hr>")

    def test_html_in_the_source_is_text(self):
        out = self.html('<script>alert(1)</script> [x](javascript:"><b>)')
        self.assertNotIn("<script>", out)
        self.assertNotIn('"><b>', out)
        self.assertIn("&lt;script&gt;", out)

    def test_indented_code_and_comments(self):
        out = self.html("<!-- generated -->\nrun:\n\n    h7 plugin check   <dir>\n      more\n\nafter")
        self.assertEqual(out, "<p>run:</p>\n<pre tabindex=\"0\"><code>h7 plugin check   &lt;dir&gt;\n  more</code></pre>\n<p>after</p>")
        # A list item's continuation is not code.
        self.assertEqual(self.html("- a\n    b"), "<ul><li>a b</li></ul>")

    def test_heading_anchors_stay_out_of_the_tab_order(self):
        self.assertIn('<a class="anchor" href="#x" aria-hidden="true" tabindex="-1">#</a>', self.html("## X"))

    def test_links_are_rewritten(self):
        out = markdown.render("[k](keys.md#the-chat)", lambda u: "/docs/guide/keys#the-chat")[0]
        self.assertIn('href="/docs/guide/keys#the-chat"', out)


class FrontMatterTest(unittest.TestCase):
    def setUp(self):
        self.dir = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.dir)

    def page(self, name, text):
        path = self.dir / name
        path.write_text(text, encoding="utf-8")
        return path

    def test_a_page(self):
        p = model.load_page(self.page("x.md", "---\ntitle: X\norder: 3\n---\nbody\n"), "guide")
        self.assertEqual((p.title, p.order, p.body.strip(), p.url), ("X", 3, "body", "/docs/guide/x"))

    def test_errors_name_the_file_and_line(self):
        cases = {
            "nofm.md": ("# hi\n", 1, "front matter"),
            "notitle.md": ("---\norder: 1\n---\n", 1, "title"),
            "typo.md": ("---\ntitle: A\ntitel: B\n---\n", 3, "unknown front matter key 'titel'"),
            "open.md": ("---\ntitle: A\n", 1, "closing"),
            "order.md": ("---\ntitle: A\norder: first\n---\n", 1, "whole number"),
            "Bad_Name.md": ("---\ntitle: A\n---\n", 1, "file name"),
        }
        for name, (text, line, words) in cases.items():
            with self.assertRaises(model.DocsError, msg=name) as caught:
                model.load_page(self.page(name, text), "guide")
            self.assertEqual(caught.exception.line, line, name)
            self.assertIn(words, str(caught.exception), name)
            self.assertIn(name, str(caught.exception))

    def test_version(self):
        self.assertRegex(model.workspace_version(ROOT), r"^\d+\.\d+\.\d+")


class AccountsPagesTest(unittest.TestCase):
    """The accounts guide and the hand tests name the commands there are."""

    HAND_TESTS = "docs/superpowers/specs/2026-12-28-h7-accounts-hand-tests.md"

    def test_they_name_the_commands_of_h7_account(self):
        source = (ROOT / "server/h7-server/src/account.rs").read_text(encoding="utf-8")
        usage = source.split('pub const USAGE: &str = "', 1)[1].split('";', 1)[0]
        there = set(re.findall(r"(?m)^  ([a-z]+) ", usage))
        self.assertIn("add", there)

        def named(path):
            text = (ROOT / path).read_text(encoding="utf-8")
            return set(re.findall(r"\bh7 account ([a-z]+)", text))

        guide = named("docs/guide/accounts.md")
        self.assertEqual(guide - {"help"}, there)
        self.assertLessEqual(named(self.HAND_TESTS), there)


class SiteTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.out = Path(tempfile.mkdtemp())
        cls.sections = [model.load_guide(ROOT), model.load_api(ROOT)]
        cls.written = render.write_site(cls.out, cls.sections, "9.9.9")

    @classmethod
    def tearDownClass(cls):
        shutil.rmtree(cls.out)

    def test_the_guide_is_in_order(self):
        slugs = [p.slug for p in self.sections[0].pages]
        self.assertEqual(slugs[:3], ["install", "first-thread", "keys"])
        self.assertEqual(slugs[-1], "troubleshooting")

    def test_every_page_is_written(self):
        self.assertTrue((self.out / "index.html").is_file())
        for page in self.sections[0].pages:
            self.assertTrue((self.out / "guide" / f"{page.slug}.html").is_file(), page.slug)

    def test_a_page_has_its_section_the_nav_and_the_contents(self):
        text = (self.out / "guide" / "keys.html").read_text(encoding="utf-8")
        self.assertIn('<p class="label">Guide</p><h1>Keys</h1>', text)
        self.assertIn('<a href="/docs/guide/keys" aria-current="page">Keys</a>', text)
        self.assertIn('<nav class="toc"', text)
        self.assertIn('<details class="toc-inline">', text)
        self.assertIn(f'href="/docs.css?v={chrome.version("/docs.css")}"', text)
        # The page comes before the nav, so a phone shows it first.
        self.assertLess(text.index('<main id="content"'), text.index('<nav class="side"'))
        self.assertEqual(text.count("<h1>"), 1)
        index = (self.out / "index.html").read_text(encoding="utf-8")
        self.assertIn("H7 docs · v9.9.9", index)

    def test_the_api_reference_is_grouped_and_compact(self):
        text = (self.out / "api" / "reference.html").read_text(encoding="utf-8")
        page = next(p for p in self.sections[1].pages if p.slug == "reference")
        # The contents list the groups: h7, each namespace, Types, Events.
        groups = [hid for level, hid, _ in page.headings if level == 2]
        self.assertEqual(groups[0], "h7")
        self.assertIn("h7-fs", groups)
        self.assertEqual(groups[-2:], ["types", "events"])
        toc = text[text.index('<nav class="toc"') :]
        toc = toc[: toc.index("</nav>")]
        self.assertEqual(toc.count("<li"), len(groups))
        self.assertLess(len(groups), 30)
        # Entries keep their anchors; signatures are plain (no Copy button).
        self.assertIn('<h3 id="h7-fs-read">', text)
        self.assertNotRegex(text, r"<pre>")
        self.assertIn('<pre class="sig">', text)
        self.assertIn('<dl class="fields">', text)
        self.assertNotIn("@since", text)

    def test_a_guide_page_shows_screenshots(self):
        text = (self.out / "guide" / "first-thread.html").read_text(encoding="utf-8")
        self.assertEqual(text.count('<figure class="shot">'), 3)
        self.assertNotIn("scroll", text)
        # The landing's frames, with a narrower one of their own for phones.
        self.assertIn('<source srcset="/img/landing/approval.webp" type="image/webp">', text)
        self.assertIn(
            '<source media="(max-width: 719px)" srcset="/img/landing/chat-phone.webp" type="image/webp" width="474" height="385">',
            text,
        )
        self.assertRegex(text, r'<img src="/img/landing/threads.png" alt="[^"]+" width="1176" height="138"')
        self.assertNotIn("Fake answer", text)
        self.assertIn('<dl class="commands w-', text)
        # No contents column for the frames to pass over: they fold above.
        self.assertIn('<div class="docs-layout framed">', text)
        self.assertNotIn('<nav class="toc"', text)
        self.assertIn('<details class="toc-inline">', text)

    def test_the_plugin_api_pages(self):
        api = self.sections[1]
        self.assertEqual([p.slug for p in api.pages], ["core-and-plugins", "manifest", "reference", "contract"])
        manifest = (self.out / "api" / "manifest.html").read_text(encoding="utf-8")
        self.assertIn("<h1>Plugin manifest (<code>plugin.toml</code>)</h1>", manifest)
        self.assertIn('href="/docs/api/contract"', manifest)
        self.assertIn('href="https://github.com/hkfe/h7/blob/staging/devtools/qa/fixtures/manifest/README.md"', manifest)
        self.assertIn("<dt><code>h7 plugin check [--fix] [folder...]</code></dt>", manifest)
        reference = (self.out / "api" / "reference.html").read_text(encoding="utf-8")
        self.assertNotIn("Generated by", reference)
        self.assertIn("/edit/staging/server/h7-lua/types/h7.d.luau", reference)
        self.assertIn("Edit the source on GitHub", reference)

    def test_previous_next_and_edit_links(self):
        text = (self.out / "guide" / "first-thread.html").read_text(encoding="utf-8")
        self.assertIn('<a class="prev" href="/docs/guide/install" rel="prev">', text)
        self.assertIn('<a class="next" href="/docs/guide/keys" rel="next">', text)
        self.assertIn('href="https://github.com/hkfe/h7/edit/staging/docs/guide/first-thread.md">Edit this page on GitHub', text)
        # The guide runs on into the plugin API.
        last = (self.out / "guide" / "troubleshooting.html").read_text(encoding="utf-8")
        self.assertIn('<link rel="next" href="/docs/api/core-and-plugins">', last)

    def test_links_between_pages_use_the_site_urls(self):
        text = (self.out / "guide" / "install.html").read_text(encoding="utf-8")
        self.assertIn('href="/docs/guide/first-thread"', text)
        # Only the "edit this page" link names a Markdown file (on GitHub).
        self.assertEqual(re.findall(r'href="(?!https://github.com/)[^"]*\.md[#"]', text), [])

    def test_no_external_assets(self):
        for path in self.written:
            text = path.read_text(encoding="utf-8")
            for ref in re.findall(r'(?:src|href)="([^"]+)"', text):
                if ref.startswith(("http://", "https://")):
                    self.assertNotRegex(text, r'<(?:script|link)[^>]+' + re.escape(ref), path)

    def test_the_search_index(self):
        import json

        entries = json.loads((self.out / "search.json").read_text(encoding="utf-8"))
        self.assertEqual(len(entries), sum(len(s.pages) for s in self.sections))
        for entry in entries:
            self.assertEqual(set(entry), {"t", "u", "s", "h", "x"})
            self.assertTrue(entry["u"].startswith("/docs/"))
            for pair in entry["h"]:
                self.assertEqual(len(pair), 2)
            if entry["s"] == "Guide":  # the plugin API's text names `<code>` itself
                self.assertNotRegex(entry["x"], r"<(?:a|p|h[1-4]|code|li|ul|pre|div|table|td|th)[ >]")
        keys = next(e for e in entries if e["u"] == "/docs/guide/keys")
        self.assertIn(["the-input", "The input"], keys["h"])
        self.assertIn("Shift+Enter", keys["x"])
        self.assertNotIn("# The input", keys["x"])

    def test_prev_and_next_follow_the_nav(self):
        text = (self.out / "guide" / "first-thread.html").read_text(encoding="utf-8")
        self.assertIn('<link rel="prev" href="/docs/guide/install">', text)
        self.assertIn('<link rel="next" href="/docs/guide/keys">', text)
        first = (self.out / "guide" / "install.html").read_text(encoding="utf-8")
        self.assertNotIn('rel="prev"', first)
        self.assertIn(f'<script src="/docs.js?v={chrome.version("/docs.js")}" defer></script>', first)

    def test_no_box_drawing_glyphs(self):
        for path in self.written:
            text = path.read_text(encoding="utf-8")
            self.assertIsNone(re.search("[\u2500-\u257f]", text), path)


class ChromeTest(unittest.TestCase):
    """The shared header and footer (h7docs/chrome.py, docs/design/site.md)."""

    STATIC = ["index.html", "design/specimen.html"]

    def test_static_pages_hold_the_current_header_and_footer(self):
        for name in self.STATIC:
            text = (ROOT / "site" / name).read_text(encoding="utf-8")
            self.assertEqual(len(chrome.BLOCK.findall(text)), 2, name)
            self.assertEqual(chrome.fill(text), text, f"site/{name}: run python devtools/docs/h7docs/chrome.py site/{name}")

    def test_filling_is_idempotent_and_marks_the_current_page(self):
        page = "<!-- site-header current=docs -->\n<!-- /site-header -->\n<!-- site-footer -->\n<!-- /site-footer -->"
        once = chrome.fill(page)
        self.assertEqual(chrome.fill(once), once)
        self.assertIn('<a href="/docs" aria-current="page">Docs</a>', once)
        self.assertIn('<header class="site-header">', once)
        self.assertIn('<footer class="site-footer">', once)

    def test_docs_pages_use_it(self):
        out = Path(tempfile.mkdtemp())
        try:
            render.write_site(out, [model.load_guide(ROOT)], "9.9.9")
            text = (out / "guide" / "keys.html").read_text(encoding="utf-8")
            self.assertIn(chrome.header("docs"), text)
            self.assertIn("Edit this page on GitHub", text)
            self.assertEqual(text.count('class="skip"'), 1)
        finally:
            shutil.rmtree(out)

    def test_every_page_loads_the_base_stylesheet_first(self):
        for name in self.STATIC:
            text = (ROOT / "site" / name).read_text(encoding="utf-8")
            sheets = re.findall(r'<link rel="stylesheet" href="([^"]+)"', text)
            # A ?v= query (cache busting) is allowed.
            self.assertEqual(sheets[0].split("?")[0], "/style.css", name)

    def test_every_stylesheet_and_script_link_has_the_files_hash(self):
        # vercel.json caches CSS and JS for a day, HTML not at all: a page
        # must name the version of the files it was written against.
        self.assertRegex(chrome.version("/style.css"), r"^[0-9a-f]{10}$")
        for name in self.STATIC:
            text = (ROOT / "site" / name).read_text(encoding="utf-8")
            links = re.findall(r'(?:href|src)="(/[^"]+\.(?:css|js)[^"]*)"', text)
            self.assertTrue(links, name)
            for url in links:
                path, _, query = url.partition("?")
                self.assertEqual(query, f"v={chrome.version(path)}", f"site/{name}: {url}")
        self.assertEqual(chrome.stamp('<link href="/style.css">'), f'<link href="/style.css?v={chrome.version("/style.css")}">')
        self.assertEqual(chrome.stamp('<script src="/nope.js">'), '<script src="/nope.js">')

    def test_reframe_moves_an_old_docs_page_into_the_current_frame(self):
        template = (
            "<head>\n<title>T</title>\n<meta name=\"description\" content=\"t\">\n<link rel=\"next\" href=\"/x\">\n</head>"
            '<div class="masthead">NEW</div><div class="docs-layout">'
            '<details class="m-nav"><summary><span class="label">Docs menu</span><b>Install</b></summary>'
            '<details class="side-g" open><ul><li><a href="/i" aria-current="page">Install</a></li></ul></details></details>'
            '<main id="content" class="docs-main">TEMPLATE</main><nav class="side"></nav>'
            '<nav class="toc" aria-labelledby="toc-title">TOC</nav></div><footer class="foot">F</footer>'
        )
        old = (
            "<head>\n<title>Debugging</title>\n<meta name=\"description\" content=\"d\">\n"
            '<link rel="prev" href="/p">\n<link rel="next" href="/n">\n</head><header class="site-header">OLD</header>'
            '<div class="docs-layout"><main id="content" class="docs-main">\n<p class="jump"><a href="#docs-nav">All docs pages and search</a></p>\n'
            "<article><h1>Debugging</h1>BODY</article></main>"
            '<nav class="toc" aria-labelledby="toc-title">OLDTOC</nav></div><footer class="site-footer">X</footer>'
        )
        out = chrome.reframe(old, template)
        self.assertIn("NEW", out)
        self.assertNotIn("site-header", out)
        self.assertNotIn("site-footer", out)
        self.assertIn("<article><h1>Debugging</h1>BODY</article>", out)
        self.assertNotIn("TEMPLATE", out)
        self.assertNotIn("class=\"jump\"", out)
        self.assertIn("OLDTOC", out)
        self.assertIn("<title>Debugging</title>", out)
        self.assertIn('content="d"', out)
        self.assertIn('<link rel="prev" href="/p">', out)
        self.assertIn('<link rel="next" href="/n">', out)
        self.assertNotIn('href="/x"', out)
        self.assertNotIn('aria-current="page">Install', out)
        self.assertIn("<b>Debugging</b>", out)


def luminance(hex_colour):
    value = hex_colour.lstrip("#")
    channels = [int(value[i : i + 2], 16) / 255 for i in (0, 2, 4)]
    linear = [c / 12.92 if c <= 0.03928 else ((c + 0.055) / 1.055) ** 2.4 for c in channels]
    return 0.2126 * linear[0] + 0.7152 * linear[1] + 0.0722 * linear[2]


def contrast(a, b):
    la, lb = sorted([luminance(a), luminance(b)], reverse=True)
    return (la + 0.05) / (lb + 0.05)


class ContrastTest(unittest.TestCase):
    def test_text_tokens_are_readable(self):
        css = (ROOT / "site" / "style.css").read_text(encoding="utf-8")
        tokens = dict(re.findall(r"--([\w-]+):\s*(#[0-9a-fA-F]{6})", css))
        for text in ["t0", "t1", "t2", "accent"]:
            for ground in ["bg", "faint", "raised"]:
                ratio = contrast(tokens[text], tokens[ground])
                self.assertGreaterEqual(ratio, 4.5, f"--{text} on --{ground}: {ratio:.2f}:1")

    def test_footer_and_docs_text_use_readable_tokens(self):
        readable = {"t0", "t1", "t2", "accent"}
        for name in ["style.css", "docs.css"]:
            css = (ROOT / "site" / name).read_text(encoding="utf-8")
            for rule in re.findall(r"(footer[^{]*|\.docs[^{]*|\.content[^{]*|\.side[^{]*|\.titlebar[^{]*)\{([^}]*)\}", css):
                for token in re.findall(r"(?<![-\w])color:\s*var\(--([\w-]+)\)", rule[1]):
                    if "anchor" in rule[0] or "::before" in rule[0]:
                        continue
                    self.assertIn(token, readable | {"accent-dim"}, f"{name}: {rule[0].strip()} uses --{token}")


if __name__ == "__main__":
    unittest.main()
