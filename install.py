"""Builds H7 from source and installs it: ``python install.py``.

In an h7 clone it builds that clone (or the one ``--clone`` names). Run on
its own, as the only file, it first clones hkfe/h7 into ``<home>/src``
(``--branch`` picks the branch). The work is done by ``tools/h7up``;
``python install.py --help`` lists the options. Later updates:
``h7 update``.
"""

import sys

if sys.version_info < (3, 9):
    sys.exit("install.py needs Python 3.9 or later")

import argparse  # noqa: E402
import os  # noqa: E402
import subprocess  # noqa: E402
from pathlib import Path  # noqa: E402

HERE = Path(__file__).resolve().parent
REPO_URL = "https://github.com/hkfe/h7.git"
# Development happens on staging; releases are tagged on master.
BRANCH = "staging"
#: Branches H7 no longer moves on, and the branch that took over from each.
RETIRED = {"preview-iteration02": "staging"}


def program(name: str) -> str:
    """On Windows, ``name`` from PATH's absolute folders: CreateProcess
    would try the current folder first, and run a ``git.exe`` left there.
    As is elsewhere."""
    if os.name != "nt":
        return name
    exts = [e for e in os.environ.get("PATHEXT", ".COM;.EXE;.BAT;.CMD").split(";") if e]
    for folder in os.environ.get("PATH", "").split(";"):
        folder = folder.strip().strip('"')
        if folder and os.path.isabs(folder):
            for ext in exts:
                candidate = os.path.join(folder, name + ext)
                if os.path.isfile(candidate):
                    return candidate
    sys.exit(f"error: {name} was not found on the PATH")


def refresh(clone: Path, branch: str, branch_given: bool) -> None:
    """Brings an earlier standalone clone up to date, as ``h7 update``
    would: it only fast-forwards, and refuses uncommitted changes and
    unpushed commits. ``--branch`` must name the branch it is on."""
    env = dict(os.environ, GIT_TERMINAL_PROMPT="0")

    def git(*args: str) -> subprocess.CompletedProcess:
        return subprocess.run(
            [program("git"), "-C", str(clone), *args],
            env=env,
            capture_output=True,
            text=True,
            stdin=subprocess.DEVNULL,
            creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0),
        )

    current = git("rev-parse", "--abbrev-ref", "HEAD").stdout.strip()
    if branch_given and current != branch:
        sys.exit(
            f"error: {clone} is on {current or 'no branch'}, not {branch}. Switch it with "
            f"`git -C {clone} switch {branch}`, or leave out --branch"
        )
    print(f"updating {clone} ({current})")
    if git("fetch", "--quiet").returncode != 0:
        print(f"warning: cannot fetch into {clone}; building it as it is")
        return
    if git("status", "--porcelain", "--untracked-files=no").stdout.strip():
        sys.exit(f"error: {clone} has uncommitted changes; commit or discard them, then run install.py again")
    ahead = git("rev-list", "--count", "@{u}..HEAD").stdout.strip()
    if ahead not in ("", "0"):
        sys.exit(f"error: {clone} has {ahead} commit(s) its upstream does not have; it only fast-forwards")
    to = RETIRED.get(current)
    if to and not branch_given and git("rev-parse", "-q", "--verify", f"refs/remotes/origin/{to}").returncode == 0:
        if git("rev-parse", "-q", "--verify", f"refs/heads/{to}").returncode == 0:
            moved = git("switch", "--quiet", to)
        else:
            moved = git("switch", "--quiet", "--track", f"origin/{to}")
        if moved.returncode != 0:
            sys.exit(
                f"error: {current} is frozen and H7 now moves on {to}, and {clone} cannot switch to it: "
                f"{(moved.stderr or moved.stdout).strip()}. Run `git -C {clone} switch {to}` yourself"
            )
        print(f"{current} is frozen and H7 now moves on {to}: switched {clone} to {to}")
    done = git("merge", "--ff-only", "--quiet", "@{u}")
    if done.returncode != 0:
        sys.exit(f"error: cannot fast-forward {clone}: {(done.stderr or done.stdout).strip()}")


def clone_standalone(home: Path, branch: str, branch_given: bool = False) -> Path:
    clone = home / "src"
    if (clone / ".git").exists():
        refresh(clone, branch, branch_given)
        return clone
    print(f"cloning {REPO_URL} ({branch}) into {clone}")
    clone.parent.mkdir(parents=True, exist_ok=True)
    env = dict(os.environ, GIT_TERMINAL_PROMPT="0")
    if subprocess.run([program("git"), "clone", "--branch", branch, REPO_URL, str(clone)], env=env).returncode != 0:
        sys.exit("error: git clone failed")
    return clone


def main() -> int:
    known = argparse.ArgumentParser(add_help=False)
    known.add_argument("--clone")
    known.add_argument("--home")
    known.add_argument("--branch")
    opts, rest = known.parse_known_args()

    if opts.clone:
        clone = Path(opts.clone).resolve()
    elif (HERE / ".git").exists() and (HERE / "tools" / "h7up").is_dir():
        clone = HERE
    elif "-h" in rest or "--help" in rest:
        clone = HERE
    else:
        home = Path(opts.home or os.environ.get("H7_HOME") or Path.home() / ".h7").resolve()
        clone = clone_standalone(home, opts.branch or BRANCH, opts.branch is not None)

    tools = HERE / "tools" if (HERE / "tools" / "h7up").is_dir() else clone / "tools"
    if not (tools / "h7up").is_dir():
        print(f"error: {clone} has no tools/h7up; check out a newer h7", file=sys.stderr)
        return 1
    sys.path.insert(0, str(tools))
    from h7up import cli  # noqa: E402

    home = ["--home", opts.home] if opts.home else []
    return cli.main(["install", "--clone", str(clone), *home, *rest])


if __name__ == "__main__":
    sys.exit(main())
