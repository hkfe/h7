"""docs/plugins/api.md is made from server/h7-lua/types/h7.d.luau."""

import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

import gen_plugin_docs as gen  # noqa: E402

SAMPLE = '''-- A comment, not docs.

--- One level.
--- @since 1.0
export type Level = "info" | "warn"

--- A callable.
export type On =
  ((kind: "a") -> ())
  & ((kind: string) -> ())

--- Its own table.
export type Box = {
  --- Width.
  w: number,
}

declare h7: {
  --- Say hello.
  --- @since 1.1
  --- @deprecated use greet
  hello: (name: string) -> (),
  nested: {
    --- Deep.
    deep: () -> number,
  },
}
'''


class GenTest(unittest.TestCase):
    def test_parses_fields_and_types(self):
        fields, types = gen.parse(SAMPLE)
        self.assertEqual(
            [f.name for f in fields], ["h7.hello", "h7.nested", "h7.nested.deep"]
        )
        hello = fields[0]
        self.assertEqual(hello.signature, "(name: string) -> ()")
        self.assertEqual(hello.doc.since, "1.1")
        self.assertEqual(hello.doc.deprecated, "use greet")
        self.assertEqual(hello.doc.text, ["Say hello."])
        self.assertEqual([t.name for t in types], ["Level", "On", "Box"])
        self.assertIn('& ((kind: string) -> ())', types[1].signature)
        self.assertTrue(types[2].signature.rstrip().endswith("}"))
        # A plain comment does not document what follows.
        self.assertEqual(types[0].doc.text, ["One level."])

    def test_renders_deprecation_and_since(self):
        text = gen.render(SAMPLE)
        self.assertIn("### `h7.hello`", text)
        self.assertIn("> **Deprecated:** use greet", text)
        self.assertIn("Since 1.1.", text)
        self.assertIn("### `Box`", text)

    def test_every_declared_item_is_in_the_committed_reference(self):
        source = gen.TYPES.read_text(encoding="utf-8")
        self.assertEqual(
            gen.OUT.read_text(encoding="utf-8"),
            gen.render(source),
            "docs/plugins/api.md is out of date: run tools/gen_plugin_docs.py",
        )
        fields, types = gen.parse(source)
        self.assertTrue(any(f.name == "h7.on" for f in fields))
        self.assertEqual(len(types), source.count("\nexport type "))


if __name__ == "__main__":
    unittest.main()
