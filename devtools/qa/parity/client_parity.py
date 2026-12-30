"""Client parity: the ledger every client marks, and the check CI runs.

The server owns every list, and clients only draw what it sends (spec 9.5,
clients/PARITY.md). This script turns the service schema into a ledger of
everything a client can draw or send, and checks that every client says,
for each item, whether it supports it.

The ledger is read from server/services/schema/*.toml (stdlib only, no
cargo). Item ids, sorted:

- ``node:<key>.<Name>``: a ``[nodes.<Name>]`` with ``visibility =
  "replicated"``. Server-only nodes never reach a client, so they are
  skipped. The ledger also keeps the node's path and doc for people.
- ``call:<key>.<name>``: every ``[calls.<name>]``.
- ``remote:<key>.<name>``: every ``[remotes.<name>]``, in any direction.
- ``event:<key>.<name>``: an ``[events.<name>]`` with ``visibility =
  "replicated"``. Server-only events reach only plugins, so they are
  skipped.
- ``action:<key>.<name>``: every ``[actions.<name>]`` (the action-id
  registry clients bind keys to; ``label`` and ``doc`` per action).
- ``option-kind:<value>``: every value of an enum named ``OptionKind``,
  once the schema declares one. How to draw an unknown kind is up to each
  client, so each client says which kinds it draws.
- ``panel:<value>``: every value of an enum named ``PanelElementKind``
  (spec 9.6): each plugin panel element kind needs a renderer in every
  client, so the ledger tracks element kinds, not plugins.
- ``ui:<value>`` and ``slot:<value>``: every value of the enums named
  ``UiComponent`` and ``UiSlot`` (spec 9.6): each plugin UI component and
  slot needs a renderer in every client, so the ledger tracks components
  and slots, not plugins.
- ``motion:<value>``: every value of the enum named ``UiMotion`` (spec
  9.6): each motion preset is run by every client on its own frame clock,
  still under the client's reduced motion (the ``motion.reduced`` setting).

Files without ``[service]`` hold only shared errors and add nothing. Two
files with the same service key are an error.

Each client marks the ledger in ``clients/<name>/parity.toml``::

    # Client parity marks for the TUI.
    [items]
    "call:threads.send" = "supported"
    "node:catalog.Model" = "gap: the model picker is not drawn yet"
    "remote:threads.typing" = "no: the TUI shows no typing indicator"

Commands (each takes ``--root``, default the repo root):

- ``ledger [--format toml|json]`` prints the ledger.
Every directory under ``clients/`` is a client (names starting with ``.``
and ``node_modules`` are skipped), so a client without ``parity.toml`` fails
the check. ``clients/desktop`` is left out too: its owner keeps its
``parity.toml`` by hand until the desktop contract proposal lands, so
``check`` does not read it and ``fix`` does not write it.

- ``check`` checks every client: a missing ``parity.toml``, unmarked ids,
  stale ids, bad marks and files that fail to parse are errors (exit 1). A
  tally per client is printed when the schema parses.
- ``fix [--client NAME]`` rewrites every client's file (or only NAME's),
  creating missing ones: existing marks and the header comment stay,
  unmarked ids are added as ``gap: not triaged yet``, stale ids are dropped
  and keys are sorted. Comments inside ``[items]`` are not kept, so put the
  reason in the mark itself. A mark that is not a string is refused.

Needs Python 3.11 or later (tomllib).
"""

from __future__ import annotations

import argparse
import json
import re
import sys
import tomllib
from dataclasses import dataclass
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
SCHEMA_DIR = Path("server") / "services" / "schema"
CLIENTS_DIR = Path("clients")
PARITY_FILE = "parity.toml"
UNTRIAGED = "gap: not triaged yet"
FIX_COMMAND = "python devtools/qa/parity/client_parity.py fix"
MARK_RE = re.compile(r"^(no|gap): (.*\S.*)$", re.DOTALL)
# Clients the check leaves out. The desktop ledger is kept by its owner
# until the desktop contract proposal lands.
SKIPPED_CLIENTS = {"desktop": "kept by its owner until the desktop contract proposal lands"}


