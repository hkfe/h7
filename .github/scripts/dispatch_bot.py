#!/usr/bin/env python3
"""The dispatch bot (.github/workflows/dispatch-bot.yml).

When the local agent pushes a ``dispatch/<n>`` branch for an issue
/dispatch filed, the bot opens its pull request as the H7 Dispatch App,
with the branch's last commit message as title and body, so that the
person who filed the issue (usually the one whose ``gh`` pushed) may be
asked to review it: GitHub never lets a pull request's author review it.
A pull request from a ``dispatch/<n>`` branch, for an issue /dispatch filed,
gets the ``dispatch`` label and one status comment by the H7 Dispatch App:
the issue, the branch, the agent's run (from the pull request's Debug
section) and the CI result, which it keeps up to date. The person who
filed the issue is assigned and asked to review. Once someone with write
access approves (a review, or a ``/approve`` comment) and nobody with
write access has changes requested, it merges with a merge commit that
credits each approver (``Co-authored-by``): by GitHub's auto-merge when
the repo allows it, else itself once every check is green.

    dispatch_bot.py open     # a push: open the branch's pull request from its last commit, unless it has one
    dispatch_bot.py link     # label, comment "CI running", assign and ask for review; issue=<n> to $GITHUB_OUTPUT
    dispatch_bot.py wait     # wait for the pull request's other checks; the result to $RESULT
    dispatch_bot.py report   # the comment with the CI result in $RESULT; merge=1 when it may merge now
    dispatch_bot.py approve  # an approval came: the approval comment; act=go|hold to $GITHUB_OUTPUT
    dispatch_bot.py merge    # auto-merge on (or off when held), else merge if CI is green; wait=1 if pending

It only calls the GitHub API with ``gh``; every value comes from the
environment: REPO, PR, BRANCH, SHA (the pushed commit), ISSUE, RESULT, SELF (this workflow's name),
ACTION (the pull_request event's action), GH_TOKEN, and READ_TOKEN (the
workflow's own token, which may read checks). Standard library only.
"""

from __future__ import annotations

import json
import os
import re
import subprocess
import sys
import time
from typing import Callable

# The marker of an issue /dispatch filed: v2, or v1 from dispatch < 0.4.
ISSUE_MARKER = re.compile(r"\A\s*<!-- h7-dispatch v[12] -->")
BRANCH = re.compile(r"\Adispatch/([0-9]{1,9})\Z")
COMMENT_MARKER = "<!-- h7-dispatch-bot -->"
APPROVAL_MARKER = "<!-- h7-dispatch-bot approval -->"
APPROVE_COMMAND = "/approve"
# Permissions that may approve: write and maintain (reported as write), admin.
WRITERS = ("admin", "write")
# This workflow's own jobs, which the CI wait leaves out.
OWN_JOBS = ("dispatch-open", "dispatch-link", "dispatch-ci", "dispatch-approve")
BANNER = "Automated Internal Dispatch, filed from H7 by /dispatch"
# The `- Base:` line of the issue's Debug details: the branch the fix is for.
BASE_LINE = re.compile(r"^- Base: `([A-Za-z0-9._/-]{1,200})`", re.MULTILINE)
# GitHub's limits on a pull request's title and body.
TITLE_MAX = 256
BODY_MAX = 65536
# The run details the comment repeats from the pull request's Debug section.
RUN_KEYS = ("H7", "Agent", "Thread", "Time", "Tokens", "Cost", "Tools", "Tests", "Errors")
RUN_LINE = re.compile(r"^\s*[-*]\s+\**(" + "|".join(RUN_KEYS) + r")\**:\**\s*(.+)$")

# Seconds: give up waiting for CI after an hour; with no check at all after
# ten minutes, there is none; look again every thirty.
TIMEOUT = 60 * 60
GRACE = 10 * 60
POLL = 30


def gh(*args: str, token: str | None = None) -> subprocess.CompletedProcess:
    """Runs `gh` (with `token` instead of GH_TOKEN if given); the result whatever its exit code."""
    environ = None
    if token:
        environ = dict(os.environ, GH_TOKEN=token)
    return subprocess.run(["gh", *args], capture_output=True, text=True, timeout=120, env=environ)


def ok(*args: str) -> str:
    """Runs `gh` and fails on an error; its output."""
    done = gh(*args)
    if done.returncode != 0:
        raise SystemExit(f"gh {' '.join(args[:3])} failed: {done.stderr.strip()}")
    return done.stdout


