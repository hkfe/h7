#!/usr/bin/env python3
"""Fingerprint, compare and record Claude CLI stream-json output."""

import argparse
import getpass
import glob
import json
import os
import queue
import re
import shutil
import signal
import subprocess
import sys
import tempfile
import threading
import uuid
import time
from collections import Counter, defaultdict
from concurrent import futures
from contextlib import nullcontext
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
READS = HERE / "reads.toml"
SCENARIOS = HERE / "scenarios.toml"
FIXTURES = ROOT / "server/h7-claude/tests/fixtures"
STEER_RS = ROOT / "server/h7-claude/src/steer.rs"
STEER_SINCE = re.compile(r'pub const STEER_SINCE: Option<&str> = Some\("([^"]+)"\);')
OUT = HERE / "out"
NO_WINDOW = getattr(subprocess, "CREATE_NO_WINDOW", 0)
VERSION_TIMEOUT = 15
CAPTURE_TIMEOUT = 180
# The word a steered line asks for (server/h7-claude/src/steer.rs).
STEER_MARKER = "pineapple"
# After a steered line the approval waits until the CLI has been quiet
# this long, as a user would take a moment to answer.
STEER_QUIET = 2.0
# In a steer scenario stdin stays open after the last expected result
# until the CLI has been quiet this long, as H7 keeps it open: a turn the
# steered line starts only then is recorded too.
SETTLE_QUIET = 15.0
# When a scenario's steer line goes in: while the turn waits on its first
# tool request, while that tool runs, or while the reply is written.
STEER_AT = ("request", "running", "replying")
# With "running", the line goes this long after the tool was allowed; a
# stop goes this long after the line.
STEER_PAUSE = 1.5
UUID = re.compile(r"[0-9a-f]{8}-(?:[0-9a-f]{4}-){3}[0-9a-f]{12}", re.I)
TYPES = {
    dict: "object", list: "array", str: "string", bool: "boolean",
    int: "number", float: "number", type(None): "null",
}


class RecordError(ValueError):
    """A recorder diagnostic safe to show on the terminal."""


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
            # A `.` inside a key is escaped, so it stays one part, and so
            # are `[` and `]`, so a key cannot look like an array; a `\`
            # is escaped first, so the escape cannot be faked.
            name = name.replace("\\", "\\\\")
            for char in ".[]":
                name = name.replace(char, "\\" + char)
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


def split_path(path):
    """`path`'s parts, split at each `.` that is not escaped."""
    parts, part, escaped = [], "", False
    for ch in path:
        if escaped or ch not in "\\.":
            part += ch
            escaped = False
        elif ch == "\\":
            part += ch
            escaped = True
        else:
            parts.append(part)
            part = ""
    parts.append(part)
    return parts


def is_read(path, read):
    """Whether `path` is in `read`, where a `*` part matches any one key
    (never a part that goes into an array)."""
    if path in read:
        return True
    parts = split_path(path)
    for pattern in read:
        if "*" not in pattern:
            continue
        wanted = pattern.split(".")
        if len(wanted) == len(parts) and all(
            w == p or (w == "*" and not is_array(p)) for w, p in zip(wanted, parts)
        ):
            return True
    return False


def is_array(part):
    """Whether `part` goes into an array: it has a `[` that is not escaped."""
    escaped = False
    for ch in part:
        if escaped:
            escaped = False
        elif ch == "\\":
            escaped = True
        elif ch == "[":
            return True
    return False


def path_types(entries):
    types = defaultdict(set)
    for entry in entries:
        path, kind = entry.rsplit(":", 1)
        types[path].add(kind)
    return {path: "|".join(sorted(kinds)) for path, kinds in types.items()}


