"""H7's own code as tokens: the baseline of h7.adam.lol/api/tokens.

The website's "tokens processed using H7" starts from the size of H7's own
code, which H7 helped write: the text files of each branch, at 4 bytes per
token, summed over the branches. api/_lib/tokens.mjs keeps the result as
DEFAULT_BASELINE (and H7_TOKENS_BASELINE overrides it on Vercel).

    python tools/count_code_tokens.py [REF ...]   (default: origin/staging origin/core-0.6)

Fetch the refs first (git fetch origin staging core-0.6). A text file is a
blob with no NUL byte in its first 8000 bytes, as git itself decides.
"""

from __future__ import annotations

import subprocess
import sys

BYTES_PER_TOKEN = 4
DEFAULT_REFS = ("origin/staging", "origin/core-0.6")
SNIFF = 8000


def is_text(data: bytes) -> bool:
    return b"\0" not in data[:SNIFF]


def tokens_of(size: int) -> int:
    return size // BYTES_PER_TOKEN


def blobs(ref: str) -> list[str]:
    out = subprocess.run(
        ["git", "ls-tree", "-r", "-z", "--format=%(objecttype) %(objectname)", ref],
        check=True,
        capture_output=True,
    ).stdout
    return [line.split(b" ")[1].decode() for line in out.split(b"\0") if line.startswith(b"blob ")]


def measure(ref: str) -> tuple[int, int, int]:
    """(text files, lines, bytes) of ref."""
    names = blobs(ref)
    proc = subprocess.Popen(
        ["git", "cat-file", "--batch"], stdin=subprocess.PIPE, stdout=subprocess.PIPE
    )
    assert proc.stdin and proc.stdout
    files = lines = size = 0
    for name in names:
        proc.stdin.write(name.encode() + b"\n")
        proc.stdin.flush()
        header = proc.stdout.readline().split()
        length = int(header[2])
        data = proc.stdout.read(length)
        proc.stdout.read(1)  # the newline after the contents
        if is_text(data):
            files += 1
            lines += data.count(b"\n")
            size += length
    proc.stdin.close()
    proc.wait()
    return files, lines, size


def main(argv: list[str]) -> int:
    refs = argv or list(DEFAULT_REFS)
    total = 0
    for ref in refs:
        files, lines, size = measure(ref)
        tokens = tokens_of(size)
        total += tokens
        print(f"{ref}: {files:,} text files, {lines:,} lines, {size:,} bytes = {tokens:,} tokens")
    print(f"baseline: {total} tokens")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