def env(name: str) -> str:
    value = os.environ.get(name, "")
    if not value:
        raise SystemExit(f"{name} is not set")
    return value


# ---------------------------------------------------------------- what it shows


def issue_of(branch: str) -> int | None:
    """The issue number in `dispatch/<n>`; None for any other branch."""
    found = BRANCH.match(branch)
    return int(found.group(1)) if found else None


def run_details(body: str) -> list[str]:
    """The run lines of the Debug section, outside any <details>."""
    lines: list[str] = []
    debug = 0  # the Debug heading's level while in its section
    folded = 0
    for line in (body or "").splitlines():
        heading = re.match(r"^(#{1,6})\s+(.*)$", line)
        if heading:
            level = len(heading.group(1))
            if re.match(r"Debug\b", heading.group(2)):
                debug = level
            elif debug and level <= debug:
                debug = 0
            continue
        folded += len(re.findall(r"<details", line)) - len(re.findall(r"</details>", line))
        if not debug or folded > 0:
            continue
        found = RUN_LINE.match(line)
        if found:
            text = found.group(2).strip()
            if len(text) > 200:
                text = text[:200] + "..."
            lines.append(f"- {found.group(1)}: {text}")
        if len(lines) >= len(RUN_KEYS):
            break
    return lines


def ci_line(result: dict | None) -> str:
    if result is None:
        return "running; this comment updates when it finishes"
    state = result.get("state")
    failed = result.get("failed") or []
    total = result.get("total", 0)
    if state == "pass":
        return f"passed ({total} checks)"
    if state == "fail":
        links = ", ".join(f"[{c['name']}]({c['link']})" if c.get("link") else c["name"] for c in failed)
        return f"failed: {links}"
    if state == "none":
        return "no checks reported"
    pending = ", ".join(c["name"] for c in result.get("pending") or [])
    return f"still running after {TIMEOUT // 60} minutes: {pending}"


def comment(issue: int, branch: str, body: str, result: dict | None) -> str:
    details = run_details(body)
    out = [
        COMMENT_MARKER,
        f"**{BANNER}**",
        "",
        "| | |",
        "|---|---|",
        f"| Issue | #{issue} |",
        f"| Branch | `{branch}` |",
        f"| CI | {ci_line(result)} |",
        "",
        "**Agent run**",
        "",
    ]
    out += details or ["The pull request has no run details yet; they come with its Debug section."]
    out += [
        "",
        f"To merge: approve it, or comment `{APPROVE_COMMAND}` (write access needed). It merges once CI passes.",
    ]
    return "\n".join(out) + "\n"


def pull_text(message: str, issue: int) -> tuple[str, str]:
    """A pull request's title and body from a commit message: its first line,
    with the `[Dispatch #<n>]` prefix added if it lacks it, and the rest."""
    lines = (message or "").strip().splitlines()
    title = lines[0].strip() if lines else ""
    body = "\n".join(lines[1:]).strip()
    prefix = f"[Dispatch #{issue}]"
    if not title.startswith(prefix):
        title = f"{prefix} {title}".strip()
    if len(title) > TITLE_MAX:
        title = title[: TITLE_MAX - 3] + "..."
    if not body:
        body = f"Fixes #{issue}"
    if len(body) > BODY_MAX:
        body = body[: BODY_MAX - 20] + "\n\n(cut to fit)"
    return title, body


def base_named(issue_body: str) -> str | None:
    """The branch the issue's `- Base:` line names, if any."""
    found = BASE_LINE.search(issue_body or "")
    if not found or ".." in found.group(1):
        return None
    return found.group(1)


def pick_reviewer(
    filer: str, author: str, owner: str, collaborator: Callable[[str], bool]
) -> tuple[str | None, str | None]:
    """Who to assign and who to ask for review: the filer if a collaborator,
    else the repo owner; never the pull request's author for review (GitHub
    refuses it), so the owner instead, or nobody."""
    person = filer if filer and collaborator(filer) else owner
    reviewer = None
    for login in (person, owner):
        if login and login.lower() != (author or "").lower():
            reviewer = login
            break
    return (person or None), reviewer