class ParityError(Exception):
    """A file the script cannot read (it names the path)."""


@dataclass(frozen=True)
class Item:
    """One ledger item: something a client can draw or send."""

    id: str
    kind: str
    doc: str = ""
    path: str = ""


def _doc(table: object) -> str:
    if isinstance(table, dict):
        doc = table.get("doc", "")
        if isinstance(doc, str):
            return doc.strip()
    return ""


def _section(data: dict, name: str) -> dict:
    section = data.get(name, {})
    return section if isinstance(section, dict) else {}


def _read_toml(path: Path) -> dict:
    try:
        with path.open("rb") as handle:
            return tomllib.load(handle)
    except (OSError, tomllib.TOMLDecodeError) as error:
        raise ParityError(f"{path.as_posix()}: does not parse: {error}") from error


def build_ledger(root: Path) -> list[Item]:
    """Every ledger item from the schema under ``root``, sorted by id."""
    items: dict[str, Item] = {}
    keys: dict[str, Path] = {}
    schema = root / SCHEMA_DIR
    files = sorted(schema.glob("*.toml")) if schema.is_dir() else []
    for path in files:
        data = _read_toml(path)
        service = data.get("service")
        if not isinstance(service, dict):
            continue  # shared errors only
        key = service.get("key")
        if not isinstance(key, str) or not key:
            raise ParityError(f"{path.as_posix()}: [service] has no key")
        if key in keys:
            raise ParityError(
                f"{path.as_posix()}: service key {key!r} is also used by "
                f"{keys[key].as_posix()}"
            )
        keys[key] = path
        found: list[Item] = []
        for name, node in _section(data, "nodes").items():
            if isinstance(node, dict) and node.get("visibility") == "replicated":
                node_path = node.get("path", "")
                found.append(
                    Item(
                        f"node:{key}.{name}",
                        "node",
                        _doc(node),
                        node_path if isinstance(node_path, str) else "",
                    )
                )
        for name, call in _section(data, "calls").items():
            found.append(Item(f"call:{key}.{name}", "call", _doc(call)))
        for name, remote in _section(data, "remotes").items():
            found.append(Item(f"remote:{key}.{name}", "remote", _doc(remote)))
        for name, event in _section(data, "events").items():
            if isinstance(event, dict) and event.get("visibility") == "replicated":
                found.append(Item(f"event:{key}.{name}", "event", _doc(event)))
        for name, action in _section(data, "actions").items():
            found.append(Item(f"action:{key}.{name}", "action", _doc(action)))
        option_kind = _section(data, "enums").get("OptionKind")
        if isinstance(option_kind, dict):
            for value in _section(option_kind, "values"):
                found.append(
                    Item(f"option-kind:{value}", "option-kind", f"Option kind {value}.")
                )
        panel_kind = _section(data, "enums").get("PanelElementKind")
        if isinstance(panel_kind, dict):
            for value in _section(panel_kind, "values"):
                found.append(
                    Item(f"panel:{value}", "panel", f"Panel element kind {value}.")
                )
        for enum, prefix, what in (
            ("UiComponent", "ui", "Plugin UI component"),
            ("UiSlot", "slot", "Plugin UI slot"),
            ("UiMotion", "motion", "Plugin UI motion preset"),
        ):
            values = _section(data, "enums").get(enum)
            if isinstance(values, dict):
                for value in _section(values, "values"):
                    found.append(Item(f"{prefix}:{value}", prefix, f"{what} {value}."))
        for item in found:
            items.setdefault(item.id, item)
    return [items[item_id] for item_id in sorted(items)]


def mark_problem(value: object) -> str | None:
    """Why ``value`` is not a valid mark, or None when it is one."""
    if not isinstance(value, str):
        return f"is a {type(value).__name__}, not a string"
    if value == "supported" or MARK_RE.match(value):
        return None
    return "is not `supported`, `no: <reason>` or `gap: <reason>` with a reason"


