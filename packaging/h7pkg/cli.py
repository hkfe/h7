"""``h7 plugin <command>``: the command line of the install engine."""

from __future__ import annotations

import argparse
import contextlib
import io
import json
import os
import subprocess
import sys

from . import codes, core, look, scaffold
from .core import Codes, fail

USAGE = """\
h7 plugin <command> [options]

  search [text]          List registry plugins, or those matching text
  info <name>            Show a plugin's details
  install <name>...      Install plugins and what they need from the signed
                         index, checking their signatures; first asks you
                         to allow what needs your consent (h7-server runs it)
  update [name...]       Update registry plugins from the signed index (all
                         without names; h7-server runs it)
  consent <name>...      Allow what installed plugins ask for that an
                         install left out (it shows the install prompt)
  remove <name>...       Remove plugins and keep their data by default
                         A removed default plugin stays removed
  list                   List installed plugins
  new <name> [--dir PATH]
                         Create a plugin in a new or empty folder
                         (h7-server plugin new runs it)
  check [path...]        Check plugin folders without running them:
                         manifest, layout, lint, docs and whether this H7
                         can start them (default: current folder;
                         h7-server plugin check runs it)
  test [path] [-k TEXT]  Run a plugin's tests/*.spec.luau headless, only the
                         cases whose name contains TEXT with -k (default:
                         current folder; h7-server plugin test runs it)
  types [path]           Copy H7's Luau definitions into .h7-types/
  pack [path] [--out DIR] [--json]
                         Build a plugin's registry tarball, named by its
                         SHA-256 (the same files give the same hash;
                         h7-server plugin pack runs it)
  publish [path] --dry-run [--out DIR]
                         Write the build and its index.json entry, as the
                         registry's publish does (h7-server plugin publish)

Options:
  --registry PATH|URL    Use this registry instead of the default one (for
                         install and update: a mirror of the signed index)
  --ref REF              The h7 branch or tag to read the registry from
                         (search and info)
  --force                Remove plugins even if you edited them
  --yes                  With install and update, allow what they ask for
                         without asking
  --purge                With remove, delete plugin data even if you already
                         removed the plugin. If H7 is running, it deletes
                         the data on its next read or write.
  --dev                  Reserved (no effect in this version)
"""


class Usage(Exception):
    """Words argparse refused, with its message."""


class _Parser(argparse.ArgumentParser):
    """Raises ``Usage`` where argparse would print and exit, so the
    refusal gets its code like every other usage line."""

    def error(self, message: str):  # type: ignore[override]
        raise Usage(f"{self.prog}: {message}")


def parser() -> argparse.ArgumentParser:
    p = _Parser(prog="h7 plugin", usage=USAGE, add_help=False)
    p.add_argument("command", nargs="?")
    p.add_argument("names", nargs="*")
    p.add_argument("--registry")
    p.add_argument("--ref")
    p.add_argument("--force", action="store_true")
    p.add_argument("-y", "--yes", action="store_true")
    p.add_argument("--purge", action="store_true")
    p.add_argument("--with", dest="features")
    p.add_argument("--dir")
    p.add_argument("--fix", action="store_true")
    p.add_argument("--no-fetch", dest="no_fetch", action="store_true")
    p.add_argument("--dev", action="store_true")
    p.add_argument("--update", action="store_true")
    p.add_argument("-k", dest="pattern")
    p.add_argument("-h", "--help", action="store_true")
    return p


def run(
    argv: list[str], env: dict[str, str] | None = None, interactive: bool = False
) -> tuple[int, list[str]]:
    """Runs a command; returns its exit code and output lines.
    ``interactive``: there is a terminal to ask the user in."""
    env = dict(os.environ) if env is None else env
    try:
        # Options may come anywhere: `remove --purge name` as `remove name --purge`.
        args = parser().parse_intermixed_args(argv)
    except Usage as e:
        code, lines = fail(Codes.USAGE, str(e))
        return code, [USAGE.rstrip(), "", *lines]
    if args.help or not args.command or args.command == "help":
        return 0, [USAGE.rstrip()]
    if args.purge and args.command != "remove":
        return fail(Codes.USAGE, "--purge is only for h7 plugin remove")
    # argparse accepts long option prefixes. Deletion needs an explicit opt-in.
    if args.purge and "--purge" not in argv:
        return fail(Codes.USAGE, "spell out --purge to delete plugin data")
    if args.yes and args.command not in ("install", "update", "consent"):
        return fail(Codes.USAGE, "--yes is only for h7 plugin install, update and consent")
    args.interactive = interactive
    try:
        if args.command in WRITES:
            with core.exclusive(core.h7_home(env)):
                recovered = core.recover(core.h7_home(env))
                code, lines = commands(args, env)
                return code, recovered + lines
        return commands(args, env)
    except (core.Failure, OSError) as e:
        return fail(Codes.FAILED, f"error: {e}")


