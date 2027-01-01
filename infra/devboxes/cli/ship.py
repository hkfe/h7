"""What gets sent to the box: the commit to build, a git bundle of the
commits the box's mirror of origin does not have, and a binary patch of
the uncommitted changes (untracked files included, .gitignore respected).

The bundle holds the commits not on any `origin` remote-tracking ref. With
no such refs, it holds HEAD's history since its merge base with
`origin/HEAD` or `origin/master` when one resolves, else all of HEAD's
history. The patch is built in a temporary index, so the real one is
never touched."""

import os
import shutil
import subprocess
import tempfile
from pathlib import Path

from . import DevboxError
from .remote import NO_WINDOW


class Shipment:
    def __init__(self, base, bundle, patch):
        self.base = base
        self.bundle = bundle  # bytes, or None when the box has every commit
        self.patch = patch  # bytes, empty for a clean tree


def git(cwd, args, env=None, check=True):
    full_env = dict(os.environ)
    full_env.update(env or {})
    try:
        result = subprocess.run(
            ["git", *args],
            cwd=str(cwd),
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            env=full_env,
            creationflags=NO_WINDOW,
        )
    except FileNotFoundError:
        raise DevboxError("git is not installed")
    if check and result.returncode != 0:
        raise DevboxError("git %s failed: %s" % (args[0], result.stderr.decode("utf-8", "replace").strip()))
    return result


def _out(result):
    return result.stdout.decode("utf-8", "replace").strip()


def _bundle(root, revs):
    return git(root, ["bundle", "create", "--quiet", "-", *revs]).stdout


def make_bundle(root, head):
    origin_refs = _out(git(root, ["for-each-ref", "--format=%(refname)", "refs/remotes/origin"]))
    if origin_refs:
        unpushed = _out(git(root, ["rev-list", "--max-count=1", head, "--not", "--remotes=origin"]))
        if not unpushed:
            return None
        result = git(root, ["bundle", "create", "--quiet", "-", "HEAD", "--not", "--remotes=origin"], check=False)
        if result.returncode == 0:
            return result.stdout
    for upstream in ("origin/HEAD", "origin/master"):
        found = git(root, ["merge-base", head, upstream], check=False)
        if found.returncode == 0:
            base = _out(found)
            if base == head:
                return None
            return _bundle(root, ["HEAD", "^" + base])
    return _bundle(root, ["HEAD"])


def make_patch(root):
    index = Path(_out(git(root, ["rev-parse", "--path-format=absolute", "--git-path", "index"])))
    tmp = tempfile.mkdtemp(prefix="devbox-index-")
    try:
        scratch = os.path.join(tmp, "index")
        if index.is_file():
            shutil.copyfile(str(index), scratch)
        env = {"GIT_INDEX_FILE": scratch}
        git(root, ["add", "-A"], env=env)
        return git(root, ["diff", "--cached", "--binary", "HEAD"], env=env).stdout
    finally:
        shutil.rmtree(tmp, ignore_errors=True)


def prepare(cwd):
    found = git(cwd, ["rev-parse", "--show-toplevel"], check=False)
    if found.returncode != 0:
        raise DevboxError("%s is not in a git repository" % cwd)
    root = Path(_out(found))
    head = _out(git(root, ["rev-parse", "HEAD"]))
    return Shipment(head, make_bundle(root, head), make_patch(root))