def approval(
    reviews: list[tuple[str, str, str]],
    commands: list[tuple[str, str]],
    writer: Callable[[str], bool],
) -> tuple[list[str], list[str]]:
    """Who approved and who has changes requested, among people with write
    access. `reviews` are (login, state, submitted_at); `commands` are
    (login, created_at) of `/approve` comments. Each person's latest
    approval, change request or dismissal is the one that counts."""
    events = [(at, login, state) for login, state, at in reviews if state in ("APPROVED", "CHANGES_REQUESTED", "DISMISSED")]
    events += [(at, login, "APPROVED") for login, at in commands]
    latest: dict[str, tuple[str, str]] = {}
    for at, login, state in sorted(events):
        latest.pop(login, None)
        latest[login] = (at, state)
    approvers, blockers = [], []
    for login, (_, state) in latest.items():
        if state == "APPROVED" and writer(login):
            approvers.append(login)
        elif state == "CHANGES_REQUESTED" and writer(login):
            blockers.append(login)
    return approvers, blockers


def mentions(logins: list[str]) -> str:
    return ", ".join(f"@{login}" for login in logins)


def approval_text(approvers: list[str], blockers: list[str]) -> str:
    """The approval comment."""
    if blockers:
        said = f"Approved by {mentions(approvers)}. " if approvers else ""
        line = f"{said}Changes requested by {mentions(blockers)}: not merging until they approve or the review is dismissed."
    elif approvers:
        line = f"Approved by {mentions(approvers)}. Merging when CI passes."
    else:
        line = "No approval from anyone with write access: not merging."
    return f"{APPROVAL_MARKER}\n{line}\n"


def trailer(login: str, user_id: int, name: str) -> str:
    """A `Co-authored-by` line with the person's GitHub noreply address."""
    name = re.sub(r"\s+", " ", re.sub(r"[<>]", "", name or "")).strip() or login
    return f"Co-authored-by: {name} <{user_id}+{login}@users.noreply.github.com>"


def commit_body(title: str, people: list[tuple[str, int, str]]) -> str:
    """The merge commit's body: the pull request's title, then a trailer per approver."""
    return title.strip() + "\n\n" + "\n".join(trailer(*p) for p in people)


def green(found: list[dict], required: list[str]) -> bool:
    """Every check finished without failing, and each required one passed."""
    if not found or any(c.get("bucket") not in ("pass", "skipping") for c in found):
        return False
    passed = {c.get("name") for c in found}
    return all(name in passed for name in required)


# ---------------------------------------------------------------- what it does


def output(**values: str) -> None:
    path = os.environ.get("GITHUB_OUTPUT")
    if path:
        with open(path, "a", encoding="utf-8") as f:
            for key, value in values.items():
                f.write(f"{key}={value}\n")


def dispatch_issue(repo: str, branch: str) -> int | None:
    """The issue /dispatch filed that the branch fixes, or None."""
    issue = issue_of(branch)
    if issue is None:
        print(f"{branch} is not dispatch/<issue>")
        return None
    done = gh("api", f"repos/{repo}/issues/{issue}", "--jq", '.body // ""')
    if done.returncode != 0 or not ISSUE_MARKER.match(done.stdout):
        print(f"#{issue} is not an issue /dispatch filed")
        return None
    return issue


def pr_body(repo: str, pr: str) -> str:
    return ok("api", f"repos/{repo}/pulls/{pr}", "--jq", '.body // ""')


def sticky(repo: str, pr: str, marker: str) -> list[str]:
    """The App's comments with `marker` on the pull request."""
    query = f'.[] | select(.performed_via_github_app != null) | select(.body | contains("{marker}")) | .id'
    return ok("api", "--paginate", f"repos/{repo}/issues/{pr}/comments", "--jq", query).split()


def upsert(repo: str, pr: str, text: str, marker: str = COMMENT_MARKER) -> None:
    """The App's one comment with `marker` on the pull request, new or updated."""
    ids = sticky(repo, pr, marker)
    if ids:
        ok("api", "--method", "PATCH", f"repos/{repo}/issues/comments/{ids[0]}", "-f", f"body={text}")
    else:
        ok("api", "--method", "POST", f"repos/{repo}/issues/{pr}/comments", "-f", f"body={text}")


def base_of(repo: str, issue: int) -> str:
    """The branch to open the pull request into: the one the issue's Debug
    details name (what the agent started from) when it exists, else the
    repo's default branch."""
    body = gh("api", f"repos/{repo}/issues/{issue}", "--jq", '.body // ""').stdout
    named = base_named(body)
    if named and gh("api", f"repos/{repo}/branches/{named}", "--jq", ".name").stdout.strip() == named:
        return named
    return ok("api", f"repos/{repo}", "--jq", ".default_branch").strip()


