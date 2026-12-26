"""The nightly issues, .github/scripts/nightly_issue.py, against a fake
`gh` that keeps labels and issues in a JSON file (no network)."""

import importlib.util
import io
import json
import os
import sys
import tempfile
import textwrap
import unittest
from contextlib import redirect_stderr, redirect_stdout
from pathlib import Path
from unittest import mock

ROOT = Path(__file__).resolve().parent.parent
SCRIPT = ROOT / ".github" / "scripts" / "nightly_issue.py"

spec = importlib.util.spec_from_file_location("nightly_issue", SCRIPT)
nightly_issue = importlib.util.module_from_spec(spec)
spec.loader.exec_module(nightly_issue)

FAKE_GH = textwrap.dedent('''
    import json, os, sys

    path = os.environ["FAKE_GH_STATE"]
    with open(path, encoding="utf-8") as f:
        state = json.load(f)
    args = sys.argv[1:]

    def opt(name):
        return [args[i + 1] for i, a in enumerate(args) if a == name]

    # The flags each command takes, as `gh <kind> <verb> --help` lists
    # them; any other flag is an error, as it is for the real gh.
    FLAGS = {
        ("label", "list"): ["--repo", "--limit", "--json"],
        ("label", "create"): ["--repo", "--color", "--description"],
        ("issue", "list"): ["--repo", "--label", "--state", "--limit", "--json"],
        ("issue", "create"): ["--repo", "--title", "--label", "--body"],
        ("issue", "comment"): ["--repo", "--body"],
        ("issue", "close"): ["--repo", "--comment"],
    }
    kind, verb = args[0], args[1]
    if (kind, verb) not in FLAGS:
        sys.exit(f"fake gh: unknown command {args}")
    if "--help" in args:
        print("FLAGS\\n" + "\\n".join(f"  {f} string" for f in FLAGS[(kind, verb)]))
        sys.exit(0)
    unknown = [a for a in args if a.startswith("--") and a not in FLAGS[(kind, verb)]]
    if unknown:
        sys.exit(f"unknown flag: {unknown[0]}")
    if (kind, verb) == ("label", "list"):
        print(json.dumps([{"name": n} for n in state["labels"]]))
    elif (kind, verb) == ("label", "create"):
        if args[2] in state["labels"]:
            sys.exit("label already exists")
        state["labels"].append(args[2])
    elif (kind, verb) == ("issue", "list"):
        label, wanted = opt("--label")[0], opt("--state")[0]
        print(json.dumps([{"number": i["number"], "title": i["title"]} for i in state["issues"]
                          if wanted in ("all", i["state"]) and label in i["labels"]]))
    elif (kind, verb) == ("issue", "create"):
        labels = opt("--label")
        missing = [l for l in labels if l not in state["labels"]]
        if missing:
            sys.exit(f"could not add label: {missing}")
        number = 100 + len(state["issues"])
        state["issues"].append({"number": number, "title": opt("--title")[0], "labels": labels,
                                "state": "open", "comments": [opt("--body")[0]]})
    elif (kind, verb) in (("issue", "comment"), ("issue", "close")):
        issue = next(i for i in state["issues"] if i["number"] == int(args[2]))
        issue["comments"] += opt("--body") + opt("--comment")
        if verb == "close":
            issue["state"] = "closed"
    with open(path, "w", encoding="utf-8") as f:
        json.dump(state, f)
''')

RUN = "https://github.com/hkfe/h7/actions/runs/1"


class FakeGh:
    def __init__(self, labels=(), issues=()):
        self.dir = tempfile.TemporaryDirectory()
        base = Path(self.dir.name)
        self.state_path = base / "state.json"
        self.state_path.write_text(json.dumps({"labels": list(labels), "issues": list(issues)}), encoding="utf-8")
        script = base / "gh.py"
        script.write_text(FAKE_GH, encoding="utf-8")
        self.env = mock.patch.dict(os.environ, {
            "GH_CMD": json.dumps([sys.executable, str(script)]),
            "FAKE_GH_STATE": str(self.state_path),
        })
        self.env.start()

    @property
    def state(self):
        return json.loads(self.state_path.read_text(encoding="utf-8"))

    def issue(self, title):
        return [i for i in self.state["issues"] if i["title"] == title]

    def close(self):
        self.env.stop()
        self.dir.cleanup()


def run(*results, branch="core-0.6", default_branch="staging", notes=()):
    argv = ["--repo", "hkfe/h7", "--branch", branch, "--default-branch", default_branch, "--run-url", RUN]
    for r in results:
        argv += ["--result", r]
    for n in notes:
        argv += ["--note", n]
    env = {k: v for k, v in os.environ.items() if k != "GITHUB_STEP_SUMMARY"}
    with mock.patch.dict(os.environ, env, clear=True), redirect_stdout(io.StringIO()), \
            redirect_stderr(io.StringIO()):
        return nightly_issue.main(argv)


def open_issue(number, suite, state="open", part=""):
    name = f"{suite} {part}" if part else suite
    return {"number": number, "title": f"Nightly red: {name}", "labels": ["nightly", f"nightly:{suite}"],
            "state": state, "comments": []}


