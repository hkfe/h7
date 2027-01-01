"""``python install.py`` and ``h7 update``: the command line."""

from __future__ import annotations

import argparse
import shutil
import sys
from pathlib import Path
from typing import Callable, Optional

from . import codes, core, ui
from .core import Codes, Failure, Home, Say, State, System
from .release import (
    CHANNELS,
    Release,
    Releases,
    archive_parts,
    channel_name,
    channel_of,
    known_channel,
    newer,
    no_build_message,
    parse_sums,
    preview_number,
    sha256_of,
    target_for,
    unpack_build,
)
from .source import Source, short

INSTALL_USAGE = """\
python install.py [--clone PATH] [--home PATH] [--yes] [--no-path]

Builds H7 from an h7 clone and installs it into <home>/versions/, with
<home>/bin/ on your PATH. <home> is H7_HOME, else ~/.h7.

  --clone PATH   The h7 clone to build (default: the one install.py is in)
  --home PATH    Install here instead of H7_HOME or ~/.h7
  --yes          Add <home>/bin to your PATH without asking
  --no-path      Leave your PATH alone
  --timeout SEC  How long to wait for a running server to stop (30)
"""

UPDATE_USAGE = """\
h7 update [--check | --rollback] [--channel NAME | --pre | --pr N] [--path]
          [--now] [--timeout SEC]

An H7 installed with install.py is rebuilt from its clone: fetch,
fast-forward, build. One unpacked from a release archive (zip or tar.gz)
downloads the latest GitHub release, checks its SHA-256 and unpacks it
into <home>/versions/ (the first time, leaving the unpacked folder as is).
Then both self-test the new version: h7-server --version and h7 --version
must say one version, h7up/__main__.py must be there, and a server started
in a temporary home must listen. A version that fails is refused and H7
stays as it is. Then, once no thread runs a turn or waits for an answer
(it lists those it waits for, and your windows say the update is ready),
they stop the server and switch <home>/bin to it.
One update runs at a time in a home: another waits for it, up to 5 minutes.

  (no option)     Update, as above
  --check         Only say whether there is an update
  --rollback      Stop the server and go back to the previous version
  --channel NAME  Releases: which builds to follow from now on, and switch
                  to it now: stable (releases), pre (releases and -rc
                  pre-releases), nightly (a build of staging, every night)
                  or nightly-v2 (a build of the v2 branch, every night)
  --pre           Releases: the same as --channel pre
  --pr N          Releases: try pull request N's preview build (the PR needs
                  the `preview` label); h7 update then follows its new
                  builds. Back to the releases: h7 update --channel stable
  --path          Releases: put <home>/bin on your PATH, as install.py does
  --now           Stop the server at once, even during a turn
  --timeout SEC   How long to wait for the server to stop (30)
"""

INSTALL_ARCHIVE_USAGE = """\
h7up install-archive ARCHIVE [--sums FILE] [--home PATH] [--channel NAME]
                     [--path | --no-path] [--timeout SEC]

Installs a release archive (h7-<version>-<target>.zip or .tar.gz) into
<home>/versions/<version> and switches <home>/bin to it, as h7 update does,
recording a release install in install.json so h7 update keeps it up to
date. install.sh and install.ps1 (https://h7.adam.lol) run it from the archive
they downloaded.

  --sums FILE    The release's SHA256SUMS: refuse the archive unless it matches
  --home PATH    Install here instead of H7_HOME or ~/.h7
  --channel      Which builds h7 update takes later: stable (the default),
                 pre, nightly, nightly-v2 or pr:<N>
  --path         Put <home>/bin on your PATH without asking
  --no-path      Leave your PATH alone
  --timeout SEC  How long to wait for a running server to stop (30)
"""

Ask = Callable[[str], bool]

#: What a package manager's ``packaged-by`` file (next to h7) says -> how
#: that package manager updates H7 (.github/scripts/packages.py, the
#: Docker image).
PACKAGED_BY = {
    "brew": "brew upgrade h7",
    "scoop": "close H7, run h7 stop, then scoop update h7",
    "winget": "winget upgrade hkfe.H7",
    "deb": "download the new .deb from https://github.com/hkfe/h7/releases and run: sudo apt install ./h7_<version>_<arch>.deb",
    "docker": "pull the new ghcr.io/hkfe/h7-server image and recreate the container",
}


