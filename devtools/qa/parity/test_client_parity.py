"""The client parity ledger and check, devtools/qa/parity/client_parity.py (temp trees only)."""

import importlib.util
import io
import json
import sys
import tempfile
import tomllib
import unittest
from pathlib import Path

SCRIPT = Path(__file__).resolve().parent / "client_parity.py"
spec = importlib.util.spec_from_file_location("client_parity", SCRIPT)
client_parity = importlib.util.module_from_spec(spec)
sys.modules["client_parity"] = client_parity
spec.loader.exec_module(client_parity)

NOTES = """
[service]
name = "Notes"
key = "notes"
version = "1.0.0"

[calls.add]
doc = "Pins a note."

[remotes.drafting]
kind = "unreliable"
direction = "client-to-server"
rate = "10/s"
coalesce = "latest"

[nodes.Pinboard]
doc = "A thread's notes."
path = "thread/{thread}/notes/board"
visibility = "replicated"

[nodes.Grants]
path = "thread/{thread}/notes/grants"
visibility = "server-only"

[events.added]
doc = "A note was pinned."
visibility = "replicated"

[events.audited]
visibility = "server-only"
"""

SHARED_ERRORS = """
[errors.conflict]
message = "it changed while you edited it"
next = "reload it and try again"
"""

OPTIONS = """
[service]
name = "Options"
key = "options"
version = "1.0.0"

[enums.OptionKind]
values = { choice = 1, toggle = 2 }
"""

PANELS = """
[service]
name = "Panels"
key = "panels"
version = "1.0.0"

[enums.PanelElementKind]
values = { text = 1, button = 2 }
"""

UI_TOOLKIT = """
[service]
name = "Toolkit"
key = "toolkit"
version = "1.0.0"

[enums.UiComponent]
values = { text = 1, button = 2 }

[enums.UiSlot]
values = { screen = 1 }

[enums.UiMotion]
values = { spin = 1 }
"""

# The action registry format the schema track names: [actions.<name>]
# with label and doc in a service file; the id is <key>.<name>.
ACTIONS = """
[service]
name = "Actions"
key = "actions"
version = "1.0.0"

[actions.open_palette]
label = "Open the command palette"
doc = "Shows every command."
"""

NOTES_IDS = [
    "call:notes.add",
    "event:notes.added",
    "node:notes.Pinboard",
    "remote:notes.drafting",
]


class Tree:
    """A temp repo: schema TOMLs and client parity files written inline."""

    def __init__(self, test, schema=None, clients=None):
        tmp = tempfile.TemporaryDirectory()
        test.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        for name, text in (schema or {}).items():
            self.write(f"server/services/schema/{name}", text)
        for client, text in (clients or {}).items():
            self.write(f"clients/{client}/parity.toml", text)

    def write(self, rel, text):
        path = self.root / rel
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, encoding="utf-8")

    def run(self, *args):
        out = io.StringIO()
        code = client_parity.main([*args, "--root", str(self.root)], out=out)
        return code, out.getvalue()

    def items(self, client):
        path = self.root / "clients" / client / "parity.toml"
        return tomllib.loads(path.read_text(encoding="utf-8"))["items"]


def marks(ids, value="supported"):
    lines = ["[items]"] + [f'"{item_id}" = "{value}"' for item_id in ids]
    return "\n".join(lines) + "\n"


def error_lines(output):
    return [line for line in output.splitlines() if line.startswith("error:")]


class LedgerTest(unittest.TestCase):
    def test_schema_entries_that_become_ledger_ids(self):
        cases = [
            # Replicated node and event, call and remote; server-only ones are skipped.
            ("service entries", {"notes.toml": NOTES}, NOTES_IDS),
            ("shared errors file adds nothing", {"errors.toml": SHARED_ERRORS}, []),
            ("OptionKind values", {"options.toml": OPTIONS}, ["option-kind:choice", "option-kind:toggle"]),
            ("actions", {"actions.toml": ACTIONS}, ["action:actions.open_palette"]),
            ("PanelElementKind values", {"panels.toml": PANELS}, ["panel:button", "panel:text"]),
            ("UiComponent, UiSlot and UiMotion values", {"toolkit.toml": UI_TOOLKIT}, ["motion:spin", "slot:screen", "ui:button", "ui:text"]),
            (
                "files together, sorted",
                {"notes.toml": NOTES, "errors.toml": SHARED_ERRORS, "options.toml": OPTIONS},
                NOTES_IDS + ["option-kind:choice", "option-kind:toggle"],
            ),
        ]
        for label, schema, expected in cases:
            with self.subTest(label):
                tree = Tree(self, schema=schema)
                ids = [item.id for item in client_parity.build_ledger(tree.root)]
                self.assertEqual(ids, sorted(expected))

    def test_ledger_command_prints_sorted_ids_with_node_path(self):
        tree = Tree(self, schema={"notes.toml": NOTES, "errors.toml": SHARED_ERRORS})
        code, out = tree.run("ledger", "--format", "toml")
        self.assertEqual(code, 0)
        ledger = tomllib.loads(out)["items"]
        self.assertEqual(list(ledger), NOTES_IDS)
        self.assertEqual(ledger["node:notes.Pinboard"]["path"], "thread/{thread}/notes/board")

    def test_ledger_json_keeps_id_and_kind(self):
        tree = Tree(self, schema={"notes.toml": NOTES})
        code, out = tree.run("ledger", "--format", "json")
        self.assertEqual(code, 0)
        rows = json.loads(out)
        self.assertEqual([row["id"] for row in rows], NOTES_IDS)
        self.assertEqual(
            [row["kind"] for row in rows], ["call", "event", "node", "remote"]
        )

    def test_two_files_with_one_service_key_fail(self):
        tree = Tree(self, schema={"a.toml": NOTES, "b.toml": NOTES})
        code, out = tree.run("check")
        self.assertEqual(code, 1)
        self.assertIn("service key 'notes' is also used by", out)


