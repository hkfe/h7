#!/usr/bin/env python3
"""Fingerprint, compare and record Claude CLI stream-json output."""

import argparse
import glob
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import threading
from collections import defaultdict
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
READS = HERE / "reads.toml"
SCENARIOS = HERE / "scenarios.toml"
FIXTURES = ROOT / "server/h7-claude/tests/fixtures"
OUT = HERE / "out"
NO_WINDOW = getattr(subprocess, "CREATE_NO_WINDOW", 0)
UUID = re.compile(r"[0-9a-f]{8}-(?:[0-9a-f]{4}-){3}[0-9a-f]{12}", re.I)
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


def compare(old, new, *, breaking_keys=()):
    """Yield (severity, change) for each changed key or path."""
    rules = load_reads()
    for key in sorted(old.keys() | new.keys()):
        if key not in old:
            yield ("breaking" if key in breaking_keys else "new"), key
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


def load_scenarios():
    # One [name] per scenario, with JSON strings and arrays on single lines.
    reserved = {path.stem.lower() for path in FIXTURES.iterdir()}
    scenarios = {}
    scenario = None
    for number, line in enumerate(SCENARIOS.read_text(encoding="utf-8").splitlines(), 1):
        line = line.strip()
        if not line or line.startswith("#"):
            continue
        if header := re.fullmatch(r"\[([a-z][a-z0-9_-]*)\]", line):
            name = header[1]
            if name in reserved or name in scenarios:
                raise ValueError(f"{SCENARIOS}: name already used: {name}")
            scenario = scenarios[name] = {"messages": [], "tools": {}}
            continue
        key, sep, text = line.partition(" = ")
        if scenario is None or not sep:
            raise ValueError(f"{SCENARIOS}:{number}: expected a scenario entry")
        value = json.loads(text)
        if key == "messages" and not scenario["messages"]:
            if not isinstance(value, list) or not all(isinstance(s, str) and s.strip() for s in value):
                raise ValueError(f"{SCENARIOS}:{number}: expected a list of messages")
            scenario["messages"] = value
        elif tool := re.fullmatch(r"tools\.(\w+)", key):
            if tool[1] in scenario["tools"] or value not in ("allow", "deny"):
                raise ValueError(f"{SCENARIOS}:{number}: invalid tool rule")
            scenario["tools"][tool[1]] = value
        else:
            raise ValueError(f"{SCENARIOS}:{number}: invalid scenario entry")
    if not scenarios or any(not s["messages"] for s in scenarios.values()):
        raise ValueError(f"{SCENARIOS}: expected scenarios with user messages")
    return scenarios


def command(path):
    # Resolve before changing directories. Python stand-ins work on Windows too.
    path = Path(path).resolve()
    return [sys.executable, str(path)] if path.suffix == ".py" else [str(path)]


def server_command(path):
    if path is None:
        binary = "h7-server.exe" if os.name == "nt" else "h7-server"
        for profile in ("debug", "release"):
            candidate = ROOT / "target" / profile / binary
            if candidate.is_file():
                return command(candidate)
    elif path.is_file():
        return command(path)
    raise ValueError("h7-server not found. Build it with cargo build -p h7-server or pass --server PATH")


def claude_version(claude):
    result = subprocess.run(
        [*claude, "--version"], stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
        check=True, timeout=15, creationflags=NO_WINDOW,
    )
    version = result.stdout.decode("utf-8").strip().partition(" ")[0]
    if not re.fullmatch(r"[a-zA-Z0-9][a-zA-Z0-9.+_-]*", version):
        raise ValueError("unexpected claude --version output")
    return version


def sanitize(lines, scratch, server, aliases):
    # The scrubber would turn all UUIDs into the same <id> and shorten home paths.
    def alias(match):
        return aliases.setdefault(match[0].lower(), f"uuid-{len(aliases) + 1}")

    folders = {str(scratch), scratch.as_posix(), str(scratch).replace("\\", "\\\\")}
    folder = re.compile("|".join(map(re.escape, folders)), re.I if os.name == "nt" else 0)

    def mask(value):
        if isinstance(value, str):
            return UUID.sub(alias, folder.sub("REDACTED_PATH", value))
        if isinstance(value, list):
            return [mask(item) for item in value]
        if isinstance(value, dict):
            return {mask(key): mask(item) for key, item in value.items()}
        return value

    # One JSON value lets the server recognize names across the whole recording.
    result = subprocess.run(
        [*server, "scrub", "--json"], input=json.dumps(mask(lines)).encode("utf-8"),
        stdout=subprocess.PIPE, check=True, timeout=30, creationflags=NO_WINDOW,
    )
    clean = json.loads(result.stdout)
    if (not isinstance(clean, list) or len(clean) != len(lines)
            or not all(isinstance(line, dict) for line in clean)):
        raise ValueError("unexpected output from h7-server scrub --json")
    return clean