def packaged_by(system: System) -> Optional[str]:
    """The package manager that installed the h7 that runs, from the
    ``packaged-by`` file next to it (through a symlink such as
    /usr/bin/h7 too); None when there is none."""
    folders = [system.unpacked()]
    exe = system.env.get("H7_UPDATE_EXE")
    if exe:
        try:
            folders.append(Path(exe).resolve().parent)
        except OSError:
            pass
    for folder in folders:
        if folder is None:
            continue
        # winget's portable packages keep the zip as it is: no packaged-by.
        if core.WINDOWS and "\\winget\\packages\\" in str(folder).lower() + "\\":
            return "winget"
        try:
            text = (folder / "packaged-by").read_text(encoding="utf-8", errors="replace").strip()
        except (FileNotFoundError, NotADirectoryError):
            continue
        except OSError:
            # There, but unreadable: still not ours to update.
            return "a package manager"
        if text:
            return text.split()[0]
    return None


def ask_terminal(question: str) -> bool:
    if not sys.stdin or not sys.stdin.isatty():
        return False
    try:
        answer = input(f"{question} [Y/n] ").strip().lower()
    except EOFError:
        return False
    return answer in ("", "y", "yes")


def settled(out: ui.Output, ask: Ask) -> Ask:
    """``ask``, once the running step on ``out`` has ended (its spinner
    would draw over the question)."""

    def asking(question: str) -> bool:
        out.settle()
        return ask(question)

    return asking


class Usage(Exception):
    """Words argparse refused: its message, and the usage it was given."""

    def __init__(self, message: str, usage: str):
        super().__init__(message)
        self.usage = usage


class _Parser(argparse.ArgumentParser):
    """Raises ``Usage`` where argparse would print and exit, so the
    refusal gets its code like every other usage line."""

    def error(self, message: str):  # type: ignore[override]
        raise Usage(f"{self.prog}: {message}", self.usage or "")


def _parser(prog: str, usage: str) -> argparse.ArgumentParser:
    p = _Parser(prog=prog, usage=usage, add_help=False)
    p.add_argument("-h", "--help", action="store_true")
    p.add_argument("--timeout", type=float, default=core.STOP_TIMEOUT)
    return p


def deploy(
    home: Home, state: State, source: Source, system: System, say: Say, timeout: float, idle: bool = False
) -> str:
    """Builds the clone's HEAD (unless that version is built already),
    switches to it. Returns its name. When
    that version is the one in use already, the server is left running:
    only ``install.json`` and ``bin/`` are written again. A clone with
    changes in no commit is always built, under a name of its own. It
    holds the home's update lock throughout (see ``Home.update_lock``).
    ``idle``: the server is stopped once every thread is idle."""
    with home.update_lock(say):
        return _deploy(home, state, source, system, say, timeout, idle)


def _deploy(home: Home, state: State, source: Source, system: System, say: Say, timeout: float, idle: bool) -> str:
    # Another update may have switched while this one waited for the lock
    # (or another install put H7 there from a release: refused).
    core.refresh(home, state)
    build = source.describe()
    name = build.name
    if not build.dirty and home.complete(name) and name == home.in_use() == state.current:
        say(ui.check(f"{name} is installed already; h7-server keeps running", f"{name} is installed already", "h7-server keeps running"))
        home.link(name)
        home.save(state)
        return name
    fresh = False
    if not build.dirty and home.complete(name):
        say(ui.check(f"{name} is built already", f"{name} is built already"))
    else:
        staged = home.staging()
        try:
            build = source.stage(staged, say)
            # Over the version in use (its folder was not whole): tested
            # before it takes that place, and the server stopped.
            name, fresh = core.adopt_tested(home, state, staged, build, system, say, timeout, idle=idle)
        finally:
            if staged.exists():
                shutil.rmtree(staged, ignore_errors=True)
    core.switch(home, state, name, system, say, timeout, fresh=fresh, idle=idle)
    return name


def warn_if_shadowed(bin_dir: Path, path: Optional[str], say: Say, pathext: str = "") -> None:
    """Says so when another ``h7`` comes before ``bin_dir`` on ``path``
    (an older one, such as ``cargo install``'s in ~/.cargo/bin)."""
    found = core.first_on_path("h7", path, core.WINDOWS, pathext)
    if found is None or core.on_path(bin_dir, str(found.parent), ";" if core.WINDOWS else ":"):
        return
    say(
        f"warning: {found} comes first on your PATH, so `h7` runs it, not the H7 in {bin_dir}. "
        f"Delete it (`cargo uninstall h7` if cargo installed it), or put {bin_dir} before "
        f"{found.parent} in your PATH."
    )


