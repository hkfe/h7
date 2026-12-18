#!/usr/bin/env python3
"""Fingerprint and compare Claude CLI stream-json output offline."""

import argparse
import glob
import json
from collections import defaultdict
from pathlib import Path

READS = Path(__file__).with_name("reads.toml")
TYPES = {
    dict: "object", list: "array", str: "string", bool: "boolean",
    int: "number", float: "number", type(None): "null",
}


def tag(obj, name):
    value = obj.get(name) if isinstance(obj, dict) else None
    return value if isinstance(value, str) else ""


def line_key(line):
    kind = tag(line, "type")
    parts = [kind or "?"]
    if subtype := tag(line, "subtype"):
        parts.append("subtype=" + subtype)
    if kind == "stream_event":
        parts.append("event=" + tag(line.get("event"), "type"))
        # A subagent's events are parsed apart (and their ids matter).
        if tag(line, "parent_tool_use_id"):
            parts.append("nested")
    if kind == "control_request":
        request = line.get("request")
        parts.append("request=" + tag(request, "subtype"))
        # Questions are read only from AskUserQuestion's input.
        if tag(request, "tool_name") == "AskUserQuestion":
            parts.append("tool=AskUserQuestion")
    message = line.get("message")
    content = message.get("content") if isinstance(message, dict) else None
    if isinstance(content, list):
        names = [tag(block, "type") for block in content]
        parts.extend("block=" + name for name in sorted(set(names)) if name)
        # Text is read from a lone text block only.
        if names.count("text") > 1:
            parts.append("many=text")
    return "|".join(parts)


def paths(value, path=""):
    if path:
        yield f"{path}:{TYPES[type(value)]}"
    if isinstance(value, dict):
        for name, child in value.items():
            # Model names and tool call ids change between recordings.
            if path in ("modelUsage", "model_usage_since_last_result", "wire_tool_inputs"):
                name = "*"
            yield from paths(child, f"{path}.{name}" if path else name)
    elif isinstance(value, list):
        for child in value:
            yield from paths(child, path + "[]")


def fingerprint(lines):
    shape = defaultdict(set)
    for line in lines:
        shape[line_key(line)].update(paths(line))
    return {key: sorted(shape[key]) for key in sorted(shape)}


def read_lines(files):
    for pattern in files:
        # Windows shells leave *.jsonl unexpanded. Prefer a literal filename.
        matches = [pattern] if Path(pattern).is_file() else glob.glob(pattern)
        for path in matches or [pattern]:
            with open(path, encoding="utf-8") as f:
                for number, line in enumerate(f, 1):
                    if not line.strip():
                        continue
                    try:
                        value = json.loads(line)
                    except json.JSONDecodeError as e:
                        raise ValueError(f"{path}:{number}: {e.msg}") from e
                    if not isinstance(value, dict):
                        raise ValueError(f"{path}:{number}: expected a JSON object")
                    yield value


def load_reads():
    # Python 3.9 has no tomllib. Each entry is "key" = a JSON array.
    rules = {}
    entry = ""
    for line in READS.read_text(encoding="utf-8").splitlines():
        line = line.strip()
        if not line or line.startswith("#"):
            continue
        entry += line
        if entry.endswith("]"):
            key, fields = entry.split(" = ", 1)
            rules[json.loads(key)] = set(json.loads(fields))
            entry = ""
    if entry:
        raise ValueError(f"{READS}: incomplete entry")
    return rules


def read_paths(rules, key):
    kind, *parts = key.split("|")
    read = set(rules.get(kind, ()))
    for part in parts:
        # user_line only looks for local command output in a lone text block.
        if kind == "user" and part == "block=text" and (key.count("|block=") > 1 or "|many=text" in key):
            continue
        read.update(rules.get(f"{kind}|{part}", ()))
    return read


def path_types(entries):
    types = defaultdict(set)
    for entry in entries:
        path, kind = entry.rsplit(":", 1)
        types[path].add(kind)
    return {path: "|".join(sorted(kinds)) for path, kinds in types.items()}


def compare(old, new):
    """Yield (severity, change) for each changed key or path."""
    rules = load_reads()
    for key in sorted(old.keys() | new.keys()):
        if key not in old:
            yield "new", key
            continue
        read = read_paths(rules, key)
        before = path_types(old[key])
        if key not in new:
            yield ("breaking" if read & before.keys() else "cosmetic"), f"{key} removed"
            continue
        after = path_types(new[key])
        for path in sorted(before.keys() | after.keys()):
            if path not in before:
                yield "new", f"{key} {path}:{after[path]}"
            elif before[path] != after.get(path):
                severity = "breaking" if path in read else "cosmetic"
                yield severity, f"{key} {path}: {before[path]} -> {after.get(path, 'missing')}"


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="command", required=True)
    fp = sub.add_parser("fingerprint", help="collect typed paths from JSONL files")
    fp.add_argument("jsonl", nargs="+")
    fp.add_argument("--out", type=Path)
    diff = sub.add_parser("compare", help="compare two fingerprints")
    diff.add_argument("old", type=Path)
    diff.add_argument("new", type=Path)
    args = parser.parse_args(argv)
    try:
        if args.command == "fingerprint":
            shape = fingerprint(read_lines(args.jsonl))
            output = json.dumps(shape, sort_keys=True, indent=2)
            if args.out:
                args.out.write_bytes((output + "\n").encode("utf-8"))
            else:
                print(output)
            return 0

        old = json.loads(args.old.read_text(encoding="utf-8"))
        new = json.loads(args.new.read_text(encoding="utf-8"))
        changes = list(compare(old, new))
        for severity, change in changes:
            print(f"{severity}: {change}")
        if not changes:
            print("no changes")
        return int(any(severity == "breaking" for severity, _ in changes))
    except (OSError, ValueError) as e:
        parser.error(str(e))


if __name__ == "__main__":
    raise SystemExit(main())