def open_pull() -> int:
    """A push to dispatch/<n>: opens its pull request as the App, unless the
    branch has one (in any state)."""
    repo, branch, sha = env("REPO"), env("BRANCH"), env("SHA")
    issue = dispatch_issue(repo, branch)
    if issue is None:
        return 0
    owner = repo.split("/")[0]
    found = ok("api", "--method", "GET", f"repos/{repo}/pulls", "-f", f"head={owner}:{branch}", "-f", "state=all", "--jq", ".[].number").split()
    if found:
        print(f"{branch} already has #{found[0]}")
        return 0
    message = ok("api", f"repos/{repo}/commits/{sha}", "--jq", ".commit.message")
    title, body = pull_text(message, issue)
    base = base_of(repo, issue)
    done = gh(
        "api", "--method", "POST", f"repos/{repo}/pulls",
        "-f", f"title={title}", "-f", f"head={branch}", "-f", f"base={base}", "-f", f"body={body}",
        "--jq", ".number",
    )
    if done.returncode != 0:
        if "already exists" in done.stderr:
            print(f"{branch} already has a pull request")
            return 0
        raise SystemExit(f"opening the pull request for {branch} failed: {done.stderr.strip()}")
    print(f"opened #{done.stdout.strip()} from {branch} into {base}")
    return 0


def link() -> int:
    repo, pr, branch = env("REPO"), env("PR"), env("BRANCH")
    issue = dispatch_issue(repo, branch)
    if issue is None:
        return 0
    ok("api", "--method", "POST", f"repos/{repo}/issues/{pr}/labels", "-f", "labels[]=dispatch")
    upsert(repo, pr, comment(issue, branch, pr_body(repo, pr), None))
    if os.environ.get("ACTION") in ("opened", "reopened"):
        ask_for_review(repo, pr, issue)
    output(issue=str(issue))
    print(f"linked #{pr} to #{issue}")
    return 0


def collaborator(repo: str, login: str) -> bool:
    return gh("api", f"repos/{repo}/collaborators/{login}").returncode == 0


def writer(repo: str, login: str) -> bool:
    """Whether `login` has write access (or more), asked of the API."""
    done = gh("api", f"repos/{repo}/collaborators/{login}/permission", "--jq", ".permission")
    return done.returncode == 0 and done.stdout.strip() in WRITERS


def ask_for_review(repo: str, pr: str, issue: int) -> None:
    """Assigns the issue's author (who filed the dispatch) and asks them to
    review; a failure here is only a warning."""
    filer = gh("api", f"repos/{repo}/issues/{issue}", "--jq", ".user.login").stdout.strip()
    author = ok("api", f"repos/{repo}/pulls/{pr}", "--jq", ".user.login").strip()
    owner = repo.split("/")[0]
    assignee, reviewer = pick_reviewer(filer, author, owner, lambda login: collaborator(repo, login))
    if assignee:
        done = gh("api", "--method", "POST", f"repos/{repo}/issues/{pr}/assignees", "-f", f"assignees[]={assignee}")
        print(f"assigned @{assignee}" if done.returncode == 0 else f"::warning::could not assign @{assignee}: {done.stderr.strip()}")
    if reviewer:
        done = gh("api", "--method", "POST", f"repos/{repo}/pulls/{pr}/requested_reviewers", "-f", f"reviewers[]={reviewer}")
        print(f"asked @{reviewer} to review" if done.returncode == 0 else f"::warning::could not ask @{reviewer} to review: {done.stderr.strip()}")
    else:
        print(f"nobody to ask for review: @{author} opened it; they approve with `{APPROVE_COMMAND}`")


def checks(repo: str, pr: str, own: str) -> list[dict] | None:
    """The pull request's checks but this workflow's; None if gh failed."""
    fields = "name,bucket,link,workflow"
    done = gh("pr", "checks", pr, "--repo", repo, "--json", fields, token=os.environ.get("READ_TOKEN") or None)
    try:
        found = json.loads(done.stdout or "null")
    except json.JSONDecodeError:
        found = None
    if found is None:
        # `gh pr checks` fails when no check has started yet.
        return [] if "no checks" in done.stderr else None
    return [c for c in found if c.get("workflow") != own and c.get("name") not in OWN_JOBS]


