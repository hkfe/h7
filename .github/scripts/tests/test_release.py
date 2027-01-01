"""The release helper, .github/scripts/release.py, on a scratch copy of
the version files (no git, no network)."""

import importlib.util
import json
import shutil
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
SCRIPT = ROOT / ".github" / "scripts" / "release.py"

spec = importlib.util.spec_from_file_location("release", SCRIPT)
release = importlib.util.module_from_spec(spec)
spec.loader.exec_module(release)


DESKTOP_FILES = [
    "clients/desktop/package.json",
    "clients/desktop/package-lock.json",
    "clients/desktop/src-tauri/Cargo.toml",
    "clients/desktop/src-tauri/Cargo.lock",
]


BADGE = "docs/assets/readme/badge-release.svg"


class ReleaseTest(unittest.TestCase):
    def setUp(self):
        self.dir = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.dir)
        (self.dir / "clients" / "tui").mkdir(parents=True)
        (self.dir / "clients" / "desktop" / "src-tauri").mkdir(parents=True)
        (self.dir / BADGE).parent.mkdir(parents=True)
        for name in ["Cargo.toml", "CHANGELOG.md", "clients/tui/package.json", "clients/tui/package-lock.json", BADGE, *DESKTOP_FILES]:
            shutil.copy(ROOT / name, self.dir / name)
        for attr, name in [
            ("ROOT", ""),
            ("CARGO_TOML", "Cargo.toml"),
            ("CHANGELOG", "CHANGELOG.md"),
            ("TUI_PACKAGE", "clients/tui/package.json"),
            ("TUI_LOCK", "clients/tui/package-lock.json"),
            ("DESKTOP", "clients/desktop"),
            ("RELEASE_BADGE", BADGE),
        ]:
            old = getattr(release, attr)
            setattr(release, attr, self.dir / name if name else self.dir)
            self.addCleanup(setattr, release, attr, old)

    def test_set_version_moves_cargo_and_the_tui_together(self):
        release.set_version("9.8.7-rc.1")
        self.assertEqual(release.current_version(), "9.8.7-rc.1")
        package = json.loads((self.dir / "clients/tui/package.json").read_text(encoding="utf-8"))
        lock = json.loads((self.dir / "clients/tui/package-lock.json").read_text(encoding="utf-8"))
        self.assertEqual(package["version"], "9.8.7-rc.1")
        self.assertEqual(lock["version"], "9.8.7-rc.1")
        self.assertEqual(lock["packages"][""]["version"], "9.8.7-rc.1")
        # Only the root's versions change, never a dependency's.
        before = json.loads((ROOT / "clients/tui/package-lock.json").read_text(encoding="utf-8"))
        for name, entry in before["packages"].items():
            if name:
                self.assertEqual(lock["packages"][name].get("version"), entry.get("version"), name)

    def changed_lines(self, name):
        """(before, after) of each line set_version changed in a file."""
        before = (ROOT / name).read_text(encoding="utf-8").splitlines()
        after = (self.dir / name).read_text(encoding="utf-8").splitlines()
        self.assertEqual(len(before), len(after), name)
        return [(a, b) for a, b in zip(before, after) if a != b]

    def test_set_version_moves_the_desktop_too(self):
        import tomllib

        release.set_version("9.8.7-rc.1")
        desktop = self.dir / "clients" / "desktop"
        self.assertEqual(json.loads((desktop / "package.json").read_text(encoding="utf-8"))["version"], "9.8.7-rc.1")
        npm = json.loads((desktop / "package-lock.json").read_text(encoding="utf-8"))
        self.assertEqual((npm["version"], npm["packages"][""]["version"]), ("9.8.7-rc.1", "9.8.7-rc.1"))
        manifest = tomllib.loads((desktop / "src-tauri" / "Cargo.toml").read_text(encoding="utf-8"))
        self.assertEqual(manifest["package"]["version"], "9.8.7-rc.1")
        lock = tomllib.loads((desktop / "src-tauri" / "Cargo.lock").read_text(encoding="utf-8"))
        moved = {p["name"] for p in lock["package"] if p["version"] == "9.8.7-rc.1"}
        ours = {p["name"] for p in lock["package"] if "source" not in p}
        self.assertIn("h7-desktop", ours)
        self.assertEqual(moved, ours)
        # Nothing else changes: the layout and every dependency stay.
        for name, count in zip(DESKTOP_FILES, (1, 2, 1, len(ours))):
            changed = self.changed_lines(name)
            self.assertEqual(len(changed), count, name)
            for before, _ in changed:
                self.assertRegex(before, r'^\s*"?version"?\s*[:=]', name)

    def test_a_registry_crate_of_the_same_name_is_not_ours(self):
        import contextlib
        import io

        lock = self.dir / "Cargo.lock"
        text = '[[package]]\nname = "h7-client"\nversion = "1.0.0"\nsource = "registry+x"\n'
        lock.write_text(text, encoding="utf-8")
        with contextlib.redirect_stderr(io.StringIO()), self.assertRaises(SystemExit):
            release.set_toml_versions(lock, "[[package]]", ["h7-client"], "9.9.9")
        self.assertEqual(lock.read_text(encoding="utf-8"), text)

    def test_set_version_without_a_desktop_app(self):
        # A hotfix branch from before it.
        shutil.rmtree(self.dir / "clients" / "desktop")
        release.set_version("9.8.7")
        self.assertEqual(release.current_version(), "9.8.7")

    def badge_version(self):
        """The version the badge spells, read back from its glyph refs."""
        import re

        text = (self.dir / BADGE).read_text(encoding="utf-8")
        group = re.search(r'<g class="ver"[^>]*>(.*?)</g>', text)[1]
        return "".join(chr(int(code)) for code in re.findall(r'href="#c(\d+)"', group))

    def test_a_stable_release_stamps_the_badge(self):
        release.set_version("10.20.3")
        self.assertEqual(self.badge_version(), "v10.20.3")
        # The rest of the badge stays as it was.
        self.assertEqual(len(self.changed_lines(BADGE)), 1)

    def test_a_prerelease_leaves_the_badge(self):
        before = self.badge_version()
        release.set_version("9.8.7-rc.1")
        self.assertEqual(self.badge_version(), before)

    def test_a_version_wider_than_the_badge_fails(self):
        import contextlib
        import io

        with contextlib.redirect_stderr(io.StringIO()), self.assertRaises(SystemExit):
            release.set_badge_version("100.200.300")

    def test_the_first_release_lists_no_pull_requests(self):
        prs = self.dir / "prs.json"
        prs.write_text(json.dumps([{"number": 1, "title": "Old", "mergeCommit": {"oid": "HEAD"}}]), encoding="utf-8")
        # Its own notes: the repo's [Unreleased] is empty right after a release.
        (self.dir / "CHANGELOG.md").write_text(
            "# Changelog\n\n## [Unreleased]\n\n### Added\n\n- A thing.\n", encoding="utf-8"
        )
        release.write_changelog("9.9.9", "2026-01-01", prs, None)
        section = release.changelog_section("9.9.9")
        self.assertIn("### Added", section)
        self.assertNotIn("Old", section)
        self.assertIn("## [Unreleased]\n\n## [9.9.9] - 2026-01-01", (self.dir / "CHANGELOG.md").read_text(encoding="utf-8"))

    def test_next_version(self):
        current = release.current_version()
        major, minor, patch, _ = release.parse(current)
        self.assertEqual(release.next_version("minor", None, False), f"{major}.{minor + 1}.0")
        self.assertEqual(release.next_version("patch", current, True), current)



