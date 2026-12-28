"""The per-service semver gate (devtools/apigen/semver.py, design spec 4.4)."""

import io
import shutil
import subprocess
import sys
import unittest
from contextlib import redirect_stdout
from pathlib import Path

APIGEN = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(APIGEN))
sys.path.insert(0, str(Path(__file__).resolve().parent))

import gen  # noqa: E402
import semver  # noqa: E402
from test_gen import FIXTURES, Temp  # noqa: E402

ADD_MEMBER = ("\tfunction Delay(self", "\t--- @since 2.1\n\tfunction Soon(self): ()\n\tfunction Delay(self")


class Gate(Temp):
    """self.apis is the head; the base is the fixture as it is."""

    def changes(self, name="Alpha"):
        base = gen.load(FIXTURES).service(name)
        head = gen.load(self.apis).service(name)
        return [(c.level, c.what) for c in semver.diff(base, head)]

    def problems(self):
        return semver.check(gen.load(FIXTURES), gen.load(self.apis))

    def bump(self, rel_service, old, new, released=True):
        """Set the service's version to new and add its CHANGELOG entry."""
        self.edit(f"{rel_service}/service.toml", f'version = "{old}"', f'version = "{new}"')
        label = "2026-12-20" if released else "unreleased"
        self.edit(f"{rel_service}/CHANGELOG.md", "\n## [", f"\n## [{new}] - {label}\n\n- A change.\n\n## [")


