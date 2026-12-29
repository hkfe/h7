#!/usr/bin/env python3
"""Checks the plugin docs' Luau examples (design section 13.6: every
example type-checks in CI).

    python3 devtools/docs/examples.py extract --out DIR
    python3 devtools/docs/examples.py fetch --dest DIR     (Python 3.11+)
    python3 devtools/docs/examples.py selftest --tools DIR
    python3 devtools/docs/examples.py check --tools DIR

The blocks in docs/plugins/guide/*.md (not the apigen reference pages):

- ```luau is a whole file, so it starts with `--!strict` on line 1, as
  `h7 plugin check` requires of every file: an author can copy it as it
  is. It is written out as `<page>-<n>.luau`, parsed and type-checked. A
  block whose second line is `-- tests/<name>.spec.luau` is a spec: only
  specs get the test globals.
- ```luau-fragment is a few lines out of a file. It is wrapped in a
  function and parsed, not type-checked (its names come from elsewhere).
- ```lua is real Lua (a Neovim config), and is skipped.

`check` first runs `selftest`: luau-compile on a good file and on one
that does not parse, then luau-lsp against a stand-in definitions file,
where a good example must pass and a bad one must fail. Then it
parses every example with luau-compile 0.748, the Luau the server runs
(luau-lsp has its own, newer Luau). Once the author bundle exists
(server/h7-api/types/h7.d.luau and h7-test.d.luau, which apigen writes) it
also type-checks the whole files with luau-lsp against it: luau-analyze
cannot load definitions files. A relative `require` in an example gets an
untyped stand-in module, since the module it names is not on the page.
`fetch` downloads both tools for this machine (or `--platform`) at the
versions pinned in devtools/plugins/plugin-toolchain.toml and checks their SHA-256s.

Standard library only; `extract`, `selftest` and `check` run on Python 3.9.
"""

import argparse
import hashlib
import io
import os
import platform as host
import re
import shutil
import subprocess
import sys
import tempfile
import urllib.request
import zipfile
from dataclasses import dataclass
from pathlib import Path
from typing import Dict, List, Optional, Sequence, Tuple

ROOT = Path(__file__).resolve().parents[2]
# Only the guides: the reference pages (docs/plugins/api, apigen's) show
# declarations such as `Id: string` in ```luau blocks, which do not parse
# as code. The author bundle apigen writes is type-checked instead.
FOLDERS = ("docs/plugins/guide",)
BUNDLE = "server/h7-api/types"
# The first word after ``` is the language; the rest of the line is ignored.
_FENCE = re.compile(r"^```\s*(\S*)")
_SPEC = re.compile(r"^--\s*tests/[\w./-]+\.spec\.luau\s*$")
STRICT = "--!strict"
_REQUIRE = re.compile(r"""\brequire\(\s*["'](\.\.?/[^"']+)["']\s*\)""")
FILE, FRAGMENT = "luau", "luau-fragment"


class ExamplesError(Exception):
    pass


@dataclass
class Example:
    source: str  # "docs/plugins/guide/testing.md"
    line: int  # the first line of code
    code: str
    kind: str = FILE  # FILE or FRAGMENT

    @property
    def spec(self) -> bool:
        lines = self.code.split("\n")
        return self.kind == FILE and len(lines) > 1 and bool(_SPEC.match(lines[1]))


@dataclass
class Written:
    path: Path
    example: Example