class RollingAssetsTest(unittest.TestCase):
    def setUp(self):
        self.dir = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.dir)

    def archive(self, name: str, data: bytes, listed: bool = True, lie: bool = False) -> str:
        import hashlib

        (self.dir / name).write_bytes(data)
        digest = hashlib.sha256(data + (b"x" if lie else b"")).hexdigest()
        if listed:
            (self.dir / (name + ".sha256")).write_text(f"{digest}  {name}\n")
        return hashlib.sha256(data).hexdigest()

    def test_sums_and_manifest(self):
        import datetime

        v = "0.4.0-nightly.202612190341"
        a = self.archive(f"h7-{v}-x86_64-pc-windows-msvc.zip", b"win")
        b = self.archive(f"h7-{v}-aarch64-unknown-linux-gnu.tar.gz", b"linux")
        c = self.archive(f"h7-server-{v}-aarch64-unknown-linux-gnu.tar.gz", b"server")
        now = datetime.datetime(2026, 12, 19, 3, 41, tzinfo=datetime.timezone.utc)
        manifest = release.rolling_assets(self.dir, v, "nightly", "abc123", now)
        self.assertEqual(
            (self.dir / "SHA256SUMS").read_text(),
            f"{b}  h7-{v}-aarch64-unknown-linux-gnu.tar.gz\n{a}  h7-{v}-x86_64-pc-windows-msvc.zip\n"
            f"{c}  h7-server-{v}-aarch64-unknown-linux-gnu.tar.gz\n",
        )
        self.assertEqual(manifest["server"]["aarch64-unknown-linux-gnu"]["sha256"], c)
        self.assertEqual(len(manifest["assets"]), 2)
        self.assertEqual(list(self.dir.glob("*.sha256")), [])
        on_disk = json.loads((self.dir / "manifest.json").read_text())
        self.assertEqual(on_disk, manifest)
        self.assertEqual((manifest["version"], manifest["channel"], manifest["commit"]), (v, "nightly", "abc123"))
        self.assertEqual(manifest["date"], "2026-12-19T03:41:00Z")
        self.assertEqual(
            manifest["assets"]["x86_64-pc-windows-msvc"],
            {"name": f"h7-{v}-x86_64-pc-windows-msvc.zip", "sha256": a, "size": 3},
        )

    def test_refuses_what_does_not_add_up(self):
        v = "0.4.0-pr.7.202612190341"
        with self.assertRaises(SystemExit):
            release.rolling_assets(self.dir, v, "pr:7", "abc")  # no archive
        self.archive(f"h7-{v}-aarch64-apple-darwin.tar.gz", b"mac", lie=True)
        with self.assertRaises(SystemExit):
            release.rolling_assets(self.dir, v, "pr:7", "abc")  # wrong .sha256
        (self.dir / f"h7-{v}-aarch64-apple-darwin.tar.gz.sha256").unlink()
        with self.assertRaises(SystemExit):
            release.rolling_assets(self.dir, v, "pr:7", "abc")  # no .sha256
        self.archive(f"h7-{v}-aarch64-apple-darwin.tar.gz", b"mac")
        self.archive(f"h7-{v}-aarch64-apple-darwin.zip", b"mac2")
        with self.assertRaises(SystemExit):
            release.rolling_assets(self.dir, v, "pr:7", "abc")  # two for one target
        (self.dir / f"h7-{v}-aarch64-apple-darwin.zip").unlink()
        (self.dir / f"h7-{v}-aarch64-apple-darwin.zip.sha256").unlink()
        self.archive("h7-0.3.0-x86_64-apple-darwin.tar.gz", b"old")
        with self.assertRaises(SystemExit):
            release.rolling_assets(self.dir, v, "pr:7", "abc")  # another version
        with self.assertRaises(SystemExit):
            release.rolling_assets(self.dir, "not-a-version", "pr:7", "abc")