def stale_terminal_hint(env: dict[str, str]) -> str:
    """What to do so a terminal finds ``h7`` once the user's Path has it, for
    the program this runs in, which keeps the PATH it started with."""
    if core._env_get(env, "TERM_PROGRAM") == "vscode":
        return (
            "VS Code keeps the PATH it started with, so its terminals find h7 only after "
            "you quit VS Code (every window) and start it again"
        )
    if core._env_get(env, "WT_SESSION"):
        return "open a new Windows Terminal tab to use it"
    return (
        "open a new terminal window to use it; a program started before now "
        "(VS Code, an app launcher) needs a restart first"
    )


def check_new_terminals(home: Home, registry: core.UserEnvironment, system: System, say: Say) -> None:
    """Says which ``h7`` a terminal started from now on runs, read from the
    registry as Windows does, and what to do when this terminal's program
    keeps an older PATH (VS Code, Flow Launcher and the like never reread
    it, so a new terminal in them still has no h7)."""
    bin_dir = home.bin
    pathext = core._env_get(system.env, "PATHEXT")
    fresh = core.new_terminal_path(registry)
    found = core.first_on_path("h7", fresh, core.WINDOWS, pathext)
    if found is None:
        say(f"warning: a new terminal would still not find h7: {bin_dir} holds no h7.cmd")
        return
    if not core.on_path(bin_dir, str(found.parent), ";"):
        warn_if_shadowed(bin_dir, fresh, say, pathext)
        return
    if core.on_path(bin_dir, core._env_get(system.env, "PATH"), ";"):
        say(f"new terminals run h7 from {bin_dir}")
        return
    say(f"new terminals run h7 from {bin_dir}: {stale_terminal_hint(system.env)}")


def put_on_path(home: Home, system: System, say: Say, ask: Ask, yes: bool, skip: bool) -> None:
    bin_dir = home.bin
    if skip:
        say(f"left your PATH alone (--no-path); h7 is in {bin_dir}")
        return
    if core.WINDOWS:
        registry = system.registry()
        value = registry.get_path()[0] if registry else None
        if core.on_path(bin_dir, value, ";"):
            say(f"{bin_dir} is on your PATH")
            if registry is not None:
                check_new_terminals(home, registry, system, say)
            return
        if registry is None:
            say(f"{bin_dir} is not on your PATH; add it to run h7 from anywhere")
            return
        if not yes and not ask(f"Add {bin_dir} to your PATH (HKCU\\Environment)?"):
            say(f"left your PATH alone; run h7 as {bin_dir / 'h7.cmd'}, or run install.py again with --yes")
            return
        core.add_to_user_path(bin_dir, registry)
        say(f"added {bin_dir} to your PATH (HKCU\\Environment)")
        check_new_terminals(home, registry, system, say)
        return
    if core.on_path(bin_dir, system.env.get("PATH")):
        say(f"{bin_dir} is on your PATH")
        warn_if_shadowed(bin_dir, system.env.get("PATH"), say)
        return
    say("To run h7 from anywhere, add this line to your shell's startup file (~/.bashrc, ~/.zshrc):")
    say(f"  {core.shell_line(bin_dir)}")


def install(argv: list[str], system: System, say: Say, ask: Ask) -> int:
    p = _parser("install.py", INSTALL_USAGE)
    p.add_argument("--clone")
    p.add_argument("--home")
    p.add_argument("--yes", "-y", action="store_true")
    p.add_argument("--no-path", action="store_true")
    args = p.parse_args(argv)
    if args.help:
        say(INSTALL_USAGE.rstrip())
        return 0
    if not args.clone:
        return core.fail(say, Codes.USAGE, "install.py: --clone is missing", step=False)
    home = Home(Path(args.home).resolve() if args.home else core.h7_home(system.env))
    if args.home:
        system.env["H7_HOME"] = str(home.path)
    source = Source(Path(args.clone).resolve(), system)
    ui.header(say, "install.py", str(source.clone))
    source.ensure()
    state = home.load() or State()
    if state.mode != "source":
        raise Failure(f"{home.state_file} says mode {state.mode!r}; install.py installs from source only")
    state.mode = "source"
    state.clone = str(source.clone)
    state.branch = source.branch()
    dirty = source.dirty()
    if dirty:
        listed = ", ".join(dirty[:5]) + (" ..." if len(dirty) > 5 else "")
        say(f"note: the clone has changes in no commit ({listed}); this build includes them")
    name = deploy(home, state, source, system, say, args.timeout)
    say(
        ui.finish(
            f"installed h7 {state.version} ({short(state.commit)}) in {home.folder(name)}",
            f"H7 {state.version} is installed",
            f"{short(state.commit)} \u00b7 {home.folder(name)}",
        )
    )
    put_on_path(home, system, say, ask, args.yes, args.no_path)
    if state.branch is None:
        say("note: the clone is not on a branch, so `h7 update` cannot follow one")
    return 0