def control_response(line, tools, scratch, problems):
    # Match h7-claude/src/wire.rs, including its response to unsupported requests.
    request = line.get("request")
    subtype = tag(request, "subtype")
    reply = {"request_id": line.get("request_id")}
    if subtype != "can_use_tool":
        reply.update(subtype="error", error=f"H7 does not support the {subtype} request")
        return {"type": "control_response", "response": reply}

    tool = tag(request, "tool_name")
    data = request.get("input")
    decision = {"behavior": "deny", "message": "denied by user"}
    if tool not in tools:
        problems.append(f"denied unexpected tool {tool!r}")
    elif tools[tool] == "allow":
        try:
            if tool in ("Read", "Write"):
                name = data["file_path"]
                if not isinstance(name, str) or not name or name.startswith("~"):
                    raise ValueError("invalid file path")
                if not (scratch / name).resolve().is_relative_to(scratch):
                    raise ValueError("outside scratch folder")
            elif tool == "AskUserQuestion":
                answers = {q["question"]: q["options"][0]["label"] for q in data["questions"]}
                data = dict(data, answers=answers)
            decision = {"behavior": "allow", "updatedInput": data}
        except (TypeError, KeyError, IndexError, ValueError, OSError, RuntimeError):
            problems.append(f"denied invalid input for {tool}")
    reply.update(subtype="success", response=decision)
    return {"type": "control_response", "response": reply}


def capture(claude, scenario, scratch, raw, problems):
    tools = scenario["tools"]
    if "Read" in tools:
        (scratch / "probe.txt").write_text("hello\n", encoding="utf-8")
    args = [
        *claude, "-p", "--input-format", "stream-json", "--output-format", "stream-json",
        "--verbose", "--include-partial-messages", "--permission-prompt-tool", "stdio",
        "--model", "haiku", "--max-turns", "3", "--settings", '{"disableAllHooks":true}',
        "--tools", ",".join(tools),
    ]
    messages = iter(scenario["messages"])
    lines = []
    with raw.open("wb") as stream, subprocess.Popen(
        args, cwd=scratch, stdin=subprocess.PIPE, stdout=subprocess.PIPE, creationflags=NO_WINDOW,
    ) as proc:
        def send(value):
            proc.stdin.write((json.dumps(value) + "\n").encode("utf-8"))
            proc.stdin.flush()

        def next_turn():
            text = next(messages, None)
            if text is None:
                proc.stdin.close()
            else:
                send({"type": "user", "message": {"role": "user", "content": text}})

        # Bound a stalled exchange even while waiting for the next stdout line.
        timer = threading.Timer(180, proc.kill)
        timer.start()
        try:
            next_turn()
            for data in proc.stdout:
                stream.write(data)
                line = json.loads(data)
                if not isinstance(line, dict):
                    raise ValueError(f"{raw}:{len(lines) + 1}: expected a JSON object")
                lines.append(line)
                if line.get("type") == "control_request":
                    send(control_response(line, tools, scratch, problems))
                elif line.get("type") == "result":
                    if line.get("is_error") is True:
                        problems.append("claude returned an error result")
                        proc.stdin.close()
                    else:
                        next_turn()
            if not proc.stdin.closed:
                problems.append("claude ended before the final result")
                proc.stdin.close()
            if proc.wait():
                problems.append(f"claude exited with status {proc.returncode}")
        finally:
            timer.cancel()
            if proc.poll() is None:
                proc.kill()
    return lines


def sampled_paths(entries, observed, optional):
    seen = path_types(observed)
    shared = set(entries).intersection(observed)
    matched = path_types(shared)
    for entry in entries:
        path = entry.rsplit(":", 1)[0]
        # A sample can show just one of several known types.
        if path in matched and entry not in shared:
            continue
        if path not in seen and path in optional:
            continue
        # No element types or fields can be inferred from an empty array.
        if "[]" in path and path.rsplit("[]", 1)[0] + "[]" not in seen:
            continue
        yield entry