def compare(old, new, *, breaking_keys=(), rules=None):
    """Yield (severity, change) for each changed key or path."""
    if rules is None:
        rules = load_reads()
    for key in sorted(old.keys() | new.keys()):
        if key not in old:
            yield ("breaking" if key in breaking_keys else "new"), key
            continue
        read = read_paths(rules, key)
        before = path_types(old[key])
        if key not in new:
            lost = any(is_read(path, read) for path in before)
            yield ("breaking" if lost else "cosmetic"), f"{key} removed"
            continue
        after = path_types(new[key])
        for path in sorted(before.keys() | after.keys()):
            if path not in before:
                yield "new", f"{key} {path}:{after[path]}"
            elif before[path] != after.get(path):
                severity = "breaking" if is_read(path, read) else "cosmetic"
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
                raise RecordError(f"scenarios.toml: name already used: {name}")
            scenario = scenarios[name] = {"messages": [], "tools": {}, "steer": None,
                                          "steer_at": "request", "stop": False}
            continue
        key, sep, text = line.partition(" = ")
        if scenario is None or not sep:
            raise RecordError(f"scenarios.toml:{number}: expected a scenario entry")
        value = json.loads(text)
        if key == "messages" and not scenario["messages"]:
            if not isinstance(value, list) or not all(isinstance(s, str) and s.strip() for s in value):
                raise RecordError(f"scenarios.toml:{number}: expected a list of messages")
            scenario["messages"] = value
        elif tool := re.fullmatch(r"tools\.(\w+)", key):
            if tool[1] in scenario["tools"] or value not in ("allow", "deny", "auto"):
                raise RecordError(f"scenarios.toml:{number}: invalid tool rule")
            scenario["tools"][tool[1]] = value
        elif key == "steer" and scenario["steer"] is None:
            if not isinstance(value, str) or STEER_MARKER not in value.lower():
                raise RecordError(f"scenarios.toml:{number}: a steer line asks for {STEER_MARKER}")
            scenario["steer"] = value
        elif key == "steer_at" and value in STEER_AT:
            scenario["steer_at"] = value
        elif key == "stop" and value is True and not scenario["stop"]:
            scenario["stop"] = True
        else:
            raise RecordError(f"scenarios.toml:{number}: invalid scenario entry")
    if not scenarios or any(not s["messages"] for s in scenarios.values()):
        raise RecordError("scenarios.toml: expected scenarios with user messages")
    if any(s["stop"] and s["steer"] is None for s in scenarios.values()):
        raise RecordError("scenarios.toml: stop needs a steer line")
    if any(s["steer_at"] != "request" and s["steer"] is None for s in scenarios.values()):
        raise RecordError("scenarios.toml: steer_at needs a steer line")
    # The follow-up asks for the steered line's word: it shows the line
    # survived the stop.
    if any(s["stop"] and len(s["messages"]) != 2 for s in scenarios.values()):
        raise RecordError("scenarios.toml: stop needs a follow-up message")
    if any(s["steer"] is not None and STEER_MARKER in " ".join(s["messages"]).lower()
           for s in scenarios.values()):
        raise RecordError(f"scenarios.toml: only the steer line names {STEER_MARKER}")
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
    raise RecordError("h7-server not found. Build it with cargo build -p h7-server or pass --server PATH")


def stop_group(proc):
    # A descendant may still own stdout after the leader exits.
    try:
        if os.name == "nt":
            subprocess.run(
                ["taskkill", "/T", "/F", "/PID", str(proc.pid)],
                stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
                creationflags=NO_WINDOW, timeout=2, check=True,
            )
        else:
            os.killpg(proc.pid, signal.SIGKILL)
    except (OSError, subprocess.SubprocessError):
        proc.kill()
    proc.wait(timeout=2)


def run_claude(args, stderr, timeout, exchange, *, cwd=None, stdin=subprocess.DEVNULL):
    if os.name == "nt":
        group = {"creationflags": subprocess.CREATE_NEW_PROCESS_GROUP | NO_WINDOW}
    else:
        group = {"start_new_session": True}
    with stderr.open("wb") as log:
        proc = subprocess.Popen(args, cwd=cwd, stdin=stdin, stdout=subprocess.PIPE,
                                stderr=log, **group)

    # Only the worker touches the pipes. Closing a blocked reader can also hang.
    done = futures.Future()

    def work():
        try:
            with proc.stdout, proc.stdin or nullcontext():
                value = exchange(proc)
            done.set_result(value)
        except BaseException as e:
            done.set_exception(e)

    deadline = time.monotonic() + timeout
    try:
        threading.Thread(target=work, daemon=True).start()
        output = done.result(timeout)
        return output, proc.wait(timeout=max(0, deadline - time.monotonic()))
    except BaseException:
        stop_group(proc)
        raise


def claude_version(claude):
    output, status = run_claude(
        [*claude, "--version"], OUT / "version.raw.stderr", VERSION_TIMEOUT,
        lambda proc: proc.stdout.read(),
    )
    if status:
        raise RecordError(f"claude --version exited with status {status}")
    version = output.decode("utf-8").strip().partition(" ")[0]
    if not re.fullmatch(r"[a-zA-Z0-9][a-zA-Z0-9.+_-]*", version):
        raise RecordError("unexpected claude --version output")
    return version