def settle(
    list_checks: Callable[[], list[dict] | None],
    now: Callable[[], float] = time.monotonic,
    sleep: Callable[[float], None] = time.sleep,
) -> dict:
    """Waits until every check finished; what they came to."""
    start = now()
    while True:
        found = list_checks()
        elapsed = now() - start
        if found:
            pending = [c for c in found if c.get("bucket") == "pending"]
            if not pending:
                failed = [c for c in found if c.get("bucket") in ("fail", "cancel")]
                state = "fail" if failed else "pass"
                pick = [{"name": c.get("name", "?"), "link": c.get("link", "")} for c in failed]
                return {"state": state, "failed": pick, "total": len(found)}
            if elapsed >= TIMEOUT:
                names = [{"name": c.get("name", "?")} for c in pending]
                return {"state": "timeout", "pending": names, "total": len(found)}
        elif found is not None and elapsed >= GRACE:
            return {"state": "none", "total": 0}
        elif found is None and elapsed >= TIMEOUT:
            return {"state": "timeout", "pending": [], "total": 0}
        sleep(POLL)


def wait() -> int:
    repo, pr, own, result = env("REPO"), env("PR"), env("SELF"), env("RESULT")
    outcome = settle(lambda: checks(repo, pr, own))
    with open(result, "w", encoding="utf-8") as f:
        json.dump(outcome, f)
    print(f"CI: {ci_line(outcome)}")
    return 0


def report() -> int:
    repo, pr, branch, issue = env("REPO"), env("PR"), env("BRANCH"), env("ISSUE")
    with open(env("RESULT"), encoding="utf-8") as f:
        outcome = json.load(f)
    upsert(repo, pr, comment(int(issue), branch, pr_body(repo, pr), outcome))
    print(f"CI: {ci_line(outcome)}")
    if outcome.get("state") == "pass":
        pull = ok_json("api", f"repos/{repo}/pulls/{pr}")
        approvers, blockers = decide(repo, pr)
        if approvers and not blockers and not pull.get("auto_merge"):
            output(merge="1")
            print(f"approved by {mentions(approvers)}: merging")
    return 0


# ---------------------------------------------------------------- approving and merging


def ok_json(*args: str):
    return json.loads(ok(*args) or "null")


def decide(repo: str, pr: str) -> tuple[list[str], list[str]]:
    """Who approved and who has changes requested, among writers."""
    reviews = []
    query = '.[] | select(.user != null) | [.user.login, .state, (.submitted_at // "")] | @tsv'
    for line in ok("api", "--paginate", f"repos/{repo}/pulls/{pr}/reviews", "--jq", query).splitlines():
        parts = line.split("\t")
        if len(parts) == 3:
            reviews.append((parts[0], parts[1], parts[2]))
    commands = []
    query = r'.[] | select(.user != null) | [.user.login, .created_at, ((.body // "") | split("\n")[0] | gsub("^\\s+|\\s+$"; ""))] | @tsv'
    for line in ok("api", "--paginate", f"repos/{repo}/issues/{pr}/comments", "--jq", query).splitlines():
        parts = line.split("\t")
        if len(parts) == 3 and parts[2].strip() == APPROVE_COMMAND:
            commands.append((parts[0], parts[1]))
    known: dict[str, bool] = {}

    def can_write(login: str) -> bool:
        if login not in known:
            known[login] = writer(repo, login)
        return known[login]

    return approval(reviews, commands, can_write)


def dispatch_pull(repo: str, pr: str) -> dict | None:
    """The open pull request from a dispatch/<n> branch of this repo, for an
    issue /dispatch filed; None for any other."""
    pull = ok_json("api", f"repos/{repo}/pulls/{pr}")
    head = pull.get("head") or {}
    if pull.get("state") != "open":
        print(f"#{pr} is not open")
        return None
    if (head.get("repo") or {}).get("full_name") != repo:
        print(f"#{pr} is from a fork")
        return None
    if dispatch_issue(repo, head.get("ref", "")) is None:
        return None
    return pull


def approve() -> int:
    repo, pr = env("REPO"), env("PR")
    if dispatch_pull(repo, pr) is None:
        return 0
    approvers, blockers = decide(repo, pr)
    if not approvers and not blockers and not sticky(repo, pr, APPROVAL_MARKER):
        print("no approval or change request from anyone with write access")
        return 0
    upsert(repo, pr, approval_text(approvers, blockers), APPROVAL_MARKER)
    output(act="go" if approvers and not blockers else "hold")
    print(approval_text(approvers, blockers).splitlines()[1])
    return 0