def recording_changes(old, lines, denied):
    new = fingerprint(lines)
    optional = set()
    if not denied:
        optional.add("message.content[].is_error")
    if not any(tag(line["event"].get("delta"), "type") == "thinking_delta"
               for line in lines if tag(line.get("event"), "type") == "content_block_delta"):
        optional.add("event.delta.thinking")

    # The full baseline includes groups these scenarios never run, e.g. subagents.
    baseline = {key: list(sampled_paths(old[key], new[key], optional))
                for key in old.keys() & new.keys()}
    requests = {part for key in old if key.startswith("control_request|")
                for part in key.split("|") if part.startswith("request=")}
    # Losing a discriminator can move a line into a new group.
    broken = {"?", "system", "result", "stream_event|event=", "stream_event|event=|nested"}
    broken.update(key for key in new if key.startswith("control_request|")
                  and requests.isdisjoint(key.split("|")))
    return compare(baseline, new, breaking_keys=broken)


def report(changes):
    levels = set()
    for severity, change in changes:
        print(f"{severity}: {change}")
        levels.add(severity)
    if not levels:
        print("no changes")
    return 2 if "inconclusive" in levels else int("breaking" in levels)


def record(args):
    if "CI" in os.environ:
        raise ValueError("record is owner-run only and refuses to run when CI is set")
    if sys.stdin is None or not sys.stdin.isatty():
        raise ValueError("record requires a TTY on stdin")
    scenarios = load_scenarios()
    if args.scenario is not None:
        if args.scenario not in scenarios:
            raise ValueError(f"unknown scenario: {args.scenario}")
        scenarios = {args.scenario: scenarios[args.scenario]}
    prompt = "This runs the real claude with your login (about 10 small haiku calls). Go? [y/N]"
    if input(prompt + " ").strip().lower() not in ("y", "yes"):
        print("record cancelled")
        return 2

    server = server_command(args.server)
    program = args.claude or shutil.which("claude")
    if not program:
        raise ValueError("claude not found. Pass --claude PATH")
    claude = command(program)
    old = json.loads((FIXTURES / "shape.json").read_text(encoding="utf-8"))
    version = claude_version(claude)
    directory = OUT / version
    directory.mkdir(mode=0o700, parents=True, exist_ok=True)

    aliases = {}
    files = []
    issues = []
    for name, scenario in scenarios.items():
        print(f"recording {name} in devtools/drift/out/{version}/", flush=True)
        raw = directory / f"{name}.raw.jsonl"
        target = directory / f"{name}.jsonl"
        problems = []
        # A failed scrub must not leave the previous run's copy beside new raw data.
        target.unlink(missing_ok=True)
        with tempfile.TemporaryDirectory() as tmp:
            scratch = Path(tmp).resolve()
            lines = capture(claude, scenario, scratch, raw, problems)
            clean = sanitize(lines, scratch, server, aliases)
        with target.open("w", encoding="utf-8", newline="\n") as out:
            for line in clean:
                print(json.dumps(line), file=out)
        files.append(target)
        issues.extend(("inconclusive", f"{name}: {problem}") for problem in problems)

    denied = any("deny" in s["tools"].values() for s in scenarios.values())
    changes = recording_changes(old, list(read_lines(files)), denied)
    return report([*changes, *issues])


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="command", required=True)
    fp = sub.add_parser("fingerprint", help="collect typed paths from JSONL files")
    fp.add_argument("jsonl", nargs="+")
    fp.add_argument("--out", type=Path)
    diff = sub.add_parser("compare", help="compare two fingerprints")
    diff.add_argument("old", type=Path)
    diff.add_argument("new", type=Path)
    rec = sub.add_parser("record", help="run real claude scenarios and compare with fixtures")
    rec.add_argument("--scenario", metavar="NAME")
    rec.add_argument("--claude", type=Path, metavar="PATH")
    rec.add_argument("--server", type=Path, metavar="PATH")
    args = parser.parse_args(argv)
    if args.command == "record":
        try:
            return record(args)
        except (EOFError, KeyboardInterrupt):
            print("record cancelled", file=sys.stderr)
        except (OSError, ValueError, subprocess.SubprocessError) as e:
            print(f"inconclusive: {e}", file=sys.stderr)
        return 2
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
        return report(compare(old, new))
    except (OSError, ValueError) as e:
        parser.error(str(e))


if __name__ == "__main__":
    raise SystemExit(main())