class IssueTest(unittest.TestCase):
    def fake(self, **kwargs):
        gh = FakeGh(**kwargs)
        self.addCleanup(gh.close)
        return gh

    def test_a_red_suite_opens_one_labelled_issue_creating_missing_labels(self):
        gh = self.fake(labels=["nightly"])
        run("fuzz=failure", "deep=success")
        [issue] = gh.issue("Nightly red: fuzz")
        self.assertEqual(issue["labels"], ["nightly", "nightly:fuzz"])
        self.assertIn(RUN, issue["comments"][0])
        self.assertEqual(sorted(gh.state["labels"]), ["nightly", "nightly:fuzz"])
        self.assertEqual(gh.issue("Nightly red: deep"), [])

    def test_a_second_red_run_comments_on_the_open_issue(self):
        gh = self.fake(labels=["nightly", "nightly:deep"], issues=[open_issue(7, "deep")])
        run("deep=cancelled")
        [issue] = gh.issue("Nightly red: deep")
        self.assertEqual(issue["number"], 7)
        self.assertEqual(len(issue["comments"]), 1)

    def test_a_closed_issue_is_not_reused(self):
        gh = self.fake(labels=["nightly", "nightly:deep"], issues=[open_issue(7, "deep", state="closed")])
        run("deep=failure")
        self.assertEqual([i["state"] for i in gh.issue("Nightly red: deep")], ["closed", "open"])

    def test_the_next_green_run_closes_the_issue_and_a_skipped_one_never_does(self):
        gh = self.fake(labels=["nightly", "nightly:fuzz", "nightly:deep"],
                       issues=[open_issue(7, "fuzz"), open_issue(8, "deep")])
        run("fuzz=skipped", "deep=success")
        states = {i["number"]: i["state"] for i in gh.state["issues"]}
        self.assertEqual(states, {7: "open", 8: "closed"})

    def test_each_suite_has_its_own_issue(self):
        gh = self.fake(issues=[open_issue(7, "ignores")])
        run("fuzz=failure", "ignores=success")
        self.assertEqual(gh.issue("Nightly red: ignores")[0]["state"], "closed")
        self.assertEqual(gh.issue("Nightly red: fuzz")[0]["state"], "open")

    def test_only_the_default_branch_and_core_06_touch_issues(self):
        for branch, touched in [("staging", True), ("core-0.6", True), ("1234/merge", False), ("feature", False)]:
            with self.subTest(branch):
                gh = self.fake()
                run("deep=failure", branch=branch)
                self.assertEqual(bool(gh.issue("Nightly red: deep")), touched)

    def test_the_issue_text_is_the_suite_the_result_the_run_and_the_note(self):
        gh = self.fake()
        run("fuzz=failure", notes=["fuzz=Targets: scrub, rules"])
        text = gh.issue("Nightly red: fuzz")[0]["comments"][0]
        self.assertIn("`fuzz` is failure", text)
        self.assertIn("Targets: scrub, rules", text)
        self.assertEqual(text, nightly_issue.body("fuzz", "failure", RUN, "Targets: scrub, rules"))

    def test_a_slice_has_its_own_issue_that_only_its_own_green_run_closes(self):
        gh = self.fake(labels=["nightly", "nightly:fuzz"], issues=[open_issue(7, "fuzz", part="contract_rpc")])
        run("fuzz/scrub=success", "fuzz/rules=failure")
        self.assertEqual(gh.issue("Nightly red: fuzz contract_rpc")[0]["state"], "open")
        [rules] = gh.issue("Nightly red: fuzz rules")
        self.assertEqual((rules["state"], rules["labels"]), ("open", ["nightly", "nightly:fuzz"]))
        run("fuzz/contract_rpc=success")
        self.assertEqual(gh.issue("Nightly red: fuzz contract_rpc")[0]["state"], "closed")
        self.assertEqual(gh.issue("Nightly red: fuzz rules")[0]["state"], "open")

    def test_an_empty_default_branch_is_an_error_not_a_quiet_no_op(self):
        gh = self.fake()
        self.assertEqual(run("deep=failure", branch="staging", default_branch=""), 2)
        self.assertEqual(gh.state["issues"], [])


class GhContractTest(unittest.TestCase):
    """The same contract check the workflow runs against the real gh."""

    def test_the_fake_gh_keeps_the_contract(self):
        gh = FakeGh(labels=["nightly"], issues=[open_issue(7, "deep", state="closed")])
        self.addCleanup(gh.close)
        self.assertEqual(nightly_issue.gh_contract("hkfe/h7"), [])

    def test_a_gh_without_a_flag_or_a_field_breaks_it(self):
        gh = FakeGh(labels=["nightly"])
        self.addCleanup(gh.close)
        broken = Path(gh.dir.name) / "broken.py"
        broken.write_text(textwrap.dedent('''
            import json, sys
            if "--help" in sys.argv:
                print("--repo --limit --json --label --state --title --body --color --description")
            elif sys.argv[1:3] == ["label", "list"]:
                print(json.dumps([{"title": "nightly"}]))
            else:
                print("[]")
        '''), encoding="utf-8")
        with mock.patch.dict(os.environ, {"GH_CMD": json.dumps([sys.executable, str(broken)])}):
            problems = nightly_issue.gh_contract("hkfe/h7")
        self.assertIn("gh issue close has no --comment", problems)
        self.assertTrue(any(p.startswith("gh label list: wants items with exactly name") for p in problems))


if __name__ == "__main__":
    unittest.main()