def update(argv: list[str], system: System, say: Say) -> int:
    p = _parser("h7 update", UPDATE_USAGE)
    p.add_argument("--check", action="store_true")
    p.add_argument("--rollback", action="store_true")
    p.add_argument("--pre", action="store_true")
    p.add_argument("--channel")
    p.add_argument("--pr")
    p.add_argument("--path", action="store_true")
    p.add_argument("--now", action="store_true")
    args = p.parse_args(argv)
    if args.help:
        say(UPDATE_USAGE.rstrip())
        return 0
    if args.check and args.rollback:
        return core.fail(say, Codes.USAGE, "h7 update: --check and --rollback go separately")
    picked = [
        flag
        for flag, given in (("--channel", args.channel), ("--pre", args.pre or None), ("--pr", args.pr))
        if given is not None
    ]
    if len(picked) > 1:
        return core.fail(say, Codes.USAGE, f"h7 update: {' and '.join(picked)} go separately")
    if args.rollback and picked:
        return core.fail(
            say,
            Codes.USAGE,
            f"h7 update: --rollback goes back to the previous version; {picked[0]} does not go with it",
        )
    args.want = None
    if args.pre:
        args.want = "pre"
    elif args.channel is not None:
        if args.channel not in CHANNELS:
            return core.fail(
                say, Codes.USAGE, f"h7 update: unknown channel {args.channel!r} (known: {', '.join(CHANNELS)}; or --pr N)"
            )
        args.want = args.channel
    elif args.pr is not None:
        number = preview_number("pr:" + args.pr.lstrip("#"))
        if number is None:
            return core.fail(say, Codes.USAGE, f"h7 update: --pr takes a pull request number, not {args.pr!r}")
        args.want = f"pr:{number}"
    manager = packaged_by(system)
    if manager is not None:
        how = PACKAGED_BY.get(manager, f"update it with {manager}")
        managed = f"h7 update: this H7 was installed by {manager}, which keeps it up to date: {how}"
        asked = [flag for flag, given in (("--rollback", args.rollback), ("--path", args.path)) if given]
        if args.want or asked:
            say(managed)
            managed = f"h7 update: {(asked or ['--channel, --pre and --pr'])[0]} cannot change an install {manager} manages"
        # It updated nothing, so it is no success (error codes spec 16).
        return core.fail(say, Codes.MANAGED, managed)
    home = Home(core.h7_home(system.env))
    state = home.load()
    if state is None and not args.rollback:
        unpacked = system.unpacked()
        if unpacked is not None:
            return update_release(home, None, unpacked, args, system, say)
    if state is None or not state.current:
        raise Failure(
            f"H7 in {home.path} was not installed with install.py (no install.json), and this h7 "
            "is not one unpacked from a release archive, so h7 update cannot update it. "
            "From your h7 clone, run: python install.py"
        )
    if args.rollback:
        return rollback(home, state, system, say, args.timeout, idle=not args.now)
    if state.mode == "release":
        return update_release(home, state, None, args, system, say)
    if state.mode != "source":
        raise Failure(f"{home.state_file} says mode {state.mode!r}; this h7 update knows source and release")
    if args.want or args.path:
        return core.fail(
            say,
            Codes.USAGE,
            "h7 update: --channel, --pre, --pr and --path are for H7 installed from a release; "
            "this one builds from a clone (to try a pull request, check out its branch there)",
        )
    if args.check:
        return _update_source(home, state, args, system, say)
    # One update at a time from here: another must not move the clone (its
    # fast-forward) while this one builds it.
    with home.update_lock(say):
        return _update_source(home, home.load() or state, args, system, say)


