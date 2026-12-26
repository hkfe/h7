"""Offline tests of the stream-json fingerprint, fixture shape and recorder."""

import io
import json
import os
import subprocess
import tempfile
import time
import unittest
from contextlib import nullcontext, redirect_stderr, redirect_stdout
from pathlib import Path, PureWindowsPath
from unittest import mock

import drift

FIXTURES = Path(__file__).resolve().parents[2] / "server/h7-claude/tests/fixtures"


def run_drift(*args):
    with redirect_stdout(io.StringIO()) as output:
        status = drift.main([str(arg) for arg in args])
    return status, output.getvalue()


class FingerprintTest(unittest.TestCase):
    def test_typed_paths_are_a_union_per_key(self):
        shape = drift.fingerprint([
            {"type": "assistant", "message": {"content": [{"type": "text", "text": "hi"}]}},
            {"type": "assistant", "message": {"content": [{"type": "text", "text": None}]},
             "extra": [1, 2.5, True, []]},
        ])
        self.assertEqual(shape, {"assistant|block=text": [
            "extra:array", "extra[]:array", "extra[]:boolean", "extra[]:number",
            "message.content:array", "message.content[].text:null",
            "message.content[].text:string", "message.content[].type:string",
            "message.content[]:object", "message:object", "type:string",
        ]})

    def test_line_keys(self):
        text = {"type": "text"}
        tool = {"type": "tool_use"}
        shape = drift.fingerprint([
            {"type": "system", "subtype": "init"},
            {"type": "stream_event", "event": {"type": "message_delta"}},
            {"type": "control_request", "request": {"subtype": "can_use_tool"}},
            {"type": "user", "message": {"content": "local output"}},
            {"type": "assistant", "message": {"content": [tool, text, tool]}},
            {"type": "assistant", "message": {"content": [text, tool]}},
        ])
        self.assertEqual(list(shape), [
            "assistant|block=text|block=tool_use", "control_request|request=can_use_tool",
            "stream_event|event=message_delta", "system|subtype=init", "user",
        ])

    def test_file_order_and_repetition_do_not_change_output(self):
        with tempfile.TemporaryDirectory() as tmp:
            a, b = Path(tmp) / "log[1].jsonl", Path(tmp) / "log1.jsonl"
            a.write_text('{"type":"result","is_error":false}\n', encoding="utf-8")
            b.write_text('\n{"type":"assistant"}\n{"type":"result","result":"ok"}', encoding="utf-8")
            status, out = run_drift("fingerprint", b, a, a)
            self.assertEqual(status, 0)
            expected = {
                "assistant": ["type:string"],
                "result": ["is_error:boolean", "result:string", "type:string"],
            }
            self.assertEqual(out, json.dumps(expected, sort_keys=True, indent=2) + "\n")
            target = Path(tmp) / "shape.json"
            self.assertEqual(run_drift("fingerprint", a, b, "--out", target), (0, ""))
            self.assertEqual(target.read_text(encoding="utf-8"), out)

    def test_fixture_shape_is_current(self):
        status, out = run_drift("fingerprint", FIXTURES / "*.jsonl")
        self.assertEqual(status, 0)
        self.assertEqual(out, (FIXTURES / "shape.json").read_text(encoding="utf-8"),
                         "regenerate shape.json as in devtools/drift/README.md")


