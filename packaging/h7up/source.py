"""Source mode: builds come from a git clone of h7, built on this machine.

An origin of builds answers two questions, and ``update`` and ``install``
in ``cli`` ask nothing else of it:

- ``check(installed_commit)``: is there something newer, and may we take
  it (``Check``)?
- ``take(check)`` then ``stage(folder, say)``: move to it, and put a
  complete build (h7, h7-server, h7pkg/, h7up/) into an empty folder,
  returning its ``Build``.

Release mode (``release``: prebuilt archives from GitHub Releases,
checked against their SHA-256) is the second origin: it asks the Releases
API, then downloads, verifies and unpacks. Everything after that (moving
the build into ``versions/``, stopping the server, switching ``bin/``) is
shared.

Source mode never resets, stashes or forces: a clone with uncommitted
changes or unpushed commits is refused, and it only fast-forwards.
"""

from __future__ import annotations

import re
import uuid
from dataclasses import dataclass
from pathlib import Path
from typing import Optional

from . import ui
from .core import Build, Failure, Say, System

#: The folders the build (devtools/scripts/build, scripts/build before
#: 0.6.1) reads: a new untracked file in one goes into the build.
BUILT_FROM = (
    "Cargo.toml",
    "Cargo.lock",
    "clients/desktop/protocol",
    "server",
    "clients/tui",
    "plugins",
    "tools",
    "packaging",
    "scripts",
    "devtools/scripts",
    "devtools/fake-claude",
)

#: Branches H7 no longer moves on, and the branch that took over from each.
#: A clean clone on one of them is switched over by ``h7 update``.
RETIRED = {"preview-iteration02": "staging"}


def short(commit: Optional[str]) -> str:
    return (commit or "?")[:7]


def workspace_version(cargo_toml: str) -> Optional[str]:
    """``version`` under ``[workspace.package]``."""
    section = None
    for raw in cargo_toml.splitlines():
        line = raw.split("#", 1)[0].strip()
        if line.startswith("["):
            section = line.strip("[] ")
            continue
        if section == "workspace.package":
            m = re.match(r'version\s*=\s*"([^"]+)"', line)
            if m:
                return m.group(1)
    return None


@dataclass
class Check:
    """Where the clone stands against the branch it tracks."""

    branch: str
    upstream_name: str
    head: str
    upstream: str
    behind: int
    ahead: int
    dirty: list[str]
    installed: Optional[str]
    #: The commits ahead were all on a remote branch before the fetch: the
    #: upstream was rewritten (force-pushed), and none of them is the user's.
    rewritten: bool = False
    #: H7 runs a build of uncommitted changes, not ``installed`` itself.
    installed_dirty: bool = False

    @property
    def up_to_date(self) -> bool:
        return self.head == self.upstream and self.installed == self.upstream and not self.installed_dirty

    def blocker(self, clone: Path) -> Optional[str]:
        """Why the update may not go ahead, if it may not."""
        if self.dirty:
            listed = ", ".join(self.dirty[:5]) + (" ..." if len(self.dirty) > 5 else "")
            return (
                f"the clone at {clone} has uncommitted changes ({listed}). Commit or discard them "
                "yourself, then run `h7 update` again; it never resets or stashes."
            )
        if self.ahead and self.rewritten:
            return (
                f"{self.upstream_name} was rewritten (force-pushed): the clone at {clone} has "
                f"{self.ahead} commit(s) from its old history, none of them yours. To follow the "
                f"new history, run `git -C {clone} reset --keep {self.upstream_name}`, "
                "then `h7 update` again; it never resets by itself."
            )
        if self.ahead:
            return (
                f"the clone at {clone} has {self.ahead} commit(s) on {self.branch} that "
                f"{self.upstream_name} does not have. Push them, or move them to another branch, "
                "then run `h7 update` again; it only fast-forwards."
            )
        return None


