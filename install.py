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
# Iteration 02 lives on preview-iteration02 until it reaches the default branch.
BRANCH = "preview-iteration02"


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


def clone_standalone(home: Path, branch: str) -> Path:
    clone = home / "src"
    if (clone / ".git").exists():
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
    known.add_argument("--branch", default=BRANCH)
    opts, rest = known.parse_known_args()

    if opts.clone:
        clone = Path(opts.clone).resolve()
    elif (HERE / ".git").exists() and (HERE / "tools" / "h7up").is_dir():
        clone = HERE
    elif "-h" in rest or "--help" in rest:
        clone = HERE
    else:
        home = Path(opts.home or os.environ.get("H7_HOME") or Path.home() / ".h7").resolve()
        clone = clone_standalone(home, opts.branch)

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