class CompareTest(unittest.TestCase):
    def compare_files(self, old, new):
        with tempfile.TemporaryDirectory() as tmp:
            a, b = Path(tmp) / "old.json", Path(tmp) / "new.json"
            a.write_text(json.dumps(drift.fingerprint(old)), encoding="utf-8")
            b.write_text(json.dumps(drift.fingerprint(new)), encoding="utf-8")
            return run_drift("compare", a, b)

    def test_missing_and_retyped_reads_break(self):
        old = [{"type": "system", "subtype": "init", "model": "m", "tools": ["Read"]}]
        new = [{"type": "system", "subtype": "init", "tools": [1]}]
        status, report = self.compare_files(old, new)
        self.assertEqual(status, 1)
        self.assertIn("breaking: system|subtype=init model: string -> missing", report)
        self.assertIn("breaking: system|subtype=init tools[]: string -> number", report)

    def test_additions_and_unused_fields_do_not_break(self):
        # status is read on task_notification, not on status.
        old = [{"type": "system", "subtype": "status", "status": "idle"}]
        new = [{"type": "system", "subtype": "status", "extra": 1}, {"type": "other"}]
        status, report = self.compare_files(old, new)
        self.assertEqual(status, 0)
        self.assertIn("new: other", report)
        self.assertIn("new: system|subtype=status extra:number", report)
        self.assertIn("cosmetic: system|subtype=status status: string -> missing", report)

    def test_dropping_a_key_with_reads_breaks(self):
        old = [{"type": "stream_event", "event": {"type": "message_delta"}}]
        self.assertEqual(self.compare_files(old, [])[0], 1)
        self.assertEqual(self.compare_files([{"type": "unknown"}], [])[0], 0)

    def test_losing_a_window_reset_breaks(self):
        def event(windows):
            return [{"type": "rate_limit_event", "rate_limit_info": {"unifiedWindows": windows}}]
        old = event({"five_hour": {"resetsAt": 1, "status": "rejected"},
                     "seven_day": {"resetsAt": 2, "status": "allowed"}})
        new = event({"five_hour": {"status": "rejected"},
                     "seven_day": {"resetsAt": "2", "status": "allowed"}})
        status, report = self.compare_files(old, new)
        self.assertEqual(status, 1)
        key = "breaking: rate_limit_event rate_limit_info.unifiedWindows"
        self.assertIn(f"{key}.five_hour.resetsAt: number -> missing", report)
        self.assertIn(f"{key}.seven_day.resetsAt: number -> string", report)

    def test_any_window_reset_is_read(self):
        def event(reset):
            window = {"resetsAt": reset, "status": "allowed"}
            return [{"type": "rate_limit_event",
                     "rate_limit_info": {"unifiedWindows": {"seven_day_opus": window}}}]
        status, report = self.compare_files(event(1), event("1"))
        self.assertEqual(status, 1)
        self.assertIn("breaking: rate_limit_event rate_limit_info.unifiedWindows"
                      ".seven_day_opus.resetsAt: number -> string", report)

    def test_a_dotted_window_name_is_one_part(self):
        def event(reset):
            window = {"resetsAt": reset, "status": "allowed"}
            return [{"type": "rate_limit_event",
                     "rate_limit_info": {"unifiedWindows": {"seven_day_opus_4.6": window}}}]
        status, report = self.compare_files(event(1), event("1"))
        self.assertEqual(status, 1)
        self.assertIn("breaking: rate_limit_event rate_limit_info.unifiedWindows"
                      ".seven_day_opus_4\\.6.resetsAt: number -> string", report)

    def test_a_backslash_in_a_window_name_cannot_fake_a_dot(self):
        # `tier\` with a reset, then without one next to a key `tier.resetsAt`.
        def event(windows):
            return [{"type": "rate_limit_event", "rate_limit_info": {"unifiedWindows": windows}}]
        old = event({"tier\\": {"resetsAt": 1}})
        new = event({"tier\\": {"status": "allowed"}, "tier.resetsAt": 1})
        status, report = self.compare_files(old, new)
        self.assertEqual(status, 1)
        self.assertIn("breaking: rate_limit_event rate_limit_info.unifiedWindows"
                      ".tier\\\\.resetsAt: number -> missing", report)
        self.assertEqual(drift.split_path("a.tier\\\\.resetsAt"), ["a", "tier\\\\", "resetsAt"])
        self.assertEqual(drift.split_path("a.tier\\.resetsAt"), ["a", "tier\\.resetsAt"])

    def test_brackets_in_a_window_name_are_not_an_array(self):
        # A recording that lost the window `tier[]` warns.
        def event(windows):
            return [{"type": "rate_limit_event", "rate_limit_info": {"unifiedWindows": windows}}]
        old = drift.fingerprint(event({"tier[]": {"resetsAt": 1}, "five_hour": {"resetsAt": 1}}))
        new = event({"five_hour": {"resetsAt": 1}})
        changes = list(drift.recording_changes(old, new, denied=False))
        self.assertIn(("breaking", "rate_limit_event rate_limit_info.unifiedWindows"
                       ".tier\\[\\].resetsAt: number -> missing"), changes)

    def test_a_wildcard_matches_a_key_but_not_an_array(self):
        read = {"rate_limit_info.unifiedWindows.*.resetsAt"}
        # `tier` holding an array of windows: the parser ignores it.
        self.assertFalse(drift.is_read("rate_limit_info.unifiedWindows.tier[].resetsAt", read))
        # A window named `tier[]`, and one named `tier\` holding an array.
        self.assertTrue(drift.is_read("rate_limit_info.unifiedWindows.tier\\[\\].resetsAt", read))
        self.assertFalse(drift.is_read("rate_limit_info.unifiedWindows.tier\\\\[].resetsAt", read))

    def test_losing_an_overage_reset_breaks(self):
        def event(info):
            return [{"type": "rate_limit_event", "rate_limit_info": info}]
        window = {"resetsAt": 1, "status": "allowed"}
        old = event({"overageResetsAt": 3,
                     "unifiedWindows": {"seven_day_overage_included": window}})
        new = event({"unifiedWindows": {"seven_day_overage_included": {"resetsAt": 1}}})
        status, report = self.compare_files(old, new)
        self.assertEqual(status, 1)
        self.assertIn("breaking: rate_limit_event rate_limit_info.overageResetsAt: "
                      "number -> missing", report)
        self.assertIn("breaking: rate_limit_event rate_limit_info.unifiedWindows"
                      ".seven_day_overage_included.status: string -> missing", report)

    def test_mixed_assistant_blocks_use_both_sets_of_reads(self):
        key = "assistant|block=text|block=tool_use"
        old = {key: ["message.content[].text:string", "message.content[].name:string",
                     "message.content[].input.command:string"]}
        changes = list(drift.compare(old, {key: []}))
        self.assertEqual([level for level, _ in changes], ["cosmetic", "breaking", "breaking"])

    def test_user_text_is_read_only_on_its_own(self):
        text = {"type": "text", "text": "output"}
        tool = {"type": "tool_result", "content": "done"}
        for rest, status in [([], 1), ([tool], 0)]:
            old = [{"type": "user", "message": {"content": [text, *rest]}}]
            new = [{"type": "user", "message": {"content": [{"type": "text"}, *rest]}}]
            self.assertEqual(self.compare_files(old, new)[0], status)

    def test_repeated_user_text_blocks_are_their_own_group(self):
        text = {"type": "text", "text": "output"}
        one = drift.line_key({"type": "user", "message": {"content": [text]}})
        two = drift.line_key({"type": "user", "message": {"content": [text, text]}})
        self.assertNotEqual(one, two)
        # Text in many blocks is not read: losing it breaks nothing.
        old = [{"type": "user", "message": {"content": [text, text]}}]
        new = [{"type": "user", "message": {"content": [{"type": "text"}, {"type": "text"}]}}]
        self.assertEqual(self.compare_files(old, new)[0], 0)

    def test_questions_are_read_only_from_ask_user_question(self):
        def ask(tool, input):
            return {"type": "control_request", "request_id": "r",
                    "request": {"subtype": "can_use_tool", "tool_name": tool, "input": input}}
        asked = {"questions": [{"question": "q?"}]}
        self.assertEqual(self.compare_files([ask("AskUserQuestion", asked)], [ask("AskUserQuestion", {"questions": [{}]})])[0], 1)
        self.assertEqual(self.compare_files([ask("Other", asked)], [ask("Other", {"questions": [{}]})])[0], 0)

    def test_a_subagent_s_stream_events_are_their_own_group(self):
        start = {"type": "message_start", "message": {"id": "m"}}
        main = {"type": "stream_event", "event": start}
        nested = {"type": "stream_event", "parent_tool_use_id": "t", "event": start}
        self.assertNotEqual(drift.line_key(main), drift.line_key(nested))
        lost = {"type": "stream_event", "parent_tool_use_id": "t", "event": {"type": "message_start", "message": {}}}
        old = drift.fingerprint([main, nested])
        new = drift.fingerprint([main, lost])
        self.assertNotEqual(old, new)

    def test_model_names_can_change_but_context_window_is_read(self):
        old = [{"type": "result", "modelUsage": {"a": {"contextWindow": 100}}}]
        new = [{"type": "result", "modelUsage": {"b": {"contextWindow": 200}}}]
        self.assertEqual(self.compare_files(old, new), (0, "no changes\n"))
        new[0]["modelUsage"]["b"].clear()
        status, report = self.compare_files(old, new)
        self.assertEqual(status, 1)
        self.assertIn("breaking: result modelUsage.*.contextWindow", report)

    def test_recording_checks_reads_in_the_groups_sampled(self):
        baseline = json.loads((FIXTURES / "shape.json").read_text(encoding="utf-8"))
        lines = list(drift.read_lines([FIXTURES / "approval_allow.jsonl"]))
        init = lines[0]
        init["mcp_servers"] = []

        def breaking():
            return [change for level, change in drift.recording_changes(baseline, lines, denied=False)
                    if level == "breaking"]

        # No subagents, failed tools or MCP servers in this sample.
        self.assertEqual(breaking(), [])
        del init["model"]
        init["tools"] = [42]
        init["mcp_servers"] = [{}]
        self.assertEqual(breaking(), [
            "system|subtype=init mcp_servers[].name: string -> missing",
            "system|subtype=init model: string -> missing",
            "system|subtype=init tools[]: string -> number",
        ])

    def test_recording_detects_changed_discriminators(self):
        message = {"content": [{"type": "text", "text": "hello"}]}
        assistant = {"type": "assistant", "message": message}
        init = {"type": "system", "subtype": "init", "model": "m"}
        start = {"type": "stream_event", "event": {"type": "message_start"}}
        for before, after in [
            (assistant, {"message": message}),
            (assistant, {"type": "assistant", "message": {"content": [{"text": "hello"}]}}),
            (assistant, {"type": "assistant", "message": {"content": [{"type": "renamed"}]}}),
            (init, {"subtype": "init", "model": "m"}),
            (init, {"type": "system", "subtype": "renamed", "model": "m"}),
            (start, {"type": "stream_event", "event": {"type": "renamed"}}),
        ]:
            with self.subTest(after=after):
                old = drift.fingerprint([before])
                changes = list(drift.recording_changes(old, [after], denied=False))
                self.assertIn(("breaking", drift.line_key(after)), changes)

    def test_recording_distinguishes_additions_from_replacements(self):
        init = {"type": "system", "subtype": "init", "model": "m"}
        old = drift.fingerprint([init, {"type": "other", "subtype": "old"}])
        lines = [init, {"type": "system", "subtype": "added"},
                 {"type": "other", "subtype": "new"}, {"type": "brand_new"}]
        self.assertEqual(list(drift.recording_changes(old, lines, denied=False)), [
            ("new", "brand_new"), ("new", "other|subtype=new"), ("new", "system|subtype=added"),
        ])


