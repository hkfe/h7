"""``python install.py`` and ``h7 update``: the command line."""

from __future__ import annotations

import argparse
import shutil
import sys
from pathlib import Path
from typing import Callable, Optional

from . import core
from .core import Failure, Home, Say, State, System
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
h7 update [--check | --rollback] [--timeout SEC]

  (no option)    Fetch the clone H7 was installed from, fast-forward it,
                 build, stop the server and switch to the new version
  --check        Only say whether there is an update
  --rollback     Stop the server and go back to the previous version
  --timeout SEC  How long to wait for the server to stop (30)
"""

Ask = Callable[[str], bool]


def ask_terminal(question: str) -> bool:
    if not sys.stdin or not sys.stdin.isatty():
        return False
    try:
        answer = input(f"{question} [Y/n] ").strip().lower()
    except EOFError:
        return False
    return answer in ("", "y", "yes")


def _parser(prog: str, usage: str) -> argparse.ArgumentParser:
    p = argparse.ArgumentParser(prog=prog, usage=usage, add_help=False)
    p.add_argument("-h", "--help", action="store_true")
    p.add_argument("--timeout", type=float, default=core.STOP_TIMEOUT)
    return p


def deploy(home: Home, state: State, source: Source, system: System, say: Say, timeout: float) -> str:
    """Builds the clone's HEAD (unless that version is built already),
    switches to it and seeds the default plugins. Returns its name. When
    that version is the one in use already, the server is left running:
    only ``install.json`` and ``bin/`` are written again. A clone with
    changes in no commit is always built, under a name of its own."""
    build = source.describe()
    name = build.name
    if not build.dirty and home.complete(name) and name == home.in_use() == state.current:
        say(f"{name} is installed already; h7-server keeps running")
        home.link(name)
        home.save(state)
        return name
    if not build.dirty and home.complete(name):
        say(f"{name} is built already")
    else:
        staged = home.staging()
        try:
            build = source.stage(staged, say)
            name = home.adopt(staged, build)
        finally:
            if staged.exists():
                shutil.rmtree(staged, ignore_errors=True)
    core.switch(home, state, name, system, say, timeout)
    core.seed(home, name, system, say)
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


def put_on_path(home: Home, system: System, say: Say, ask: Ask, yes: bool, skip: bool) -> None:
    bin_dir = home.bin
    if skip:
        say(f"left your PATH alone (--no-path); h7 is in {bin_dir}")
        return
    if core.WINDOWS:
        registry = system.registry()
        value = registry.get_path()[0] if registry else None

        def check() -> None:
            # A new terminal's PATH: the machine's, then the user's.
            assert registry is not None
            full = ";".join(p for p in (registry.get_system_path(), registry.get_path()[0]) if p)
            warn_if_shadowed(bin_dir, full, say, core._env_get(system.env, "PATHEXT"))

        if core.on_path(bin_dir, value, ";"):
            say(f"{bin_dir} is on your PATH")
            if registry is not None:
                check()
            return
        if registry is None:
            say(f"{bin_dir} is not on your PATH; add it to run h7 from anywhere")
            return
        if not yes and not ask(f"Add {bin_dir} to your PATH (HKCU\\Environment)?"):
            say(f"left your PATH alone; run h7 as {bin_dir / 'h7.cmd'}, or run install.py again with --yes")
            return
        core.add_to_user_path(bin_dir, registry)
        say(f"added {bin_dir} to your PATH; open a new terminal to use it")
        check()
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
        say("install.py: --clone is missing")
        return 2
    home = Home(Path(args.home).resolve() if args.home else core.h7_home(system.env))
    if args.home:
        system.env["H7_HOME"] = str(home.path)
    source = Source(Path(args.clone).resolve(), system)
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
    say(f"installed h7 {state.version} ({short(state.commit)}) in {home.folder(name)}")
    put_on_path(home, system, say, ask, args.yes, args.no_path)
    if state.branch is None:
        say("note: the clone is not on a branch, so `h7 update` cannot follow one")
    return 0


def update(argv: list[str], system: System, say: Say) -> int:
    p = _parser("h7 update", UPDATE_USAGE)
    p.add_argument("--check", action="store_true")
    p.add_argument("--rollback", action="store_true")
    args = p.parse_args(argv)
    if args.help:
        say(UPDATE_USAGE.rstrip())
        return 0
    if args.check and args.rollback:
        say("h7 update: --check and --rollback go separately")
        return 2
    home = Home(core.h7_home(system.env))
    state = home.load()
    if state is None or not state.current:
        raise Failure(
            f"H7 in {home.path} was not installed with install.py (no install.json), so h7 update "
            "cannot update it. From your h7 clone, run: python install.py"
        )
    if args.rollback:
        return rollback(home, state, system, say, args.timeout)
    if state.mode != "source":
        raise Failure(f"{home.state_file} says mode {state.mode!r}; this h7 update knows only source mode")
    if not state.clone:
        raise Failure(f"{home.state_file} names no clone; run python install.py from your h7 clone again")
    source = Source(Path(state.clone), system)
    say(f"checking {source.clone} for updates")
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
        say(f"H7 is up to date: {state.version} ({short(state.commit)}) on {check.upstream_name}")
        return 0
    if args.check:
        if check.behind:
            say(
                f"update available: {check.behind} new commit(s) on {check.upstream_name}, "
                f"{short(state.commit)} -> {short(check.upstream)}"
            )
        else:
            say(f"the clone is at {short(check.head)} and H7 runs {short(state.commit)}: h7 update would build it")
        reason = check.blocker(source.clone)
        if reason:
            say(f"but h7 update would stop: {reason}")
        return 0
    source.take(check)
    old = state.current
    name = deploy(home, state, source, system, say, args.timeout)
    say(f"updated H7 to {state.version} ({short(state.commit)}): {name}, from {old}")
    say("Run h7 to start it. To go back: h7 update --rollback")
    return 0


def rollback(home: Home, state: State, system: System, say: Say, timeout: float) -> int:
    previous = next((p for p in state.previous if home.complete(p)), None)
    if previous is None:
        raise Failure("there is no previous version to go back to")
    current = home.in_use() or state.current
    core.switch(home, state, previous, system, say, timeout)
    say(f"rolled back to {previous}; {current} is kept (h7 update --rollback goes back to it)")
    return 0


def run(
    argv: list[str],
    system: Optional[System] = None,
    say: Optional[Say] = None,
    ask: Optional[Ask] = None,
) -> int:
    system = system or System()
    say = say or print
    command, rest = (argv[0], argv[1:]) if argv else ("help", [])
    try:
        if command == "install":
            return install(rest, system, say, ask or ask_terminal)
        if command == "update":
            return update(rest, system, say)
    except SystemExit as e:  # argparse on a bad option
        return int(e.code or 2)
    except Failure as e:
        say(f"error: {e}")
        return 1
    except OSError as e:
        say(f"error: {e}")
        return 1
    say(INSTALL_USAGE.rstrip())
    say("")
    say(UPDATE_USAGE.rstrip())
    return 0 if command in ("help", "-h", "--help") else 2


def main(argv: Optional[list[str]] = None) -> int:
    if not sys.stdout.isatty():
        try:
            sys.stdout.reconfigure(encoding="utf-8", errors="replace")  # type: ignore[union-attr]
        except (AttributeError, ValueError):
            pass
    return run(sys.argv[1:] if argv is None else argv, say=lambda line: print(line, flush=True))