def _update_source(home: Home, state: State, args, system: System, say: Say) -> int:
    """Source mode: fetch, fast-forward, build, switch. All but ``--check``
    runs under the update lock."""
    if not state.clone:
        raise Failure(f"{home.state_file} names no clone; run python install.py from your h7 clone again")
    source = Source(Path(state.clone), system)
    ui.header(say, "h7 update --check" if args.check else "h7 update", f"{state.version} \u00b7 from {source.clone}")
    say(ui.step(f"checking {source.clone} for updates", "Checking for updates", str(source.clone), "Checked for updates"))
    source.ensure()
    on = source.branch()
    if state.branch and on and on != state.branch:
        raise Failure(
            f"the clone at {source.clone} is on {on}, and H7 was installed from {state.branch}. "
            f"Check out {state.branch} to update it, or run python install.py from the clone "
            f"to follow {on} instead."
        )
    moved = source.leave_retired(say, dry_run=args.check)
    if moved:
        # The clone now follows the branch that took over: so does H7.
        state.branch = moved
        home.save(state)
    check = source.check(state.commit)
    check.installed_dirty = state.dirty
    if check.up_to_date:
        say(
            ui.finish(
                f"H7 is up to date: {state.version} ({short(state.commit)}) on {check.upstream_name}",
                "H7 is up to date",
                f"{state.version} ({short(state.commit)}) on {check.upstream_name}",
            )
        )
        return 0
    if args.check:
        if check.behind:
            say(
                ui.finish(
                    f"update available: {check.behind} new commit(s) on {check.upstream_name}, "
                    f"{short(state.commit)} -> {short(check.upstream)}",
                    "An update is available",
                    f"{check.behind} new commit(s) on {check.upstream_name}, "
                    f"{short(state.commit)} \u2192 {short(check.upstream)}",
                )
            )
        else:
            say(f"the clone is at {short(check.head)} and H7 runs {short(state.commit)}: h7 update would build it")
        reason = check.blocker(source.clone)
        if reason:
            say(f"but h7 update would stop: {reason}")
        return 0
    source.take(check)
    old = state.current
    name = deploy(home, state, source, system, say, args.timeout, idle=not args.now)
    say(
        ui.finish(
            f"updated H7 to {state.version} ({short(state.commit)}): {name}, from {old}",
            f"H7 {state.version} is ready",
            f"{old} \u2192 {name} \u00b7 {home.folder(name)}",
        )
    )
    say(
        ui.next_steps(
            "Run h7 to start it. To go back: h7 update --rollback",
            [("Run ", "h7", " to start"), ("Undo: ", "h7 update --rollback", "")],
        )
    )
    return 0


def install_archive(argv: list[str], system: System, say: Say, ask: Ask) -> int:
    p = _parser("h7up install-archive", INSTALL_ARCHIVE_USAGE)
    p.add_argument("archive", nargs="?")
    p.add_argument("--sums")
    p.add_argument("--home")
    p.add_argument("--channel", default="stable")
    p.add_argument("--path", action="store_true")
    p.add_argument("--no-path", action="store_true")
    args = p.parse_args(argv)
    if args.help:
        say(INSTALL_ARCHIVE_USAGE.rstrip())
        return 0
    if not args.archive:
        return core.fail(say, Codes.USAGE, "h7up install-archive: the archive is missing", step=False)
    if not known_channel(args.channel):
        return core.fail(
            say,
            Codes.USAGE,
            f"h7up install-archive: unknown channel {args.channel!r} (known: {', '.join(CHANNELS)}, pr:<N>)",
            step=False,
        )
    archive = Path(args.archive).resolve()
    parts = archive_parts(archive.name)
    if parts is None:
        raise Failure(f"{archive.name} is not named like a release archive (h7-<version>-<target>.zip or .tar.gz)")
    if not archive.is_file():
        raise Failure(f"{archive} does not exist")
    version, target = parts
    if args.sums:
        expected = parse_sums(Path(args.sums).read_text(encoding="utf-8", errors="replace")).get(archive.name)
        if not expected:
            raise Failure(f"{args.sums} does not list {archive.name}")
        got = sha256_of(archive)
        if got != expected:
            raise Failure(
                f"{archive.name} is not the file SHA256SUMS lists: its SHA-256 is {got}, "
                f"SHA256SUMS says {expected}. Nothing was installed."
            )
    home = Home(Path(args.home).resolve() if args.home else core.h7_home(system.env))
    if args.home:
        system.env["H7_HOME"] = str(home.path)
    state = home.load()
    if state is not None and state.mode != "release":
        raise Failure(
            f"{home.state_file} says H7 there is built from source ({state.clone or 'a clone'}); "
            "h7 update keeps that one up to date. Install the release into another folder, "
            "or delete that install first."
        )
    state = state or State(mode="release")
    state.mode, state.channel, state.clone, state.branch = "release", args.channel, None, None
    build = core.Build(version, "")
    with home.update_lock(say):
        # Another install may have put H7 there while this one waited: one
        # from source is refused, another release's versions are kept.
        core.refresh(home, state)
        folder = home.folder(build.name)
        fresh = False
        if home.complete(build.name) and home.build_of(build.name) is not None:
            say(ui.check(f"{build.name} is installed already", f"{build.name} is installed already"))
            name = build.name
        elif core.replaces_in_use(home, state, build.name) and folder.exists():
            # Its server may run from it.
            raise Failure(
                f"{build.name} is the version in use, and {folder} is not a whole build. "
                f"Nothing was changed. Run `h7 stop`, delete {folder}, then run this again."
            )
        else:
            staged = home.staging()
            try:
                unpacked = unpack_build(archive, staged / "unpacked")
                # Over the version in use: a switch to it tests nothing, so
                # it is tested here, before it takes that place.
                name, fresh = core.adopt_tested(home, state, unpacked, build, system, say, args.timeout)
            finally:
                shutil.rmtree(staged, ignore_errors=True)
        core.switch(home, state, name, system, say, args.timeout, fresh=fresh)
    say(
        ui.finish(
            f"installed h7 {version} ({target}) in {home.folder(name)}",
            f"H7 {version} is installed",
            f"{target} \u00b7 {home.folder(name)}",
        )
    )
    put_on_path(home, system, say, ask, args.path, args.no_path)
    return 0