FAKE_START = """
import json
import sys
from pathlib import Path

if sys.argv[1:] == ["--version"]:
    print("2.1.999 (Claude Code)")
    sys.exit(0)

assert sys.argv[1:-1] == [
    "-p", "--input-format", "stream-json", "--output-format", "stream-json",
    "--verbose", "--include-partial-messages", "--permission-prompt-tool", "stdio",
    "--model", "haiku", "--max-turns", "3", "--settings", '{"disableAllHooks":true}',
    "--no-session-persistence", "--tools",
]
user = json.loads(input())
assert user["type"] == user["message"]["role"] == "user" and user["message"]["content"]
"""

FAKE_CLAUDE = FAKE_START + """
tool = sys.argv[-1] or "Unlisted"
cwd = Path.cwd()
if tool == "Read":
    assert (cwd / "probe.txt").read_text(encoding="utf-8")
    data = {"file_path": str(cwd / "probe.txt")}
elif tool == "Write":
    data = {"file_path": str(cwd / "written.txt"), "content": "ok"}
elif tool == "AskUserQuestion":
    data = {"questions": [{"header": "Color", "question": "Which?", "multiSelect": False,
                           "options": [{"label": label, "description": label} for label in ["Red", "Blue"]]}]}
else:
    data = {"command": "echo test"}

rid = "abcd1234-1234-4567-8123-123456789abc"
sid = "1234abcd-1234-4567-8123-123456789abc"
print(json.dumps({"type": "control_request", "request_id": rid,
                  "request": {"subtype": "can_use_tool", "tool_name": tool,
                              "tool_use_id": "t1", "input": data}}), flush=True)
reply = json.loads(input())
print(json.dumps({"type": "result", "subtype": "success", "is_error": False,
                  "result": "ok", "total_cost_usd": 0.1, "duration_ms": 3, "usage": {},
                  "modelUsage": {"haiku": {"contextWindow": 100}},
                  "cwd": str(cwd), "nested": [sid, "again " + rid, sid, None, True, 2, 1.5],
                  "reply": reply}), flush=True)
# A later message (the stop scenario's follow-up) gets a plain reply.
for line in sys.stdin:
    if json.loads(line)["type"] == "user":
        print(json.dumps({"type": "result", "subtype": "success", "is_error": False,
                          "result": "ok", "usage": {}}), flush=True)
"""

FAKE_SERVER = """
import json
import sys
from pathlib import Path

assert sys.argv[1:3] == ["scrub", "--json"]
assert sys.argv[3::2] == ["--name"] * 3
data = json.load(sys.stdin)
Path(__file__).with_suffix(".used").write_text(json.dumps(sys.argv[4::2]), encoding="utf-8")
print(json.dumps(data))
"""