def _toml_string(text: str) -> str:
    # A JSON string is a valid TOML basic string (same escapes).
    return json.dumps(text, ensure_ascii=False)


def render_ledger(items: list[Item], fmt: str) -> str:
    if fmt == "json":
        rows = [
            {k: v for k, v in vars(item).items() if v or k in ("id", "kind")}
            for item in items
        ]
        return json.dumps(rows, indent=2, ensure_ascii=False) + "\n"
    lines = ["# The client parity ledger (devtools/qa/parity/client_parity.py ledger)."]
    for item in items:
        lines.append("")
        lines.append(f"[items.{_toml_string(item.id)}]")
        lines.append(f"kind = {_toml_string(item.kind)}")
        if item.path:
            lines.append(f"path = {_toml_string(item.path)}")
        if item.doc:
            lines.append(f"doc = {_toml_string(item.doc)}")
    return "\n".join(lines) + "\n"


def client_files(root: Path) -> list[tuple[str, Path]]:
    """(client name, parity.toml path) for every directory under clients/.

    The path may not exist yet: a client without one fails the check.
    Clients in SKIPPED_CLIENTS are left out.
    """
    clients = root / CLIENTS_DIR
    if not clients.is_dir():
        return []
    return [
        (path.name, path / PARITY_FILE)
        for path in sorted(clients.iterdir())
        if path.is_dir()
        and not path.name.startswith(".")
        and path.name != "node_modules"
        and path.name not in SKIPPED_CLIENTS
    ]


def _read_items(path: Path) -> dict:
    data = _read_toml(path)
    items = data.get("items", {})
    if not isinstance(items, dict):
        raise ParityError(f"{path.as_posix()}: [items] is not a table")
    return items


def _skipped(root: Path) -> list[str]:
    """The skipped clients that have a directory under ``root``."""
    return sorted(name for name in SKIPPED_CLIENTS if (root / CLIENTS_DIR / name).is_dir())


def check(root: Path, out) -> int:
    try:
        ledger = {item.id for item in build_ledger(root)}
    except ParityError as error:
        print(f"error: {error}", file=out)
        return 1
    errors: list[str] = []
    tallies: list[str] = []
    files = client_files(root)
    for client, path in files:
        rel = path.relative_to(root).as_posix()
        if not path.is_file():
            errors.append(
                f"{client}: {rel} is missing; create it with: "
                f"{FIX_COMMAND} --client {client}"
            )
            tallies.append(f"{client}: no {PARITY_FILE}")
            continue
        try:
            items = _read_items(path)
        except ParityError as error:
            errors.append(f"{client}: {error}; fix the TOML by hand")
            tallies.append(f"{client}: unreadable")
            continue
        counts = {"supported": 0, "no": 0, "gap": 0}
        for item_id in sorted(ledger - items.keys()):
            errors.append(
                f"{client}: {item_id} is unmarked; add it to {rel} as "
                f"`supported`, `no: <reason>` or `gap: <reason>`"
            )
        for item_id in sorted(items):
            value = items[item_id]
            if item_id not in ledger:
                errors.append(
                    f"{client}: {item_id} is stale (not in the ledger); remove it from {rel}"
                )
                continue
            problem = mark_problem(value)
            if problem:
                errors.append(
                    f"{client}: {item_id} = {value!r} {problem}; change it in {rel}"
                )
                continue
            counts["supported" if value == "supported" else value.split(":", 1)[0]] += 1
        tallies.append(
            f"{client}: {counts['supported']} supported, {counts['no']} no, "
            f"{counts['gap']} gap ({len(ledger)} ledger items)"
        )
    print(f"client parity: {len(ledger)} ledger items, {len(files)} clients", file=out)
    for line in tallies:
        print(f"  {line}", file=out)
    for client in _skipped(root):
        print(f"  {client}: skipped ({SKIPPED_CLIENTS[client]})", file=out)
    if not errors:
        return 0
    print(f"{len(errors)} errors:", file=out)
    for line in errors:
        print(f"error: {line}", file=out)
    print(
        f"Add unmarked ids and drop stale ones with: {FIX_COMMAND}"
        " (then triage the new `gap` lines)",
        file=out,
    )
    return 1