def graphql(query: str, **values: str) -> subprocess.CompletedProcess:
    args = ["api", "graphql", "-f", f"query={query}"]
    for key, value in values.items():
        args += ["-f", f"{key}={value}"]
    return gh(*args)


ENABLE = (
    "mutation($id: ID!, $body: String!) { enablePullRequestAutoMerge(input: "
    "{pullRequestId: $id, mergeMethod: MERGE, commitBody: $body}) { clientMutationId } }"
)
DISABLE = "mutation($id: ID!) { disablePullRequestAutoMerge(input: {pullRequestId: $id}) { clientMutationId } }"


def merge() -> int:
    repo, pr, own = env("REPO"), env("PR"), env("SELF")
    pull = dispatch_pull(repo, pr)
    if pull is None:
        return 0
    approvers, blockers = decide(repo, pr)
    auto = pull.get("auto_merge")
    if not approvers or blockers:
        if auto:
            done = graphql(DISABLE, id=pull["node_id"])
            print("auto-merge turned off" if done.returncode == 0 else f"::warning::could not turn auto-merge off: {done.stderr.strip()}")
        print("not merging: " + approval_text(approvers, blockers).splitlines()[1])
        return 0
    people = []
    for login in approvers:
        user = ok_json("api", f"users/{login}")
        people.append((login, int(user["id"]), user.get("name") or ""))
    body = commit_body(pull.get("title", ""), people)

    allowed = ok("api", f"repos/{repo}", "--jq", ".allow_auto_merge").strip()
    if allowed == "true":
        if auto and auto.get("merge_method") == "merge" and (auto.get("commit_message") or "") == body:
            print("auto-merge is on with these approvers")
            return 0
        if auto:
            graphql(DISABLE, id=pull["node_id"])
        done = graphql(ENABLE, id=pull["node_id"], body=body)
        if done.returncode == 0:
            print(f"auto-merge on, crediting {mentions(approvers)}")
            return 0
        # GitHub refuses auto-merge when the pull request may merge right now.
        print(f"auto-merge refused ({done.stderr.strip()}); merging if CI is green")
    else:
        print(f"::notice title=Dispatch bot::the repo's allow_auto_merge is {allowed or 'unknown'}; the bot merges itself when CI passes (Settings > General > Allow auto-merge)")

    base = pull["base"]["ref"]
    query = '.[] | select(.type == "required_status_checks") | .parameters.required_status_checks[].context'
    required = ok("api", f"repos/{repo}/rules/branches/{base}", "--jq", query).split("\n")
    required = [r for r in required if r.strip()]
    found = checks(repo, pr, own)
    if found is None or any(c.get("bucket") == "pending" for c in found) or not found:
        output(wait="1")
        print("CI has not finished: waiting")
        return 0
    if not green(found, required):
        bad = [c.get("name", "?") for c in found if c.get("bucket") not in ("pass", "skipping")]
        missing = [r for r in required if r not in {c.get("name") for c in found}]
        print(f"not merging: CI is not green ({', '.join(bad + missing)})")
        return 0
    owner = repo.split("/")[0]
    done = gh(
        "api", "--method", "PUT", f"repos/{repo}/pulls/{pr}/merge",
        "-f", "merge_method=merge",
        "-f", f"sha={pull['head']['sha']}",
        "-f", f"commit_title=Merge pull request #{pr} from {owner}/{pull['head']['ref']}",
        "-f", f"commit_message={body}",
    )
    if done.returncode != 0:
        merged = gh("api", f"repos/{repo}/pulls/{pr}", "--jq", ".merged").stdout.strip()
        if merged == "true":
            print("already merged")
            return 0
        raise SystemExit(f"merging #{pr} failed: {done.stderr.strip()}")
    print(f"merged, crediting {mentions(approvers)}")
    return 0


def main(argv: list[str]) -> int:
    steps = {"open": open_pull, "link": link, "wait": wait, "report": report, "approve": approve, "merge": merge}
    if len(argv) != 2 or argv[1] not in steps:
        print(__doc__)
        return 2
    return steps[argv[1]]()


if __name__ == "__main__":
    sys.exit(main(sys.argv))