class DiffTest(Gate):
    def test_no_change(self):
        self.assertEqual(self.changes(), [])
        self.assertEqual(self.problems(), [])

    def test_doc_text_is_not_a_change(self):
        self.edit("alpha/Alpha.d.luau", "Once, after ms.", "Once, after ms milliseconds.")
        self.edit("alpha/Alpha.d.luau", "(self, ms: number,", "(self,  ms:number,")
        self.assertEqual(self.changes(), [])

    def test_added_member_is_minor(self):
        self.edit("alpha/Alpha.d.luau", *ADD_MEMBER)
        self.assertEqual(self.changes(), [("minor", "added Alpha.Soon")])

    def test_removed_member_is_major(self):
        self.edit("alpha/Alpha.d.luau", "\tfunction Delay(self, ms: number, fn: () -> ()): ()\n", "")
        self.assertEqual(self.changes(), [("major", "removed Alpha.Delay")])

    def test_changed_signature_is_major(self):
        self.edit("alpha/Alpha.d.luau", "ms: number, fn", "ms: number?, fn")
        self.assertEqual(self.changes(), [("major", "changed Alpha.Delay")])

    def test_overload_added_is_minor_removed_is_major(self):
        self.edit("alpha/Alpha.d.luau", '\tfunction Pick(self, name: "b"): string\n',
                  '\tfunction Pick(self, name: "b"): string\n\tfunction Pick(self, name: "c"): boolean\n')
        self.assertEqual(self.changes(), [("minor", 'added Alpha.Pick (self, name: "c"): boolean')])
        self.edit("alpha/Alpha.d.luau", '\tfunction Pick(self, name: "c"): boolean\n', "")
        self.edit("alpha/Alpha.d.luau", '\tfunction Pick(self, name: "b"): string\n', "")
        self.assertEqual(self.changes(), [("major", 'removed Alpha.Pick (self, name: "b"): string')])

    def test_record_fields(self):
        self.edit("alpha/Alpha.d.luau", "\tId: string,\n", "\tId: string,\n\tNote: string?,\n")
        self.assertEqual(self.changes(), [("minor", "added Row.Note")])
        self.edit("alpha/Alpha.d.luau", "\tNote: string?,\n", "\tNote: string,\n")
        self.assertEqual(self.changes(), [("major", "added required Row.Note")])
        self.edit("alpha/Alpha.d.luau", "\tNote: string,\n", "")
        self.edit("alpha/Alpha.d.luau", "\tLabel: string?,\n", "\tLabel: number?,\n")
        self.assertEqual(self.changes(), [("major", "changed Row.Label")])

    def test_types_added_removed_and_changed(self):
        self.edit("beta/Item.d.luau", "{ Name: string, Size: number? }", "{ Name: string, Size: number? }\nexport type Kind = string")
        self.assertEqual(self.changes("Beta"), [("minor", "added type Kind")])
        self.edit("beta/Item.d.luau", "Size: number? }\n", "Size: number? } & { Tag: string? }\n")
        self.assertEqual(self.changes("Beta"), [("major", "changed type Item"), ("minor", "added type Kind")])
        self.edit("beta/Item.d.luau", "export type Item = { Name: string, Size: number? } & { Tag: string? }\n", "")
        self.assertEqual(self.changes("Beta"), [("major", "removed type Item"), ("minor", "added type Kind")])

    def test_class_added_and_removed(self):
        self.edit("beta/Item.d.luau", "--!strict\n", "--!strict\ndeclare extern type Box with\nend\n")
        self.assertEqual(self.changes("Beta"), [("minor", "added class Box")])
        self.edit("beta/Item.d.luau", "with\nend", "with\n\t--- @since 2.1\n\tfunction Open(self): ()\nend")
        self.assertEqual(self.changes("Beta"), [("minor", "added class Box"), ("minor", "added Box.Open")])

    def test_scope_changes_need_a_bump(self):
        self.edit("beta/Beta.d.luau", "\t--- @scope read\n", "\t--- @scope write\n")
        self.assertEqual(self.changes("Beta"), [("patch", "scopes of Beta.Get")])
        self.edit("beta/service.toml", 'plain = "Reads beta"', 'plain = "Reads beta"\nimplies = ["write"]')
        self.assertIn(("patch", "scope read"), self.changes("Beta"))
        self.edit("beta/service.toml", "required = true", "required = false")
        self.assertIn(("patch", "parameter hosts"), self.changes("Beta"))

    def test_parameter_changes(self):
        region = '\n\n[params.region]\ntype = "enum"\nvalues = ["eu"]\nrequired = true'
        self.edit("beta/service.toml", "required = true", "required = true" + region)
        self.assertEqual(self.changes("Beta"), [("major", "added required parameter region")])
        self.edit("beta/service.toml", 'values = ["eu"]\nrequired = true', 'values = ["eu"]\nrequired = false')
        self.assertEqual(self.changes("Beta"), [("minor", "added parameter region")])
        self.edit("beta/service.toml", 'type = "hosts"', 'type = "paths"')
        self.assertIn(("major", "changed type of parameter hosts"), self.changes("Beta"))

    def test_parameter_required_and_values(self):
        def with_values(old, new):
            self.edit("beta/service.toml", 'type = "hosts"', f'type = "hosts"\nvalues = {old}')
            base = gen.load(self.apis).service("Beta")
            self.edit("beta/service.toml", f"values = {old}", f"values = {new}")
            got = [(c.level, c.what) for c in semver.diff(base, gen.load(self.apis).service("Beta"))]
            self.edit("beta/service.toml", f'type = "hosts"\nvalues = {new}', 'type = "hosts"')
            return got
        self.assertEqual(with_values('["a", "b"]', '["a"]'), [("major", "removed values of parameter hosts")])
        self.assertEqual(with_values('["a"]', '["a", "b"]'), [("minor", "added values to parameter hosts")])
        hosts = 'type = "hosts"\nrequired = '
        self.edit("beta/service.toml", hosts + "true", hosts + "false")
        base = gen.load(self.apis).service("Beta")
        self.edit("beta/service.toml", hosts + "false", hosts + "true")
        self.assertEqual([(c.level, c.what) for c in semver.diff(base, gen.load(self.apis).service("Beta"))],
                         [("major", "parameter hosts made required")])

    def test_plain_text_is_not_a_change(self):
        self.edit("beta/service.toml", 'plain = "Reads beta"', 'plain = "Reads from beta"')
        self.edit("beta/service.toml", 'plain = "Reaches {hosts}"', 'plain = "Connects to {hosts}"')
        self.edit("beta/service.toml", 'type = "hosts"', 'type = "hosts"\nplain = "Hosts"')
        self.assertEqual(self.changes("Beta"), [])

    def test_overload_reorder_still_sees_scopes_and_signal(self):
        self.edit("alpha/Alpha.d.luau", '\tfunction Pick(self, name: "a"): number\n\tfunction Pick(self, name: "b"): string\n',
                  '\t--- @scope write\n\tfunction Pick(self, name: "b"): string\n\tfunction Pick(self, name: "a"): number\n')
        self.assertEqual(self.changes(), [("patch", "scopes of Alpha.Pick")])
        self.edit("alpha/Alpha.d.luau", "\t--- @scope write\n", "\t--- @signal\n")
        self.assertEqual(self.changes(), [("major", 'changed Alpha.Pick (self, name: "b"): string')])

    def test_class_after_an_overloaded_class(self):
        # Alpha has overloads (Pick); a class after it is still diffed.
        box = "end\n\ndeclare extern type Box with\n\t--- @since 2.0\n\tfunction Open(self): ()\nend\n"
        self.edit("alpha/Alpha.d.luau", "\tChanged: Signal<Row>\nend\n", "\tChanged: Signal<Row>\n" + box)
        self.assertEqual(self.changes(), [("minor", "added class Box"), ("minor", "added Box.Open")])
        base = gen.load(self.apis).service("Alpha")
        self.assertEqual(semver.diff(base, base), [])
        self.edit("alpha/Alpha.d.luau", "\tfunction Open(self): ()\n", "\tfunction Open(self): number\n")
        head = gen.load(self.apis).service("Alpha")
        self.assertEqual([(c.level, c.what) for c in semver.diff(base, head)], [("major", "changed Box.Open")])
        self.assertEqual([(c.level, c.what) for c in semver.diff(head, gen.load(FIXTURES).service("Alpha"))],
                         [("major", "removed class Box")])

    def test_sensitivity_change_needs_a_bump(self):
        self.edit("alpha/service.toml", 'sensitivity = "basic"', 'sensitivity = "powerful"')
        self.assertEqual(self.changes(), [("patch", "sensitivity")])

    def test_shared_files_are_not_a_service(self):
        self.edit("_shared/Core.d.luau", "Connected: boolean", "Connected: number")
        self.assertEqual(self.problems(), [])