def path_pattern(path):
    def literal(char):
        if json.dumps(char)[1:-1] == char:
            return re.escape(char)
        # A change of case can change the digits in a JSON escape.
        forms = {json.dumps(c)[1:-1] for c in (char, char.lower(), char.upper())}
        return "(?:" + "|".join(map(re.escape, forms | {char})) + ")"

    parts = re.split(r"[\\/]+", str(path))
    return re.compile(r"[\\/]+".join("".join(map(literal, part)) for part in parts), re.I)


def verify_deltas(lines, patterns):
    blocks = defaultdict(list)

    def check(parts):
        text = "".join(parts)
        if any(pattern.search(text) for pattern in patterns):
            raise RecordError("private data remains in streamed content")

    for line in lines:
        event = line.get("event")
        kind = tag(event, "type")
        if kind not in ("content_block_start", "content_block_delta", "content_block_stop"):
            continue
        block = (tag(line, "parent_tool_use_id"), tag(line, "api_message_id"), str(event.get("index")))
        for field in ("partial_json", "text"):
            key = (*block, field)
            if kind != "content_block_delta":
                check(blocks.pop(key, ()))
            elif part := tag(event.get("delta"), field):
                blocks[key].append(part)
    for parts in blocks.values():
        check(parts)


def join_split_private(lines, patterns):
    """Claude streams a tool's input in pieces, so a path can be split across
    deltas where no one piece matches. For each streamed block whose joined
    text matches, the first delta gets the whole text and the others become
    empty, so masking sees it. Returns new lines; the input is not changed."""
    lines = json.loads(json.dumps(lines))
    blocks = defaultdict(list)

    def settle(deltas):
        if len(deltas) > 1:
            text = "".join(delta[field] for delta, field in deltas)
            if any(pattern.search(text) for pattern in patterns):
                first, field = deltas[0]
                first[field] = text
                for delta, field in deltas[1:]:
                    delta[field] = ""

    for line in lines:
        event = line.get("event")
        kind = tag(event, "type")
        if kind not in ("content_block_start", "content_block_delta", "content_block_stop"):
            continue
        block = (tag(line, "parent_tool_use_id"), tag(line, "api_message_id"), str(event.get("index")))
        for field in ("partial_json", "text"):
            key = (*block, field)
            delta = event.get("delta")
            if kind != "content_block_delta":
                settle(blocks.pop(key, []))
            elif isinstance(delta, dict) and isinstance(delta.get(field), str):
                blocks[key].append((delta, field))
    for deltas in blocks.values():
        settle(deltas)
    return lines


def map_strings(value, key_fn, value_fn):
    if isinstance(value, str):
        return value_fn(value)
    if isinstance(value, list):
        return [map_strings(item, key_fn, value_fn) for item in value]
    if isinstance(value, dict):
        result = {key_fn(k): map_strings(v, key_fn, value_fn) for k, v in value.items()}
        if len(result) != len(value):
            raise RecordError("scrubbing produced duplicate keys")
        return result
    return value


def sanitize(lines, scratch, server, aliases, stderr=subprocess.DEVNULL):
    home = Path.home()
    folder = path_pattern(scratch)
    profile = path_pattern(home)
    keys = {}

    def alias(match):
        return aliases.setdefault(match[0].lower(), f"uuid-{len(aliases) + 1}")

    def mask(value):
        value = folder.sub("REDACTED_PATH", value)
        return UUID.sub(alias, profile.sub("~", value))

    def mask_key(key):
        key = mask(key)
        keys[key] = None
        return key

    # A scratch path under home may have had only its prefix masked.
    short_folder = path_pattern(profile.sub("~", str(scratch)))
    patterns = (UUID, folder, short_folder, profile)
    lines = join_split_private(lines, patterns)
    masked = map_strings(lines, mask_key, mask)
    verify_deltas(masked, patterns)

    # The server scrubs values only. Include keys as strings in the same pass,
    # except plain field names: its secret check takes long camelCase names
    # (Claude's `cacheCreationEphemeral5mInputTokens`) for tokens, and two of
    # them would both become `<secret>`.
    names = (getpass.getuser(), home.name, str(home))
    plain = {key for key in keys if is_field_name(key, names)}
    keys = {key: None for key in keys if key not in plain}
    args = [*server, "scrub", "--json"]
    for name in names:
        args.extend(["--name", name])
    result = subprocess.run(
        args, input=json.dumps([list(keys), *masked]).encode("utf-8"),
        stdout=subprocess.PIPE, stderr=stderr, check=True, timeout=30, creationflags=NO_WINDOW,
    )
    data = json.loads(result.stdout)
    if (not isinstance(data, list) or len(data) != len(lines) + 1
            or not isinstance(data[0], list) or len(data[0]) != len(keys)
            or not all(isinstance(key, str) for key in data[0])
            or not all(isinstance(line, dict) for line in data[1:])):
        raise RecordError("unexpected output from h7-server scrub --json")
    verify_deltas(data[1:], patterns)
    renamed = dict(zip(keys, data[0]))
    renamed.update((key, key) for key in plain)
    return map_strings(data[1:], renamed.__getitem__, str)