def find(root: Path) -> List[Example]:
    found = []
    for folder in FOLDERS:
        for path in sorted((root / folder).glob("*.md")):
            rel = f"{folder}/{path.name}"
            lines = path.read_text(encoding="utf-8").replace("\r\n", "\n").split("\n")
            i = 0
            while i < len(lines):
                fence = _FENCE.match(lines[i].strip())
                if not fence:
                    i += 1
                    continue
                opened = i + 1
                start = i + 1
                i = start
                while i < len(lines) and lines[i].strip() != "```":
                    i += 1
                if i == len(lines):
                    raise ExamplesError(f"{rel}:{opened}: this ``` fence is never closed")
                if fence.group(1) in (FILE, FRAGMENT):
                    code = "".join(line + "\n" for line in lines[start:i])
                    if fence.group(1) == FILE and code.split("\n", 1)[0].rstrip() != STRICT:
                        # `h7 plugin check` refuses a file without it on line 1
                        # (h7-manifest check/strict.rs), so a copied block would too.
                        raise ExamplesError(
                            f"{rel}:{start + 1}: a ```luau block is a whole file, so its first line must be {STRICT}"
                            " (a spec's marker goes on line 2)"
                        )
                    found.append(Example(rel, start + 1, code, fence.group(1)))
                i += 1
    return found


def stub_requires(path: Path, code: str, out: Path) -> None:
    """An untyped module for each relative require that resolves inside
    `out` to a file that does not exist."""
    for name in _REQUIRE.findall(code):
        target = Path(os.path.normpath(path.parent / (name + ".luau")))
        if out.resolve() in target.resolve().parents and not target.exists():
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_text("return {} :: any\n", encoding="utf-8")


def extract(root: Path, out: Path) -> List[Written]:
    """Whole files under `out` (specs under `out/tests`, so `../src/x`
    resolves inside `out`), fragments under `out/fragments`."""
    if out.exists():
        shutil.rmtree(out)
    out.mkdir(parents=True)
    counts: Dict[str, int] = {}
    written = []
    for example in find(root):
        stem = Path(example.source).stem
        counts[stem] = counts.get(stem, 0) + 1
        name = f"{stem}-{counts[stem]}.luau"
        where = f"{example.source}:{example.line}"
        code = example.code
        if example.kind == FRAGMENT:
            path = out / "fragments" / name
            text = f"-- {where}, a fragment: parsed inside a function\nreturn function(...)\n{code}end\n"
        else:
            path = out / "tests" / name if example.spec else out / name
            # The block's own --!strict first, then where it came from.
            first, rest = code.split("\n", 1)
            text = f"{first}\n-- {where}\n{rest}"
        path.parent.mkdir(parents=True, exist_ok=True)
        with open(path, "w", encoding="utf-8", newline="\n") as f:
            f.write(text)
        if example.kind == FILE:
            stub_requires(path, code, out)
        written.append(Written(path, example))
    return written


def exe(name: str) -> str:
    return name + ".exe" if os.name == "nt" else name


def bundle(root: Path) -> Optional[Tuple[Path, Path]]:
    types = root / BUNDLE
    main, test = types / "h7.d.luau", types / "h7-test.d.luau"
    return (main, test) if main.is_file() and test.is_file() else None


def lsp(tools: Path, definitions: Sequence[Tuple[str, Path]], files: Sequence[Path]) -> List[str]:
    return (
        [str(tools / exe("luau-lsp")), "analyze", "--platform=standard"]
        + [f"--definitions=@{name}={path}" for name, path in definitions]
        + [str(f) for f in files]
    )


def commands(tools: Path, defs: Optional[Tuple[Path, Path]], written: Sequence[Written]) -> List[List[str]]:
    """luau-compile over every example, then (with the bundle) luau-lsp
    over the plugin code and over the specs, which also get the test
    globals."""
    out = [[str(tools / exe("luau-compile")), "--null"] + [str(w.path) for w in written]]
    if defs is None:
        return out
    whole = [w for w in written if w.example.kind == FILE]
    code = [w.path for w in whole if not w.example.spec]
    specs = [w.path for w in whole if w.example.spec]
    if code:
        out.append(lsp(tools, [("h7", defs[0])], code))
    if specs:
        out.append(lsp(tools, [("h7", defs[0]), ("h7test", defs[1])], specs))
    return out