class MarkTest(unittest.TestCase):
    def test_mark_validity(self):
        cases = [
            ("supported", True),
            ("no: x", True),
            ("gap: x", True),
            ("no:", False),
            ("no: ", False),
            ("maybe", False),
            (3, False),
        ]
        for value, valid in cases:
            with self.subTest(value=value):
                literal = f'"{value}"' if isinstance(value, str) else str(value)
                text = "[items]\n" + "".join(f'"{i}" = {literal}\n' for i in NOTES_IDS)
                tree = Tree(self, schema={"notes.toml": NOTES}, clients={"tui": text})
                code, out = tree.run("check")
                self.assertEqual(code == 0, valid, out)
                if not valid:
                    self.assertIn("error: tui: call:notes.add = ", out)


class CheckTest(unittest.TestCase):
    def test_unmarked_id_fails_naming_client_and_id(self):
        tree = Tree(self, schema={"notes.toml": NOTES}, clients={"tui": marks(NOTES_IDS[1:])})
        code, out = tree.run("check")
        self.assertEqual(code, 1)
        self.assertEqual(len(error_lines(out)), 1)
        self.assertIn("tui: call:notes.add is unmarked", error_lines(out)[0])
        self.assertIn(client_parity.FIX_COMMAND, out.splitlines()[-1])

    def test_stale_id_fails_naming_client_and_id(self):
        tree = Tree(
            self,
            schema={"notes.toml": NOTES},
            clients={"tui": marks(NOTES_IDS + ["call:notes.gone"])},
        )
        code, out = tree.run("check")
        self.assertEqual(code, 1)
        self.assertEqual(len(error_lines(out)), 1)
        self.assertIn("tui: call:notes.gone is stale", error_lines(out)[0])

    def test_clean_tree_passes_with_tally(self):
        text = (
            marks(NOTES_IDS[:2])
            + '"node:notes.Pinboard" = "no: x"\n"remote:notes.drafting" = "gap: y"\n'
        )
        tree = Tree(self, schema={"notes.toml": NOTES}, clients={"tui": text})
        code, out = tree.run("check")
        self.assertEqual(code, 0, out)
        self.assertEqual(error_lines(out), [])
        self.assertIn("tui: 2 supported, 1 no, 1 gap", out)

    def test_unparsable_file_is_reported_with_its_path(self):
        tree = Tree(self, schema={"notes.toml": NOTES}, clients={"tui": "[items\n"})
        code, out = tree.run("check")
        self.assertEqual(code, 1)
        self.assertTrue(any("clients/tui/parity.toml" in line for line in error_lines(out)), out)

    def test_client_dir_without_parity_file_fails(self):
        tree = Tree(self, schema={"notes.toml": NOTES}, clients={"tui": marks(NOTES_IDS)})
        tree.write("clients/web/src/main.ts", "")
        tree.write("clients/node_modules/x/index.js", "")
        tree.write("clients/.cache/x", "")
        code, out = tree.run("check")
        self.assertEqual(code, 1)
        self.assertIn("2 clients", out)
        self.assertEqual(len(error_lines(out)), 1, out)
        self.assertIn("web: clients/web/parity.toml is missing", error_lines(out)[0])
        self.assertIn("fix --client web", error_lines(out)[0])

    def test_desktop_ledger_is_skipped(self):
        # Stale, unmarked and bad marks in the desktop file do not fail the check.
        desktop = marks(NOTES_IDS[1:] + ["call:notes.gone"]) + '"call:notes.add" = "maybe"\n'
        tree = Tree(
            self,
            schema={"notes.toml": NOTES},
            clients={"tui": marks(NOTES_IDS), "desktop": desktop},
        )
        code, out = tree.run("check")
        self.assertEqual(code, 0, out)
        self.assertIn("1 clients", out)
        self.assertIn("desktop: skipped", out)

    def test_desktop_dir_without_parity_file_passes(self):
        tree = Tree(self, schema={"notes.toml": NOTES}, clients={"tui": marks(NOTES_IDS)})
        tree.write("clients/desktop/src/main.ts", "")
        code, out = tree.run("check")
        self.assertEqual(code, 0, out)
        self.assertIn("desktop: skipped", out)

    def test_no_clients_dir_checks_zero_clients_and_passes(self):
        tree = Tree(self, schema={"notes.toml": NOTES})
        code, out = tree.run("check")
        self.assertEqual(code, 0, out)
        self.assertIn("0 clients", out)