FIELD_NAME = re.compile(r"[A-Za-z][A-Za-z0-9_]{0,63}")
WORDS = re.compile(r"[A-Z]?[a-z]+|[A-Z]+(?![a-z])|[0-9]+")


def is_field_name(key, names):
    """A JSON field name like `input_tokens` or `cacheCreationEphemeral5mInputTokens`:
    an identifier made of words and numbers (few under three letters), naming no one. Anything else
    goes through the server's scrubber like any string."""
    if not FIELD_NAME.fullmatch(key):
        return False
    if any(name and name.lower() in key.lower() for name in names):
        return False
    words = WORDS.findall(key.replace("_", " "))
    short = [word for word in words if not word.isdigit() and len(word) < 3]
    return ("".join(words) == key.replace("_", "") and all(len(word) <= 12 for word in words)
            and len(short) <= 2 and not any(word.isupper() and len(word) > 4 for word in words))


def control_response(line, tools, scratch, problems):
    # Match h7-claude/src/wire.rs, including its response to unsupported requests.
    request = line.get("request")
    subtype = tag(request, "subtype")
    reply = {"request_id": tag(line, "request_id")}
    if subtype != "can_use_tool":
        reply.update(subtype="error", error=f"H7 does not support the {subtype} request")
        return {"type": "control_response", "response": reply}

    tool = tag(request, "tool_name")
    data = request.get("input")
    decision = {"behavior": "deny", "message": "denied by user"}
    if tools.get(tool) in ("allow", "auto"):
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
        "--no-session-persistence", "--tools", ",".join(tools),
    ]
    messages = iter(scenario["messages"])
    steer = scenario.get("steer")
    steered = steer is not None
    # After the steered request is answered, stop the turn as Esc does.
    stop = scenario.get("stop", False)
    steer_at = scenario.get("steer_at", "request")
    lines = []
    requested = Counter()

    def exchange(proc):
        nonlocal steer, stop

        def send(value):
            proc.stdin.write((json.dumps(value) + "\n").encode("utf-8"))
            proc.stdin.flush()

        def say(text):
            # With an id, the CLI says what becomes of the message.
            send({"type": "user", "uuid": str(uuid.uuid4()),
                  "message": {"role": "user", "content": text}})

        def interrupt():
            nonlocal stop, stopped
            send({"type": "control_request", "request_id": "drift-stop",
                  "request": {"subtype": "interrupt"}})
            stop, stopped = False, True

        def steer_now():
            nonlocal steer, due
            say(steer)
            steer = None
            due = (time.monotonic() + STEER_PAUSE, interrupt) if stop else None

        def next_turn():
            nonlocal settling
            text = next(messages, None)
            if text is not None:
                say(text)
            elif steered:
                settling = True
            else:
                proc.stdin.close()

        # Read on a thread: after a steered line the answer waits for the
        # CLI to go quiet, so whatever it does meanwhile is recorded.
        incoming = queue.Queue()

        def read():
            for data in proc.stdout:
                incoming.put(data)
            incoming.put(None)

        threading.Thread(target=read, daemon=True).start()
        held = None
        # What is sent at a set time, however much the CLI writes meanwhile.
        due = None
        stopped = False
        settling = False
        next_turn()
        while True:
            quiet = STEER_QUIET if held else SETTLE_QUIET if settling else None
            if due is not None:
                quiet = max(0.0, due[0] - time.monotonic())
            try:
                data = incoming.get(timeout=quiet)
            except queue.Empty:
                if due is not None:
                    act, due = due[1], None
                    act()
                    continue
                if held is None:
                    settling = False
                    if not proc.stdin.closed:
                        proc.stdin.close()
                    continue
                send(held)
                held = None
                if stop:
                    interrupt()
                continue
            if data is None:
                break
            stream.write(data)
            line = json.loads(data)
            if not isinstance(line, dict):
                raise RecordError(f"line {len(lines) + 1}: expected a JSON object")
            lines.append(line)
            if line.get("type") == "control_request":
                if proc.stdin.closed:
                    problems.append("control request after the final result")
                    continue
                request = line.get("request")
                reply = control_response(line, tools, scratch, problems)
                if tag(request, "subtype") == "can_use_tool":
                    requested[tag(request, "tool_name")] += 1
                    # Mid-turn: the turn waits on this answer.
                    if steer is not None and steer_at == "request":
                        say(steer)
                        steer = None
                        held = reply
                        continue
                send(reply)
                if steer is not None and steer_at == "running" and due is None:
                    due = (time.monotonic() + STEER_PAUSE, steer_now)
            elif steer is not None and steer_at == "replying" and writes_reply(line):
                steer_now()
            elif line.get("type") == "result":
                due = None
                # A stopped turn may end as an error.
                failed = line.get("subtype") != "success" or line.get("is_error") is True
                if failed and not stopped:
                    problems.append("claude returned an error result")
                    proc.stdin.close()
                elif not proc.stdin.closed:
                    next_turn()
        if held is not None:
            problems.append("claude ended before the steered request was answered")
        if not proc.stdin.closed and not settling:
            problems.append("claude ended before the final result")
        if steer is not None:
            problems.append("no tool request to steer during" if steer_at == "request"
                            else f"nothing to steer during ({steer_at})")

    with raw.open("wb") as stream:
        _, status = run_claude(args, raw.with_suffix(".stderr"), CAPTURE_TIMEOUT, exchange,
                               cwd=scratch, stdin=subprocess.PIPE)
    if status:
        problems.append(f"claude exited with status {status}")
    if unexpected := sum(count for tool, count in requested.items() if tool not in tools):
        problems.append(f"unexpected tool requests denied: {unexpected}")
    if missing := {tool for tool, rule in tools.items() if rule != "auto"} - requested.keys():
        problems.append("missing can_use_tool for " + ", ".join(sorted(missing)))
    return lines