def passed(code: int, output: str) -> bool:
    # luau-lsp only logs a definitions file it cannot read, and exits 0.
    return code == 0 and "Failed to read definitions file" not in output


def run(cmd: List[str], cwd: Path) -> Tuple[bool, str]:
    result = subprocess.run(cmd, cwd=cwd, capture_output=True, text=True)
    output = result.stdout + result.stderr
    return passed(result.returncode, output), output


# A stand-in for the author bundle, so the luau-lsp path runs before
# apigen writes the real one.
STAND_IN = 'declare h7: {\n\tAnswer: (self: any) -> number,\n}\n'
STAND_IN_TEST = "declare function expect(value: any): any\n"
# (file, code, passes) for luau-compile, which only parses.
COMPILE_SELFTEST = [
    ("parses.luau", "local n = 1\nprint(n)\n", True),
    ("does-not-parse.luau", "local n = = 1\n", False),
]
# (file, code, spec, passes) for luau-lsp. Each runs on its own.
SELFTEST = [
    ("good.luau", "local n: number = h7:Answer()\nprint(n)\n", False, True),
    ("bad.luau", "local s: string = h7:Answer()\nprint(s)\n", False, False),
    ("uses-expect.luau", "expect(h7:Answer())\n", False, False),
    ("tests/uses-expect.luau", "expect(h7:Answer())\n", True, True),
    ("tests/requires.luau", 'local F = require("../src/format")\nexpect(F.duration(1))\n', True, True),
]


def selftest_count() -> int:
    return len(COMPILE_SELFTEST) + len(SELFTEST)


def selftest(tools: Path) -> List[str]:
    """What is wrong with the luau-compile parse and the luau-lsp path,
    checked against the stand-in: empty when the good examples pass and
    the bad ones fail."""
    work = Path(tempfile.mkdtemp())
    problems = []
    try:
        for name, code, passes in COMPILE_SELFTEST:
            path = work / name
            path.write_text(code, encoding="utf-8")
            ok, output = run([str(tools / exe("luau-compile")), "--null", str(path)], work)
            if ok != passes:
                want = "parse" if passes else "fail to parse"
                problems.append(f"selftest: luau-compile: {name} should {want}:\n{output}")
        main, test = work / "h7.d.luau", work / "h7-test.d.luau"
        main.write_text(STAND_IN, encoding="utf-8")
        test.write_text(STAND_IN_TEST, encoding="utf-8")
        for name, code, spec, passes in SELFTEST:
            path = work / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text("--!strict\n" + code, encoding="utf-8")
            stub_requires(path, code, work)
            defs = [("h7", main), ("h7test", test)] if spec else [("h7", main)]
            ok, output = run(lsp(tools, defs, [path]), work)
            if ok != passes or (not passes and "TypeError" not in output):
                want = "pass" if passes else "fail with a TypeError"
                problems.append(f"selftest: {name} should {want}:\n{output}")
    finally:
        shutil.rmtree(work)
    return problems


def check(root: Path, tools: Path) -> int:
    problems = selftest(tools)
    if problems:
        print("\n".join(problems), file=sys.stderr)
        return 1
    print(f"examples: the self-test passed ({selftest_count()} cases)")
    work = Path(tempfile.mkdtemp())
    try:
        try:
            written = extract(root, work)
        except ExamplesError as e:
            print(f"examples: {e}", file=sys.stderr)
            return 1
        if not written:
            # A moved guide folder or lost luau tags must not pass by checking nothing.
            print(f"examples: no ```luau blocks in {', '.join(FOLDERS)}", file=sys.stderr)
            return 1
        defs = bundle(root)
        if defs is None:
            print(f"examples: no author bundle in {BUNDLE} yet: parsing {len(written)} examples only")
        else:
            print(f"examples: parsing {len(written)} examples, then type-checking the whole files against {BUNDLE}")
        # Run every command, so a plugin code failure still type-checks the specs.
        failed = False
        for cmd in commands(tools, defs, written):
            ok, output = run(cmd, work)
            print(output, end="")
            failed = failed or not ok
        if failed:
            print("examples: failed (each file's first comment names its page and line)", file=sys.stderr)
            return 1
        return 0
    finally:
        shutil.rmtree(work)