#: Commands that change the plugin folder: one runs at a time per home.
WRITES = {"install", "update", "remove", "reset-defaults"}


def commands(args, env: dict[str, str]) -> tuple[int, list[str]]:
    """Runs one command; what the registry has to say (such as which ref it
    read) comes first."""
    # Local projects don't depend on the installed plugins or their lockfile.
    server = env.get("H7_SERVER")
    if args.command == "consent":
        if not args.names:
            return fail(Codes.USAGE, "usage: h7 plugin consent <name>... [--yes]")
        return consent(server, args.names, args.yes, env)
    if args.command == "new":
        if len(args.names) != 1 or args.fix:
            return fail(Codes.USAGE, "usage: h7 plugin new <name> [--dir PATH]")
        if args.features is not None:
            # H7 0.6's new writes one starting plugin (a command and a notice).
            return fail(Codes.NOT_IN_06, "h7 plugin new has no --with in H7 0.6: it writes one starting plugin")
        forward = ["plugin", "new", *args.names]
        if args.dir is not None:
            forward += ["--dir", args.dir]
        return scaffold.run_server(server, "new", forward)
    if args.command == "check":
        if args.dir is not None or args.features is not None:
            return fail(Codes.USAGE, "usage: h7 plugin check [path...]")
        if args.fix or args.no_fetch:
            # The Luau tool stages (and their fixes) are not in H7 0.6.
            return fail(Codes.NOT_IN_06, "--fix and --no-fetch are not in H7 0.6: h7 plugin check runs no Luau tools")
        paths = scaffold.as_paths(args.names or ["."])
        return scaffold.run_server(server, "check", ["plugin", "check", *paths])
    if args.command == "test":
        options = args.dir is not None or args.features is not None or args.fix or args.no_fetch
        if len(args.names) > 1 or options:
            return fail(Codes.USAGE, "usage: h7 plugin test [path] [-k TEXT]")
        if args.update:
            return fail(Codes.NOT_IN_06, "--update is not in H7 0.6: plugin specs have no snapshots")
        forward = ["plugin", "test", *scaffold.as_paths(args.names or ["."])]
        if args.pattern is not None:
            forward += ["-k", args.pattern]
        return scaffold.run_server(server, "test", forward)
    if args.command in scaffold.NOT_IN_06:
        why = scaffold.NOT_IN_06[args.command]
        return fail(Codes.NOT_IN_06, f"error: h7 plugin {args.command} is not in H7 0.6: {why}")
    if args.no_fetch and args.command != "check":
        return fail(Codes.USAGE, "--no-fetch is only for h7 plugin check")
    if (args.update or args.pattern is not None) and args.command != "test":
        return fail(Codes.USAGE, "--update and -k are only for h7 plugin test")
    if args.command == "types":
        options = args.dir is not None or args.features is not None or args.fix
        if len(args.names) > 1 or options:
            return fail(Codes.USAGE, "usage: h7 plugin types [path]")
        path = args.names[0] if args.names else "."
        target = scaffold.copy_types(core.h7_home(env), path)
        return 0, [f"copied {target}"]

    home = core.Home.open(core.h7_home(env))
    located: list[core.Registry] = []

    def registry() -> core.Registry:
        if not located:
            located.append(core.Registry.locate(home.path, args.registry, args.ref, env))
        return located[0]

    code, lines = command(args, home, registry, env.get("H7_VERSION"), env.get("H7_SERVER"), env)
    return code, (located[0].notes if located else []) + lines