class RecorderCase(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        root = Path(tmp.name)
        self.claude = root / "fake-claude.py"
        self.server = root / "fake-server.py"
        self.claude.write_text(FAKE_CLAUDE, encoding="utf-8")
        self.server.write_text(FAKE_SERVER, encoding="utf-8")
        self.out = root / "out" / "2.1.999"
        for patch in (mock.patch.dict(os.environ, H7_HOME=str(root / "home")),
                      mock.patch.object(drift, "OUT", self.out.parent),
                      mock.patch.object(drift, "STEER_QUIET", 0.3),
                      mock.patch.object(drift, "STEER_PAUSE", 0.3),
                      mock.patch.object(drift, "SETTLE_QUIET", 0.5)):
            patch.start()
            self.addCleanup(patch.stop)
        os.environ.pop("CI", None)
        os.environ.pop("GITHUB_ACTIONS", None)

    def record(self, name="plain_reply", answer="yes", tty=True):
        selection = ["--scenario", name] if name else []
        with mock.patch("sys.stdin.isatty", return_value=tty), redirect_stderr(io.StringIO()) as err:
            with mock.patch("builtins.input", return_value=answer) as self.prompt:
                status, out = run_drift("record", *selection, "--claude", self.claude,
                                        "--server", self.server)
        return status, out + err.getvalue()


class RecordTest(RecorderCase):
    @mock.patch("subprocess.Popen")
    def test_refuses_in_ci_before_prompt(self, launch):
        for key in ("CI", "GITHUB_ACTIONS"):
            with self.subTest(key=key), mock.patch.dict(os.environ, {key: "false"}):
                status, report = self.record()
                self.assertEqual(status, 2)
                self.assertIn(key, report)
                self.prompt.assert_not_called()
                launch.assert_not_called()

    def test_empty_ci_variables_are_ignored(self):
        with mock.patch.dict(os.environ, CI="", GITHUB_ACTIONS=""):
            self.assertEqual(self.record("read_file")[0], 0)

    @mock.patch("subprocess.Popen")
    def test_requires_a_terminal(self, launch):
        status, report = self.record(tty=False)
        self.assertEqual(status, 2)
        self.assertRegex(report.lower(), "tty|terminal")
        self.prompt.assert_not_called()
        launch.assert_not_called()

    @mock.patch("subprocess.Popen")
    def test_consent_defaults_to_no(self, launch):
        for answer in ["", "N", "no", "ok", "yes please"]:
            with self.subTest(answer=answer):
                self.assertEqual(self.record(answer=answer)[0], 2)
                self.assertEqual(self.prompt.call_args.args[0].strip(),
                                 "This runs the real claude with your login (about 16 small haiku calls). Go? [y/N]")
                launch.assert_not_called()

    def test_scenario_names_are_new(self):
        names = set(drift.load_scenarios())
        self.assertTrue({"plain_reply", "read_file", "write_file", "deny_bash", "first_option"} <= names)
        self.assertFalse(names & {path.stem for path in FIXTURES.iterdir()})

    @mock.patch("subprocess.Popen")
    def test_missing_server_refuses_before_launch(self, launch):
        with mock.patch.object(drift, "ROOT", self.out.parent), mock.patch("sys.stdin.isatty", return_value=True):
            with mock.patch("builtins.input", return_value="y"), redirect_stderr(io.StringIO()) as err:
                status, _ = run_drift("record", "--claude", self.claude)
        self.assertEqual(status, 2)
        self.assertIn("cargo build -p h7-server", err.getvalue())
        launch.assert_not_called()

    def test_new_request_subtype_gets_an_error_and_breaks(self):
        self.claude.write_text(FAKE_CLAUDE.replace('"can_use_tool"', '"new_request"'), encoding="utf-8")
        status, report = self.record()
        self.assertEqual(status, 1, report)
        self.assertIn("breaking: control_request|request=new_request", report)
        line, result = drift.read_lines([self.out / "plain_reply.raw.jsonl"])
        reply = result["reply"]["response"]
        self.assertEqual(reply["subtype"], "error")
        self.assertEqual(reply["request_id"], line["request_id"])
        self.assertIn("new_request", reply["error"])

    def test_request_ids_are_strings_on_both_reply_paths(self):
        for subtype in ("can_use_tool", "unknown"):
            for fields in ({}, {"request_id": None}, {"request_id": 42}, {"request_id": "id"}):
                with self.subTest(subtype=subtype, fields=fields):
                    line = {"request": {"subtype": subtype, "tool_name": "Bash"}, **fields}
                    reply = drift.control_response(line, {"Bash": "deny"}, self.out, [])
                    expected = "id" if fields.get("request_id") == "id" else ""
                    self.assertEqual(reply["response"]["request_id"], expected)

    def test_failed_result_ends_a_multi_turn_scenario(self):
        scenario = {"messages": ["first", "second"], "tools": {}}
        for result in [{"subtype": "error_max_turns", "is_error": False},
                       {"subtype": "success", "is_error": True}, {"is_error": False}]:
            with self.subTest(result=result), mock.patch.object(
                    drift, "load_scenarios", return_value={"plain_reply": scenario}):
                self.claude.write_text(FAKE_START + f"""
print(json.dumps(dict({result!r}, type="result")), flush=True)
Path(__file__).with_suffix(".next").write_text(sys.stdin.readline(), encoding="utf-8")
""", encoding="utf-8")
                status, report = self.record()
                self.assertEqual(status, 2, report)
                self.assertIn("error result", report)
                self.assertEqual(self.claude.with_suffix(".next").read_text(encoding="utf-8"), "")

    def test_success_without_permission_request_is_inconclusive(self):
        self.claude.write_text(FAKE_START + """
print(json.dumps({"type": "result", "subtype": "success", "is_error": False}))
""", encoding="utf-8")
        status, report = self.record("deny_bash")
        self.assertEqual(status, 2, report)
        self.assertIn("missing can_use_tool for Bash", report)

    def test_request_after_final_result_does_not_count(self):
        self.claude.write_text(FAKE_START + """
print(json.dumps({"type": "result", "subtype": "success"}), flush=True)
assert not sys.stdin.read()
print(json.dumps({"type": "control_request", "request_id": "r",
                  "request": {"subtype": "can_use_tool", "tool_name": "Bash"}}))
""", encoding="utf-8")
        status, report = self.record("deny_bash")
        self.assertEqual(status, 2, report)
        self.assertIn("missing can_use_tool for Bash", report)

    def test_each_tool_requires_its_own_can_use_tool(self):
        scenario = {"messages": ["try both"], "tools": {"Read": "allow", "Bash": "deny"}}
        self.claude.write_text(FAKE_START + """
for subtype, tool in [("can_use_tool", "Read"), ("other", "Bash")]:
    print(json.dumps({"type": "control_request", "request_id": "r",
                      "request": {"subtype": subtype, "tool_name": tool,
                                  "input": {"file_path": "probe.txt"}}}), flush=True)
    input()
print(json.dumps({"type": "result", "subtype": "success"}))
""", encoding="utf-8")
        with mock.patch.object(drift, "load_scenarios", return_value={"plain_reply": scenario}):
            status, report = self.record()
        self.assertEqual(status, 2, report)
        self.assertIn("missing can_use_tool for Bash", report)
        self.assertNotIn("missing can_use_tool for Read", report)

    # The steered line goes in while the turn waits on its first tool
    # request: before H7's answer, so the turn is still running. The
    # answer waits until the CLI has been quiet a moment.
    STEERED = FAKE_START + """
import time
print(json.dumps({"type": "control_request", "request_id": "r",
                  "request": {"subtype": "can_use_tool", "tool_name": "Bash",
                              "input": {"command": "echo one"}}}), flush=True)
steered = json.loads(input())
print(json.dumps({"type": "system", "subtype": "steered"}), flush=True)
spoke = time.monotonic()
reply = json.loads(input())
assert time.monotonic() - spoke >= 0.2, "answered before the CLI was quiet"
assert steered["type"] == "user" and reply["type"] == "control_response"
text = "done, " + steered["message"]["content"].split()[-1].strip(".")
for _ in range(RESULTS):
    print(json.dumps({"type": "result", "subtype": "success", "is_error": False,
                      "result": text, "usage": {}}), flush=True)
"""

    def steer_record(self, results):
        scenario = {"messages": ["run it"], "tools": {"Bash": "allow"},
                    "steer": "Also end with the word pineapple."}
        self.claude.write_text(self.STEERED.replace("RESULTS", str(results)), encoding="utf-8")
        with mock.patch.object(drift, "load_scenarios", return_value={"steer_mid_turn": scenario}):
            return self.record("steer_mid_turn")

    def test_a_steered_line_answered_in_the_same_turn_proves_steering(self):
        status, report = self.steer_record(1)
        self.assertIn("steer: steer_mid_turn: proven", report)
        self.assertNotIn("inconclusive", report)
        self.assertNotIn("exited with status", report)

    # Steered, then No and Esc: denied, then stopped. The stopped turn's
    # end and the follow-up's prove the steered line starts no turn of its
    # own; the follow-up's reply naming the word proves it was kept.
    STOPPED = STEERED.split("assert steered")[0] + """
stop = json.loads(input())
assert reply["response"]["response"]["behavior"] == "deny"
assert stop["type"] == "control_request" and stop["request"]["subtype"] == "interrupt"
for _ in range(RESULTS):
    print(json.dumps({"type": "result", "subtype": "error_during_execution", "is_error": True,
                      "usage": {}}), flush=True)
follow = json.loads(input())
assert follow["type"] == "user" and follow["message"]["content"] == "which word?"
print(json.dumps({"type": "result", "subtype": "success", "is_error": False,
                  "result": "WORD", "usage": {}}), flush=True)
"""

    def stop_record(self, results, word="pineapple"):
        scenario = {"messages": ["run it", "which word?"], "tools": {"Bash": "deny"},
                    "steer": "Also end with the word pineapple.", "stop": True}
        fake = self.STOPPED.replace("RESULTS", str(results)).replace("WORD", word)
        self.claude.write_text(fake, encoding="utf-8")
        with mock.patch.object(drift, "load_scenarios", return_value={"steer_then_stop": scenario}):
            return self.record("steer_then_stop")

    def test_a_steered_turn_denied_and_stopped_must_end_once(self):
        _, report = self.stop_record(1)
        self.assertIn("steer: steer_then_stop: proven", report)
        self.assertNotIn("inconclusive", report)
        _, report = self.stop_record(2)
        self.assertIn("steer: steer_then_stop: not proven", report)

    def test_a_steered_line_lost_on_the_stop_proves_nothing(self):
        _, report = self.stop_record(1, word="no idea")
        self.assertIn("steer: steer_then_stop: not proven", report)

    # A CLI that answers the steered line in a turn of its own only while
    # stdin stays open: the recorder keeps it open after the last result,
    # as H7 does, so that turn is counted.
    LATE = STEERED.replace("RESULTS", "1") + """
import threading
rest = threading.Thread(target=sys.stdin.read, daemon=True)
rest.start()
rest.join(0.2)
if rest.is_alive():
    print(json.dumps({"type": "result", "subtype": "success", "is_error": False,
                      "result": "pineapple", "usage": {}}), flush=True)
    rest.join()
"""

    def test_a_turn_for_the_steered_line_after_the_last_result_is_counted(self):
        self.claude.write_text(self.LATE, encoding="utf-8")
        scenario = {"messages": ["run it"], "tools": {"Bash": "allow"},
                    "steer": "Also end with the word pineapple."}
        with mock.patch.object(drift, "load_scenarios", return_value={"steer_mid_turn": scenario}):
            _, report = self.record("steer_mid_turn")
        self.assertIn("steer: steer_mid_turn: not proven", report)
        self.assertNotIn("inconclusive", report)

    def test_a_steered_line_answered_as_a_turn_of_its_own_proves_nothing(self):
        _, report = self.steer_record(2)
        self.assertIn("steer: steer_mid_turn: not proven", report)

    def test_not_proven_is_drift_once_h7_steers(self):
        with mock.patch.object(drift, "steer_since", return_value="2.1.353"):
            status, report = self.steer_record(2)
            self.assertEqual(status, 1)
            self.assertIn("breaking: steer: steer_mid_turn: not proven", report)
            status, report = self.steer_record(1)
            self.assertIn("steer: steer_mid_turn: proven", report)
        with mock.patch.object(drift, "steer_since", return_value=None):
            status, report = self.steer_record(2)
            self.assertNotIn("breaking: steer", report)

    def test_steer_since_reads_steer_rs(self):
        text = drift.STEER_RS.read_text(encoding="utf-8")
        self.assertIn("pub const STEER_SINCE", text)
        if "STEER_SINCE: Option<&str> = None;" in text:
            self.assertIsNone(drift.steer_since())
        else:
            self.assertIsNotNone(drift.steer_since())
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "steer.rs"
            path.write_text('pub const STEER_SINCE: Option<&str> = Some("2.1.353");\n', encoding="utf-8")
            with mock.patch.object(drift, "STEER_RS", path):
                self.assertEqual(drift.steer_since(), "2.1.353")

    def test_a_steer_scenario_needs_the_marker_word(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "scenarios.toml"
            path.write_text('[steer_x]\nmessages = ["go"]\nsteer = "no marker"\n', encoding="utf-8")
            with mock.patch.object(drift, "SCENARIOS", path), self.assertRaises(drift.RecordError):
                drift.load_scenarios()

    def test_a_stop_scenario_needs_a_follow_up_without_the_word(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "scenarios.toml"
            for messages in ('["go"]', '["go", "say pineapple"]'):
                path.write_text(f'[steer_x]\nmessages = {messages}\n'
                                'steer = "say pineapple"\nstop = true\n', encoding="utf-8")
                with mock.patch.object(drift, "SCENARIOS", path), self.assertRaises(drift.RecordError):
                    drift.load_scenarios()

    def at_record(self, fake, **scenario):
        scenario = {"messages": ["run it"], "tools": {}, "steer": "Say pineapple.", **scenario}
        self.claude.write_text(FAKE_START + fake, encoding="utf-8")
        with mock.patch.object(drift, "load_scenarios", return_value={"steer_at": scenario}):
            return self.record("steer_at")

    # The tool was allowed: the line comes a moment later, then the stop.
    RUNNING = """
import time
print(json.dumps({"type": "control_request", "request_id": "r",
                  "request": {"subtype": "can_use_tool", "tool_name": "Bash",
                              "input": {"command": "sleep 6"}}}), flush=True)
assert json.loads(input())["type"] == "control_response"
allowed = time.monotonic()
line = json.loads(input())
assert time.monotonic() - allowed >= 0.2, "steered at once"
assert line["type"] == "user" and line["uuid"]
"""

    def test_a_line_goes_in_while_the_tool_runs(self):
        status, report = self.at_record(self.RUNNING + """
print(json.dumps({"type": "result", "subtype": "success", "is_error": False,
                  "result": "Pineapple", "queued_turn_count": 0}), flush=True)
""", tools={"Bash": "allow"}, steer_at="running")
        self.assertIn("steer: steer_at: end(success, waiting=0, word)", report)
        self.assertNotIn("inconclusive", report)
        self.assertNotIn("proven", report)

    def test_a_line_in_a_running_tool_is_followed_by_the_stop(self):
        status, report = self.at_record(self.RUNNING + """
stop = json.loads(input())
assert stop["request"]["subtype"] == "interrupt"
print(json.dumps({"type": "control_response", "response": {"request_id": "drift-stop"}}))
print(json.dumps({"type": "result", "subtype": "error_during_execution", "is_error": True,
                  "queued_turn_count": 1}), flush=True)
assert json.loads(input())["message"]["content"] == "which word?"
print(json.dumps({"type": "result", "subtype": "success", "is_error": False,
                  "result": "pineapple", "queued_turn_count": 0}), flush=True)
""", messages=["run it", "which word?"], tools={"Bash": "allow"}, steer_at="running", stop=True)
        self.assertIn("steer: steer_at: stop answered > end(error_during_execution, waiting=1) > "
                      "end(success, waiting=0, word)", report)
        self.assertNotIn("inconclusive", report)

    def test_a_line_goes_in_as_the_reply_starts(self):
        status, report = self.at_record("""
print(json.dumps({"type": "stream_event", "parent_tool_use_id": None,
                  "event": {"type": "content_block_delta",
                            "delta": {"type": "text_delta", "text": "Once"}}}), flush=True)
line = json.loads(input())
for state in ("queued", "started"):
    print(json.dumps({"type": "command_lifecycle", "command_uuid": line["uuid"], "state": state}))
for waiting, text in ((1, "Once"), (0, "pineapple")):
    print(json.dumps({"type": "result", "subtype": "success", "is_error": False,
                      "result": text, "queued_turn_count": waiting}), flush=True)
""", steer_at="replying")
        self.assertIn("message 1 queued > message 1 started > end(success, waiting=1) > "
                      "end(success, waiting=0, word)", report)
        self.assertNotIn("inconclusive", report)

    def test_a_reply_that_never_starts_is_inconclusive(self):
        status, report = self.at_record("""
print(json.dumps({"type": "result", "subtype": "success", "is_error": False}), flush=True)
""", steer_at="replying")
        self.assertIn("nothing to steer during (replying)", report)

    def test_the_steer_scenario_is_listed(self):
        steer = drift.load_scenarios()["steer_mid_turn"]["steer"]
        self.assertIn(drift.STEER_MARKER, steer.lower())

    def test_keeps_child_stderr_and_tool_names_off_the_console(self):
        self.claude.write_text('import sys\nprint("private CLI", file=sys.stderr)\n' + FAKE_START + """
for tool in ("sensitive_one", "sensitive_two"):
    print(json.dumps({"type": "control_request", "request_id": "r",
                      "request": {"subtype": "can_use_tool", "tool_name": tool}}), flush=True)
    assert json.loads(input())["response"]["response"]["behavior"] == "deny"
print(json.dumps({"type": "result", "subtype": "success"}))
""", encoding="utf-8")
        self.server.write_text(FAKE_SERVER + 'print("private scrub", file=sys.stderr)\n', encoding="utf-8")
        status, report = self.record()
        self.assertEqual(status, 2, report)
        self.assertIn("unexpected tool requests denied: 2", report)
        self.assertNotIn("sensitive_", report)
        self.assertNotIn("private", report)
        version = (self.out.parent / "version.raw.stderr").read_text(encoding="utf-8")
        log = (self.out / "plain_reply.raw.stderr").read_text(encoding="utf-8")
        self.assertIn("private CLI", version)
        self.assertIn("private CLI", log)
        self.assertIn("private scrub", log)

    def test_record_errors_do_not_print_absolute_paths(self):
        self.claude.write_text(FAKE_START + 'print("[]")\n', encoding="utf-8")
        for program in (self.claude, self.claude.with_suffix(".missing")):
            with self.subTest(program=program), mock.patch.object(self, "claude", program):
                status, report = self.record()
                self.assertEqual(status, 2, report)
                self.assertIn("inconclusive", report)
                self.assertNotIn(str(self.claude.parent), report)

    def test_scrub_failure_leaves_only_raw(self):
        self.out.mkdir(parents=True)
        target = self.out / "read_file.jsonl"
        target.write_text("stale", encoding="utf-8")
        self.server.write_text("raise SystemExit(1)\n", encoding="utf-8")
        status, report = self.record("read_file")
        self.assertEqual(status, 2, report)
        self.assertIn("inconclusive", report)
        self.assertNotIn(str(self.server.parent), report)
        self.assertNotIn(str(Path.home()), report)
        self.assertTrue((self.out / "read_file.raw.jsonl").is_file())
        self.assertFalse(target.exists())

    def test_only_current_scrubbed_files_affect_report(self):
        self.out.mkdir(parents=True)
        (self.out / "stale.jsonl").write_text("invalid", encoding="utf-8")
        self.server.write_text("""
import json, sys
data = json.load(sys.stdin)
data[-1]["subtype"] = "scrubbed"
print(json.dumps(data))
""", encoding="utf-8")
        status, report = self.record("read_file")
        self.assertEqual(status, 1, report)
        self.assertIn("breaking: result|subtype=scrubbed", report)
        self.assertNotIn("result|subtype=success", report)

    def test_runs_all_in_fresh_folders_and_keeps_inconclusive_status(self):
        status, report = self.record(name=None)
        self.assertEqual(status, 2, report)
        self.assertIn("inconclusive: plain_reply", report)
        self.prompt.assert_called_once()
        folders = set()
        scenarios = drift.load_scenarios()
        for name in scenarios:
            lines = drift.read_lines([self.out / (name + ".raw.jsonl")])
            result = next(line for line in lines if "cwd" in line)
            folders.add(result["cwd"])
            self.assertTrue((self.out / (name + ".jsonl")).is_file())
        self.assertEqual(len(folders), len(scenarios))
        self.assertFalse(any(Path(folder).exists() for folder in folders))

    def test_sanitize_preserves_types_and_aliases_across_lines(self):
        status, report = self.record("read_file", answer="y")
        self.assertEqual(status, 0, report)
        self.assertTrue(self.server.with_suffix(".used").exists())
        raw, result = drift.read_lines([self.out / "read_file.raw.jsonl"])
        request, clean = drift.read_lines([self.out / "read_file.jsonl"])
        self.assertTrue(Path(result["cwd"]).is_absolute())
        self.assertIn(raw["request_id"], result["nested"][1])
        self.assertEqual(request["request_id"], "uuid-1")
        self.assertEqual(clean["nested"], ["uuid-2", "again uuid-1", "uuid-2", None, True, 2, 1.5])
        self.assertIs(clean["nested"][4], True)
        self.assertEqual(clean["cwd"], "REDACTED_PATH")
        self.assertEqual(request["request"]["input"]["file_path"], str(Path("REDACTED_PATH") / "probe.txt"))
        self.assertEqual(clean["reply"]["response"]["request_id"], "uuid-1")

    def test_scrubs_login_home_and_keys_before_writing(self):
        # Like h7-server, this fake only scrubs string values.
        self.server.write_text(FAKE_SERVER.replace("print(json.dumps(data))", """
def scrub(value):
    if isinstance(value, dict):
        return {key: scrub(item) for key, item in value.items()}
    if isinstance(value, list):
        return [scrub(item) for item in value]
    return "<user>" if value in sys.argv[4::2] else value
print(json.dumps(scrub(data), sort_keys=True))
"""), encoding="utf-8")
        home = PureWindowsPath(r"D:\Profiles\Zöe.PC")
        scratch = home / "Temp" / "Work"
        uid = "abcd1234-1234-4567-8123-123456789abc"
        paths = [str(home), home.as_posix().upper(), r"d:\\PROFILES\\zöe.PC",
                 json.dumps(str(home))[1:-1], json.dumps(str(home).upper())[1:-1],
                 r"d:/Profiles\Zöe.PC"]
        lines = [{uid: [{"login-name": home.name}, {home.name: "login-name"},
                        {str(home): paths}, {str(scratch): uid}]}]
        with mock.patch.object(Path, "home", return_value=home), \
                mock.patch("getpass.getuser", return_value="login-name"):
            clean = drift.sanitize(lines, scratch, drift.command(self.server), {})
        names = json.loads(self.server.with_suffix(".used").read_text(encoding="utf-8"))
        self.assertEqual(names, ["login-name", home.name, str(home)])
        self.assertEqual(clean, [{"uuid-1": [{"<user>": "<user>"}, {"<user>": "<user>"},
                                             {"~": ["~"] * len(paths)}, {"REDACTED_PATH": "uuid-1"}]}])

    def test_field_names_skip_the_secret_check(self):
        # h7-server's secret check took Claude 2.1.353's two usage fields for
        # tokens; both became "<secret>" and the record failed on duplicates.
        self.server.write_text(FAKE_SERVER.replace("print(json.dumps(data))", """
data[0] = ["<secret>" if len(key) > 30 else key for key in data[0]]
print(json.dumps(data))
"""), encoding="utf-8")
        lines = [{"usage": {"cacheCreationEphemeral1hInputTokens": 1,
                            "cacheCreationEphemeral5mInputTokens": 2, "input_tokens": 3}}]
        clean = drift.sanitize(lines, self.out, drift.command(self.server), {})
        self.assertEqual(clean, lines)

    def test_an_auto_tool_need_not_ask(self):
        scenarios = drift.load_scenarios()
        self.assertEqual(scenarios["read_file"]["tools"], {"Read": "auto"})

    def test_field_name(self):
        names = ("login", "Zoe.PC", r"C:\Users\login")
        for key in ["input_tokens", "cacheCreationEphemeral5mInputTokens", "modelUsage", "costUSD", "type"]:
            self.assertTrue(drift.is_field_name(key, names), key)
        for key in ["login-name", "myLoginKey", "sk_ant_api03_AbCdEfGhIjKlMnOpQr", "a/b", "x" * 70,
                    "abcd1234-1234-4567-8123-123456789abc", "AKIAIOSFODNN7EXAMPLEKEYZ"]:
            self.assertFalse(drift.is_field_name(key, names), key)

    def test_masks_private_data_split_across_deltas(self):
        home = PureWindowsPath(r"C:\Profiles\Private")
        uid = "abcd1234-1234-4567-8123-123456789abc"
        for field, value in [("text", uid), ("text", str(home).upper()),
                             ("partial_json", None), ("partial_json", str(home))]:
            with self.subTest(field=field, value=value), mock.patch.object(Path, "home", return_value=home):
                self.claude.write_text(FAKE_START + f"field, value = {field!r}, {value!r}\n" + """
if field == "partial_json":
    value = json.dumps({"file_path": value or str(Path.cwd())})
def delta(index, text):
    print(json.dumps({"type": "stream_event", "event": {"type": "content_block_delta",
                      "index": index, "delta": {field: text}}}))
delta(0, value[:-4])
delta(1, "interleaved")
delta(0, value[-4:])
if field == "text":
    print(json.dumps({"type": "stream_event", "event": {"type": "content_block_stop", "index": 0}}))
print(json.dumps({"type": "result", "subtype": "success"}))
""", encoding="utf-8")
                self.out.mkdir(parents=True, exist_ok=True)
                target = self.out / "plain_reply.jsonl"
                target.write_text("stale", encoding="utf-8")
                status, report = self.record()
                self.assertNotIn("streamed content", report)
                self.assertNotIn(uid, report)
                self.assertNotIn(str(home), report)
                self.assertTrue((self.out / "plain_reply.raw.jsonl").exists())
                # The split value is joined into the block's first delta and masked.
                written = target.read_text(encoding="utf-8")
                self.assertNotIn(uid, written)
                self.assertNotIn(str(home).lower(), written.lower().replace("\\\\", "\\"))
                deltas = [json.loads(line)["event"]["delta"][field] for line in written.splitlines()
                          if json.loads(line).get("event", {}).get("type") == "content_block_delta"
                          and json.loads(line)["event"]["index"] == 0]
                self.assertEqual(deltas[1:], [""] * (len(deltas) - 1))

    def test_delta_check_respects_block_boundaries(self):
        uid = "abcd1234-1234-4567-8123-123456789abc"

        def delta(text, index=0, **fields):
            return {"type": "stream_event", "event": {"type": "content_block_delta",
                    "index": index, "delta": {"text": text}}, **fields}

        lines = [delta(uid[:10]), delta(uid[10:], index=1), delta(uid[10:], parent_tool_use_id="sub"),
                 delta(uid[10:], api_message_id="next"),
                 {"type": "stream_event", "event": {"type": "content_block_stop", "index": 0}},
                 delta(uid[10:]), delta(uid)]
        clean = drift.sanitize(lines, self.out, drift.command(self.server), {})
        texts = [line["event"]["delta"]["text"] for line in clean if line["event"]["type"] == "content_block_delta"]
        # Pieces in other blocks are left alone; the block after the stop is joined and masked.
        self.assertEqual(texts[:4], [uid[:10], uid[10:], uid[10:], uid[10:]])
        self.assertEqual(texts[4:], [uid[10:] + "uuid-1", ""])

    def test_control_responses(self):
        for name, tool in [("write_file", "Write"), ("deny_bash", "Bash"),
                           ("first_option", "AskUserQuestion"), ("plain_reply", "Unlisted")]:
            with self.subTest(tool=tool):
                status, report = self.record(name)
                if tool == "Unlisted":
                    self.assertEqual(status, 2, report)
                    self.assertIn("inconclusive", report)
                else:
                    self.assertEqual(status, 0, report)
                line, result = drift.read_lines([self.out / (name + ".raw.jsonl")])
                self.assertEqual(line["request"]["tool_name"], tool)
                reply = result["reply"]
                self.assertEqual(reply["type"], "control_response")
                self.assertEqual(reply["response"]["request_id"], line["request_id"])
                self.assertEqual(reply["response"]["subtype"], "success")
                decision = reply["response"]["response"]
                if tool in ("Bash", "Unlisted"):
                    self.assertEqual(decision["behavior"], "deny")
                    self.assertTrue(decision["message"])
                else:
                    expected = line["request"]["input"]
                    if tool == "AskUserQuestion":
                        expected["answers"] = {"Which?": "Red"}
                    self.assertEqual(decision, {"behavior": "allow", "updatedInput": expected})


class TimeoutTest(RecorderCase):
    def check_deadline(self, version):
        # The grandchild holds stdout even if the version command exits.
        self.claude.write_text(f"""
import os, subprocess, sys, time
from pathlib import Path

if "--version" in sys.argv and not {version}:
    print("2.1.999")
    sys.exit(0)
if "--version" not in sys.argv:
    input()
hold = '''
import os, sys, time
for _ in range(80):
    if not os.path.exists(sys.argv[1]):
        break
    time.sleep(0.1)
'''
child = subprocess.Popen([sys.executable, "-c", hold, __file__], cwd=sys.base_prefix,
                         stdin=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
                         creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0))
Path(__file__).with_suffix(".pid").write_text(str(os.getpid()))
if "--version" not in sys.argv:
    time.sleep(8)
""", encoding="utf-8")
        timeout = "VERSION_TIMEOUT" if version else "CAPTURE_TIMEOUT"
        kill = nullcontext() if os.name == "nt" else mock.patch("os.killpg", wraps=os.killpg)
        with mock.patch.object(drift, timeout, 1), kill as killpg:
            with mock.patch("subprocess.Popen", wraps=subprocess.Popen) as launch:
                start = time.monotonic()
                status, report = self.record()
                self.assertLess(time.monotonic() - start, 5)
        self.assertEqual(status, 2, report)
        self.assertRegex(report.lower(), "timeout|timed out")
        self.assertNotIn(str(self.claude.parent), report)
        pid = self.claude.with_suffix(".pid").read_text()
        calls = launch.call_args_list
        options = [call.kwargs for call in calls if str(self.claude.resolve()) in call.args[0]][-1]
        if os.name == "nt":
            flags = subprocess.CREATE_NEW_PROCESS_GROUP | subprocess.CREATE_NO_WINDOW
            self.assertEqual(options["creationflags"] & flags, flags)
            commands = [call.args[0][1:] for call in calls
                        if Path(call.args[0][0]).stem.lower() == "taskkill"]
            self.assertIn(["/T", "/F", "/PID", pid], commands)
        else:
            self.assertTrue(options["start_new_session"])
            self.assertEqual(killpg.call_args.args[0], int(pid))

    def test_version_deadline_with_inherited_stdout(self):
        self.check_deadline(version=True)

    def test_capture_deadline_with_inherited_stdout(self):
        self.check_deadline(version=False)


if __name__ == "__main__":
    unittest.main()