def pr(number, title, labels=(), body=None, oid=None, merged="2027-01-02T10:00:00Z", author="hkfe"):
    return {"number": number, "title": title, "labels": [{"name": l} for l in labels], "body": body,
            "mergeCommit": {"oid": oid or f"c{number}"}, "mergedAt": merged,
            "author": {"login": author, "is_bot": author.endswith("[bot]") or author.startswith("app/")}}


def block(*lines):
    return "## Summary\n\nStuff.\n\n## Changelog\n<!-- help -->\n" + "\n".join(lines) + "\n\n## Tests\n\n- not this\n"


def only(days):
    """The one day's entries of a group_entries result."""
    [entries] = days.values()
    return entries


class ChangelogFromLabelsTest(unittest.TestCase):
    def test_skip_rules(self):
        days = release.group_entries([
            pr(5, "Fix the crash", ["type:fix", "area:tui"]),
            pr(4, "CI: faster", ["type:ci"], block("**CI is faster.**")),
            pr(6, "Docs: guide", ["type:docs"]),
            pr(13, "Docs: new page", ["type:docs"], block("**A guide for plugin authors.**")),
            pr(14, "Tidy", ["type:chore"]),
            pr(9, "Noise", ["type:feature", "changelog:skip"]),
            pr(10, "Release v1.2.3", ["type:release"]),
            pr(11, "Back-merge v1.2.3 into staging"),
            pr(12, "Internal", ["type:feature"], block("None.")),
            pr(15, "Also internal", [], block("- none")),
        ])
        self.assertEqual([e["summary"] for e in only(days)], ["**A guide for plugin authors.**", "**Fix the crash.**"])

    def test_the_title_is_the_summary_without_a_block(self):
        for title, want in [
            ("(tui): Show the model in the footer", "**Show the model in the footer.**"),
            ("TUI: show the model", "**Show the model.**"),
            ("Add search!", "**Add search!**"),
            ("Errors render by class (7/8)", "**Errors render by class.**"),
        ]:
            self.assertEqual(only(release.group_entries([pr(1, title, ["type:feature"])]))[0]["summary"], want)

    def test_an_entry_from_the_block(self):
        body = block(
            "**Plugins show their health.** The manager lists each plugin's problems",
            "and what to do about them.",
            "Technical: new `plugin.health()` call.",
            "Upgrading: run `h7 plugin sync` once.",
            "Done by: someone else (ignored)",
        )
        days = release.group_entries([pr(1, "Title", ["type:feature"], body)])
        self.assertEqual(release.render_days(days), (
            "### 2 January 2027\n\n"
            "- **Plugins show their health.** The manager lists each plugin's problems and what to do about them.\n"
            "  Technical: new `plugin.health()` call.\n"
            "  Upgrading: run `h7 plugin sync` once.\n"
            "  Done by: Adam Bell (@hkfe)"
        ))
        # `breaking` with no Upgrading line adds one.
        [entry] = only(release.group_entries([pr(8, "Drop the old flag", ["type:removal", "breaking"])]))
        self.assertEqual(entry["upgrading"], "this is a breaking change (#8).")

    def test_the_author_map(self):
        for login, want in [
            ("hkfe", ["Adam Bell (@hkfe)"]),
            ("Bressie10", ["Ultan Breslin (@Bressie10)"]),
            ("someone", ["@someone"]),
            ("h7-agent[bot]", []),
            ("app/dependabot", []),
        ]:
            self.assertEqual(only(release.group_entries([pr(1, "T", ["type:fix"], author=login)]))[0]["people"], want, login)
        # A bot's entry has no Done by line at all.
        text = release.render_days(release.group_entries([pr(1, "T", ["type:fix"], author="app/renovate")]))
        self.assertNotIn("Done by", text)

    def test_days_by_merge_date_in_utc_newest_first(self):
        days = release.group_entries([
            pr(1, "Old", ["type:fix"], merged="2026-12-31T23:30:00Z"),
            # 00:30 in UTC+2 is still 31 December in UTC.
            pr(2, "Late", ["type:fix"], merged="2027-01-01T00:30:00+02:00"),
            pr(3, "New", ["type:fix"], merged="2027-01-01T09:00:00Z"),
            pr(4, "Newer", ["type:fix"], merged="2027-01-01T18:00:00Z", author="Bressie10"),
        ])
        self.assertEqual(release.render_days(days), (
            "### 1 January 2027\n\n"
            "- **Newer.**\n  Done by: Ultan Breslin (@Bressie10)\n"
            "- **New.**\n  Done by: Adam Bell (@hkfe)\n\n"
            "### 31 December 2026\n\n"
            "- **Late.**\n  Done by: Adam Bell (@hkfe)\n"
            "- **Old.**\n  Done by: Adam Bell (@hkfe)"
        ))

    def test_a_group_folds_the_prs_of_one_day(self):
        days = release.group_entries([
            pr(1, "Task 1", ["type:feature"], block("**Plugins show their health.** One line.", "Group: health"),
               merged="2027-01-02T09:00:00Z"),
            pr(2, "Task 2", ["type:feature"], block("**Other text.**", "Technical: `plugin.health()`.", "Group: Health"),
               merged="2027-01-02T10:00:00Z", author="Bressie10"),
            pr(3, "Task 3", ["type:feature"], block("**Third.**", "Group: health"),
               merged="2027-01-02T11:00:00Z", author="hkfe"),
            pr(4, "Task 4", ["type:feature"], block("**Bot work.**", "Group: health"),
               merged="2027-01-02T12:00:00Z", author="h7-agent[bot]"),
            # The same group on another day is an entry of that day.
            pr(5, "Task 5", ["type:feature"], block("**Next day.**", "Group: health"), merged="2027-01-03T09:00:00Z"),
            pr(6, "Alone", ["type:fix"], merged="2027-01-02T13:00:00Z"),
        ])
        self.assertEqual(release.render_days(days), (
            "### 3 January 2027\n\n"
            "- **Next day.**\n  Done by: Adam Bell (@hkfe)\n\n"
            "### 2 January 2027\n\n"
            "- **Alone.**\n  Done by: Adam Bell (@hkfe)\n"
            "- **Plugins show their health.** One line.\n"
            "  Technical: `plugin.health()`.\n"
            "  Done by: Adam Bell (@hkfe), Ultan Breslin (@Bressie10)"
        ))

    def test_the_body_changelog_section(self):
        body = (
            "## Summary\n\nStuff.\n\n## Changelog\n<!-- one line per user-visible change -->\n"
            "- `h7 update --channel nightly` follows nightly builds,\n  and goes back with stable.\n"
            "* A second line.\n\n## Tests\n\n- not this\n"
        )
        self.assertEqual(release.changelog_lines(body), [
            "`h7 update --channel nightly` follows nightly builds, and goes back with stable.",
            "A second line.",
        ])
        # Field lines start lines of their own.
        self.assertEqual(release.changelog_lines("## Changelog\n**A.** B\nc.\nTechnical: t\nGroup: g\n"),
                         ["**A.** B c.", "Technical: t", "Group: g"])
        # "None" leaves it out; an empty or comment-only section falls back to the title.
        self.assertEqual(release.group_entries([pr(2, "T", ["type:fix"], "## Changelog\n\nNone.\n")]), {})
        self.assertEqual(
            only(release.group_entries([pr(3, "T", ["type:fix"], "## Changelog\n<!-- help -->\n\n## Tests\n")]))[0]["summary"],
            "**T.**",
        )
        # A fenced example, a later heading of any level, and a comment that
        # mentions a heading are no part of it.
        body = (
            "## Summary\n\n```md\n## Changelog\n- not this\n```\n\n<!-- ## Changelog\n- nor this -->\n"
            "## Changelog\n\n- This.\n\n# Tests\n\n- not this\n"
        )
        self.assertEqual(release.changelog_lines(body), ["This."])
        self.assertEqual(release.changelog_lines("## Changelog\n- A\n  ## Tests\n- B\n"), ["A"])
        self.assertEqual(release.changelog_lines("## Changelog\n- A\n<!-- unclosed\n- B\n"), ["A"])
        # A tag in prose does not hide the section up to a later <pre> block.
        for tag in ("pre", "blockquote"):
            body = (
                "The pager now escapes <" + tag + "> in output.\n\n## Changelog\n\n- Fixed: escaping.\n\n"
                "## Tests\n\n<pre>\nlog\n</pre>\n"
            )
            self.assertEqual(release.changelog_lines(body), ["Fixed: escaping."], body)
        self.assertIsNone(release.changelog_lines(None))
        self.assertIsNone(release.changelog_lines("## Summary\n- x\n"))
        # A co-author trailer at the end of the body is no bullet.
        trailer = "Co-authored-by: h7-agent[bot] <371237253+h7-agent[bot]@users.noreply.github.com>"
        self.assertEqual(release.changelog_lines("## Changelog\n\nNone.\n\n" + trailer + "\n"), [])
        self.assertEqual(release.changelog_lines("## Changelog\n\n- A.\n" + trailer), ["A."])
        self.assertEqual(release.changelog_lines("## Changelog\n\nNone.\n  " + trailer + "\n"), [])
        self.assertEqual(release.changelog_lines("## Changelog\n\n- A.\n  " + trailer.upper()), ["A."])
        # Bot text appended after the trailer is not the author's.
        self.assertEqual(release.changelog_lines("## Changelog\nNone.\n\n" + trailer + "\n\nSummary by a bot"), [])
        self.assertEqual(release.changelog_lines("## Changelog\n- A.\n\n" + trailer + "\n\n- Bot note"), ["A."])
        # So is a bot's own Changelog section after it, when the author's
        # section comes first.
        self.assertEqual(release.changelog_lines("## Changelog\n- A.\n\n" + trailer + "\n\n## Changelog\nNone\n"), ["A."])
        # A trailer quoted before the section (an HTML quote, an inline
        # <pre> or a pasted commit message) ends nothing: the last one does.
        for quote in (
            "<blockquote>\n" + trailer + "\n</blockquote>",
            "Example: <pre>\n" + trailer + "\n</pre>",
            "Their commit:\n\nFix it\n\n" + trailer,
        ):
            body = quote + "\n\n## Changelog\n- A.\n\n" + trailer + "\n\n- Bot note\n"
            self.assertEqual(release.changelog_lines(body), ["A."], quote)
        # A trailer quoted in a <pre> after other tags ends nothing.
        details = "## Changelog\n- One\n<details><summary>Example</summary><pre>\n" + trailer + "\n</pre></details>\n\n- Two\n"
        self.assertEqual(release.changelog_lines(details)[-1], "Two")
        # A heading ends the section even after an escaped backtick.
        notes = "## Changelog\n- Fix pasting \\` here\n## Tests\n- Tried \\` there"
        self.assertEqual(release.changelog_lines(notes), ["Fix pasting \\` here"])
        # A quoted one in a fenced example stays.
        quoted = release.changelog_lines("## Changelog\n- Example\n  ~~~\n  " + trailer + "\n  ~~~\n")
        self.assertEqual(quoted, ["Example ~~~ " + trailer + " ~~~"])
        # Fences follow the co-author check's rules: one opened in a list item closes there.
        listed = release.changelog_lines("## Changelog\n- ~~~sh\n  h7 run\n  ~~~\n" + trailer + "\n")
        self.assertEqual(listed, ["~~~sh h7 run ~~~"])
        # Prose that wraps onto a co-author word goes on with its bullet.
        wrapped = "## Changelog\n- Recover wrapped\n  Co-authored-by: lines when importing a message.\n"
        self.assertEqual(release.changelog_lines(wrapped), ["Recover wrapped Co-authored-by: lines when importing a message."])
        wrapped = "## Changelog\n- Recover wrapped\nCo-authored-by: lines when importing a message.\n"
        self.assertEqual(release.changelog_lines(wrapped), ["Recover wrapped Co-authored-by: lines when importing a message."])
        # An escaped tag ("\\<pre>") is text: the next heading ends the section.
        escaped = "## Changelog\n- Render \\<pre> correctly.\n## Tests\nran\n\n" + trailer
        self.assertEqual(release.changelog_lines(escaped), ["Render \\<pre> correctly."])
        # A trailer on a lazy line of a quote is quoted: it ends nothing.
        lazy = "Summary.\n\n> Example footer:\n" + trailer + "\n\n## Changelog\n- Real change"
        self.assertEqual(release.changelog_lines(lazy), ["Real change"])

    def test_tags_in_prose_or_code_hide_no_changelog_text(self):
        trailer = "Co-authored-by: h7-agent[bot] <371237253+h7-agent[bot]@users.noreply.github.com>"
        # A tag with no end tag after it, or in inline code, is text: the
        # next heading ends the section and the trailer is seen.
        for bullet in (
            "Escape <script> tags in output.",
            "<kbd>Enter</kbd> inserts `<pre>`.",
            "Typing `a\n  <pre>` works.",
        ):
            body = "## Changelog\n\n- " + bullet + "\n\n## Tests\n\nran\n\n" + trailer + "\n\n- Bot note\n"
            self.assertEqual(release.changelog_lines(body), [bullet.replace("\n  ", " ")], bullet)
        # An end tag in a later paragraph is not the tag's: it hides nothing.
        for gap in ("\n\n", "\n"):
            body = ("Titles with a <script> tag no longer run." + gap + "## Changelog" + gap
                    + "- Fixed: titles are escaped." + gap + "## Tests" + gap
                    + "- A title ending in </script> shows as text.\n\n" + trailer)
            self.assertEqual(release.changelog_lines(body), ["Fixed: titles are escaped."], repr(gap))

    def test_a_tag_that_starts_a_bullet_hides_nothing_after_it(self):
        trailer = "Co-authored-by: h7-agent[bot] <371237253+h7-agent[bot]@users.noreply.github.com>"
        # A quoting tag that starts a list item ends with the item.
        for marker, bullet in (("- ", "<pre> blocks in replies now wrap."), ("* ", "<style> works."),
                               ("- ", "<textarea> focus."), ("- ", "<blockquote> quotes.")):
            body = "Summary.\n\n## Changelog\n\n" + marker + bullet + "\n\n## Tests\n\n- ran bun test\n\n" + trailer
            self.assertEqual(release.changelog_lines(body), [bullet], bullet)
        # An HTML <blockquote> block ends at a blank line.
        body = "Intro\n\n<blockquote>\nquoted\n\n## Changelog\n\n- A.\n\n" + trailer
        self.assertEqual(release.changelog_lines(body), ["A."])

    def test_a_pasted_trailer_with_no_section_before_it_ends_nothing(self):
        trailer = "Co-authored-by: h7-agent[bot] <371237253+h7-agent[bot]@users.noreply.github.com>"
        # A commit message pasted above the section, with no trailer after
        # it: the whole body is read, as on staging.
        body = "## Summary\n\nCherry-picks this commit:\n\nFix a\n\n" + trailer + "\n\n## Changelog\n\n- Fixed: a.\n"
        self.assertEqual(release.changelog_lines(body), ["Fixed: a."])
        self.assertEqual(release.changelog_lines("Body.\n\n" + trailer + "\n\n## Changelog\nNone\n"), [])

    def test_a_quoted_trailer_before_the_section_ends_nothing(self):
        trailer = "Co-authored-by: h7-agent[bot] <371237253+h7-agent[bot]@users.noreply.github.com>"
        # Indented code after a Setext heading, and a lazy line of a quote in a list item.
        for quote in ("Example\n=======\n    " + trailer, "- > quoted\n  " + trailer):
            self.assertEqual(release.changelog_lines(quote + "\n\n## Changelog\n\nNone.\n"), [], quote)

    def test_merging_into_the_hand_written_days(self):
        days = release.group_entries([
            pr(1, "Generated", ["type:fix"], merged="2027-01-03T09:00:00Z"),
            pr(2, "Not generated: the day is hand-written", ["type:fix"], merged="2027-01-02T09:00:00Z"),
            pr(3, "Older", ["type:fix"], merged="2026-12-30T09:00:00Z"),
        ])
        body = ("### 2 January 2027\n\n- **By hand.**\n  Done by: Adam Bell (@hkfe)\n\n"
                "### Upgrading\n\n- Do this.\n")
        self.assertEqual(release.merge_days(body, days), (
            "### 3 January 2027\n\n- **Generated.**\n  Done by: Adam Bell (@hkfe)\n\n"
            "### 2 January 2027\n\n- **By hand.**\n  Done by: Adam Bell (@hkfe)\n\n"
            "### 30 December 2026\n\n- **Older.**\n  Done by: Adam Bell (@hkfe)\n\n"
            "### Upgrading\n\n- Do this."
        ))
        self.assertEqual(release.merge_days("", {}), "")
        self.assertEqual(release.parse_day("2 January 2027"), release.datetime.date(2027, 1, 2))
        self.assertIsNone(release.parse_day("Added"))
        self.assertIsNone(release.parse_day("31 February 2027"))

    def release_with(self, text, prs, overall=None):
        tmp = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, tmp)
        changelog = tmp / "CHANGELOG.md"
        changelog.write_text(text, encoding="utf-8")
        prs_json = tmp / "prs.json"
        prs_json.write_text(json.dumps(prs), encoding="utf-8")

        def ancestor(commit, of):
            return {("old", "HEAD"): True, ("old", "v1.0.0"): True, ("new", "HEAD"): True}.get((commit, of), False)

        old = (release.CHANGELOG, release.git_is_ancestor)
        release.CHANGELOG, release.git_is_ancestor = changelog, ancestor
        self.addCleanup(lambda: (setattr(release, "CHANGELOG", old[0]), setattr(release, "git_is_ancestor", old[1])))
        release.write_changelog("1.1.0", "2026-02-02", prs_json, "v1.0.0", overall)
        return changelog.read_text(encoding="utf-8")

    def test_release_renames_unreleased_and_keeps_its_days(self):
        text = self.release_with(
            "# Changelog\n\n## [Unreleased]\n\n### 1 February 2026\n\n- **By hand.**\n  Done by: @someone\n\n"
            "## [1.0.0] - 2026-01-01\n\n- Old.\n",
            [
                pr(1, "In the last tag", ["type:feature"], oid="old"),
                pr(2, "New feature", ["type:feature"], oid="new", merged="2026-02-02T08:00:00Z", author="Bressie10"),
                pr(3, "Same day as the hand-written one", ["type:fix"], oid="new", merged="2026-02-01T08:00:00Z"),
                pr(4, "Not merged here", ["type:fix"], oid="elsewhere"),
            ],
            overall="H7 gets a new feature.\nAnd more.",
        )
        self.assertEqual(release.changelog_section("1.1.0"), (
            "**Overall:** H7 gets a new feature. And more.\n\n"
            "### 2 February 2026\n\n- **New feature.**\n  Done by: Ultan Breslin (@Bressie10)\n\n"
            "### 1 February 2026\n\n- **By hand.**\n  Done by: @someone"
        ))
        self.assertIn("## [Unreleased]\n\n## [1.1.0] - 2026-02-02\n\n**Overall:**", text)
        self.assertIn("## [1.0.0] - 2026-01-01\n\n- Old.", text)
        self.assertEqual(release.check_section("1.1.0"), [])

    def test_the_overall_paragraph(self):
        # Written under [Unreleased] ahead of time: kept, first.
        self.release_with(
            "# Changelog\n\n## [Unreleased]\n\n**Overall:** Written early.\n\n### 1 February 2026\n\n- **A.**\n",
            [],
        )
        self.assertEqual(release.changelog_section("1.1.0"), "**Overall:** Written early.\n\n### 1 February 2026\n\n- **A.**")
        # Nothing written: the placeholder, which check-section refuses.
        self.release_with("# Changelog\n\n## [Unreleased]\n", [])
        self.assertEqual(release.changelog_section("1.1.0"), release.OVERALL_PLACEHOLDER + "\n\nNo user-facing changes.")
        self.assertEqual(len(release.check_section("1.1.0")), 1)
        self.assertEqual(len(release.check_section("9.9.9")), 1)


if __name__ == "__main__":
    unittest.main()