def command(args, home: core.Home, registry, version, server, env=None) -> tuple[int, list[str]]:
    command, names = args.command, args.names
    try:
        if command == "search":
            return 0, core.search(" ".join(names), registry(), home, version)
        if command == "available":
            return 0, core.available(registry(), home)
        if command == "info":
            if len(names) != 1:
                return fail(Codes.USAGE, "usage: h7 plugin info <name>")
            return 0, core.info(names[0], registry(), home, version)
        if command == "install":
            if not names:
                return fail(Codes.USAGE, "usage: h7 plugin install <name>...")
            lines = core.install(
                names,
                registry(),
                home,
                force=args.force,
                h7_version=version,
                server=server,
                ask=getattr(args, "interactive", False),
                yes=args.yes,
            )
            return 0, lines or ["nothing to do: already installed"]
        if command == "update":
            return 0, core.update(
                names,
                registry(),
                home,
                force=args.force,
                h7_version=version,
                server=server,
                ask=getattr(args, "interactive", False),
                yes=args.yes,
            )
        if command == "remove":
            if not names:
                return fail(Codes.USAGE, "usage: h7 plugin remove <name>... [--purge]")
            return 0, core.remove(names, home, force=args.force, purge=args.purge)
        if command == "list":
            return 0, core.listing(home, env)
        if command == "reset-defaults":
            return 0, core.reset_defaults(names, server, force=args.force, home=home.path)
    except (core.Failure, OSError) as e:
        return fail(Codes.FAILED, f"error: {e}")
    code, lines = fail(Codes.USAGE, f"unknown command: {command}")
    return code, [*lines, "", USAGE.rstrip()]


def consent(server: str | None, names: list[str], yes: bool, env: dict[str, str]) -> tuple[int, list[str]]:
    """``h7 plugin consent``: ``h7-server plugin consent``, on this
    terminal (it asks y/N)."""
    if not server or not os.path.exists(server):
        return fail(Codes.FAILED, "error: h7 plugin consent needs H7_SERVER set to the h7-server executable")
    done = subprocess.run(
        [server, "plugin", "consent", *(["--yes"] if yes else []), *names],
        env={**env, "H7_HOME": str(core.h7_home(env))},
        creationflags=core.CREATE_NO_WINDOW if sys.platform == "win32" else 0,
    )
    return done.returncode, []


def run_json(stdin, stdout, env: dict[str, str] | None = None) -> int:
    """``--json``: the arguments come as a JSON list of strings on stdin
    (nothing is split on spaces, so a path or a range with spaces stays
    one argument), and the result goes to stdout as one JSON object,
    ``{"code": n, "lines": [...]}``. h7-server runs the handler this way."""
    try:
        argv = json.loads(stdin.read() or "null")
    except ValueError as e:
        argv, problem = None, f"error: the arguments are not JSON: {e}"
    else:
        problem = "error: the arguments must be a JSON list of strings"
    if isinstance(argv, list) and all(isinstance(a, str) for a in argv):
        # What would have gone to stderr (a usage error, a warning about
        # config.toml) comes first in the result.
        said = io.StringIO()
        with contextlib.redirect_stderr(said):
            code, lines = run(argv, env)
        lines = [line for line in said.getvalue().splitlines() if line.strip()] + lines
    else:
        code, lines = fail(Codes.USAGE, problem)
    stdout.write(json.dumps({"code": code, "lines": lines}) + "\n")
    stdout.flush()
    return code


def main(argv: list[str] | None = None) -> int:
    argv = sys.argv[1:] if argv is None else argv
    if argv == ["--json"]:
        stdin = open(sys.stdin.fileno(), encoding="utf-8", closefd=False)
        stdout = open(sys.stdout.fileno(), "w", encoding="utf-8", closefd=False)
        return run_json(stdin, stdout)
    if not sys.stdout.isatty():
        try:
            sys.stdout.reconfigure(encoding="utf-8", errors="replace")
            sys.stderr.reconfigure(encoding="utf-8", errors="replace")
        except (AttributeError, ValueError):
            pass
    try:
        code, lines = run(argv, interactive=sys.stdin.isatty())
    except KeyboardInterrupt:
        # Ctrl+C: what was half done is undone on the way out.
        return codes.INTERRUPTED
    out = sys.stderr if code else sys.stdout
    # Colour on a terminal, the lines as they are otherwise (look.py).
    look.show(argv[0] if argv else None, lines, out)
    return code