def running_version(folder: Path, system: System) -> str:
    """What ``h7 --version`` in ``folder`` says it is, without the build
    metadata (``0.6.0+abc1234`` is ``0.6.0``)."""
    try:
        done = system.run(system.tool(folder, "h7") + ["--version"])
    except OSError as e:
        raise Failure(f"cannot run {folder / ('h7' + core.EXE)} --version: {e}") from e
    words = (done.stdout or "").split()
    if done.returncode != 0 or len(words) < 2 or words[0] != "h7":
        raise Failure(f"`h7 --version` in {folder} did not say its version: {(done.stdout or done.stderr).strip()}")
    return words[1].split("+", 1)[0]


def update_release(
    home: Home, state: Optional[State], unpacked: Optional[Path], args, system: System, say: Say
) -> int:
    """Release mode. ``state`` is None when H7 runs from an unpacked archive
    in ``unpacked`` that the home has no record of: that install is adopted.
    The new version goes into ``<home>/versions/``; ``unpacked`` is only
    read (on Windows its running h7.exe is locked anyway)."""
    adopting = state is None
    # What this update decides from: checked again under the lock.
    seen = _seen(state)
    following = (state.channel if state else None) or "stable"
    if not known_channel(following):
        following = "stable"
    channel = args.want or following
    # Asked for another channel than the one followed: take its build even
    # when it is older (from nightly or a preview back to stable).
    switching = channel != following
    os_name, machine = system.platform()
    target = target_for(os_name, machine)
    if target is None:
        raise Failure(no_build_message(os_name, machine))
    if adopting:
        assert unpacked is not None
        current = running_version(unpacked, system)
    else:
        assert state is not None
        current = state.version or "?"
    ui.header(say, "h7 update --check" if args.check else "h7 update", f"{current} \u00b7 {channel_name(channel)}")
    if not adopting:
        here = system.unpacked()
        if here is not None and home.versions.resolve() not in here.resolve().parents:
            say(
                f"note: this h7 runs from {here}, not from {home.bin}, which H7 updates. "
                f"Put {home.bin} on your PATH instead of {here}."
            )
    if switching:
        say(f"switching from the {channel_name(following)} to the {channel_name(channel)}")
    say(
        ui.step(
            f"checking {Releases(system.env).api} for a newer build than {current} ({channel_name(channel)})",
            "Checking for updates",
            channel_name(channel),
            "Checked for updates",
        )
    )
    release = Releases(system.env).latest(channel)
    if release is None and switching:
        raise Failure(f"there is no build on the {channel_name(channel)} yet; H7 stays on {current}")
    if release is None or not (newer(release.version, current) or (switching and release.version != current)):
        latest = f" (latest: {release.version})" if release else ""
        ui.rich_only(say, ui.done("", detail="no newer build"))
        say(ui.finish(f"H7 is up to date: {current}{latest}", "H7 is up to date", f"{current} \u00b7 {channel_name(channel)}"))
        if switching and not args.check and not adopting:
            assert state is not None
            with home.update_lock(say):
                # Read again under the lock: another update or a rollback
                # may have switched, maybe to a build of another channel.
                saved = home.load()
                _check_seen(saved, seen)
                assert saved is not None
                saved.channel = channel
                home.save(saved)
            say(f"h7 update follows the {channel_name(channel)} from now on")
        elif switching and not args.check:
            say(
                f"nothing was installed, so nothing records the {channel_name(channel)} yet: "
                "h7 update follows it once it has a build to install"
            )
        if args.path and not args.check and not adopting:
            put_on_path(home, system, say, lambda q: True, True, False)
        return 0
    if args.check:
        ui.rich_only(say, ui.done("", detail=f"{current} \u2192 {release.version}"))
        say(
            ui.finish(
                f"update available: {current} \u2192 {release.version}",
                f"H7 {release.version} is available",
                f"{current} \u2192 {release.version}",
            )
        )
        say(f"  {release.url}")
        if adopting:
            say(f"h7 update installs it into {home.versions} and leaves {unpacked} as it is")
        ui.rich_only(say, ui.next_steps("", [("Install it: ", "h7 update", "")]))
        return 0
    ui.rich_only(say, ui.done("", detail=f"{current} \u2192 {release.version}"))
    if adopting:
        state = State(mode="release")
    assert state is not None
    state.mode, state.channel, state.clone, state.branch = "release", channel, None, None
    with home.update_lock(say):
        _check_seen(home.load(), seen)
        stopper = unpacked if adopting else None
        name, fresh = deploy_release(
            home, state, release, target, system, say, args.timeout, stopper, idle=not args.now
        )
        if adopting:
            assert unpacked is not None
            kept = keep_unpacked(home, unpacked, current, say)
            if kept:
                state.current = kept
        # Adopting, the version in use is the unpacked one, kept or not.
        core.switch(
            home,
            state,
            name,
            system,
            say,
            args.timeout,
            stopper,
            replacing=current if adopting else None,
            fresh=fresh,
            idle=not args.now,
        )
    say(
        ui.finish(
            f"updated H7 to {release.version}, from {current}: {home.folder(name)}",
            f"H7 {release.version} is ready",
            f"{current} \u2192 {release.version} \u00b7 {home.folder(name)}",
        )
    )
    number = preview_number(channel)
    if number is not None:
        say(
            f"This is a preview of pull request #{number}, not a release. h7 update takes its new "
            "builds; to go back to the releases: h7 update --channel stable (or h7 update --rollback)"
        )
    elif channel == "nightly" and channel_of(release.version, None) == "nightly":
        say("This is a nightly build of staging. To go back to the releases: h7 update --channel stable")
    elif channel == "nightly-v2" and channel_of(release.version, None) == "nightly-v2":
        say(
            "This is a nightly build of v2, the 0.5.0 work in progress. Back to the staging nightly: "
            "h7 update --channel nightly; to the releases: h7 update --channel stable"
        )
    if adopting:
        say(
            f"H7 now lives in {home.path}: {unpacked} is left as it is, and still holds {current}. "
            f"Run h7 from {home.bin} from now on: put it on your PATH in place of {unpacked} "
            "(h7 update --path does it), then you may delete that folder."
        )
    if args.path:
        put_on_path(home, system, say, lambda q: True, True, False)
    say(
        ui.next_steps(
            "Run h7 to start it. To go back: h7 update --rollback",
            [("Run ", "h7", " to start"), ("Undo: ", "h7 update --rollback", "")],
        )
    )
    return 0


