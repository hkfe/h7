"""The .d.luau subset parser (devtools/apigen/luau_subset.py)."""

import sys
import unittest
from pathlib import Path

APIGEN = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(APIGEN))

import luau_subset  # noqa: E402
from luau_subset import ParseError, parse  # noqa: E402

FIXTURES = Path(__file__).resolve().parent / "fixtures" / "apis"


def fixture(rel):
    path = FIXTURES / rel
    return parse(path.read_text(encoding="utf-8"), rel)


class ClassTest(unittest.TestCase):
    def setUp(self):
        self.alpha = fixture("alpha/Alpha.d.luau")
        self.cls = self.alpha.classes[0]

    def test_class_and_members_in_order(self):
        self.assertEqual(self.cls.name, "Alpha")
        self.assertEqual([m.name for m in self.cls.members], ["Delay", "Pick", "Pick", "Rows", "Changed"])

    def test_method_signature_drops_the_name(self):
        delay = self.cls.members[0]
        self.assertEqual(delay.kind, "method")
        self.assertEqual(delay.signature, "(self, ms: number, fn: () -> ()): ()")
        self.assertEqual(delay.doc.text, ["Once, after ms."])
        self.assertEqual(delay.doc.since, "2.0")

    def test_doc_lines_keep_their_indent(self):
        item = fixture("beta/Item.d.luau").types[0]
        self.assertEqual(item.doc.text[:3], ["How an item sorts, by mode:", "  name    by its Name, then",
                                             "          by its Size"])
        self.assertEqual(item.doc.text[5], "  - stable, which keeps ties;")

    def test_overloads_keep_their_doc_apart(self):
        first, second = self.cls.members[1:3]
        self.assertEqual(first.signature, '(self, name: "a"): number')
        self.assertEqual(second.signature, '(self, name: "b"): string')
        self.assertEqual(first.doc.text, ["Overloads keep their order."])
        self.assertEqual(second.doc.text, [])

    def test_multi_line_field_is_one_member(self):
        rows = self.cls.members[3]
        self.assertEqual(rows.kind, "field")
        self.assertEqual(rows.signature, "<T>(self: Alpha, fn: (row: Row) -> T) -> {T}")
        self.assertEqual(rows.line, 22)

    def test_signal_tag(self):
        changed = self.cls.members[4]
        self.assertTrue(changed.doc.signal)
        self.assertFalse(self.cls.members[0].doc.signal)

    def test_class_doc(self):
        core = fixture("_shared/Core.d.luau")
        self.assertEqual(core.classes[0].name, "Connection")
        self.assertEqual(core.classes[0].doc.text, ["A subscription."])
        self.assertEqual([m.name for m in core.classes[0].members], ["Connected", "Disconnect"])

    def test_scope_and_deprecated_tags(self):
        beta = fixture("beta/Beta.d.luau").classes[0]
        get, put, old = beta.members
        self.assertEqual(get.doc.scopes, ["read"])
        self.assertEqual(put.doc.scopes, ["write", 'alpha.read if id is "x"'])
        self.assertEqual(put.doc.since, "2.1")
        self.assertEqual(old.doc.deprecated, "use Get")