def writes_reply(line):
    # The main agent's reply text, as it streams.
    event = line.get("event")
    return (line.get("type") == "stream_event" and line.get("parent_tool_use_id") is None
            and isinstance(event, dict) and tag(event.get("delta"), "type") == "text_delta")


def steer_story(lines):
    # What the CLI said of the messages, in order, without their text: each
    # turn's end with how many sends still waited, and each message's state.
    ids, story = {}, []
    for line in lines:
        kind = line.get("type")
        if kind == "result":
            named = STEER_MARKER in str(line.get("result", "")).lower()
            story.append(f"end({line.get('subtype')}, waiting={line.get('queued_turn_count')}"
                         + (", word)" if named else ")"))
        elif "lifecycle" in f"{kind} {line.get('subtype')}":
            state = line.get("state") or line.get("status")
            ref = line.get("command_uuid") or line.get("uuid")
            story.append(f"message {ids.setdefault(ref, len(ids) + 1)} {state}")
        elif kind == "control_response" and tag(line.get("response"), "request_id") == "drift-stop":
            story.append("stop answered")
    return " > ".join(story)


def steer_since():
    # The version H7 steers from (steer.rs STEER_SINCE), or None while off.
    found = STEER_SINCE.search(STEER_RS.read_text(encoding="utf-8"))
    return found.group(1) if found else None


