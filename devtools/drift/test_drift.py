"""Offline tests of the stream-json fingerprint and the checked-in shape."""

import io
import json
import tempfile
import unittest
from contextlib import redirect_stdout
from pathlib import Path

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


if __name__ == "__main__":
    unittest.main()