class TypeTest(unittest.TestCase):
    def test_record_fields(self):
        row = fixture("alpha/Alpha.d.luau").types[0]
        self.assertEqual(row.name, "Row")
        self.assertEqual([(f.name, f.type, f.optional) for f in row.fields],
                         [("Id", "string", False), ("Label", "string?", True)])
        self.assertEqual(row.fields[1].doc.text, ["Shown when set."])
        self.assertEqual(row.doc.since, "2.0")

    def test_inline_record(self):
        item = fixture("beta/Item.d.luau").types[0]
        self.assertEqual([(f.name, f.optional) for f in item.fields], [("Name", False), ("Size", True)])

    def test_generics_and_read_fields(self):
        signal = fixture("_shared/Core.d.luau").types[0]
        self.assertEqual(signal.name, "Signal")
        self.assertEqual(signal.generics, "<T...>")
        self.assertEqual([(f.name, f.access) for f in signal.fields], [("Connect", "read"), ("Wait", "read")])
        self.assertEqual(signal.fields[1].type, "(self: any) -> T...")

    def test_generic_default(self):
        foo = parse("export type Foo<T = string> = { A: T }\n", "x.d.luau").types[0]
        self.assertEqual(foo.generics, "<T = string>")
        self.assertEqual(foo.definition, "{A: T}")
        self.assertEqual([(f.name, f.type) for f in foo.fields], [("A", "T")])

    def test_union_on_following_lines(self):
        mode = fixture("_shared/Core.d.luau").types[1]
        self.assertEqual(mode.name, "Mode")
        self.assertEqual(mode.definition, '| "a" | "b"')
        self.assertIsNone(mode.fields)

    def test_comments_inside_a_union(self):
        mod = parse('export type T =\n\t-- first\n\t"a"\n\t-- then\n\t| "b"\n\n--- @since 2.0\nexport type U = number\n')
        self.assertEqual([t.name for t in mod.types], ["T", "U"])
        self.assertEqual(mod.types[0].definition, '"a" | "b"')
        self.assertEqual(mod.types[1].doc.since, "2.0")

    def test_not_a_record(self):
        mod = parse("export type L = { string }\nexport type M = { [string]: number }\nexport type I = { a: number } & B\n")
        self.assertIsNone(mod.types[0].fields)
        self.assertEqual([f.name for f in mod.types[1].fields], ["[string]"])
        self.assertIsNone(mod.types[2].fields)

    def test_strings_and_comments_do_not_count_brackets(self):
        mod = parse('export type S = {\n\tA: "{", -- a } here\n\tB: number,\n}\n')
        self.assertEqual([f.name for f in mod.types[0].fields], ["A", "B"])
        self.assertEqual(mod.types[0].fields[0].type, '"{"')


class GlobalTest(unittest.TestCase):
    def test_declared_functions_and_values(self):
        harness = fixture("_test/Harness.d.luau")
        self.assertEqual([(g.name, g.kind) for g in harness.globals], [("describe", "function"), ("expect", "function")])
        self.assertEqual(harness.globals[0].signature, "(name: string, body: () -> ()): ()")
        core = fixture("_shared/Core.d.luau")
        self.assertEqual([(g.name, g.kind) for g in core.globals], [("h7", "value")])
        self.assertEqual(core.globals[0].signature, "{null: any}")


class RefusalTest(unittest.TestCase):
    def assertRefused(self, text, fragment):
        with self.assertRaises(ParseError) as ctx:
            parse(text, "x.d.luau")
        self.assertIn(fragment, str(ctx.exception))

    def test_unknown_statement(self):
        self.assertRefused("--!strict\nlocal x = 1\n", "x.d.luau:2:")

    def test_unknown_tag(self):
        self.assertRefused("--- @sinse 2.0\nexport type A = number\n", "unknown doc tag @sinse")

    def test_unclosed_class(self):
        self.assertRefused("declare extern type A with\n\tfunction F(self): ()\n", "x.d.luau:1: unclosed")

    def test_unclosed_type(self):
        self.assertRefused("export type A = {\n\tB: number,\n", "x.d.luau:1: unclosed")

    def test_bad_member(self):
        self.assertRefused("declare extern type A with\n\t42\nend\n", "x.d.luau:2: expected a member")


class NormalizeTest(unittest.TestCase):
    def test_spacing(self):
        self.assertEqual(luau_subset.normalize("(\n\tself: A,\n\tx: { [string]: number },\n) ->  ()"),
                         "(self: A, x: {[string]: number}) -> ()")


class RealApisTest(unittest.TestCase):
    """Every .d.luau file under the repo's apis/ parses."""

    def test_every_file_parses(self):
        apis = APIGEN.parents[1] / "apis"
        files = sorted(p for p in apis.rglob("*.d.luau"))
        self.assertGreater(len(files), 27)
        for path in files:
            with self.subTest(path=path.name):
                parse(path.read_text(encoding="utf-8"), path.relative_to(apis).as_posix())


if __name__ == "__main__":
    unittest.main()