class FixTest(unittest.TestCase):
    def test_fix_adds_gap_drops_stale_and_keeps_marks(self):
        text = (
            "# TUI marks.\n\n[items]\n"
            '"remote:notes.drafting" = "no: not drawn"\n'
            '"call:notes.gone" = "supported"\n'
        )
        tree = Tree(self, schema={"notes.toml": NOTES}, clients={"tui": text})
        code, _ = tree.run("fix")
        self.assertEqual(code, 0)
        self.assertEqual(
            tree.items("tui"),
            {
                "call:notes.add": client_parity.UNTRIAGED,
                "event:notes.added": client_parity.UNTRIAGED,
                "node:notes.Pinboard": client_parity.UNTRIAGED,
                "remote:notes.drafting": "no: not drawn",
            },
        )
        written = (tree.root / "clients/tui/parity.toml").read_text(encoding="utf-8")
        self.assertTrue(written.startswith("# TUI marks.\n"))
        self.assertEqual(tree.run("check")[0], 0)

    def test_fix_with_client_creates_a_missing_file(self):
        tree = Tree(self, schema={"notes.toml": NOTES})
        code, _ = tree.run("fix", "--client", "web")
        self.assertEqual(code, 0)
        self.assertEqual(set(tree.items("web")), set(NOTES_IDS))

    def test_fix_creates_files_for_client_dirs_without_one(self):
        tree = Tree(self, schema={"notes.toml": NOTES})
        tree.write("clients/web/src/main.ts", "")
        code, _ = tree.run("fix")
        self.assertEqual(code, 0)
        self.assertEqual(set(tree.items("web")), set(NOTES_IDS))
        self.assertEqual(tree.run("check")[0], 0)

    def test_fix_does_not_write_the_desktop_ledger(self):
        text = '[items]\n"call:notes.gone" = "supported"\n'
        tree = Tree(self, schema={"notes.toml": NOTES}, clients={"tui": "", "desktop": text})
        path = tree.root / "clients/desktop/parity.toml"
        code, out = tree.run("fix")
        self.assertEqual(code, 0, out)
        self.assertNotIn("desktop", out)
        self.assertEqual(path.read_text(encoding="utf-8"), text)
        self.assertEqual(set(tree.items("tui")), set(NOTES_IDS))
        code, out = tree.run("fix", "--client", "desktop")
        self.assertEqual(code, 1)
        self.assertIn("desktop is not written by fix", out)
        self.assertEqual(path.read_text(encoding="utf-8"), text)

    def test_fix_skips_a_desktop_dir_without_parity_file(self):
        tree = Tree(self, schema={"notes.toml": NOTES})
        tree.write("clients/desktop/src/main.ts", "")
        code, _ = tree.run("fix")
        self.assertEqual(code, 0)
        self.assertFalse((tree.root / "clients/desktop/parity.toml").exists())

    def test_fix_keeps_crlf_line_endings(self):
        tree = Tree(self, schema={"notes.toml": NOTES})
        path = tree.root / "clients/tui/parity.toml"
        path.parent.mkdir(parents=True)
        path.write_bytes(b"# TUI marks.\r\n\r\n[items]\r\n")
        code, _ = tree.run("fix")
        self.assertEqual(code, 0)
        data = path.read_bytes()
        self.assertEqual(data.count(b"\n"), data.count(b"\r\n"))
        self.assertTrue(data.startswith(b"# TUI marks.\r\n"))

    def test_fix_refuses_a_bad_client_name(self):
        for name in ["../x", "a/b", "a\\b", ".hidden", ""]:
            with self.subTest(name=name):
                tree = Tree(self, schema={"notes.toml": NOTES})
                code, out = tree.run("fix", "--client", name)
                self.assertEqual(code, 1)
                self.assertIn("is not a client directory name", out)
                self.assertFalse((tree.root / "clients").exists())

    def test_fix_refuses_a_mark_that_is_not_a_string(self):
        text = '[items]\n"call:notes.add" = 3\n'
        tree = Tree(self, schema={"notes.toml": NOTES}, clients={"tui": text})
        code, out = tree.run("fix")
        self.assertEqual(code, 1)
        self.assertIn("call:notes.add = 3 is not a string", out)
        self.assertEqual(tree.items("tui"), {"call:notes.add": 3})


if __name__ == "__main__":
    unittest.main()