def _seen(state: Optional[State]) -> Optional[tuple]:
    """What of ``install.json`` an update picks its release from."""
    return None if state is None else (state.current, state.version, state.channel)


def _check_seen(saved: Optional[State], seen: Optional[tuple]) -> None:
    """Raises ``Failure`` when another update or a rollback switched while
    this one waited for the lock: the release it picked may now be older
    than the one in use, or on another channel."""
    if _seen(saved) == seen:
        return
    now = f"{saved.current} on the {channel_name(saved.channel or 'stable')}" if saved else "another version"
    raise Failure(
        f"another h7 update changed H7 while this one waited (it now runs {now}). "
        "Nothing was changed: run h7 update again."
    )


def keep_unpacked(home: Home, unpacked: Path, version: str, say: Say) -> Optional[str]:
    """Copies the unpacked archive H7 ran from into ``versions/<version>``,
    so ``h7 update --rollback`` can go back to it. Returns its name, or None
    when it could not be copied (the update goes on without it)."""
    name = version
    if home.complete(name):
        return name
    staged = home.staging()
    try:
        shutil.copytree(unpacked, staged / "build")
        return home.adopt(staged / "build", core.Build(version, ""))
    except (OSError, Failure) as e:
        say(f"warning: could not keep a copy of {unpacked} to roll back to: {e}")
        return None
    finally:
        shutil.rmtree(staged, ignore_errors=True)