class Source:
    def __init__(self, clone: Path, system: System):
        self.clone = clone
        self.system = system

    def git(self, *args: str, check: bool = True, strip: bool = True) -> str:
        env = self.system.env
        env.setdefault("GIT_TERMINAL_PROMPT", "0")
        done = self.system.run(["git", "-C", str(self.clone), *args])
        if check and done.returncode != 0:
            message = (done.stderr or done.stdout).strip() or f"exit code {done.returncode}"
            raise Failure(f"git {' '.join(args)} failed in {self.clone}: {message}")
        if done.returncode != 0:
            return ""
        return done.stdout.strip() if strip else done.stdout

    def ensure(self) -> None:
        if not (self.clone / ".git").exists():
            raise Failure(f"{self.clone} is not a git clone of h7")
        scripts = (self.clone / "devtools" / "scripts").is_dir() or (self.clone / "scripts").is_dir()
        if not (self.clone / "Cargo.toml").is_file() or not scripts:
            raise Failure(f"{self.clone} does not look like an h7 clone (no Cargo.toml or devtools/scripts/)")

    def branch(self) -> Optional[str]:
        name = self.git("rev-parse", "--abbrev-ref", "HEAD")
        return None if name in ("", "HEAD") else name

    def head(self) -> str:
        return self.git("rev-parse", "HEAD")

    def version(self) -> str:
        try:
            text = (self.clone / "Cargo.toml").read_text(encoding="utf-8")
        except OSError as e:
            raise Failure(f"cannot read {self.clone / 'Cargo.toml'}: {e}") from e
        version = workspace_version(text)
        if not version:
            raise Failure(f"no [workspace.package] version in {self.clone / 'Cargo.toml'}")
        return version

    def describe(self) -> Build:
        """The build the clone makes: HEAD, and whether changes not in it
        (``dirty``) go into it too."""
        dirty = uuid.uuid4().hex[:6] if self.dirty() else None
        return Build(self.version(), self.head(), self.branch(), dirty)

    def dirty(self) -> list[str]:
        """What the build would take that is in no commit: changed tracked
        files, and new files under the folders the build reads."""
        status = self.git("status", "--porcelain", "--untracked-files=no", strip=False)
        changed = [line[3:] for line in status.splitlines() if line.strip()]
        new = self.git(
            "ls-files", "--others", "--exclude-standard", "--", *BUILT_FROM, strip=False
        )
        return changed + [line for line in new.splitlines() if line.strip()]

    def check(self, installed: Optional[str]) -> Check:
        self.ensure()
        branch = self.branch()
        if branch is None:
            raise Failure(
                f"the clone at {self.clone} is not on a branch (detached HEAD). "
                "Check out the branch to follow, then run `h7 update` again."
            )
        remote = self.git("config", "--get", f"branch.{branch}.remote", check=False)
        merge = self.git("config", "--get", f"branch.{branch}.merge", check=False)
        if not remote or not merge:
            raise Failure(
                f"{branch} in {self.clone} tracks no remote branch, so there is nothing to update from. "
                f"Set one with `git -C {self.clone} branch --set-upstream-to=origin/{branch}`."
            )
        # Before the fetch: commits of HEAD that no remote branch had. None
        # means every commit came from a remote, so any the fetch leaves
        # "ahead" were dropped upstream, not made here.
        local = int(self.git("rev-list", "--count", "HEAD", "--not", "--remotes") or 0)
        # --prune: a branch deleted on the remote must not stay behind here
        # as a stale origin/<branch> that is always "up to date".
        self.git("fetch", "--prune", "--quiet")
        upstream_name = self.git("rev-parse", "--abbrev-ref", "--symbolic-full-name", "@{u}", check=False)
        if not upstream_name:
            gone = merge.removeprefix("refs/heads/")
            raise Failure(
                f"{branch} in {self.clone} follows {gone} on {remote}, and {remote} no longer has it "
                f"(it was merged or deleted). Switch the clone to the branch to follow now"
                f"{self._default_hint(remote)}, then run `h7 update` again."
            )
        head = self.head()
        upstream = self.git("rev-parse", "@{u}")
        behind = int(self.git("rev-list", "--count", "HEAD..@{u}") or 0)
        ahead = int(self.git("rev-list", "--count", "@{u}..HEAD") or 0)
        rewritten = ahead > 0 and local == 0
        return Check(branch, upstream_name, head, upstream, behind, ahead, self.dirty(), installed, rewritten)

    def leave_retired(self, say: Say, dry_run: bool = False) -> Optional[str]:
        """Moves a clone on a retired branch (``RETIRED``) to the branch that
        took over from it, and returns that branch. Only a clean clone with
        no commits of its own moves; otherwise it says how to switch and
        returns None."""
        branch = self.branch()
        to = RETIRED.get(branch or "")
        if not branch or not to:
            return None
        remote = self.git("config", "--get", f"branch.{branch}.remote", check=False) or "origin"
        local = int(self.git("rev-list", "--count", "HEAD", "--not", "--remotes") or 0)
        self.git("fetch", "--prune", "--quiet", remote)
        if not self.git("rev-parse", "-q", "--verify", f"refs/remotes/{remote}/{to}", check=False):
            return None
        how = f'`git -C "{self.clone}" switch {to}`'
        if dry_run:
            say(f"{branch} is frozen and H7 now moves on {to}: h7 update would switch the clone to {to}")
            return None
        if local or self.dirty():
            say(
                f"note: {branch} is frozen and H7 now moves on {to}, but the clone at {self.clone} has "
                f"changes or commits of its own, so it stays on {branch}. Commit or move them, run "
                f"{how}, then `h7 update` again."
            )
            return None
        if self.git("rev-parse", "-q", "--verify", f"refs/heads/{to}", check=False):
            self.git("switch", "--quiet", to)
        else:
            self.git("switch", "--quiet", "--track", f"{remote}/{to}")
        say(f"{branch} is frozen and H7 now moves on {to}: switched the clone at {self.clone} to {to}")
        return to

    def _default_hint(self, remote: str) -> str:
        """`` (git -C <clone> switch <default>)`` for the remote's default
        branch, if it says which."""
        listed = self.git("ls-remote", "--symref", remote, "HEAD", check=False)
        m = re.search(r"^ref: refs/heads/(\S+)\s+HEAD", listed, re.M)
        return f" (`git -C \"{self.clone}\" switch {m.group(1)}` for {remote}'s default branch)" if m else ""

    def take(self, check: Check) -> None:
        """Fast-forwards to the upstream; refuses anything else."""
        reason = check.blocker(self.clone)
        if reason:
            raise Failure(reason)
        if check.behind:
            self.git("merge", "--ff-only", "--quiet", "@{u}")

    def stage(self, folder: Path, say: Say) -> Build:
        """Builds HEAD with devtools/scripts/build into ``folder`` (``H7_DIST``)."""
        self.ensure()
        build = self.describe()
        say(
            ui.step(
                f"building h7 {build.version} ({short(build.commit)}) from {self.clone}",
                f"Building h7 {build.version}",
                f"{short(build.commit)} from {self.clone}",
                f"Built h7 {build.version}",
            )
        )
        env = dict(self.system.env)
        env["H7_DIST"] = str(folder)
        code = self.system.stream(self.system.build_command(self.clone), self.clone, env, lambda line: say(ui.live(f"  {line}")))
        if code != 0:
            raise Failure(f"the build failed (exit code {code}); see its output above")
        return build