def steer_proven(lines, scenario):
    # One turn that answered the steered line; see steer.rs `proven`.
    # With stop, the stopped turn and the follow-up's: the steered line, a
    # denial and a stop start no turn of their own, and the follow-up's
    # reply names the word, so the line was not lost (steer.rs `stops`).
    results = [line for line in lines if line.get("type") == "result"]
    expected = 2 if scenario.get("stop") else 1
    last = results[-1] if results else {}
    return (len(results) == expected and last.get("is_error") is not True
            and isinstance(last.get("result"), str)
            and STEER_MARKER in last["result"].lower())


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
    # Only a /goal's lines have these, and the scenarios set none.
    optional = {"local_command_run", "local_command_run.command", "goal_not_met"}
    if not denied:
        optional.add("message.content[].is_error")
    if not any(tag(line["event"].get("delta"), "type") == "thinking_delta"
               for line in lines if tag(line.get("event"), "type") == "content_block_delta"):
        optional.add("event.delta.thinking")

    # The full baseline includes groups these scenarios never run, e.g. subagents.
    baseline = {key: list(sampled_paths(old[key], new[key], optional))
                for key in old.keys() & new.keys()}
    # A changed discriminator can hide a group that H7 reads.
    rules = load_reads()
    missing_types = {key.partition("|")[0] for key in old.keys() - new.keys()
                     if any(is_read(path, read_paths(rules, key)) for path in path_types(old[key]))}
    missing_types.add("?")
    broken = {"system", "result", "stream_event|event=", "stream_event|event=|nested"}
    broken.update(key for key in new.keys() - old.keys() if key.partition("|")[0] in missing_types)
    requests = {part for key in old if key.startswith("control_request|")
                for part in key.split("|") if part.startswith("request=")}
    broken.update(key for key in new if key.startswith("control_request|")
                  and requests.isdisjoint(key.split("|")))
    return compare(baseline, new, breaking_keys=broken, rules=rules)


def report(changes):
    levels = set()
    for severity, change in changes:
        print(f"{severity}: {change}")
        levels.add(severity)
    if not levels:
        print("no changes")
    return 2 if "inconclusive" in levels else int("breaking" in levels)


def record(args):
    if os.environ.get("CI") or os.environ.get("GITHUB_ACTIONS"):
        raise RecordError("record refuses to run with CI or GITHUB_ACTIONS set")
    if sys.stdin is None or not sys.stdin.isatty():
        raise RecordError("record requires a TTY on stdin")
    scenarios = load_scenarios()
    if args.scenario is not None:
        if not set(args.scenario) <= scenarios.keys():
            raise RecordError("unknown scenario")
        scenarios = {name: scenarios[name] for name in args.scenario}
    prompt = "This runs the real claude with your login (about 16 small haiku calls). Go? [y/N]"
    if input(prompt + " ").strip().lower() not in ("y", "yes"):
        print("record cancelled")
        return 2

    server = server_command(args.server)
    program = args.claude or shutil.which("claude")
    if not program:
        raise RecordError("claude not found. Pass --claude PATH")
    claude = command(program)
    old = json.loads((FIXTURES / "shape.json").read_text(encoding="utf-8"))
    OUT.mkdir(mode=0o700, parents=True, exist_ok=True)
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
            with raw.with_suffix(".stderr").open("ab") as log:
                clean = sanitize(lines, scratch, server, aliases, log)
        with target.open("w", encoding="utf-8", newline="\n") as out:
            for line in clean:
                print(json.dumps(line), file=out)
        files.append(target)
        issues.extend(("inconclusive", f"{name}: {problem}") for problem in problems)
        if scenario.get("steer") is not None:
            issues.append(("steer", f"{name}: {steer_story(lines)}"))
        # The others are not what STEER_SINCE stands on: only their story.
        if scenario.get("steer") is not None and scenario.get("steer_at", "request") == "request":
            what = ("two results, the follow-up's naming the steered line's word"
                    if scenario.get("stop") else "one result that answers the steered line")
            if steer_proven(lines, scenario):
                issues.append(("steer", f"{name}: proven ({what})"))
            elif steer_since() is None:
                issues.append(("steer", f"{name}: not proven ({what})"))
            else:
                # H7 steers this version and later: not proven is drift.
                issues.append(("breaking", f"steer: {name}: not proven, but H7 steers this CLI; "
                               "set STEER_SINCE to None or record a new fixture"))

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
    rec.add_argument("--scenario", metavar="NAME", action="append")
    rec.add_argument("--claude", type=Path, metavar="PATH")
    rec.add_argument("--server", type=Path, metavar="PATH")
    args = parser.parse_args(argv)
    if args.command == "record":
        try:
            return record(args)
        except (EOFError, KeyboardInterrupt):
            print("record cancelled", file=sys.stderr)
        except RecordError as e:
            print(f"inconclusive: {e}", file=sys.stderr)
        except (futures.TimeoutError, subprocess.TimeoutExpired):
            print("inconclusive: child process timed out", file=sys.stderr)
        except subprocess.CalledProcessError as e:
            print(f"inconclusive: scrub exited with status {e.returncode}", file=sys.stderr)
        except (OSError, ValueError, KeyError, RuntimeError, subprocess.SubprocessError) as e:
            # Exceptions may contain absolute paths, command arguments or raw data.
            print(f"inconclusive: recording failed ({type(e).__name__})", file=sys.stderr)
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
