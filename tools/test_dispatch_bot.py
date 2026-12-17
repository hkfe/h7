"""The dispatch bot workflow (.github/workflows/dispatch-bot.yml).

It runs on pull_request_target, with this repo's secrets, for pull
requests from forks too, so it must never check out or run their code,
and nothing from the pull request may be spliced into its script. Its
script runs here against a fake `gh` (no network): set H7_TEST_BASH to a
bash where `bash` is not on PATH (Windows: Git's bin/bash.exe).
"""

import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
WORKFLOW = ROOT / ".github" / "workflows" / "dispatch-bot.yml"
MANIFEST = ROOT / ".github" / "dispatch-app.json"

FAKE_GH = r"""#!/usr/bin/env bash
# Logs its arguments; answers the issue lookup and the comment search.
printf '%s\n' "$*" >> "$FAKE_LOG"
case "$*" in
  "api repos/hkfe/h7/issues/12 --jq"*) printf '%s' "$FAKE_ISSUE_BODY" ;;
  "api --paginate"*) for ((i = 0; i < ${FAKE_SEEN:-0}; i++)); do echo 99; done ;;
esac
"""


def text() -> str:
    return WORKFLOW.read_text(encoding="utf-8")


def script() -> str:
    """The `run: |` block of the step that labels and comments."""
    lines = text().split("\n")
    start = next(i for i, l in enumerate(lines) if "Label and link the pull request" in l)
    run = next(i for i in range(start, len(lines)) if lines[i].strip() == "run: |")
    body = []
    for line in lines[run + 1 :]:
        if line.strip() and not line.startswith(" " * 10):
            break
        body.append(line[10:])
    return "\n".join(body)


def bash() -> str | None:
    configured = os.environ.get("H7_TEST_BASH")
    if configured:
        return configured
    if os.name == "nt":
        return None  # PATH's bash may be WSL's
    return shutil.which("bash")


class Workflow(unittest.TestCase):
    def test_it_never_checks_out_or_splices_pull_request_text(self):
        workflow = text()
        self.assertIn("pull_request_target:", workflow)
        self.assertNotIn("actions/checkout", workflow)
        self.assertRegex(workflow, r"(?m)^permissions: \{\}$")
        self.assertIn("startsWith(github.event.pull_request.head.ref, 'dispatch/')", workflow)
        # Pull request text reaches the shell only through env.
        self.assertNotIn("${{", script())
        for use in re.findall(r"uses: (\S+)", workflow):
            self.assertRegex(use, r"@[0-9a-f]{40}$", f"{use} is not pinned to a commit")
        self.assertIn("secrets.DISPATCH_APP_ID", workflow)
        self.assertIn("secrets.DISPATCH_APP_PRIVATE_KEY", workflow)

    def test_the_manifest_asks_only_for_issues_and_pull_requests(self):
        manifest = json.loads(MANIFEST.read_text(encoding="utf-8"))
        self.assertEqual(
            manifest["default_permissions"],
            {"metadata": "read", "issues": "write", "pull_requests": "write"},
        )
        self.assertFalse(manifest["public"])
        self.assertFalse(manifest["hook_attributes"]["active"])
        self.assertEqual(manifest["default_events"], [])


@unittest.skipUnless(bash(), "no bash for the workflow script (set H7_TEST_BASH)")
class Script(unittest.TestCase):
    def run_script(self, branch: str, issue_body: str, seen: int = 0) -> list[str]:
        with tempfile.TemporaryDirectory() as temp:
            bin_dir = Path(temp) / "bin"
            bin_dir.mkdir()
            gh = bin_dir / "gh"
            gh.write_text(FAKE_GH, encoding="utf-8", newline="\n")
            gh.chmod(0o755)
            run = Path(temp) / "run.sh"
            run.write_text(script(), encoding="utf-8", newline="\n")
            log = Path(temp) / "gh.log"
            log.touch()
            env = dict(os.environ)
            env.update(
                PATH=f"{bin_dir}{os.pathsep}{env.get('PATH', '')}",
                REPO="hkfe/h7",
                PR="40",
                BRANCH=branch,
                FAKE_LOG=str(log),
                FAKE_ISSUE_BODY=issue_body,
                FAKE_SEEN=str(seen),
            )
            if os.name == "nt":
                # Git's bash takes POSIX paths in PATH.
                env["PATH"] = "/usr/bin:" + bin_dir.as_posix().replace("C:", "/c", 1) + ":" + "/bin"
                env["FAKE_LOG"] = log.as_posix()
            flags = getattr(subprocess, "CREATE_NO_WINDOW", 0)
            done = subprocess.run(
                [bash(), run.as_posix()],
                env=env,
                capture_output=True,
                text=True,
                timeout=60,
                creationflags=flags,
            )
            self.assertEqual(done.returncode, 0, done.stderr + done.stdout)
            return log.read_text(encoding="utf-8").splitlines()

    def test_a_dispatch_pull_request_is_labelled_and_linked_once(self):
        calls = self.run_script("dispatch/12-fix-resume", "<!-- h7-dispatch v1 -->\n\n## Report")
        self.assertEqual(calls[0], "api repos/hkfe/h7/issues/12 --jq .body // \"\"")
        self.assertIn("api --method POST repos/hkfe/h7/issues/40/labels -f labels[]=dispatch", calls)
        comment = [c for c in calls if c.startswith("api --method POST repos/hkfe/h7/issues/40/comments")]
        self.assertEqual(len(comment), 1, calls)
        self.assertIn("body=Linked to /dispatch from #12", comment[0])

        again = self.run_script("dispatch/12-fix-resume", "<!-- h7-dispatch v1 -->", seen=1)
        self.assertFalse([c for c in again if "/comments" in c and "POST" in c], again)

    def test_other_branches_and_issues_are_left_alone(self):
        self.assertEqual(self.run_script("dispatch/fix-it", "<!-- h7-dispatch v1 -->"), [])
        calls = self.run_script("dispatch/12-x", "an issue a person wrote")
        self.assertEqual(len(calls), 1, calls)
        # A branch name cannot smuggle commands: it only matches a number.
        calls = self.run_script("dispatch/12-$(touch pwned)", "<!-- h7-dispatch v1 -->")
        self.assertFalse(Path("pwned").exists())


if __name__ == "__main__":
    unittest.main()