def deploy_release(
    home: Home,
    state: State,
    release: Release,
    target: str,
    system: System,
    say: Say,
    timeout: float,
    stopper: Optional[Path] = None,
    idle: bool = False,
) -> tuple[str, bool]:
    """Puts ``release``'s build for ``target`` into ``versions/<version>``,
    unless it is there already. Returns its name, and whether it took the
    place of the version in use (see ``core.adopt_tested``: then it was
    self-tested and the server stopped first). Under the update lock."""
    build = core.Build(release.version, "")
    if home.complete(build.name):
        say(ui.check(f"{build.name} is downloaded already", "Downloaded already", build.name))
        return build.name, False
    staged = home.staging()
    try:
        folder = Releases(system.env).stage(release, target, staged, say)
        return core.adopt_tested(home, state, folder, build, system, say, timeout, stopper, idle)
    finally:
        shutil.rmtree(staged, ignore_errors=True)


def rollback(home: Home, state: State, system: System, say: Say, timeout: float, idle: bool = False) -> int:
    with home.update_lock(say):
        # Read again under the lock: another update may have switched.
        return _rollback(home, home.load() or state, system, say, timeout, idle)


def _rollback(home: Home, state: State, system: System, say: Say, timeout: float, idle: bool) -> int:
    previous = next((p for p in state.previous if home.complete(p)), None)
    if previous is None:
        raise Failure("there is no previous version to go back to")
    current = state.current or home.in_use()
    if state.mode == "release":
        # The channel goes back with the version: rolling back from a
        # preview to the release before it follows the releases again.
        state.channel = channel_of(previous, state.channel)
    ui.header(say, "h7 update --rollback", f"{current} \u2192 {previous}")
    core.switch(home, state, previous, system, say, timeout, idle=idle)
    say(
        ui.finish(
            f"rolled back to {previous}; {current} is kept (h7 update --rollback goes back to it)",
            f"H7 {previous} is back",
            f"{current} is kept \u00b7 h7 update --rollback goes back to it",
        )
    )
    return 0


def run(
    argv: list[str],
    system: Optional[System] = None,
    say: Optional[Say] = None,
    ask: Optional[Ask] = None,
) -> int:
    system = system or System()
    say = say or print
    if isinstance(say, ui.Output):
        ask = settled(say, ask or ask_terminal)
    command, rest = (argv[0], argv[1:]) if argv else ("help", [])
    # The next steps of the update codes name h7 update: install.py and
    # install-archive say only the code.
    updating = command == "update"
    try:
        if command == "install":
            return install(rest, system, say, ask or ask_terminal)
        if command == "update":
            try:
                return update(rest, system, say)
            except KeyboardInterrupt:
                # Ctrl+C, most often while it waits for idle threads.
                say(
                    ui.failed(
                        "stopped: nothing was switched, H7 stays on the old version",
                        "Stopped",
                        "Nothing was switched: H7 stays on the old version.",
                    )
                )
                return codes.INTERRUPTED
        if command == "install-archive":
            return install_archive(rest, system, say, ask or ask_terminal)
    except Usage as e:
        say(e.usage.rstrip())
        say("")
        return core.fail(say, Codes.USAGE, str(e), step=updating)
    except Failure as e:
        return core.fail(say, Codes.FAILED, f"error: {e}", step=updating)
    except OSError as e:
        return core.fail(say, Codes.IO, f"error: {e}", step=updating)
    say(INSTALL_USAGE.rstrip())
    say("")
    say(UPDATE_USAGE.rstrip())
    say("")
    say(INSTALL_ARCHIVE_USAGE.rstrip())
    return 0 if command in ("help", "-h", "--help") else codes.exit_status(Codes.USAGE)


def main(argv: Optional[list[str]] = None) -> int:
    if not sys.stdout.isatty():
        try:
            sys.stdout.reconfigure(encoding="utf-8", errors="replace")  # type: ignore[union-attr]
        except (AttributeError, ValueError):
            pass
    out = ui.Output()
    code = 1
    try:
        code = run(sys.argv[1:] if argv is None else argv, say=out)
        return code
    finally:
        out.close(ok=code == 0)
