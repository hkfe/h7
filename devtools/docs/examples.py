#!/usr/bin/env python3
"""Checks the plugin docs' Luau examples (design section 13.6: every
example type-checks in CI).

    python3 devtools/docs/examples.py extract --out DIR
    python3 devtools/docs/examples.py fetch --dest DIR     (Python 3.11+)
    python3 devtools/docs/examples.py check --tools DIR

A ```luau block in docs/plugins/guide/*.md or docs/plugins/api/*.md is a
whole file: it is written out as `<page>-<n>.luau` under `--!strict` and
checked. A ```lua block is a fragment and is not.

`check` type-checks the files with luau-lsp against the author bundle
(server/h7-api/types/h7.d.luau and h7-test.d.luau, which apigen writes).
Until that bundle exists it parses them with luau-compile instead, so a
syntax error still fails. `fetch` downloads both tools at the versions
pinned in tools/plugin-toolchain.toml and checks their SHA-256s.

Standard library only; `extract` and `check` run on Python 3.9.
"""

import argparse
import hashlib
import io
import os
import re
import shutil
import subprocess
import sys
import tempfile
import urllib.request
import zipfile
from dataclasses import dataclass
from pathlib import Path
from typing import Dict, List, Optional, Tuple

ROOT = Path(__file__).resolve().parents[2]
FOLDERS = ("docs/plugins/guide", "docs/plugins/api")
BUNDLE = "server/h7-api/types"
_FENCE = re.compile(r"^```\s*([\w+-]*)\s*$")


@dataclass
class Example:
    source: str  # "docs/plugins/guide/testing.md"
    line: int  # the first line of code
    code: str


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
                start = i + 1
                i = start
                while i < len(lines) and lines[i].strip() != "```":
                    i += 1
                if fence.group(1) == "luau":
                    found.append(Example(rel, start + 1, "".join(line + "\n" for line in lines[start:i])))
                i += 1
    return found


def extract(root: Path, out: Path) -> List[Path]:
    if out.exists():
        shutil.rmtree(out)
    out.mkdir(parents=True)
    counts: Dict[str, int] = {}
    files = []
    for example in find(root):
        stem = Path(example.source).stem
        counts[stem] = counts.get(stem, 0) + 1
        path = out / f"{stem}-{counts[stem]}.luau"
        code = example.code
        if code.startswith("--!strict\n"):
            code = code[len("--!strict\n") :]
        # The directive first, then where the block came from.
        text = f"--!strict\n-- {example.source}:{example.line}\n{code}"
        with open(path, "w", encoding="utf-8", newline="\n") as f:
            f.write(text)
        files.append(path)
    return files


def exe(name: str) -> str:
    return name + ".exe" if os.name == "nt" else name


def bundle(root: Path) -> Optional[Tuple[Path, Path]]:
    types = root / BUNDLE
    main, test = types / "h7.d.luau", types / "h7-test.d.luau"
    return (main, test) if main.is_file() and test.is_file() else None


def command(tools: Path, defs: Optional[Tuple[Path, Path]], files: List[Path]) -> List[str]:
    if defs is None:
        return [str(tools / exe("luau-compile")), "--null"] + [str(f) for f in files]
    return [
        str(tools / exe("luau-lsp")),
        "analyze",
        "--platform=standard",
        f"--definitions=@h7={defs[0]}",
        f"--definitions=@h7test={defs[1]}",
    ] + [str(f) for f in files]


def passed(code: int, output: str) -> bool:
    # luau-lsp only logs a definitions file it cannot read, and exits 0.
    return code == 0 and "Failed to read definitions file" not in output


def check(root: Path, tools: Path) -> int:
    work = Path(tempfile.mkdtemp())
    try:
        files = extract(root, work)
        if not files:
            print("examples: no ```luau blocks")
            return 0
        defs = bundle(root)
        if defs is None:
            print(f"examples: no author bundle in {BUNDLE} yet: parsing {len(files)} examples only")
        else:
            print(f"examples: type-checking {len(files)} examples against {BUNDLE}")
        result = subprocess.run(command(tools, defs, files), cwd=work, capture_output=True, text=True)
        output = result.stdout + result.stderr
        print(output, end="")
        if not passed(result.returncode, output):
            print("examples: failed (each file's second line names its page and line)", file=sys.stderr)
            return 1
        return 0
    finally:
        shutil.rmtree(work)


def pins(root: Path, platform: str) -> Dict[str, Tuple[str, str]]:
    """{tool: (url, sha256)} for luau-analyze (which ships luau-compile)
    and luau-lsp."""
    import tomllib

    data = tomllib.loads((root / "tools" / "plugin-toolchain.toml").read_text(encoding="utf-8"))
    out = {}
    for tool in ("luau-analyze", "luau-lsp"):
        build = data[tool]["builds"][platform]
        out[tool] = (build["url"], build["sha256"])
    return out


def fetch(root: Path, dest: Path, platform: str) -> int:
    dest.mkdir(parents=True, exist_ok=True)
    for tool, (url, sha) in pins(root, platform).items():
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
    p.add_argument("--platform", default="linux-x86_64")
    p = sub.add_parser("check", help="parse or type-check every example")
    p.add_argument("--tools", required=True, help="the folder holding luau-compile and luau-lsp")
    args = parser.parse_args(argv)
    root = Path(args.root)
    if args.cmd == "extract":
        files = extract(root, Path(args.out))
        print(f"examples: wrote {len(files)} files to {args.out}")
        return 0
    if args.cmd == "fetch":
        return fetch(root, Path(args.dest), args.platform)
    return check(root, Path(args.tools))


if __name__ == "__main__":
    sys.exit(main())