def host_platform() -> str:
    """This machine's key in devtools/plugins/plugin-toolchain.toml, such as
    `windows-x86_64` or `macos-aarch64`."""
    system = {"Windows": "windows", "Darwin": "macos"}.get(host.system(), "linux")
    machine = host.machine().lower()
    arch = "aarch64" if machine in ("arm64", "aarch64") else "x86_64"
    return f"{system}-{arch}"


def pins(root: Path, platform: str) -> Dict[str, Tuple[str, str]]:
    """{tool: (url, sha256)} for luau-analyze (which ships luau-compile)
    and luau-lsp."""
    import tomllib

    data = tomllib.loads((root / "devtools" / "plugins" / "plugin-toolchain.toml").read_text(encoding="utf-8"))
    out = {}
    for tool in ("luau-analyze", "luau-lsp"):
        builds = data[tool]["builds"]
        if platform not in builds:
            raise ExamplesError(f"devtools/plugins/plugin-toolchain.toml has no {tool} build for {platform}")
        build = builds[platform]
        out[tool] = (build["url"], build["sha256"])
    return out


def fetch(root: Path, dest: Path, platform: str) -> int:
    try:
        tools = pins(root, platform)
    except ExamplesError as e:
        print(f"examples: {e}", file=sys.stderr)
        return 1
    dest.mkdir(parents=True, exist_ok=True)
    for tool, (url, sha) in tools.items():
        with urllib.request.urlopen(url, timeout=120) as response:
            data = response.read()
        got = hashlib.sha256(data).hexdigest()
        if got != sha:
            print(f"examples: {tool} from {url} has SHA-256 {got}, not the pinned {sha}", file=sys.stderr)
            return 1
        with zipfile.ZipFile(io.BytesIO(data)) as archive:
            archive.extractall(dest)
    for path in dest.iterdir():
        if path.is_file():
            path.chmod(0o755)
    return 0


def main(argv=None) -> int:
    parser = argparse.ArgumentParser(description="The plugin docs' Luau examples")
    parser.add_argument("--root", default=str(ROOT), help="the h7 repo")
    sub = parser.add_subparsers(dest="cmd", required=True)
    p = sub.add_parser("extract", help="write each example to a file")
    p.add_argument("--out", required=True)
    p = sub.add_parser("fetch", help="download the pinned luau-compile and luau-lsp")
    p.add_argument("--dest", required=True)
    p.add_argument("--platform", default=host_platform(), help="a key in devtools/plugins/plugin-toolchain.toml (default: this machine's)")
    p = sub.add_parser("selftest", help="run luau-compile and luau-lsp on good and bad stand-in files")
    p.add_argument("--tools", required=True, help="the folder holding luau-compile and luau-lsp")
    p = sub.add_parser("check", help="the self-test, then parse and type-check every example")
    p.add_argument("--tools", required=True, help="the folder holding luau-compile and luau-lsp")
    args = parser.parse_args(argv)
    root = Path(args.root)
    if args.cmd == "extract":
        try:
            written = extract(root, Path(args.out))
        except ExamplesError as e:
            print(f"examples: {e}", file=sys.stderr)
            return 1
        print(f"examples: wrote {len(written)} files to {args.out}")
        return 0
    if args.cmd == "fetch":
        return fetch(root, Path(args.dest), args.platform)
    if args.cmd == "selftest":
        problems = selftest(Path(args.tools))
        print("\n".join(problems) or f"examples: the self-test passed ({selftest_count()} cases)")
        return 1 if problems else 0
    return check(root, Path(args.tools))


if __name__ == "__main__":
    sys.exit(main())