def _header_and_newline(path: Path, client: str) -> tuple[list[str], str]:
    if not path.exists():
        return (
            [
                f"# Client parity marks for {client} (see clients/PARITY.md).",
                "# Each ledger id is `supported`, `no: <reason>` or `gap: <reason>`.",
                f"# Check: python devtools/qa/parity/client_parity.py check. Sync: {FIX_COMMAND} --client {client}",
            ],
            "\n",
        )
    text = path.read_bytes().decode("utf-8")
    newline = "\r\n" if "\r\n" in text else "\n"
    header: list[str] = []
    for line in text.splitlines():
        stripped = line.strip()
        if stripped.startswith("["):
            break
        if stripped.startswith("#") or not stripped:
            header.append(line.rstrip())
        else:
            break
    while header and not header[-1]:
        header.pop()
    return header, newline


def fix_file(root: Path, client: str, ledger: list[str]) -> Path:
    path = root / CLIENTS_DIR / client / PARITY_FILE
    old = _read_items(path) if path.exists() else {}
    header, newline = _header_and_newline(path, client)
    lines = list(header)
    if lines:
        lines.append("")
    lines.append("[items]")
    for item_id in ledger:
        value = old.get(item_id, UNTRIAGED)
        if not isinstance(value, str):
            raise ParityError(
                f"{path.relative_to(root).as_posix()}: {item_id} = {value!r} "
                "is not a string"
            )
        lines.append(f"{_toml_string(item_id)} = {_toml_string(value)}")
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes((newline.join(lines) + newline).encode("utf-8"))
    return path


def fix(root: Path, client: str | None, out) -> int:
    try:
        ledger = [item.id for item in build_ledger(root)]
        if client is not None:
            if not client or "/" in client or "\\" in client or client.startswith("."):
                print(f"error: {client!r} is not a client directory name", file=out)
                return 1
            if client in SKIPPED_CLIENTS:
                print(
                    f"error: {client} is not written by fix ({SKIPPED_CLIENTS[client]})",
                    file=out,
                )
                return 1
            targets = [client]
        else:
            targets = [name for name, _ in client_files(root)]
        for name in targets:
            path = fix_file(root, name, ledger)
            print(f"wrote {path.relative_to(root).as_posix()}", file=out)
    except ParityError as error:
        print(
            f"error: {error}; fix the TOML by hand, then run fix again"
            " (files listed as wrote above are already rewritten)",
            file=out,
        )
        return 1
    if not targets:
        print("no client directories under clients/ (use --client NAME to create one)", file=out)
    return 0


def main(argv: list[str] | None = None, out=None) -> int:
    out = out or sys.stdout
    parser = argparse.ArgumentParser(
        prog="client_parity.py", description="Client parity ledger and check."
    )
    parser.add_argument("--root", type=Path, default=ROOT, help="repo root")
    commands = parser.add_subparsers(dest="command", required=True)
    ledger = commands.add_parser("ledger", help="print the ledger")
    ledger.add_argument("--format", choices=("toml", "json"), default="toml")
    ledger.add_argument("--root", type=Path, default=argparse.SUPPRESS)
    check_cmd = commands.add_parser("check", help="check every clients/*/parity.toml")
    check_cmd.add_argument("--root", type=Path, default=argparse.SUPPRESS)
    fix_cmd = commands.add_parser("fix", help="sync parity.toml files with the ledger")
    fix_cmd.add_argument("--client", help="the client to fix or create (default: all)")
    fix_cmd.add_argument("--root", type=Path, default=argparse.SUPPRESS)
    args = parser.parse_args(argv)
    root = args.root.resolve()
    if args.command == "ledger":
        try:
            items = build_ledger(root)
        except ParityError as error:
            print(f"error: {error}", file=out)
            return 1
        out.write(render_ledger(items, args.format))
        return 0
    if args.command == "check":
        return check(root, out)
    return fix(root, args.client, out)


if __name__ == "__main__":
    sys.exit(main())