class CheckTest(Gate):
    def test_unbumped_addition_fails(self):
        self.edit("alpha/Alpha.d.luau", *ADD_MEMBER)
        self.assertEqual(self.problems(), ["Alpha: needs a minor bump from 2.0.0 (added Alpha.Soon)"])

    def test_minor_bump_passes(self):
        self.edit("alpha/Alpha.d.luau", *ADD_MEMBER)
        self.bump("alpha", "2.0.0", "2.1.0")
        self.assertEqual(self.problems(), [])

    def test_minor_bump_is_not_enough_for_a_removal(self):
        self.edit("alpha/Alpha.d.luau", "\tfunction Delay(self, ms: number, fn: () -> ()): ()\n", "")
        self.bump("alpha", "2.0.0", "2.1.0")
        self.assertEqual(self.problems(), ["Alpha: needs a major bump from 2.0.0, not 2.1.0 (removed Alpha.Delay)"])

    def test_major_bump_passes(self):
        self.edit("alpha/Alpha.d.luau", "\tfunction Delay(self, ms: number, fn: () -> ()): ()\n", "")
        self.bump("alpha", "2.0.0", "3.0.0")
        self.assertEqual(self.problems(), [])

    def test_patch_bump_covers_a_scope_change(self):
        self.edit("alpha/service.toml", 'sensitivity = "basic"', 'sensitivity = "sensitive"')
        self.assertEqual(self.problems(), ["Alpha: needs a patch bump from 2.0.0 (sensitivity)"])
        self.bump("alpha", "2.0.0", "2.0.1")
        self.assertEqual(self.problems(), [])

    def test_bump_must_be_the_next_version(self):
        self.bump("alpha", "2.0.0", "2.2.0")
        self.assertEqual(self.problems(), ["Alpha: 2.0.0 -> 2.2.0 skips a version; the next are 3.0.0, 2.1.0, 2.0.1"])
        self.edit("alpha/service.toml", '"2.2.0"', '"2.1.1"')
        self.edit("alpha/CHANGELOG.md", "[2.2.0]", "[2.1.1]")
        self.assertIn("skips a version", self.problems()[0])

    def test_version_cannot_go_down(self):
        self.edit("beta/service.toml", '"2.1.0"', '"2.0.0"')
        self.assertEqual(self.problems(), ["Beta: version went down, 2.1.0 -> 2.0.0"])

    def test_a_bump_needs_a_changelog_entry(self):
        self.edit("alpha/service.toml", '"2.0.0"', '"2.0.1"')
        self.assertEqual(self.problems(), ["Alpha: alpha/CHANGELOG.md has no ## [2.0.1] entry"])

    def test_added_since_must_match_the_new_version(self):
        self.edit("alpha/Alpha.d.luau", *ADD_MEMBER)
        self.edit("alpha/Alpha.d.luau", "\t--- @since 2.1\n\tfunction Soon", "\t--- @since 2.0\n\tfunction Soon")
        self.bump("alpha", "2.0.0", "2.1.0")
        self.assertEqual(self.problems(), ["Alpha: added Alpha.Soon says @since 2.0; it is new in 2.1"])

    def test_unreleased_version_takes_changes(self):
        # While a version is unreleased on the base, it is still being
        # written: changes go into it without another bump.
        self.edit("alpha/CHANGELOG.md", "## [2.0.0] - 2026-12-01", "## [2.0.0] - unreleased")
        base = gen.load(self.apis)
        self.edit("alpha/Alpha.d.luau", *(s.replace("@since 2.1", "@since 2.0") for s in ADD_MEMBER))
        self.edit("alpha/Alpha.d.luau", "\tfunction Delay(self, ms: number, fn: () -> ()): ()\n", "")
        self.assertEqual(semver.check(base, gen.load(self.apis)), [])

    def test_unreleased_still_checks_since(self):
        self.edit("alpha/CHANGELOG.md", "## [2.0.0] - 2026-12-01", "## [2.0.0] - unreleased")
        base = gen.load(self.apis)
        self.edit("alpha/Alpha.d.luau", *ADD_MEMBER)
        self.assertEqual(semver.check(base, gen.load(self.apis)),
                         ["Alpha: added Alpha.Soon says @since 2.1; it is new in 2.0"])

    def test_unreleased_minor_cannot_break_released_members(self):
        self.edit("beta/CHANGELOG.md", "## [2.1.0] - 2026-12-10", "## [2.1.0] - unreleased")
        base = gen.load(self.apis)
        self.edit("beta/Beta.d.luau", "\t--- @since 2.0\n\t--- @scope read\n\tfunction Get(self, id: string): Item?\n", "")
        self.assertEqual(semver.check(base, gen.load(self.apis)),
                         ["Beta: removed Beta.Get needs a major bump; unreleased 2.1.0 is a minor one"])

    def test_unreleased_minor_can_change_its_own_members(self):
        self.edit("beta/CHANGELOG.md", "## [2.1.0] - 2026-12-10", "## [2.1.0] - unreleased")
        base = gen.load(self.apis)
        self.edit("beta/Beta.d.luau", "id: string, item: Item): ()", "id: string): ()")
        self.edit("beta/service.toml", "\n[scopes.write]", '\n[scopes.list]\nplain = "Lists beta"\n\n[scopes.write]')
        self.assertEqual(semver.check(base, gen.load(self.apis)), [])
        self.edit("beta/service.toml", 'type = "hosts"', 'type = "paths"')
        self.assertEqual(semver.check(base, gen.load(self.apis)),
                         ["Beta: changed type of parameter hosts needs a major bump; unreleased 2.1.0 is a minor one"])

    def test_added_class_members_say_since(self):
        self.edit("beta/Item.d.luau", "--!strict\n",
                  "--!strict\ndeclare extern type Box with\n\t--- @since 2.1\n\tfunction Open(self): ()\nend\n")
        self.bump("beta", "2.1.0", "2.2.0")
        self.assertEqual(self.problems(), ["Beta: added Box.Open says @since 2.1; it is new in 2.2"])
        # A class-level @since covers members without their own.
        self.edit("beta/Item.d.luau", "with\n\t--- @since 2.1\n", "with\n")
        self.edit("beta/Item.d.luau", "declare extern type Box", "--- @since 2.2\ndeclare extern type Box")
        self.assertEqual(self.problems(), [])

    def test_added_overload_says_since(self):
        self.edit("alpha/Alpha.d.luau", '\tfunction Pick(self, name: "b"): string\n',
                  '\tfunction Pick(self, name: "b"): string\n\t--- @since 2.0\n\tfunction Pick(self, name: "c"): boolean\n')
        self.bump("alpha", "2.0.0", "2.1.0")
        self.assertEqual(self.problems(),
                         ['Alpha: added Alpha.Pick (self, name: "c"): boolean says @since 2.0; it is new in 2.1'])

    def test_unreleased_minor_can_remove_its_own_overload(self):
        self.edit("alpha/Alpha.d.luau", '\tfunction Pick(self, name: "b"): string\n',
                  '\tfunction Pick(self, name: "b"): string\n\t--- @since 2.1\n\tfunction Pick(self, name: "c"): boolean\n')
        self.bump("alpha", "2.0.0", "2.1.0", released=False)
        base = gen.load(self.apis)
        self.edit("alpha/Alpha.d.luau", '\t--- @since 2.1\n\tfunction Pick(self, name: "c"): boolean\n', "")
        self.assertEqual(semver.check(base, gen.load(self.apis)), [])
        # A released overload still cannot go.
        self.edit("alpha/Alpha.d.luau", '\tfunction Pick(self, name: "b"): string\n', "")
        self.assertEqual(semver.check(base, gen.load(self.apis)),
                         ['Alpha: removed Alpha.Pick (self, name: "b"): string needs a major bump; '
                          'unreleased 2.1.0 is a minor one'])

    def test_added_record_field_says_since(self):
        self.edit("beta/Item.d.luau", "{ Name: string, Size: number? }",
                  "{\n\tName: string,\n\tSize: number?,\n\t--- @since 2.0\n\tColor: string?,\n}")
        self.bump("beta", "2.1.0", "2.2.0")
        self.assertEqual(self.problems(), ["Beta: added Item.Color says @since 2.0; it is new in 2.2"])
        self.edit("beta/Item.d.luau", "@since 2.0\n\tColor", "@since 2.2\n\tColor")
        self.assertEqual(self.problems(), [])

    def test_released_entry_cannot_go_back_to_unreleased(self):
        # Else an unreleased 2.1 could then drop what 2.1 released.
        self.edit("beta/CHANGELOG.md", "## [2.1.0] - 2026-12-10", "## [2.1.0] - unreleased")
        self.assertEqual(self.problems(), ["Beta: beta/CHANGELOG.md marks released 2.1.0 unreleased again"])

    def test_changelog_entries_stay(self):
        self.edit("beta/CHANGELOG.md", "## [2.1.0] - 2026-12-10", "## [2.1.x] - 2026-12-10")
        self.assertEqual(self.problems(), ["Beta: beta/CHANGELOG.md dropped its ## [2.1.0] entry",
                                           "Beta: beta/CHANGELOG.md has no ## [2.1.0] entry"])
        self.edit("beta/CHANGELOG.md", "## [2.1.x] - 2026-12-10", "## [2.1.0] - 2026-12-10")
        self.edit("beta/CHANGELOG.md", "## [2.0.0] - 2026-12-01", "## [1.9.0] - 2026-12-01")
        self.assertEqual(self.problems(), ["Beta: beta/CHANGELOG.md dropped its ## [2.0.0] entry"])

    def test_new_service_starts_at_the_epoch(self):
        base = gen.load(self.apis)
        self.edit("apis.toml", 'extra = ["Beta"]', 'extra = ["Beta", "Gamma"]')
        gamma = self.apis / "gamma"
        gamma.mkdir()
        (gamma / "service.toml").write_text(
            (self.apis / "alpha" / "service.toml").read_text(encoding="utf-8")
            .replace("Alpha", "Gamma").replace("alpha", "gamma").replace('"2.0.0"', '"2.3.0"')
            .replace('set = "core"', 'set = "extra"'),
            encoding="utf-8")
        (gamma / "Gamma.d.luau").write_text("declare extern type Gamma with\nend\n", encoding="utf-8")
        self.assertEqual(semver.check(base, gen.load(self.apis)),
                         ["Gamma: a new service starts at 2.0.0, not 2.3.0",
                          "Gamma: gamma/CHANGELOG.md has no ## [2.3.0] entry"])

    def test_removed_service_fails(self):
        base = gen.load(self.apis)
        self.edit("apis.toml", 'extra = ["Beta"]', "extra = []")
        self.assertEqual(semver.check(base, gen.load(self.apis)), ["Beta: removed; a service cannot be removed in epoch 2"])

    def test_no_base_means_every_service_is_new(self):
        self.edit("beta/service.toml", '"2.1.0"', '"2.0.0"')
        self.assertEqual(semver.check(None, gen.load(self.apis)), [])


