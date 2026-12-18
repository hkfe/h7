"""Offline tests of the stream-json fingerprint, fixture shape and recorder."""

import io
import json
import os
import tempfile
import unittest
from contextlib import redirect_stderr, redirect_stdout
from pathlib import Path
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


FAKE_CLAUDE = """
import json
import sys
from pathlib import Path

if sys.argv[1:] == ["--version"]:
    print("2.1.999 (Claude Code)")
    sys.exit(0)

assert sys.argv[1:-1] == [
    "-p", "--input-format", "stream-json", "--output-format", "stream-json",
    "--verbose", "--include-partial-messages", "--permission-prompt-tool", "stdio",
    "--model", "haiku", "--max-turns", "3", "--settings", '{"disableAllHooks":true}', "--tools",
]
user = json.loads(input())
assert user["type"] == user["message"]["role"] == "user" and user["message"]["content"]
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
assert not sys.stdin.read()
"""

FAKE_SERVER = """
import json
import sys
from pathlib import Path

assert sys.argv[1:] == ["scrub", "--json"]
data = json.load(sys.stdin)
Path(__file__).with_suffix(".used").touch()
print(json.dumps(data))
"""


class RecordTest(unittest.TestCase):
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
                      mock.patch.object(drift, "OUT", self.out.parent)):
            patch.start()
            self.addCleanup(patch.stop)
        os.environ.pop("CI", None)

    def record(self, name="plain_reply", answer="yes", tty=True):
        selection = ["--scenario", name] if name else []
        with mock.patch("sys.stdin.isatty", return_value=tty), redirect_stderr(io.StringIO()) as err:
            with mock.patch("builtins.input", return_value=answer) as self.prompt:
                status, out = run_drift("record", *selection, "--claude", self.claude,
                                        "--server", self.server)
        return status, out + err.getvalue()

    @mock.patch("subprocess.Popen")
    def test_refuses_in_ci_even_if_empty(self, launch):
        os.environ["CI"] = ""
        status, report = self.record()
        self.assertEqual(status, 2)
        self.assertIn("CI", report)
        self.prompt.assert_not_called()
        launch.assert_not_called()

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
                                 "This runs the real claude with your login (about 10 small haiku calls). Go? [y/N]")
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

    def test_scrub_failure_leaves_only_raw(self):
        self.out.mkdir(parents=True)
        target = self.out / "read_file.jsonl"
        target.write_text("stale", encoding="utf-8")
        self.server.write_text("raise SystemExit(1)\n", encoding="utf-8")
        status, report = self.record("read_file")
        self.assertEqual(status, 2, report)
        self.assertIn("inconclusive", report)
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
        self.assertEqual(status, 0, report)
        self.assertIn("new: result|subtype=scrubbed", report)
        self.assertNotIn("result|subtype=success", report)

    def test_runs_all_in_fresh_folders_and_keeps_inconclusive_status(self):
        status, report = self.record(name=None)
        self.assertEqual(status, 2, report)
        self.assertIn("inconclusive: plain_reply", report)
        self.prompt.assert_called_once()
        folders = set()
        scenarios = drift.load_scenarios()
        for name in scenarios:
            _, result = drift.read_lines([self.out / (name + ".raw.jsonl")])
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


if __name__ == "__main__":
    unittest.main()