def git(cwd, *args):
    subprocess.run(["git", "-c", "user.name=t", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false", *args],
                   cwd=cwd, check=True, capture_output=True)


class GitBaseTest(Temp):
    """`semver --base REF` reads apis/ at REF from git."""

    def setUp(self):
        super().setUp()
        git(self.tmp, "init", "-q")
        git(self.tmp, "add", "-A")
        git(self.tmp, "commit", "-q", "-m", "base")

    def run_main(self, *args):
        out = io.StringIO()
        with redirect_stdout(out):
            code = gen.main(["semver", *args, "--root", str(self.tmp)])
        return code, out.getvalue()

    def test_clean(self):
        code, out = self.run_main("--base", "HEAD")
        self.assertEqual(code, 0, out)
        self.assertIn("semver: 2 services ok", out)

    def test_unbumped_change_fails(self):
        self.edit("alpha/Alpha.d.luau", *ADD_MEMBER)
        code, out = self.run_main("--base", "HEAD")
        self.assertEqual(code, 1)
        self.assertIn("Alpha: needs a minor bump from 2.0.0 (added Alpha.Soon)", out)

    def test_base_without_apis(self):
        shutil.rmtree(self.apis)
        (self.tmp / "README").write_text("x", encoding="utf-8")
        git(self.tmp, "add", "-A")
        git(self.tmp, "commit", "-q", "-m", "no apis")
        shutil.copytree(FIXTURES, self.apis)
        self.edit("beta/service.toml", '"2.1.0"', '"2.0.0"')
        code, out = self.run_main("--base", "HEAD")
        self.assertEqual(code, 0, out)
        self.assertIn("no apis/ at HEAD", out)

    def test_a_docs_source_outside_apis_is_read_at_the_ref(self):
        types = self.tmp / "types"
        types.mkdir()
        shutil.copy(self.apis / "alpha" / "Alpha.d.luau", types / "Alpha.d.luau")
        with open(self.apis / "alpha" / "service.toml", "a", encoding="utf-8") as f:
            f.write('\ndocs = "types/Alpha.d.luau"\n')
        git(self.tmp, "add", "-A")
        git(self.tmp, "commit", "-q", "-m", "docs outside apis")
        code, out = self.run_main("--base", "HEAD")
        self.assertEqual(code, 0, out)
        self.assertIn("semver: 2 services ok", out)

    def test_bad_ref(self):
        code, out = self.run_main("--base", "no-such-ref")
        self.assertEqual(code, 2)
        self.assertIn("no-such-ref", out)


if __name__ == "__main__":
    unittest.main()
