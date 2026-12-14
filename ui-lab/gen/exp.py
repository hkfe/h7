#!/usr/bin/env python3
"""H7 UI lab, batch `exp` (experimental layouts).

Builds each mockup as two exact 120x40 grids of styled cells and writes
variants/exp-NN/index.html + meta.json. Stdlib only.

    python gen/exp.py          # build all, then verify
    python gen/exp.py --check  # verify only
"""
import html
import json
import pathlib
import re
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
OUT = ROOT / "variants"
W, H = 120, 40
DIRECTION = "Experimental layouts"

# ---------------------------------------------------------------- palette
BG = "#0c0c0c"
FG = "#cccccc"
WHITE = "#eeeeee"
GREY = "#808080"
DGREY = "#5a5a5a"
FAINT = "#333333"
RED = "#e8737b"
GREEN = "#98c379"
YELLOW = "#e5c07b"
C_KW = "#c792ea"
C_STR = "#a9d18e"
C_NUM = "#f2a272"
C_FN = "#82aaff"

ALLOWED = set(chr(c) for c in range(32, 127)) | set(
    "─│┌┐└┘├┤┬┴┼╭╮╰╯═║╔╗╚╝╠╣█▀▄▌▐░▒▓●○◆◇▸▹►❯›•·…↑↓←→✓×⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏★☆♦¶§")

# ---------------------------------------------------------------- content
FOLDER = "~\\Documents\\workspaces\\h7-test"
MODEL = "opus 5.5"
VERSION = "v0.1.0"
RECENT = [("fix login button", "2m ago"), ("add goodbye function", "1h ago"),
          ("refactor parser", "yesterday"), ("write the release notes", "3d ago")]
WAYS = [("type a message", "start a new chat"), ("ctrl+r", "recent chats"),
        ("/", "commands"), ("?", "shortcuts")]
USER1 = "make hello.py take a name"
USER2 = "now run the tests"
DIFF = [("-", "    print('hello')"),
        ("+", "    name = sys.argv[1] if len(sys.argv) > 1 else 'world'"),
        ("+", "    print(f'hello, {name}')")]
TEXT1 = "I'll update **hello.py** to read a name from the command line."
HEAD = "What changed"
BULLETS = ["reads the **first argument** with `sys.argv`",
           "falls back to `world` when none is given"]
CODE = ["import sys",
        "def main():",
        "    name = sys.argv[1] if len(sys.argv) > 1 else 'world'",
        "    print(f'hello, {name}')"]
MENU = [("/model", "switch the model", "h7"),
        ("/mode", "switch the permission mode", "h7")]
OTHER = [("/memory", "edit memory files", "claude"),
         ("/compact", "summarise the chat so far", "claude"),
         ("/standup", "draft my standup notes", "user"),
         ("/review", "review the current diff", "skill")]
SPIN = "⠹"

TOK = re.compile(r"(?P<s>f?'[^']*')|(?P<k>\b(?:import|def|if|else)\b)|"
                 r"(?P<n>\b\d+\b)|(?P<f>\b(?:print|len|main)\b)|(?P<o>.)")


def code_segs(line, mono=False):
    out = []
    for m in TOK.finditer(line):
        t = m.group(0)
        if mono:
            if m.group("k"):
                out.append((t, dict(fg=WHITE, b=1)))
            elif m.group("s"):
                out.append((t, dict(fg="#b0b0b0", i=1)))
            else:
                out.append((t, dict(fg="#9a9a9a")))
            continue
        if m.group("s"):
            out.append((t, dict(fg=C_STR)))
        elif m.group("k"):
            out.append((t, dict(fg=C_KW)))
        elif m.group("n"):
            out.append((t, dict(fg=C_NUM)))
        elif m.group("f"):
            out.append((t, dict(fg=C_FN)))
        else:
            out.append((t, dict(fg=FG)))
    return out


DEF = (None, None, 0, 0, 0, 0, 0)


class Grid:
    def __init__(self):
        self.ch = [[" "] * W for _ in range(H)]
        self.st = [[DEF] * W for _ in range(H)]

    def put(self, x, y, text, fg=None, bg=None, b=0, d=0, i=0, u=0, k=0, r=0):
        if r:
            fg, bg = (bg or BG), (fg or FG)
        if not 0 <= y < H:
            return x + len(text)
        for c in text:
            if 0 <= x < W:
                self.ch[y][x] = c
                old = self.st[y][x]
                self.st[y][x] = (fg, bg if bg is not None else old[1], b, d, i, u, k)
            x += 1
        return x

    def rich(self, x, y, segs):
        for t, kw in segs:
            x = self.put(x, y, t, **kw)
        return x

    def rt(self, xend, y, text, **kw):
        """Right-align text so it ends just before column xend."""
        return self.put(xend - len(text), y, text, **kw)

    def rrich(self, xend, y, segs):
        n = sum(len(t) for t, _ in segs)
        return self.rich(xend - n, y, segs)

    def ct(self, y, text, x0=0, x1=W, **kw):
        return self.put(x0 + (x1 - x0 - len(text)) // 2, y, text, **kw)

    def hl(self, x, y, n, c="─", **kw):
        return self.put(x, y, c * n, **kw)

    def vl(self, x, y, n, c="│", **kw):
        for j in range(n):
            self.put(x, y + j, c, **kw)

    def box(self, x, y, w, h, kind="round", **kw):
        tl, tr, bl, br, hz, vt = {
            "round": "╭╮╰╯─│", "sharp": "┌┐└┘─│", "double": "╔╗╚╝═║"}[kind]
        self.put(x, y, tl + hz * (w - 2) + tr, **kw)
        self.put(x, y + h - 1, bl + hz * (w - 2) + br, **kw)
        for j in range(1, h - 1):
            self.put(x, y + j, vt, **kw)
            self.put(x + w - 1, y + j, vt, **kw)

    def fill(self, x, y, w, h, bg):
        for j in range(y, y + h):
            for i in range(x, x + w):
                if 0 <= i < W and 0 <= j < H:
                    s = self.st[j][i]
                    self.st[j][i] = (s[0], bg) + s[2:]

    def md(self, x, y, text, fg=FG, bfg=WHITE, cfg=YELLOW, **kw):
        for part in re.split(r"(\*\*[^*]+\*\*|`[^`]+`)", text):
            if part.startswith("**"):
                x = self.put(x, y, part[2:-2], fg=bfg, b=1, **kw)
            elif part.startswith("`"):
                x = self.put(x, y, part[1:-1], fg=cfg, **kw)
            elif part:
                x = self.put(x, y, part, fg=fg, **kw)
        return x

    def code(self, x, y, line, mono=False):
        return self.rich(x, y, code_segs(line, mono))

    def cursor(self, x, y, c=FG):
        self.put(x, y, " ", bg=c)


def mdlen(text):
    return len(re.sub(r"\*\*|`", "", text))


def gauge(pct, n):
    full = round(pct / 100 * n)
    return "█" * full, "░" * (n - full)


# ---------------------------------------------------------------- render
def css_of(st):
    fg, bg, b, d, i, u, k = st
    p = []
    if fg and fg != FG:
        p.append("color:" + fg)
    if bg:
        p.append("background:" + bg)
    if b:
        p.append("font-weight:bold")
    if d:
        p.append("opacity:.6")
    if i:
        p.append("font-style:italic")
    dec = [n for n, on in (("underline", u), ("line-through", k)) if on]
    if dec:
        p.append("text-decoration:" + " ".join(dec))
    return ";".join(p)


def render(grids):
    classes = {}
    bodies = []
    for g in grids:
        rows = []
        for y in range(H):
            out, cur, buf = [], None, []
            for x in range(W):
                c, st = g.ch[y][x], g.st[y][x]
                if c == " " and not st[1] and not st[5] and not st[6]:
                    st = DEF
                key = css_of(st)
                if key != cur:
                    if buf:
                        out.append((cur, "".join(buf)))
                    cur, buf = key, []
                buf.append(c)
            out.append((cur, "".join(buf)))
            line = []
            for key, text in out:
                t = html.escape(text, quote=False)
                if key:
                    cls = classes.setdefault(key, "c%d" % len(classes))
                    line.append('<span class="%s">%s</span>' % (cls, t))
                else:
                    line.append(t)
            rows.append("".join(line))
        bodies.append("\n".join(rows))
    css = "\n".join(".%s{%s}" % (c, k) for k, c in classes.items())
    return bodies, css


PAGE = """<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8">
<title>%(id)s %(title)s</title>
<style>
html,body{margin:0;background:#0c0c0c}
pre.scr{display:block;margin:0;padding:0;font-family:"Cascadia Mono",Consolas,monospace;font-size:calc(100vw / 72.6);line-height:1.25;color:#cccccc;background:#0c0c0c;white-space:pre;overflow:hidden}
.gap{height:8px;background:#1d1d1d}
%(css)s
</style>
</head>
<body>
<pre class="scr">%(a)s</pre>
<div class="gap"></div>
<pre class="scr">%(b)s</pre>
</body>
</html>
"""

VARIANTS = []


def variant(fn):
    VARIANTS.append(fn)
    return fn


def write(vid, title, notes, start, chat):
    (a, b), css = render([start, chat])
    d = OUT / vid
    d.mkdir(parents=True, exist_ok=True)
    (d / "index.html").write_text(
        PAGE % dict(id=vid, title=html.escape(title), css=css, a=a, b=b),
        encoding="utf-8", newline="\n")
    (d / "meta.json").write_text(json.dumps(
        dict(title=title, direction=DIRECTION, notes=notes), indent=2,
        ensure_ascii=False) + "\n", encoding="utf-8", newline="\n")


def check():
    bad = 0
    dirs = sorted(OUT.glob("exp-*"))
    for d in dirs:
        src = (d / "index.html").read_text(encoding="utf-8")
        screens = re.findall(r'<pre class="scr">(.*?)</pre>', src, re.S)
        if len(screens) != 2:
            print(d.name, "expected 2 screens, found", len(screens))
            bad += 1
        for n, s in enumerate(screens):
            lines = html.unescape(re.sub(r"<[^>]+>", "", s)).split("\n")
            if len(lines) != H:
                print(d.name, n, "rows:", len(lines))
                bad += 1
            for y, ln in enumerate(lines):
                if len(ln) != W:
                    print(d.name, n, y, "width", len(ln))
                    bad += 1
                odd = set(ln) - ALLOWED
                if odd:
                    print(d.name, n, y, "glyphs", ascii(sorted(odd)))
                    bad += 1
        json.loads((d / "meta.json").read_text(encoding="utf-8"))
    print("checked %d variants, %d problems" % (len(dirs), bad))
    return bad == 0


PREVIEW = None  # set by --preview DIR: also dump plain-text screens there


def dump(vid, start, chat):
    if not PREVIEW:
        return
    p = pathlib.Path(PREVIEW)
    p.mkdir(parents=True, exist_ok=True)
    txt = ["".join(r) for r in start.ch] + ["=" * W] + ["".join(r) for r in chat.ch]
    (p / (vid + ".txt")).write_text("\n".join(txt), encoding="utf-8")


# ================================================================ exp-01
@variant
def exp01():
    """Timeline spine: every event is a node on one vertical line."""
    A, SP, NODE = "#3fc1b0", "#29413e", "#9aa5a3"
    SX, TX = 16, 19

    def frame(g, title, ctx, cost):
        g.put(1, 0, "h7", fg=A, b=1)
        g.put(5, 0, FOLDER, fg=GREY)
        g.rt(119, 0, title, fg=GREY)
        g.put(1, 39, "default", fg=A)
        g.rt(119, 39, "%s  ·  %s context  ·  %s" % (MODEL, ctx, cost), fg=GREY)
        g.vl(SX, 2, 35, fg=SP)

    def gut(g, y, t, fg=DGREY):
        g.rt(SX - 2, y, t, fg=fg)

    def branch(g, y):
        g.put(SX, y, "├─", fg=SP)

    # start ---------------------------------------------------------
    s = Grid()
    frame(s, "new chat", "0%", "$0.00")
    s.put(SX, 3, "◆", fg=A)
    s.put(TX, 3, "h7", fg=A, b=1)
    s.put(TX + 3, 3, VERSION, fg=GREY)
    s.put(TX, 4, FOLDER, fg=FG)
    s.put(TX, 5, MODEL + "  ·  default mode", fg=GREY)
    gut(s, 9, "start")
    for j, (k, v) in enumerate(WAYS):
        branch(s, 9 + j)
        s.put(TX, 9 + j, k, fg=WHITE)
        s.put(TX + 18, 9 + j, v, fg=GREY)
    gut(s, 25, "recent", fg=GREY)
    s.put(TX, 25, "your last chats in this folder", fg=DGREY)
    for j, (name, when) in enumerate(reversed(RECENT)):
        y = 27 + j * 2
        gut(s, y, when)
        s.put(SX, y, "○", fg=NODE)
        s.put(TX, y, name, fg=FG)
    s.rt(118, 33, "ctrl+r  all chats", fg=DGREY)
    gut(s, 37, "now", fg=A)
    s.put(SX, 37, "❯", fg=A, b=1)
    s.cursor(TX, 37)
    s.put(TX + 2, 37, "type a message", fg=DGREY)

    # chat ----------------------------------------------------------
    c = Grid()
    frame(c, USER1, "12%", "$0.04")
    gut(c, 2, "14:02")
    c.put(SX, 2, "●", fg=A)
    c.put(TX, 2, USER1, fg=WHITE, b=1)

    def tool(y, mark, mfg, verb, arg, meta, dur, dfg=DGREY):
        branch(c, y)
        gut(c, y, dur, fg=dfg)
        c.put(TX, y, mark, fg=mfg)
        c.put(TX + 2, y, verb, fg=GREY)
        c.put(TX + 8, y, arg, fg=FG)
        if meta:
            c.rich(TX + 34, y, meta)

    tool(4, "✓", GREEN, "read", "hello.py", [("6 lines", dict(fg=DGREY))], "0.1s")
    tool(5, "✓", GREEN, "edit", "hello.py", [("+2", dict(fg=GREEN)), (" -1", dict(fg=RED))], "0.2s")
    for j, (sg, t) in enumerate(DIFF):
        col = GREEN if sg == "+" else RED
        c.put(TX + 2, 6 + j, sg + t, fg=col)
    tool(9, "✓", GREEN, "run", "python hello.py Ada", [("exit 0", dict(fg=DGREY))], "0.4s")
    c.put(TX + 2, 10, "→", fg=DGREY)
    c.put(TX + 4, 10, "hello, Ada", fg=FG)
    gut(c, 12, "14:02")
    c.put(SX, 12, "◆", fg=NODE)
    c.md(TX, 12, TEXT1, cfg=A)
    c.put(TX, 14, HEAD, fg=A, b=1)
    for j, bl in enumerate(BULLETS):
        c.put(TX, 15 + j, "•", fg=DGREY)
        c.md(TX + 2, 15 + j, bl, cfg=A)
    gut(c, 18, "python")
    for j, ln in enumerate(CODE):
        c.code(TX + 2, 18 + j, ln)
    gut(c, 23, "14:03")
    c.put(SX, 23, "●", fg=A)
    c.put(TX, 23, USER2, fg=WHITE, b=1)
    tool(25, SPIN, A, "run", "cargo test", [("running", dict(fg=DGREY))], "12s", dfg=A)
    c.put(SX, 27, "◇", fg=A)
    c.put(TX, 27, "working", fg=A)
    c.put(TX + 8, 27, "· 12s ·", fg=GREY)
    c.put(TX + 16, 27, "esc", fg=WHITE)
    c.put(TX + 20, 27, "to interrupt", fg=GREY)
    # menu, hanging off the spine
    gut(c, 30, "commands")
    c.put(TX, 30, "/mo", fg=A, b=1)
    c.put(TX + 4, 30, " 2 of 24", fg=DGREY)
    c.rt(118, 30, "↑↓ move   tab complete   esc close", fg=DGREY)
    c.put(TX, 31, "▸", fg=A)
    for j, (cmd, desc, src) in enumerate(MENU):
        y = 31 + j
        c.put(TX + 2, y, cmd[:3], fg=A, b=1, u=1)
        c.put(TX + 5, y, cmd[3:], fg=WHITE if j else A, b=not j)
        c.put(TX + 13, y, desc, fg=FG if j == 0 else GREY)
        c.put(TX + 44, y, src, fg=A if j == 0 else DGREY)
    for j, (cmd, desc, src) in enumerate(OTHER[:3]):
        y = 33 + j
        c.put(TX + 2, y, cmd, fg=FAINT)
        c.put(TX + 13, y, desc, fg=FAINT)
        c.put(TX + 44, y, src, fg=FAINT)
    gut(c, 37, "now", fg=A)
    c.put(SX, 37, "❯", fg=A, b=1)
    c.put(TX, 37, "/mo", fg=WHITE)
    c.cursor(TX + 3, 37)
    notes = ("A timeline spine runs down the screen: you are a filled teal node, h7 a grey "
             "diamond, tools branch off it with ├─, and the gutter carries clock times and "
             "tool durations. The spine ends in the input (the 'now' node); the start "
             "screen lays recent chats on the same spine, oldest first.")
    return "exp-01", "Timeline spine", notes, s, c


# ================================================================ exp-02
@variant
def exp02():
    """Split view: conversation left, tools in a side lane on the right."""
    A, LN = "#e8a34a", "#3a3a3a"
    LX, L0, L1 = 78, 80, 119

    def frame(g, lane_title, lane_right, cost, pct):
        g.put(2, 0, "h7", fg=A, b=1)
        g.put(6, 0, FOLDER, fg=GREY)
        g.put(L0, 0, lane_title, fg=FG, b=1)
        g.rt(L1, 0, lane_right, fg=DGREY)
        g.hl(0, 1, W, fg=LN)
        g.put(LX, 1, "┬", fg=LN)
        g.vl(LX, 2, 35, fg=LN)
        g.hl(0, 37, W, fg=LN)
        g.put(LX, 37, "┴", fg=LN)
        g.put(L0, 32, "session", fg=GREY, b=1)
        rows = [("model", [(MODEL, dict(fg=FG))]),
                ("context", [("%d%%  " % pct, dict(fg=FG))] +
                 list(zip(gauge(pct, 20), (dict(fg=A), dict(fg=FAINT))))),
                ("cost", [(cost, dict(fg=FG))]),
                ("mode", [("default", dict(fg=A))])]
        for j, (k, segs) in enumerate(rows):
            g.put(L0, 33 + j, k, fg=DGREY)
            g.rich(L0 + 10, 33 + j, segs)
        g.put(2, 39, "tab complete · ↑↓ select · ctrl+r recent chats · ? shortcuts", fg=DGREY)
        g.rt(L1, 39, "enter send", fg=DGREY)

    # start
    s = Grid()
    frame(s, "recent chats", "ctrl+r", "$0.00", 0)
    s.put(8, 9, "h7", fg=A, b=1)
    s.put(11, 9, VERSION, fg=GREY)
    s.put(8, 10, FOLDER, fg=FG)
    s.put(8, 11, MODEL, fg=GREY)
    for j, (k, v) in enumerate(WAYS):
        s.put(8, 15 + j, k, fg=WHITE)
        s.put(26, 15 + j, v, fg=GREY)
    s.put(8, 21, "tool calls will show up in the lane on the right →", fg=DGREY)
    for j, (name, when) in enumerate(RECENT):
        y = 3 + j * 2
        s.put(L0, y, "›" if j == 0 else " ", fg=A)
        s.put(L0 + 2, y, name, fg=WHITE if j == 0 else FG)
        s.rt(L1, y, when, fg=DGREY)
    s.put(2, 38, "❯", fg=A, b=1)
    s.cursor(4, 38)
    s.put(6, 38, "type a message", fg=DGREY)

    # chat
    c = Grid()
    frame(c, "activity", "4 tools", "$0.04", 12)

    def who(y, label, text, user):
        c.put(2, y, label, fg=A if user else GREY, b=user)
        if text:
            c.put(8, y, text, fg=WHITE if user else FG, b=user)

    def link(y, n):
        t = "ran %d tool%s" % (n, "s" if n > 1 else "")
        c.put(8, y, t, fg=DGREY)
        c.hl(9 + len(t), y, LX - 10 - len(t), "·", fg=FAINT)
        c.put(LX, y, "▸", fg=GREY)

    def ltool(y, mark, mfg, verb, arg, meta):
        c.put(L0, y, mark, fg=mfg)
        c.put(L0 + 2, y, verb, fg=GREY)
        c.put(L0 + 7, y, arg, fg=FG)
        c.rrich(L1, y, meta)

    who(3, "you", USER1, True)
    who(5, "h7", None, False)
    link(5, 3)
    ltool(5, "✓", GREEN, "read", "hello.py", [("6 lines", dict(fg=DGREY))])
    ltool(6, "✓", GREEN, "edit", "hello.py", [("+2", dict(fg=GREEN)), (" -1", dict(fg=RED))])
    lane_diff = [("-", "  print('hello')"),
                 ("+", "  name = sys.argv[1] if len(sys.argv)"),
                 (" ", "      > 1 else 'world'"),
                 ("+", "  print(f'hello, {name}')")]
    for j, (sg, t) in enumerate(lane_diff):
        col = RED if sg == "-" else GREEN
        c.put(L0, 7 + j, sg, fg=col)
        c.put(L0 + 2, 7 + j, t, fg=col)
    ltool(11, "✓", GREEN, "run", "python hello.py Ada", [("exit 0", dict(fg=DGREY))])
    c.put(L0 + 2, 12, "→ hello, Ada", fg=GREY)
    c.md(8, 7, TEXT1, cfg=A)
    c.put(8, 9, HEAD, fg=A, b=1)
    for j, bl in enumerate(BULLETS):
        c.put(8, 10 + j, "•", fg=GREY)
        c.md(10, 10 + j, bl, cfg=A)
    for j, ln in enumerate(CODE):
        c.put(8, 13 + j, str(j + 1), fg=DGREY)
        c.put(10, 13 + j, "│", fg=FAINT)
        c.code(12, 13 + j, ln)
    who(18, "you", USER2, True)
    who(20, "h7", None, False)
    link(20, 1)
    ltool(20, SPIN, A, "run", "cargo test", [("12s", dict(fg=A))])
    c.put(L0 + 2, 21, "running…", fg=DGREY)
    c.put(8, 22, SPIN, fg=A)
    c.put(10, 22, "working", fg=A)
    c.put(18, 22, "· 12s ·", fg=GREY)
    c.put(26, 22, "esc", fg=WHITE)
    c.put(30, 22, "to interrupt", fg=GREY)
    # menu box, sitting on the input rule
    bx, bw = 6, 58
    c.box(bx, 31, bw, 6, "sharp", fg=DGREY)
    c.put(bx + 2, 31, " commands ", fg=FG)
    c.rt(bx + bw - 2, 31, " /mo ", fg=A)
    for j, (cmd, desc, src) in enumerate(MENU + OTHER[:2]):
        y = 32 + j
        on, match = j == 0, j < 2
        c.put(bx + 2, y, "▸" if on else " ", fg=A)
        c.put(bx + 4, y, cmd, fg=(A if on else WHITE) if match else FAINT, b=on)
        c.put(bx + 14, y, desc, fg=(FG if match else FAINT))
        c.rt(bx + bw - 2, y, src, fg=(DGREY if match else FAINT))
    c.put(2, 38, "❯", fg=A, b=1)
    c.put(4, 38, "/mo", fg=WHITE)
    c.cursor(7, 38)
    notes = ("Split view: the conversation keeps only words, and every tool call lives in an "
             "amber-labelled side lane on the right, joined to the turn that made it by a "
             "dotted leader. The lane's foot holds the session status with a context gauge; "
             "the / menu is a small boxed list resting on the input rule.")
    return "exp-02", "Tool side lane", notes, s, c


# ================================================================ exp-03
@variant
def exp03():
    """The conversation as cards: your cards right, h7's left."""
    A, BD, AD = "#b493ff", "#3c3c3c", "#56487a"

    def topbar(g, right):
        g.put(1, 0, "h7", fg=A, b=1)
        g.put(5, 0, FOLDER, fg=GREY)
        g.rt(119, 0, right, fg=GREY)

    def inputcard(g, y, ctx, cost, typed):
        g.box(1, y, 118, 4, fg=DGREY)
        g.put(3, y + 1, "❯", fg=A, b=1)
        if typed:
            g.put(5, y + 1, typed, fg=WHITE)
            g.cursor(5 + len(typed), y + 1)
        else:
            g.cursor(5, y + 1)
            g.put(7, y + 1, "type a message", fg=DGREY)
        g.put(5, y + 2, "enter send · shift+enter newline · tab complete", fg=DGREY)
        st = " %s · %s context · %s · default " % (MODEL, ctx, cost)
        g.rt(116, y + 3, st, fg=GREY)

    def ucard(g, y, text):
        w = len(text) + 4
        x = 119 - w
        g.box(x, y, w, 3, fg=A)
        g.put(x + 2, y, " you ", fg=A, b=1)
        g.put(x + 2, y + 1, text, fg=WHITE)

    # start
    s = Grid()
    topbar(s, "new chat")
    s.put(3, 18, "h7", fg=A, b=1)
    s.put(6, 18, VERSION, fg=GREY)
    s.put(3, 19, FOLDER, fg=FG)
    s.put(3, 20, "pick up where you left off, or just start typing.", fg=DGREY)
    cards = [(1, " start "), (41, " recent "), (81, " session ")]
    for x, lab in cards:
        s.box(x, 23, 38, 10, fg=BD)
        s.put(x + 2, 23, lab, fg=WHITE, b=1)
    for j, (k, v) in enumerate(WAYS):
        s.put(4, 25 + j * 2, k, fg=A if j else WHITE)
        s.put(20, 25 + j * 2, v, fg=GREY)
    for j, (n, t) in enumerate(RECENT):
        s.put(44, 25 + j * 2, n, fg=FG)
        s.rt(76, 25 + j * 2, t, fg=DGREY)
    for j, (k, v) in enumerate([("model", MODEL), ("mode", "default"),
                                ("folder", "h7-test"), ("context", "0%")]):
        s.put(84, 25 + j * 2, k, fg=DGREY)
        s.put(94, 25 + j * 2, v, fg=FG)
    inputcard(s, 36, "0%", "$0.00", None)

    # chat
    c = Grid()
    topbar(c, USER1)
    ucard(c, 1, USER1)
    c.box(1, 4, 104, 20, fg=BD)
    c.put(3, 4, " h7 ", fg=WHITE, b=1)
    c.rt(102, 23, " 3 tools · 4.1s ", fg=DGREY)

    def tool(y, mark, mfg, verb, arg, meta):
        c.put(3, y, mark, fg=mfg)
        c.put(5, y, verb, fg=GREY)
        c.put(11, y, arg, fg=FG)
        c.rrich(103, y, meta)

    tool(5, "✓", GREEN, "read", "hello.py", [("6 lines", dict(fg=DGREY))])
    tool(6, "✓", GREEN, "edit", "hello.py", [("+2", dict(fg=GREEN)), (" -1", dict(fg=RED))])
    for j, (sg, t) in enumerate(DIFF):
        col = GREEN if sg == "+" else RED
        c.put(11, 7 + j, sg + t, fg=col)
    tool(10, "✓", GREEN, "run", "python hello.py Ada", [("exit 0", dict(fg=DGREY))])
    c.put(11, 11, "→ hello, Ada", fg=GREY)
    c.put(1, 12, "├" + "─" * 102 + "┤", fg=BD)
    c.md(3, 13, TEXT1, cfg=A)
    c.put(3, 15, HEAD, fg=A, b=1)
    for j, bl in enumerate(BULLETS):
        c.put(3, 16 + j, "•", fg=GREY)
        c.md(5, 16 + j, bl, cfg=A)
    for j, ln in enumerate(CODE):
        c.put(3, 19 + j, "│", fg=FAINT)
        c.code(5, 19 + j, ln)
    ucard(c, 24, USER2)
    c.box(1, 27, 104, 4, fg=AD)
    c.put(3, 27, " h7 ", fg=A, b=1)
    c.put(7, 27, "working ", fg=A)
    tool(28, SPIN, A, "run", "cargo test", [("running", dict(fg=DGREY))])
    c.put(3, 29, "12s", fg=A)
    c.put(7, 29, "· press", fg=GREY)
    c.put(15, 29, "esc", fg=WHITE)
    c.put(19, 29, "to interrupt", fg=GREY)
    # menu card grows out of the input card
    c.box(1, 32, 60, 5, fg=DGREY)
    c.put(3, 32, " /mo ", fg=A, b=1)
    c.put(8, 32, "· 2 matches ", fg=GREY)
    for j, (cmd, desc, src) in enumerate(MENU):
        y = 33 + j
        on = j == 0
        if on:
            c.put(3, y, "▸", fg=A)
        c.put(5, y, cmd, fg=A if on else WHITE, b=on)
        c.put(14, y, desc, fg=FG if on else GREY)
        c.put(54, y, "[" + src + "]", fg=A if on else DGREY)
    c.put(5, 35, "also  /memory  /compact  /standup  /review", fg=FAINT)
    inputcard(c, 36, "12%", "$0.04", "/mo")
    c.put(1, 36, "├", fg=DGREY)
    c.put(60, 36, "┴", fg=DGREY)
    notes = ("Each turn is a rounded card: yours are short, violet-edged and pushed right; "
             "h7's are wide grey cards on the left with tools on top and the answer below a "
             "divider. The / menu is a card that grows out of the input card, and the status "
             "is set into the input card's bottom edge. Start screen: three small cards.")
    return "exp-03", "Conversation cards", notes, s, c


# ================================================================ exp-04
FONT3 = {
    "0": ["█▀█", "█ █", "▀▀▀"], "1": ["▀█ ", " █ ", "▀▀▀"],
    "2": ["▀▀█", "█▀▀", "▀▀▀"], "3": ["▀▀█", " ▀█", "▀▀▀"],
}
FONT5 = {
    "h": ["██      ", "██▄▄▄▄▄ ", "██   ██ ", "██   ██ ", "▀▀   ▀▀ "],
    "7": ["▀▀▀▀▀██", "    ██ ", "   ██  ", "  ██   ", "  ▀▀   "],
}


def bigtext(g, x, y, text, font, gap=1, **kw):
    for ch in text:
        rows = font[ch]
        for j, r in enumerate(rows):
            for i, c in enumerate(r):
                if c != " ":
                    g.put(x + i, y + j, c, **kw)
        x += len(rows[0]) + gap
    return x


def spaced(t):
    return " ".join(t.upper()).replace("   ", "   ")


@variant
def exp04():
    """Big type: turn numbers set huge in the gutter, prompts as headlines."""
    A, AD = "#ff7f6e", "#5a2f2a"
    X = 14

    def top(g, ctx, cost):
        g.put(2, 0, "h7", fg=A, b=1)
        g.put(6, 0, FOLDER, fg=GREY)
        g.rrich(118, 0, [(MODEL, dict(fg=FG)), ("   %s context   " % ctx, dict(fg=GREY)),
                         (cost, dict(fg=FG)), ("   default", dict(fg=A))])
        g.hl(0, 1, W, fg=FAINT)

    def inputarea(g, n, typed):
        bigtext(g, 2, 36, n, FONT3, fg=AD)
        g.put(X, 36, "you · now", fg=DGREY)
        if typed:
            g.put(X, 37, typed, fg=WHITE, b=1)
            g.cursor(X + len(typed), 37)
        else:
            g.cursor(X, 37)
            g.put(X + 2, 37, "type a message", fg=DGREY)
        g.hl(X, 38, 104, fg=A)
        g.put(X, 39, "enter send · tab complete · esc close", fg=DGREY)
        g.rt(118, 39, "ctrl+r recent · ? shortcuts", fg=DGREY)

    # start
    s = Grid()
    top(s, "0%", "$0.00")
    bigtext(s, X, 6, "h7", FONT5, gap=2, fg=A)
    s.put(X + 20, 7, VERSION, fg=A)
    s.put(X + 20, 8, FOLDER, fg=FG)
    s.put(X + 20, 9, MODEL, fg=GREY)
    s.put(X, 15, spaced("start"), fg=A, b=1)
    s.put(62, 15, spaced("recent"), fg=A, b=1)
    for j, (k, v) in enumerate(WAYS):
        s.put(X, 17 + j * 2, k, fg=WHITE)
        s.put(X + 18, 17 + j * 2, v, fg=GREY)
    for j, (n, t) in enumerate(RECENT):
        s.put(62, 17 + j * 2, n, fg=FG)
        s.rt(104, 17 + j * 2, t, fg=DGREY)
    inputarea(s, "01", None)

    # chat
    c = Grid()
    top(c, "12%", "$0.04")
    bigtext(c, 2, 3, "01", FONT3, fg=A)
    c.put(X, 3, USER1, fg=WHITE, b=1)
    c.put(X, 4, "you · 14:02", fg=DGREY)

    def tool(y, mark, mfg, verb, arg, meta):
        c.put(X, y, mark, fg=mfg)
        c.put(X + 2, y, verb, fg=A)
        c.put(X + 8, y, arg, fg=FG)
        c.rich(X + 36, y, meta)

    tool(6, "✓", GREEN, "read", "hello.py", [("6 lines", dict(fg=DGREY))])
    tool(7, "✓", GREEN, "edit", "hello.py", [("+2", dict(fg=GREEN)), (" -1", dict(fg=RED))])
    for j, (sg, t) in enumerate(DIFF):
        c.put(X + 8, 8 + j, sg + t, fg=GREEN if sg == "+" else RED)
    tool(11, "✓", GREEN, "run", "python hello.py Ada", [("exit 0", dict(fg=DGREY))])
    c.put(X + 8, 12, "→ hello, Ada", fg=GREY)
    c.md(X, 14, TEXT1, cfg=A)
    c.put(X, 16, spaced(HEAD), fg=A, b=1)
    for j, bl in enumerate(BULLETS):
        c.put(X, 17 + j, "•", fg=A)
        c.md(X + 2, 17 + j, bl, cfg=A)
    for j, ln in enumerate(CODE):
        c.put(X, 20 + j, "▌", fg=FAINT)
        c.code(X + 2, 20 + j, ln)
    bigtext(c, 2, 25, "02", FONT3, fg=A)
    c.put(X, 25, USER2, fg=WHITE, b=1)
    c.put(X, 26, "you · 14:03", fg=DGREY)
    tool(28, SPIN, A, "run", "cargo test", [("running", dict(fg=DGREY))])
    c.put(X, 29, "12s", fg=A, b=1)
    c.put(X + 4, 29, "working · esc to interrupt", fg=GREY)
    for j, (cmd, desc, src) in enumerate(MENU + OTHER[:2]):
        y = 31 + j
        match, on = j < 2, j == 0
        if on:
            c.put(X - 2, y, "▸", fg=A)
        if match:
            c.put(X, y, cmd[:3], fg=A, b=1, u=1)
            c.put(X + 3, y, cmd[3:], fg=WHITE, b=on)
        else:
            c.put(X, y, cmd, fg=FAINT)
        c.put(X + 12, y, desc, fg=(FG if on else GREY) if match else FAINT)
        c.put(X + 44, y, src, fg=DGREY if match else FAINT)
    inputarea(c, "03", "/mo")
    notes = ("Big type as structure: each turn is numbered in large block digits in the "
             "gutter and your prompt sits beside it as a bold headline, so turns read like "
             "chapters. The input is the next numbered turn on a coral underline; headings are "
             "letter-spaced capitals and the status sits in the top bar.")
    return "exp-04", "Big-type turns", notes, s, c



def crich(g, y, segs, x0=0, x1=W):
    n = sum(len(t) for t, _ in segs)
    return g.rich(x0 + (x1 - x0 - n) // 2, y, segs)


def leader(g, x0, x1, y, c="·", fg=FAINT):
    """Fill [x0, x1) with leader dots, leaving one space at both ends."""
    if x1 - x0 > 2:
        g.put(x0 + 1, y, c * (x1 - x0 - 2), fg=fg)


# ================================================================ exp-05
@variant
def exp05():
    """A centred narrow column; status pushed out to the bottom corners."""
    A = "#5fd7d7"
    X0, X1 = 24, 96

    def frame(g, title, ctx, cost):
        crich(g, 0, [("h7", dict(fg=A, b=1)), ("   h7-test   ", dict(fg=DGREY)),
                     (title, dict(fg=GREY))])
        g.put(1, 39, "default", fg=A)
        g.rt(119, 39, "%s · %s context · %s" % (MODEL, ctx, cost), fg=DGREY)
        g.hl(X0, 36, X1 - X0, fg=FAINT)
        g.hl(X0, 38, X1 - X0, fg=FAINT)
        g.put(X0 - 2, 37, "›", fg=A, b=1)

    # start: Neovim-like, everything on the centre line
    s = Grid()
    frame(s, "new chat", "0%", "$0.00")
    s.ct(9, "h7", fg=A, b=1)
    s.ct(10, VERSION, fg=DGREY)
    s.ct(12, FOLDER, fg=FG)
    s.ct(13, MODEL, fg=GREY)
    a, b = 38, 82
    for j, (k, v) in enumerate(WAYS):
        s.put(a, 17 + j, v, fg=FG)
        s.rt(b, 17 + j, k, fg=A)
    s.ct(23, "recent", fg=DGREY)
    for j, (n, t) in enumerate(RECENT):
        s.put(a, 25 + j, n, fg=FG)
        s.rt(b, 25 + j, t, fg=DGREY)
    s.cursor(X0, 37)
    s.put(X0 + 2, 37, "type a message", fg=DGREY)

    # chat
    c = Grid()
    frame(c, USER1, "12%", "$0.04")

    def you(y, text):
        x = X1 - len(text)
        c.hl(X0, y, x - 2 - X0, fg=FAINT)
        c.put(x, y, text, fg=A, b=1)

    def tool(y, mark, mfg, verb, arg, meta):
        c.put(X0 - 2, y, mark, fg=mfg)
        c.put(X0, y, verb, fg=GREY)
        c.put(X0 + 6, y, arg, fg=FG)
        c.rrich(X1, y, meta)

    you(2, USER1)
    tool(4, "✓", GREEN, "read", "hello.py", [("6 lines", dict(fg=DGREY))])
    tool(5, "✓", GREEN, "edit", "hello.py", [("+2", dict(fg=GREEN)), (" -1", dict(fg=RED))])
    for j, (sg, t) in enumerate(DIFF):
        c.put(X0 + 6, 6 + j, sg + t, fg=GREEN if sg == "+" else RED)
    tool(9, "✓", GREEN, "run", "python hello.py Ada", [("exit 0", dict(fg=DGREY))])
    c.put(X0 + 6, 10, "→ hello, Ada", fg=GREY)
    c.md(X0, 12, TEXT1, cfg=A)
    c.put(X0, 14, HEAD, fg=WHITE, b=1)
    for j, bl in enumerate(BULLETS):
        c.put(X0 - 2, 15 + j, "•", fg=A)
        c.md(X0, 15 + j, bl, cfg=A)
    for j, ln in enumerate(CODE):
        c.put(X0, 18 + j, "│", fg=FAINT)
        c.code(X0 + 2, 18 + j, ln)
    you(23, USER2)
    tool(25, SPIN, A, "run", "cargo test", [("running", dict(fg=DGREY))])
    c.rich(X0, 26, [("working", dict(fg=A)), (" · 12s · ", dict(fg=DGREY)),
                    ("esc", dict(fg=FG)), (" to interrupt", dict(fg=DGREY))])
    c.box(X0 - 4, 30, X1 - X0 + 8, 6, fg=FAINT)
    c.put(X0 - 2, 30, " /mo ", fg=A)
    c.rt(X1 + 2, 30, " tab to complete ", fg=DGREY)
    for j, (cmd, desc, src) in enumerate(MENU + OTHER[:2]):
        y = 31 + j
        match, on = j < 2, j == 0
        if on:
            c.put(X0 - 2, y, "▸", fg=A)
        c.put(X0, y, cmd, fg=(A if on else WHITE) if match else FAINT, b=on)
        c.put(X0 + 11, y, desc, fg=(FG if on else GREY) if match else FAINT)
        c.rt(X1, y, src, fg=DGREY if match else FAINT)
    c.put(X0, 37, "/mo", fg=WHITE)
    c.cursor(X0 + 3, 37)
    notes = ("Everything lives in one 72-column centred column with wide empty margins; your "
             "messages are right-aligned cyan text closing a faint rule, while tool marks and "
             "bullets hang out in the left margin. The status is pushed to the two bottom "
             "corners and the start screen is a Neovim-style centred list.")
    return "exp-05", "Centred column", notes, s, c


# ================================================================ exp-06
@variant
def exp06():
    """The command palette is the hero, docked on top of the input."""
    A, SEL = "#f07ab4", "#3a1f2e"
    BD = "#4a4a4a"

    def chrome(g, crumb, ctx, cost):
        g.put(1, 0, "h7", fg=A, b=1)
        g.put(4, 0, crumb, fg=GREY)
        g.rt(119, 0, "ctrl+k palette", fg=DGREY)
        g.put(1, 39, "default", fg=A)
        g.rt(119, 39, "%s · %s context · %s" % (MODEL, ctx, cost), fg=DGREY)

    def inputbox(g, y, typed, hint):
        g.box(1, y, 118, 3, fg=BD)
        g.put(3, y + 1, "❯", fg=A, b=1)
        if typed:
            g.put(5, y + 1, typed, fg=WHITE)
            g.cursor(5 + len(typed), y + 1)
        else:
            g.cursor(5, y + 1)
            g.put(7, y + 1, hint, fg=DGREY)
        g.put(1, y, "├", fg=BD)
        g.put(118, y, "┤", fg=BD)

    # start: a launcher
    s = Grid()
    chrome(s, " ›  h7-test  ›  new chat", "0%", "$0.00")
    PY = 21
    s.box(1, PY, 118, 37 - PY, fg=BD)
    s.put(3, PY, " h7 ", fg=A, b=1)
    s.put(7, PY, VERSION + " ", fg=GREY)
    s.rt(117, PY, " " + FOLDER + " ", fg=DGREY)
    cols = [(4, 40, "continue"), (46, 78, "start"), (84, 116, "session")]
    for x0, x1, t in cols:
        s.put(x0, PY + 2, t, fg=A if t == "continue" else FG, b=1)
        s.hl(x0, PY + 3, x1 - x0, fg=FAINT)
    for j, (n, t) in enumerate(RECENT):
        y = PY + 5 + j * 2
        if j == 0:
            s.fill(3, y, 38, 1, SEL)
            s.put(4, y, "▸", fg=A)
        s.put(6, y, n, fg=WHITE if j == 0 else FG)
        s.rt(40, y, t, fg=GREY if j == 0 else DGREY)
    for j, (k, v) in enumerate([("new chat", "type"), ("recent chats", "ctrl+r"),
                                ("commands", "/"), ("shortcuts", "?")]):
        s.put(46, PY + 5 + j * 2, k, fg=FG)
        s.rt(78, PY + 5 + j * 2, v, fg=A)
    for j, (k, v) in enumerate([("model", MODEL), ("mode", "default"),
                                ("context", "0%"), ("cost", "$0.00")]):
        s.put(84, PY + 5 + j * 2, k, fg=DGREY)
        s.rt(116, PY + 5 + j * 2, v, fg=FG)
    s.put(4, PY + 13, "↑↓ ←→ move   enter open   type to chat or to filter this palette", fg=DGREY)
    inputbox(s, 36, None, "type a message, or filter")

    # chat
    c = Grid()
    chrome(c, " ›  h7-test  ›  " + USER1, "12%", "$0.04")

    def you(y, t):
        c.put(1, y, "❯", fg=A, b=1)
        c.put(3, y, t, fg=WHITE, b=1)

    def tool(y, mark, mfg, verb, arg, meta):
        c.put(3, y, mark, fg=mfg)
        c.put(5, y, verb, fg=GREY)
        c.put(11, y, arg, fg=FG)
        c.rich(13 + len(arg), y, meta)

    you(2, USER1)
    tool(4, "▹", DGREY, "read", "hello.py", [("· 6 lines", dict(fg=DGREY))])
    tool(5, "▹", DGREY, "edit", "hello.py", [("· ", dict(fg=DGREY)), ("+2", dict(fg=GREEN)),
                                            (" -1", dict(fg=RED))])
    for j, (sg, t) in enumerate(DIFF):
        c.put(11, 6 + j, sg + t, fg=GREEN if sg == "+" else RED)
    tool(9, "▹", DGREY, "run", "python hello.py Ada", [("· exit 0", dict(fg=DGREY))])
    c.put(11, 10, "hello, Ada", fg=GREY)
    c.md(3, 12, TEXT1, cfg=A)
    c.put(3, 14, HEAD, fg=A, b=1)
    for j, bl in enumerate(BULLETS):
        c.put(3, 15 + j, "•", fg=DGREY)
        c.md(5, 15 + j, bl, cfg=A)
    for j, ln in enumerate(CODE):
        c.code(5, 18 + j, ln)
    you(23, USER2)
    tool(25, SPIN, A, "run", "cargo test", [("· running", dict(fg=DGREY))])
    c.rich(5, 26, [("working", dict(fg=A)), (" · 12s · ", dict(fg=DGREY)),
                   ("esc", dict(fg=FG)), (" to interrupt", dict(fg=DGREY))])
    # palette: one column per source
    c.box(1, 29, 118, 8, fg=BD)
    c.put(3, 29, " /mo ", fg=A, b=1)
    c.put(8, 29, "· 2 matches ", fg=GREY)
    srcs = [(4, 46, "h7", "2"), (48, 71, "claude", "0"), (73, 94, "user", "0"),
            (96, 116, "skill", "0")]
    for x0, x1, t, n in srcs:
        c.put(x0, 30, t, fg=A if t == "h7" else DGREY, b=t == "h7")
        c.rt(x1, 30, n, fg=A if t == "h7" else FAINT)
        c.hl(x0, 31, x1 - x0, fg=FAINT if t != "h7" else "#5a3a4a")
    c.fill(3, 32, 44, 1, SEL)
    c.put(4, 32, "▸", fg=A)
    for j, (cmd, desc, _) in enumerate(MENU):
        c.put(6, 32 + j, cmd, fg=A if j == 0 else WHITE, b=j == 0)
        c.put(14, 32 + j, desc, fg=FG if j == 0 else GREY)
    for x0, items in ((48, OTHER[:2]), (73, OTHER[2:3]), (96, OTHER[3:])):
        for j, (cmd, _, _) in enumerate(items):
            c.put(x0, 32 + j, cmd, fg=FAINT)
    c.put(4, 35, "enter run   tab complete   ←→ source   esc close", fg=DGREY)
    inputbox(c, 36, "/mo", "")
    notes = ("A command palette is the hero: on the start screen a launcher docked on the input "
             "offers recent chats, ways to start and the session, with a pink selected row (a "
             "small painted highlight). Typing / turns it into a four-column palette, one column "
             "per source (h7, claude, user, skill), so non-matches stay visible but quiet.")
    return "exp-06", "Palette as hero", notes, s, c


# ================================================================ exp-07
@variant
def exp07():
    """Asymmetric: a ragged-left metadata rail, conversation offset right."""
    A = "#a3d65c"
    RX, X, XE = 26, 33, 117

    def rail(g, chat, files, pct, cost):
        g.rt(RX, 1, "h7", fg=A, b=1)
        g.rt(RX, 2, VERSION, fg=DGREY)
        g.rt(RX, 4, "h7-test", fg=FG)
        g.rt(RX, 5, "~\\Documents\\workspaces", fg=DGREY)
        g.rt(RX, 8, "chat", fg=DGREY)
        for j, ln in enumerate(chat):
            g.rt(RX, 9 + j, ln, fg=FG)
        g.rt(RX, 13, "files", fg=DGREY)
        g.rrich(RX, 14, files)
        g.rt(RX, 17, "context", fg=DGREY)
        f, e = gauge(pct, 10)
        g.rrich(RX, 18, [(f, dict(fg=A)), (e, dict(fg=FAINT)), (" %d%%" % pct, dict(fg=FG))])
        for y, k, v, fg in ((20, "cost", cost, FG), (23, "model", MODEL, FG),
                            (26, "mode", "default", A)):
            g.rt(RX, y, k, fg=DGREY)
            g.rt(RX, y + 1, v, fg=fg)
        g.rt(RX, 38, "ctrl+r recent", fg=DGREY)
        g.rt(RX, 39, "? shortcuts", fg=DGREY)
        g.hl(X - 2, 37, XE - X + 2, fg=FAINT)
        g.put(X - 2, 38, "▌", fg=A)
        g.rt(XE, 39, "enter send · tab complete · esc close", fg=DGREY)

    def row(g, y, left, right, x=X, xe=XE):
        e = g.rich(x, y, left)
        n = sum(len(t) for t, _ in right)
        leader(g, e, xe - n, y)
        g.rrich(xe, y, right)

    # start
    s = Grid()
    rail(s, ["new chat"], [("nothing yet", dict(fg=DGREY))], 0, "$0.00")
    s.put(X, 10, "start", fg=A, b=1)
    for j, (k, v) in enumerate(WAYS):
        row(s, 12 + j, [(k, dict(fg=WHITE))], [(v, dict(fg=GREY))], xe=X + 56)
    s.put(X, 18, "recent", fg=A, b=1)
    for j, (n, t) in enumerate(RECENT):
        row(s, 20 + j, [(n, dict(fg=FG))], [(t, dict(fg=DGREY))], xe=X + 56)
    s.cursor(X, 38)
    s.put(X + 2, 38, "type a message", fg=DGREY)

    # chat
    c = Grid()
    rail(c, ["make hello.py", "take a name"],
         [("hello.py  ", dict(fg=FG)), ("+2", dict(fg=GREEN)), (" -1", dict(fg=RED))], 12, "$0.04")

    def you(y, t):
        c.put(X - 2, y, "▌", fg=A)
        c.put(X, y, t, fg=WHITE, b=1)

    def tool(y, mark, mfg, verb, arg, meta):
        c.put(X - 2, y, mark, fg=mfg)
        row(c, y, [(verb, dict(fg=GREY)), ("  " if len(verb) == 4 else "   ", {}),
                   (arg, dict(fg=FG))], meta)

    you(1, USER1)
    tool(3, "✓", GREEN, "read", "hello.py", [("6 lines", dict(fg=DGREY))])
    tool(4, "✓", GREEN, "edit", "hello.py", [("+2", dict(fg=GREEN)), (" -1", dict(fg=RED))])
    for j, (sg, t) in enumerate(DIFF):
        c.put(X + 6, 5 + j, sg + t, fg=GREEN if sg == "+" else RED)
    tool(8, "✓", GREEN, "run", "python hello.py Ada", [("exit 0", dict(fg=DGREY))])
    c.put(X + 6, 9, "→ hello, Ada", fg=GREY)
    c.md(X, 11, TEXT1, cfg=A)
    c.put(X, 13, HEAD, fg=A, b=1)
    for j, bl in enumerate(BULLETS):
        c.put(X, 14 + j, "•", fg=DGREY)
        c.md(X + 2, 14 + j, bl, cfg=A)
    for j, ln in enumerate(CODE):
        c.put(X, 17 + j, "│", fg=FAINT)
        c.code(X + 2, 17 + j, ln)
    you(22, USER2)
    tool(24, SPIN, A, "run", "cargo test", [("running · ", dict(fg=DGREY)), ("12s", dict(fg=A))])
    c.rich(X, 25, [("working", dict(fg=A)), ("  esc to interrupt", dict(fg=DGREY))])
    c.put(X, 31, "/mo", fg=A, b=1)
    c.put(X + 4, 31, "commands · 2 matches", fg=DGREY)
    for j, (cmd, desc, src) in enumerate(MENU + OTHER[:2]):
        y = 32 + j
        match, on = j < 2, j == 0
        if on:
            c.put(X - 2, y, "▸", fg=A)
        col = (A if on else WHITE) if match else FAINT
        row(c, y, [(cmd.ljust(10), dict(fg=col, b=on)),
                   (desc, dict(fg=(FG if on else GREY) if match else FAINT))],
            [(src, dict(fg=DGREY if match else FAINT))], xe=X + 64)
    c.put(X, 38, "/mo", fg=WHITE)
    c.cursor(X + 3, 38)
    notes = ("Asymmetric page: a ragged-left rail of right-aligned metadata (folder, chat, "
             "files touched, context gauge, cost, model, mode) faces the conversation across "
             "an empty gutter, with no box lines. Your turns and the input share a lime bar; "
             "tools and menu rows are dotted-leader lines, like an index.")
    return "exp-07", "Asymmetric rail", notes, s, c


# ================================================================ exp-08
@variant
def exp08():
    """Magazine rhythm: masthead, margin kickers, pull-quote prompts."""
    A, AD = "#d9b65c", "#6b5a30"
    M, K = 16, 14

    def mast(g, ctx, cost):
        g.put(1, 0, "H 7", fg=A, b=1)
        g.ct(0, FOLDER, fg=DGREY)
        g.rt(119, 0, "%s · %s context · %s · default" % (MODEL, ctx, cost), fg=GREY)
        g.hl(0, 1, W, "═", fg=AD)
        g.hl(0, 37, W, fg=AD)
        g.rt(K, 38, spaced("you"), fg=A, b=1)
        g.put(M, 39, "enter send · tab complete · ctrl+r recent · ? shortcuts", fg=DGREY)

    def kick(g, y, t, fg=DGREY):
        g.rt(K, y, spaced(t), fg=fg, b=fg == A)

    # start: a cover
    s = Grid()
    mast(s, "0%", "$0.00")
    s.put(M, 8, "h7", fg=A, b=1)
    s.put(M + 3, 8, VERSION, fg=GREY)
    s.put(M, 9, FOLDER, fg=FG)
    s.put(M, 10, "with " + MODEL, fg=GREY, i=1)
    s.put(M, 14, spaced("how to start"), fg=A, b=1)
    s.put(66, 14, spaced("recent"), fg=A, b=1)
    s.vl(61, 14, 9, fg=FAINT)
    for j, (k, v) in enumerate(WAYS):
        s.put(M, 16 + j * 2, k, fg=WHITE, b=1)
        s.put(M + 18, 16 + j * 2, v, fg=GREY, i=1)
    for j, (n, t) in enumerate(RECENT):
        y = 16 + j * 2
        s.put(66, y, n, fg=FG)
        leader(s, 66 + len(n), 117 - len(t), y, ".")
        s.rt(117, y, t, fg=GREY)
    s.cursor(M, 38)
    s.put(M + 2, 38, "type a message", fg=DGREY, i=1)

    # chat
    c = Grid()
    mast(c, "12%", "$0.04")

    def quote(y, t):
        kick(c, y, "you", A)
        c.put(M, y, '"' + t + '"', fg=WHITE, b=1, i=1)

    def tool(y, mark, mfg, verb, arg, meta):
        c.put(M, y, mark, fg=mfg)
        c.put(M + 2, y, verb, fg=A, i=1)
        c.put(M + 8, y, arg, fg=FG)
        c.rich(M + 36, y, meta)

    quote(3, USER1)
    kick(c, 5, "tools")
    tool(5, "✓", GREEN, "read", "hello.py", [("6 lines", dict(fg=DGREY))])
    tool(6, "✓", GREEN, "edit", "hello.py", [("+2", dict(fg=GREEN)), (" -1", dict(fg=RED))])
    for j, (sg, t) in enumerate(DIFF):
        c.put(M + 8, 7 + j, sg + t, fg=GREEN if sg == "+" else RED)
    tool(10, "✓", GREEN, "run", "python hello.py Ada", [("exit 0", dict(fg=DGREY))])
    c.put(M + 8, 11, "→ hello, Ada", fg=GREY)
    kick(c, 13, "answer")
    c.md(M, 13, TEXT1, cfg=A)
    c.put(M, 15, HEAD, fg=A, b=1, u=1)
    for j, bl in enumerate(BULLETS):
        c.put(M, 16 + j, "•", fg=A)
        c.md(M + 2, 16 + j, bl, cfg=A)
    kick(c, 19, "python")
    for j, ln in enumerate(CODE):
        c.code(M, 19 + j, ln)
    quote(24, USER2)
    kick(c, 26, "tools")
    tool(26, SPIN, A, "run", "cargo test", [("running", dict(fg=DGREY))])
    c.put(M + 2, 27, "working… 12s · esc to interrupt", fg=GREY, i=1)
    kick(c, 31, "index", A)
    c.put(M, 31, "/mo", fg=A, b=1)
    c.put(M + 4, 31, "· 2 entries", fg=DGREY, i=1)
    for j, (cmd, desc, src) in enumerate(MENU + OTHER[:2]):
        y = 32 + j
        match, on = j < 2, j == 0
        if on:
            c.put(M, y, "▸", fg=A)
        c.put(M + 2, y, cmd, fg=(A if on else WHITE) if match else FAINT, b=match)
        c.put(M + 12, y, desc, fg=(FG if on else GREY) if match else FAINT, i=1)
        leader(c, M + 12 + len(desc), 80 - len(src), y, ".", fg=FAINT)
        c.rt(80, y, src, fg=GREY if match else FAINT)
    c.put(M, 38, "/mo", fg=WHITE, i=1)
    c.cursor(M + 3, 38)
    notes = ("Magazine rhythm: a masthead over a gold double rule, letter-spaced kickers in "
             "the left margin (YOU, TOOLS, ANSWER, PYTHON), and your prompts set as italic pull "
             "quotes. The / menu is an index with dotted leaders to its source, like a table of "
             "contents; the start screen is a two-column cover.")
    return "exp-08", "Magazine margins", notes, s, c



# ================================================================ exp-09
@variant
def exp09():
    """A ledger: every event is a numbered row in a table."""
    A = "#6cb6ff"
    T, WHO, SEP, WHAT, RES = 5, 12, 17, 19, 118

    def footer(g, ctx, cost):
        g.rich(1, 39, [("model ", dict(fg=DGREY)), (MODEL, dict(fg=FG)), ("  │  ", dict(fg=FAINT)),
                       ("context ", dict(fg=DGREY)), (ctx, dict(fg=FG)), ("  │  ", dict(fg=FAINT)),
                       ("cost ", dict(fg=DGREY)), (cost, dict(fg=FG)), ("  │  ", dict(fg=FAINT)),
                       ("mode ", dict(fg=DGREY)), ("default", dict(fg=A))])
        g.rt(RES, 39, "ctrl+r recent · ? shortcuts", fg=DGREY)

    def rule(g, y, joint="┼"):
        g.hl(0, y, W, fg=FAINT)
        g.put(SEP, y, joint, fg=FAINT)

    # start: three small tables
    s = Grid()
    s.put(1, 0, "h7", fg=A, b=1)
    s.put(4, 0, VERSION, fg=GREY)
    s.put(12, 0, FOLDER, fg=GREY)
    s.rt(RES, 0, "new chat", fg=GREY)

    def table(y, h1, h2, h3, rows):
        s.put(1, y, h1, fg=DGREY)
        s.put(WHAT, y, h2, fg=DGREY)
        if h3:
            s.rt(RES, y, h3, fg=DGREY)
        rule(s, y + 1, "┬")
        for j, (a, b, c3, fa, fb) in enumerate(rows):
            s.put(1, y + 2 + j, a, fg=fa)
            s.put(SEP, y + 2 + j, "│", fg=FAINT)
            s.put(WHAT, y + 2 + j, b, fg=fb)
            if c3:
                s.rt(RES, y + 2 + j, c3, fg=DGREY)
        rule(s, y + 2 + len(rows), "┴")

    table(3, "when", "recent chat", "open",
          [(t, n, "alt+%d" % (j + 1), GREY, FG) for j, (n, t) in enumerate(RECENT)])
    table(12, "key", "does", None,
          [(k, v, None, A if j else WHITE, GREY) for j, (k, v) in enumerate(WAYS)])
    table(21, "session", "", None,
          [("model", MODEL, None, DGREY, FG), ("folder", FOLDER, None, DGREY, FG),
           ("version", VERSION, None, DGREY, FG)])
    rule(s, 36)
    s.put(1, 37, "01", fg=A, b=1)
    s.put(T, 37, "now", fg=DGREY)
    s.put(WHO, 37, "you", fg=A, b=1)
    s.put(SEP, 37, "│", fg=FAINT)
    s.cursor(WHAT, 37)
    s.put(WHAT + 2, 37, "type a message", fg=DGREY)
    rule(s, 38, "┴")
    footer(s, "0%", "$0.00")

    # chat
    c = Grid()
    c.put(1, 0, "h7", fg=A, b=1)
    c.put(4, 0, FOLDER, fg=GREY)
    c.rt(RES, 0, USER1, fg=GREY)
    for x, t in ((1, "#"), (T, "time"), (WHO, "who"), (WHAT, "what")):
        c.put(x, 1, t, fg=DGREY)
    c.rt(RES, 1, "result", fg=DGREY)
    rule(c, 2, "┬")
    c.vl(SEP, 3, 33, fg=FAINT)

    def ev(y, n, t, who, text, res=None, user=False):
        if n:
            c.put(1, y, n, fg=DGREY)
        if t:
            c.put(T, y, t, fg=DGREY)
        c.put(WHO, y, who, fg=A if user else (GREY if who == "tool" else FG), b=user)
        if text:
            c.rich(WHAT, y, text)
        if res:
            c.rrich(RES, y, res)

    ev(3, "01", "14:02", "you", [(USER1, dict(fg=WHITE, b=1))], user=True)
    ev(4, "02", "14:02", "tool", [("read ", dict(fg=GREY)), ("hello.py", dict(fg=FG))],
       [("6 lines", dict(fg=DGREY))])
    ev(5, "03", "14:02", "tool", [("edit ", dict(fg=GREY)), ("hello.py", dict(fg=FG))],
       [("+2", dict(fg=GREEN)), (" -1", dict(fg=RED))])
    for j, (sg, t) in enumerate(DIFF):
        c.put(WHAT + 2, 6 + j, sg + t, fg=GREEN if sg == "+" else RED)
    ev(9, "04", "14:02", "tool", [("run ", dict(fg=GREY)), ("python hello.py Ada", dict(fg=FG))],
       [("✓ ", dict(fg=GREEN)), ("exit 0", dict(fg=DGREY))])
    c.put(WHAT + 2, 10, "→ hello, Ada", fg=GREY)
    ev(11, "05", "14:02", "h7", None, [("4.1s", dict(fg=DGREY))])
    c.md(WHAT, 11, TEXT1, cfg=A)
    c.put(WHAT, 13, HEAD, fg=A, b=1)
    for j, bl in enumerate(BULLETS):
        c.put(WHAT, 14 + j, "•", fg=DGREY)
        c.md(WHAT + 2, 14 + j, bl, cfg=A)
    for j, ln in enumerate(CODE):
        c.code(WHAT + 2, 17 + j, ln)
    rule(c, 22)
    ev(23, "06", "14:03", "you", [(USER2, dict(fg=WHITE, b=1))], user=True)
    ev(24, "07", "14:03", "tool", [("run ", dict(fg=GREY)), ("cargo test", dict(fg=FG))],
       [(SPIN + " ", dict(fg=A)), ("12s", dict(fg=A))])
    ev(25, "08", "14:03", "h7", [("working…", dict(fg=A))],
       [("esc", dict(fg=FG)), (" to interrupt", dict(fg=DGREY))])
    # menu: a sub-table in the what column
    c.put(1, 29, "/mo", fg=A, b=1)
    c.put(T + 1, 29, "2 rows", fg=DGREY)
    c.put(WHAT, 29, "command", fg=DGREY)
    c.put(WHAT + 12, 29, "description", fg=DGREY)
    c.put(WHAT + 44, 29, "source", fg=DGREY)
    c.hl(WHAT, 30, 54, fg=FAINT)
    for j, (cmd, desc, src) in enumerate(MENU + OTHER[:3]):
        y = 31 + j
        match, on = j < 2, j == 0
        if on:
            c.put(WHO, y, "▸", fg=A)
        c.put(WHAT, y, cmd, fg=(A if on else WHITE) if match else FAINT, b=on)
        c.put(WHAT + 12, y, desc, fg=(FG if on else GREY) if match else FAINT)
        c.put(WHAT + 44, y, src, fg=DGREY if match else FAINT)
    rule(c, 36)
    c.put(1, 37, "09", fg=A, b=1)
    c.put(T, 37, "now", fg=DGREY)
    c.put(WHO, 37, "you", fg=A, b=1)
    c.put(SEP, 37, "│", fg=FAINT)
    c.put(WHAT, 37, "/mo", fg=WHITE)
    c.cursor(WHAT + 3, 37)
    rule(c, 38, "┴")
    footer(c, "12%", "$0.04")
    notes = ("The chat as a ledger: every message and tool call is a numbered row with time, "
             "who (you / tool / h7), what and result columns, so a long session scans like a "
             "log table. The input is literally the next row (09, now, you); the / menu is a "
             "sub-table and the status is a table footer.")
    return "exp-09", "Ledger table", notes, s, c


# ================================================================ exp-10
@variant
def exp10():
    """Footnotes: the chat keeps prose, tool calls sit in a drawer as notes."""
    A = "#ff9447"

    def chrome(g, title, ctx, cost):
        g.put(1, 0, "h7", fg=A, b=1)
        g.put(4, 0, "· " + title, fg=GREY)
        g.rt(119, 0, FOLDER, fg=DGREY)
        g.hl(0, 36, W, fg=FAINT)
        g.hl(0, 38, W, fg=FAINT)
        g.put(2, 37, "›", fg=A, b=1)
        g.put(1, 39, "default", fg=A)
        g.rt(119, 39, "%s · %s context · %s" % (MODEL, ctx, cost), fg=DGREY)

    def drawer(g, y, label, right):
        g.hl(0, y, W, fg=FAINT)
        g.put(2, y, " " + label + " ", fg=A, b=1)
        g.rt(118, y, " " + right + " ", fg=DGREY)

    # start
    s = Grid()
    chrome(s, "new chat", "0%", "$0.00")
    s.put(4, 4, "h7", fg=A, b=1)
    s.put(7, 4, VERSION, fg=GREY)
    s.put(4, 5, FOLDER, fg=FG)
    s.put(4, 6, MODEL, fg=GREY)
    for j, (k, v) in enumerate(WAYS):
        s.put(4, 9 + j, k, fg=WHITE)
        s.put(22, 9 + j, v, fg=GREY)
    s.put(4, 14, "tool calls become numbered notes in the drawer below.", fg=DGREY)
    drawer(s, 19, "recent", "alt+1…4 open")
    for j, (n, t) in enumerate(RECENT):
        s.put(2, 21 + j, "[%d]" % (j + 1), fg=A)
        s.put(7, 21 + j, n, fg=FG)
        s.put(44, 21 + j, t, fg=DGREY)
    s.cursor(4, 37)
    s.put(6, 37, "type a message", fg=DGREY)

    # chat
    c = Grid()
    chrome(c, USER1, "12%", "$0.04")
    c.put(2, 2, "›", fg=A, b=1)
    c.put(4, 2, USER1, fg=WHITE, b=1)
    e = c.md(4, 4, TEXT1, cfg=A)
    c.put(e + 1, 4, "[1][2][3]", fg=A)
    c.put(4, 6, HEAD, fg=A, b=1)
    for j, bl in enumerate(BULLETS):
        c.put(4, 7 + j, "•", fg=DGREY)
        c.md(6, 7 + j, bl, cfg=A)
    for j, ln in enumerate(CODE):
        c.put(4, 10 + j, "│", fg=FAINT)
        c.code(6, 10 + j, ln)
    c.put(2, 15, "›", fg=A, b=1)
    c.put(4, 15, USER2, fg=WHITE, b=1)
    c.rich(4, 17, [(SPIN + " ", dict(fg=A)), ("running the tests ", dict(fg=FG)),
                   ("[4]", dict(fg=A)), ("  ·  12s  ·  ", dict(fg=DGREY)), ("esc", dict(fg=FG)),
                   (" to interrupt", dict(fg=DGREY))])
    drawer(c, 19, "notes", "4 tool calls · ctrl+t hide")

    def note(y, n, mark, mfg, verb, arg, meta):
        c.put(2, y, "[%d]" % n, fg=A)
        c.put(7, y, mark, fg=mfg)
        c.put(9, y, verb, fg=GREY)
        c.put(15, y, arg, fg=FG)
        c.rich(44, y, meta)

    note(20, 1, "✓", GREEN, "read", "hello.py", [("6 lines", dict(fg=DGREY))])
    note(21, 2, "✓", GREEN, "edit", "hello.py", [("+2", dict(fg=GREEN)), (" -1", dict(fg=RED))])
    for j, (sg, t) in enumerate(DIFF):
        c.put(15, 22 + j, sg + t, fg=GREEN if sg == "+" else RED)
    note(25, 3, "✓", GREEN, "run", "python hello.py Ada", [("exit 0", dict(fg=DGREY))])
    c.put(15, 26, "→ hello, Ada", fg=GREY)
    note(27, 4, SPIN, A, "run", "cargo test", [("running · 12s", dict(fg=A))])
    # menu with source tabs
    tabs = [("all", "2"), ("h7", "2"), ("claude", "0"), ("user", "0"), ("skill", "0")]
    x = 4
    c.put(2, 30, "/", fg=A, b=1)
    for j, (t, n) in enumerate(tabs):
        on = j == 0
        x = c.put(x, 30, t, fg=A if on else GREY, b=on, u=on)
        x = c.put(x + 1, 30, n, fg=A if on else FAINT) + 3
    c.rt(118, 30, "tab complete · ←→ tabs · esc close", fg=DGREY)
    c.hl(2, 31, 116, fg=FAINT)
    for j, (cmd, desc, src) in enumerate(MENU + OTHER[:2]):
        y = 32 + j
        match, on = j < 2, j == 0
        if on:
            c.put(2, y, "▸", fg=A)
        c.put(4, y, cmd, fg=(A if on else WHITE) if match else FAINT, b=on)
        c.put(15, y, desc, fg=(FG if on else GREY) if match else FAINT)
        c.put(44, y, src, fg=DGREY if match else FAINT)
    c.put(4, 37, "/mo", fg=WHITE)
    c.cursor(7, 37)
    notes = ("Footnotes: the conversation keeps only prose, marked with orange [1][2][3] "
             "references, and every tool call is a numbered note in a drawer above the input "
             "(diffs and output included). The / menu has source tabs (all, h7, claude, user, "
             "skill); on the start screen the drawer lists recent chats as [1]-[4].")
    return "exp-10", "Footnote drawer", notes, s, c


# ================================================================ exp-11
@variant
def exp11():
    """Screenplay: speaker cues centred, dialogue in a column, tools as action."""
    A = "#f7768e"
    D0, D1, AX = 34, 94, 14

    def chrome(g, title, ctx, cost):
        g.put(1, 0, "h7", fg=A, b=1)
        g.ct(0, title, fg=GREY)
        g.rt(119, 0, FOLDER, fg=DGREY)
        g.ct(36, "YOU", x0=D0, x1=D1, fg=A, b=1)
        g.ct(38, "enter send · tab complete · esc close", x0=D0, x1=D1, fg=DGREY)
        g.put(1, 39, "default", fg=A)
        g.rt(119, 39, "%s · %s context · %s" % (MODEL, ctx, cost), fg=DGREY)

    # start: a title page
    s = Grid()
    chrome(s, "new chat", "0%", "$0.00")
    s.ct(8, "h7", fg=A, b=1)
    s.ct(9, VERSION, fg=DGREY)
    s.ct(12, "written in", fg=DGREY, i=1)
    s.ct(13, FOLDER, fg=FG)
    s.ct(15, "with", fg=DGREY, i=1)
    s.ct(16, MODEL, fg=FG)
    s.put(AX, 25, "recent drafts", fg=GREY, i=1)
    for j, (n, t) in enumerate(RECENT):
        s.put(AX, 27 + j, n, fg=FG)
        s.put(AX + 26, 27 + j, t, fg=DGREY)
    s.rt(106, 25, "to begin", fg=GREY, i=1)
    for j, (k, v) in enumerate(WAYS):
        s.rt(106, 27 + j, k, fg=A if j else WHITE)
        s.rt(90, 27 + j, v, fg=GREY)
    s.cursor(D0, 37)
    s.put(D0 + 2, 37, "type a message", fg=DGREY)

    # chat
    c = Grid()
    chrome(c, USER1, "12%", "$0.04")

    def cue(y, who, fg):
        c.ct(y, who, x0=D0, x1=D1, fg=fg, b=1)

    def action(y, mark, mfg, verb, arg, meta):
        c.put(AX, y, mark, fg=mfg)
        e = c.put(AX + 2, y, verb + " ", fg=GREY, i=1)
        e = c.put(e, y, arg, fg=FG, i=1)
        c.rich(e + 1, y, meta)

    cue(2, "YOU", A)
    c.put(D0, 3, USER1, fg=WHITE)
    action(5, "✓", GREEN, "reads", "hello.py", [("· 6 lines", dict(fg=DGREY))])
    action(6, "✓", GREEN, "edits", "hello.py", [("· ", dict(fg=DGREY)), ("+2", dict(fg=GREEN)),
                                               (" -1", dict(fg=RED))])
    for j, (sg, t) in enumerate(DIFF):
        c.put(AX + 8, 7 + j, sg + t, fg=GREEN if sg == "+" else RED)
    action(10, "✓", GREEN, "runs", "python hello.py Ada", [("· exit 0", dict(fg=DGREY))])
    c.put(AX + 8, 11, "→ hello, Ada", fg=GREY)
    cue(13, "H7", WHITE)
    c.md(D0, 14, TEXT1, cfg=A)
    c.put(D0, 16, HEAD, fg=A, b=1)
    for j, bl in enumerate(BULLETS):
        c.put(D0, 17 + j, "•", fg=DGREY)
        c.md(D0 + 2, 17 + j, bl, cfg=A)
    for j, ln in enumerate(CODE):
        c.code(D0 + 2, 20 + j, ln)
    cue(25, "YOU", A)
    c.put(D0, 26, USER2, fg=WHITE)
    action(28, SPIN, A, "runs", "cargo test", [("· running", dict(fg=DGREY))])
    c.ct(29, "(working · 12s · esc to interrupt)", x0=D0, x1=D1, fg=GREY, i=1)
    c.box(D0 - 2, 30, D1 - D0 + 4, 6, "sharp", fg=FAINT)
    c.put(D0, 30, " /mo ", fg=A)
    for j, (cmd, desc, src) in enumerate(MENU + OTHER[:2]):
        y = 31 + j
        match, on = j < 2, j == 0
        if on:
            c.put(D0, y, "▸", fg=A)
        c.put(D0 + 2, y, cmd, fg=(A if on else WHITE) if match else FAINT, b=on)
        c.put(D0 + 12, y, desc, fg=(FG if on else GREY) if match else FAINT)
        c.rt(D1, y, src, fg=DGREY if match else FAINT)
    c.put(D0, 37, "/mo", fg=WHITE)
    c.cursor(D0 + 3, 37)
    notes = ("Laid out like a screenplay: speaker cues (YOU in rose, H7 in white) are centred "
             "over a dialogue column, and tool calls are italic stage directions on the left "
             "('reads hello.py', 'runs cargo test'). The working state is a parenthetical, the "
             "input waits under a YOU cue, and the start screen is a title page.")
    return "exp-11", "Screenplay", notes, s, c


# ================================================================ exp-12
@variant
def exp12():
    """Outliner: each prompt is a tree root, the agent's steps its children."""
    A = "#9aa5ff"
    G = "#3d4160"

    def chrome(g, tabs, ctx, cost):
        x = g.put(1, 0, "h7", fg=A, b=1) + 2
        for j, t in enumerate(tabs):
            on = j == 0
            x = g.put(x, 0, " " + t + " ", fg=WHITE if on else DGREY, b=on, u=on)
            x = g.put(x, 0, "│", fg=FAINT)
        g.put(x, 0, " + ", fg=DGREY)
        g.hl(0, 37, W, fg=FAINT)
        g.put(1, 38, "▸", fg=A, b=1)
        g.put(0, 39, " DEFAULT ", fg=BG, bg=A, b=1)
        g.put(10, 39, FOLDER, fg=GREY)
        g.rrich(119, 39, [(MODEL, dict(fg=FG)), ("  │  ", dict(fg=FAINT)), (ctx + " context", dict(fg=FG)),
                          ("  │  ", dict(fg=FAINT)), (cost + " ", dict(fg=FG))])

    # start: the session itself as a tree
    s = Grid()
    chrome(s, ["new chat"], "0%", "$0.00")
    s.put(1, 2, "●", fg=A)
    s.put(3, 2, "h7", fg=A, b=1)
    s.put(6, 2, VERSION, fg=DGREY)
    s.put(3, 3, "├─", fg=G)
    s.put(6, 3, "folder", fg=DGREY)
    s.put(15, 3, FOLDER, fg=FG)
    s.put(3, 4, "├─", fg=G)
    s.put(6, 4, "model", fg=DGREY)
    s.put(15, 4, MODEL, fg=FG)
    s.put(3, 5, "├─", fg=G)
    s.put(6, 5, "● start", fg=FG, b=1)
    for j, (k, v) in enumerate(WAYS):
        s.put(3, 6 + j, "│", fg=G)
        s.put(8, 6 + j, "└─" if j == 3 else "├─", fg=G)
        s.put(11, 6 + j, k, fg=A if j else WHITE)
        s.put(29, 6 + j, v, fg=GREY)
    s.put(3, 10, "└─", fg=G)
    s.put(6, 10, "● recent", fg=FG, b=1)
    for j, (n, t) in enumerate(RECENT):
        s.put(8, 11 + j, "└─" if j == 3 else "├─", fg=G)
        s.put(11, 11 + j, n, fg=FG)
        s.put(37, 11 + j, t, fg=DGREY)
    s.put(1, 16, "▸", fg=FAINT)
    s.put(3, 16, "your next prompt becomes a new root", fg=DGREY)
    s.cursor(3, 38)
    s.put(5, 38, "type a message", fg=DGREY)

    # chat
    c = Grid()
    chrome(c, [USER1, "fix login button", "refactor parser"], "12%", "$0.04")

    def root(y, t, when):
        c.put(1, y, "●", fg=A)
        c.put(3, y, t, fg=WHITE, b=1)
        c.rt(118, y, "you · " + when, fg=DGREY)

    def child(y, guide, mark, mfg, verb, arg, meta):
        c.put(3, y, guide, fg=G)
        c.put(6, y, mark, fg=mfg)
        c.put(8, y, verb, fg=GREY)
        c.put(14, y, arg, fg=FG)
        c.rich(44, y, meta)

    root(2, USER1, "14:02")
    child(3, "├─", "✓", GREEN, "read", "hello.py", [("6 lines", dict(fg=DGREY))])
    child(4, "├─", "✓", GREEN, "edit", "hello.py", [("+2", dict(fg=GREEN)), (" -1", dict(fg=RED))])
    for j, (sg, t) in enumerate(DIFF):
        c.put(3, 5 + j, "│", fg=G)
        c.put(14, 5 + j, sg + t, fg=GREEN if sg == "+" else RED)
    child(8, "├─", "✓", GREEN, "run", "python hello.py Ada", [("exit 0", dict(fg=DGREY))])
    c.put(3, 9, "│", fg=G)
    c.put(14, 9, "→ hello, Ada", fg=GREY)
    c.put(3, 10, "└─", fg=G)
    c.md(6, 10, TEXT1, cfg=A)
    c.put(6, 12, HEAD, fg=A, b=1)
    for j, bl in enumerate(BULLETS):
        c.put(6, 13 + j, "•", fg=DGREY)
        c.md(8, 13 + j, bl, cfg=A)
    for j, ln in enumerate(CODE):
        c.code(8, 16 + j, ln)
    root(21, USER2, "14:03")
    child(22, "├─", SPIN, A, "run", "cargo test", [("running · 12s", dict(fg=A))])
    c.put(3, 23, "└─", fg=G)
    c.rich(6, 23, [("working…", dict(fg=A)), ("  esc to interrupt", dict(fg=DGREY))])
    # menu as a tree grouped by source
    c.put(1, 29, "/mo", fg=A, b=1)
    c.put(5, 29, "commands by source", fg=DGREY)
    c.put(1, 30, "●", fg=A)
    c.put(3, 30, "h7", fg=FG, b=1)
    for j, (cmd, desc, _) in enumerate(MENU):
        on = j == 0
        c.put(3, 31 + j, "└─" if j else "├─", fg=G)
        c.put(6, 31 + j, cmd, fg=A if on else WHITE, b=on)
        c.put(15, 31 + j, desc, fg=FG if on else GREY)
        if on:
            c.put(44, 31, "← enter", fg=A)
    for j, (src, cmds) in enumerate((("claude", "/memory  /compact"), ("user", "/standup"),
                                     ("skill", "/review"))):
        c.put(1, 33 + j, "▸", fg=FAINT)
        c.put(3, 33 + j, src, fg=DGREY)
        c.put(11, 33 + j, cmds, fg=FAINT)
    c.put(3, 38, "/mo", fg=WHITE)
    c.cursor(6, 38)
    notes = ("An outliner: each of your prompts is a bold tree root and everything h7 does is "
             "a child joined by ├─ guides, so turns can fold. Tabs of open chats run along the "
             "top, the / menu is itself a tree grouped by source, and a Neovim-style status line "
             "sits at the bottom (the DEFAULT mode block is a small painted cell run).")
    return "exp-12", "Outliner tree", notes, s, c



# ================================================================ exp-13
@variant
def exp13():
    """Monochrome with one red; everything gathers in a bottom dock."""
    R, CHIP, DK = "#ff5f5f", "#d0d0d0", "#444444"
    DV = 88

    def dock(g, typed, pct, cost):
        g.hl(0, 33, W, "═", fg=DK)
        g.put(1, 34, "message", fg=DGREY)
        g.put(DV + 3, 34, "session", fg=DGREY)
        g.vl(DV, 34, 6, fg=FAINT)
        g.put(1, 35, "›", fg=R, b=1)
        if typed:
            g.put(3, 35, typed, fg=WHITE)
            g.cursor(3 + len(typed), 35, R)
        else:
            g.cursor(3, 35, R)
            g.put(5, 35, "type a message", fg=DGREY)
        g.put(1, 39, "enter send · shift+enter newline · ctrl+r recent · ? shortcuts", fg=DGREY)
        f, e = gauge(pct, 10)
        rows = [("model", [(MODEL, dict(fg=FG))]),
                ("context", [("%d%%  " % pct, dict(fg=FG)), (f, dict(fg=WHITE)), (e, dict(fg=FAINT))]),
                ("cost", [(cost, dict(fg=FG))]),
                ("mode", [("default", dict(fg=WHITE, b=1))])]
        for j, (k, segs) in enumerate(rows):
            g.put(DV + 3, 35 + j, k, fg=DGREY)
            g.rich(DV + 13, 35 + j, segs)

    # start: content sinks onto the dock
    s = Grid()
    s.put(1, 0, "h7", fg=WHITE, b=1)
    s.put(4, 0, VERSION + "  ·  " + FOLDER, fg=DGREY)
    s.put(3, 20, "recent", fg=DGREY)
    for j, (n, t) in enumerate(RECENT):
        s.put(3, 21 + j, str(j + 1), fg=R if j == 0 else DGREY)
        s.put(6, 21 + j, n, fg=WHITE if j == 0 else FG)
        s.put(34, 21 + j, t, fg=DGREY)
    s.put(3, 27, "start", fg=DGREY)
    for j, (k, v) in enumerate(WAYS):
        s.put(6, 28 + j, k, fg=WHITE)
        s.put(24, 28 + j, v, fg=DGREY)
    dock(s, None, 0, "$0.00")

    # chat
    c = Grid()
    c.put(1, 0, "h7", fg=WHITE, b=1)
    c.put(4, 0, "· " + USER1, fg=DGREY)
    c.rt(119, 0, FOLDER, fg=FAINT)

    def you(y, t):
        c.put(1, y, " you ", fg=BG, bg=CHIP, b=1)
        c.put(7, y, t, fg=WHITE, b=1)

    def tool(y, mark, mfg, verb, arg, meta):
        c.put(7, y, mark, fg=mfg)
        c.put(9, y, verb, fg=DGREY)
        c.put(15, y, arg, fg=FG)
        c.rich(44, y, meta)

    you(2, USER1)
    tool(4, "✓", GREY, "read", "hello.py", [("6 lines", dict(fg=DGREY))])
    tool(5, "✓", GREY, "edit", "hello.py", [("+2 -1", dict(fg=DGREY))])
    for j, (sg, t) in enumerate(DIFF):
        if sg == "-":
            c.put(15, 6 + j, sg + t, fg=DGREY, k=1)
        else:
            c.put(15, 6 + j, sg + t, fg=WHITE)
    tool(9, "✓", GREY, "run", "python hello.py Ada", [("exit 0", dict(fg=DGREY))])
    c.put(15, 10, "→ hello, Ada", fg=GREY)
    c.md(7, 12, TEXT1, cfg=WHITE, bfg=WHITE, u=0)
    c.put(7, 14, HEAD, fg=WHITE, b=1, u=1)
    for j, bl in enumerate(BULLETS):
        c.put(7, 15 + j, "·", fg=GREY)
        c.md(9, 15 + j, bl, cfg=WHITE)
    for j, ln in enumerate(CODE):
        c.code(9, 18 + j, ln, mono=True)
    you(23, USER2)
    tool(25, SPIN, R, "run", "cargo test", [("running", dict(fg=DGREY))])
    c.rich(7, 26, [("working ", dict(fg=FG)), ("12s", dict(fg=R)), ("  esc to interrupt", dict(fg=DGREY))])
    # wildmenu: one line of candidates, the description under it
    x = c.put(1, 30, "/mo", fg=DGREY)
    x += 2
    for j, (cmd, _, _) in enumerate(MENU):
        on = j == 0
        x = c.put(x, 30, cmd, fg=R if on else WHITE, b=on, u=on) + 3
    x = c.put(x - 1, 30, "│", fg=FAINT) + 2
    for cmd, _, _ in OTHER:
        x = c.put(x, 30, cmd, fg=FAINT) + 3
    c.rich(1, 31, [("switch the model", dict(fg=FG)), ("  ·  h7", dict(fg=DGREY))])
    c.rt(119, 31, "tab next · enter pick · esc close", fg=DGREY)
    dock(c, "/mo", 12, "$0.04")
    notes = ("Monochrome with a single red: no top bar, and the input, session status and hints "
             "live together in a bottom dock under a double rule. Your turns get a small reversed "
             "'you' chip (a tiny painted cell run); the / menu is a Vim-style wildmenu, one line "
             "of candidates with the selected one's description beneath. The start screen sinks "
             "onto the dock.")
    return "exp-13", "Bottom dock, mono + red", notes, s, c


# ================================================================ exp-14
@variant
def exp14():
    """A chat sidebar on the left, t3code-style; the user strip is tinted."""
    A, STRIP = "#6fe3a4", "#14271e"
    SB, X = 34, 37
    SRC = {"h7": A, "claude": "#d7a06b", "user": "#82aaff", "skill": "#c792ea"}

    def sidebar(g, current):
        g.put(2, 0, "h7", fg=A, b=1)
        g.put(5, 0, VERSION, fg=DGREY)
        g.put(2, 2, "+ new chat", fg=FG)
        g.rt(SB - 1, 2, "ctrl+n", fg=DGREY)
        g.put(2, 4, "today", fg=DGREY)
        rows = ([(USER1, "now")] if current else []) + RECENT
        y = 5
        for j, (n, t) in enumerate(rows):
            if j == (3 if current else 2):
                y += 1
                g.put(2, y, "earlier", fg=DGREY)
                y += 1
            on = current and j == 0
            if on:
                g.put(0, y, "▌", fg=A)
            g.put(2, y, n, fg=WHITE if on else FG, b=on)
            if not on:
                g.rt(SB - 1, y, t, fg=DGREY)
            y += 1
        g.put(2, 36, "h7-test", fg=FG)
        g.put(2, 37, "~\\Documents\\workspaces", fg=DGREY)
        g.put(2, 39, "ctrl+r search chats", fg=DGREY)
        g.vl(SB, 0, 40, fg=FAINT)

    def top(g, title, ctx, cost):
        g.put(X, 0, title, fg=WHITE, b=1)
        g.rrich(119, 0, [(MODEL, dict(fg=FG)), (" · %s context · %s · " % (ctx, cost), dict(fg=DGREY)),
                         ("default", dict(fg=A))])
        g.hl(SB + 1, 1, W - SB - 1, fg=FAINT)
        g.put(SB, 1, "├", fg=FAINT)

    def inputbox(g, typed):
        g.box(X - 1, 36, W - X, 3, fg=DGREY)
        g.put(X + 1, 37, "❯", fg=A, b=1)
        if typed:
            g.put(X + 3, 37, typed, fg=WHITE)
            g.cursor(X + 3 + len(typed), 37)
        else:
            g.cursor(X + 3, 37)
            g.put(X + 5, 37, "type a message", fg=DGREY)
        g.put(X, 39, "enter send · shift+enter newline · tab complete", fg=DGREY)

    # start
    s = Grid()
    sidebar(s, False)
    top(s, "new chat", "0%", "$0.00")
    mid = (X + W) // 2
    s.ct(12, "h7", x0=X, x1=W, fg=A, b=1)
    s.ct(13, VERSION, x0=X, x1=W, fg=DGREY)
    s.ct(15, FOLDER, x0=X, x1=W, fg=FG)
    s.ct(16, MODEL, x0=X, x1=W, fg=GREY)
    for j, (k, v) in enumerate(WAYS):
        s.rt(mid - 1, 20 + j, v, fg=GREY)
        s.put(mid + 2, 20 + j, k, fg=A)
    s.ct(25, "your chats stay in the sidebar", x0=X, x1=W, fg=DGREY)
    inputbox(s, None)

    # chat
    c = Grid()
    sidebar(c, True)
    top(c, USER1, "12%", "$0.04")

    def you(y, t):
        c.fill(X - 1, y, len(t) + 2, 1, STRIP)
        c.put(X, y, t, fg=WHITE)
        c.put(X + len(t) + 2, y, "you", fg=DGREY)

    def tool(y, mark, mfg, verb, arg, meta):
        c.put(X, y, "│", fg=FAINT)
        c.put(X + 2, y, mark, fg=mfg)
        c.put(X + 4, y, verb, fg=GREY)
        c.put(X + 10, y, arg, fg=FG)
        c.rich(X + 38, y, meta)

    you(3, USER1)
    tool(5, "✓", GREEN, "read", "hello.py", [("6 lines", dict(fg=DGREY))])
    tool(6, "✓", GREEN, "edit", "hello.py", [("+2", dict(fg=GREEN)), (" -1", dict(fg=RED))])
    for j, (sg, t) in enumerate(DIFF):
        c.put(X, 7 + j, "│", fg=FAINT)
        c.put(X + 10, 7 + j, sg + t, fg=GREEN if sg == "+" else RED)
    tool(10, "✓", GREEN, "run", "python hello.py Ada", [("exit 0", dict(fg=DGREY))])
    c.put(X, 11, "│", fg=FAINT)
    c.put(X + 10, 11, "→ hello, Ada", fg=GREY)
    c.md(X, 13, TEXT1, cfg=A)
    c.put(X, 15, HEAD, fg=A, b=1)
    for j, bl in enumerate(BULLETS):
        c.put(X, 16 + j, "•", fg=DGREY)
        c.md(X + 2, 16 + j, bl, cfg=A)
    for j, ln in enumerate(CODE):
        c.code(X + 2, 19 + j, ln)
    you(24, USER2)
    tool(26, SPIN, A, "run", "cargo test", [("running", dict(fg=DGREY))])
    c.rich(X + 2, 27, [("working", dict(fg=A)), (" · 12s · esc to interrupt", dict(fg=DGREY))])
    c.box(X - 1, 31, 62, 6, fg=DGREY)
    for j, (cmd, desc, src) in enumerate(MENU + OTHER[:2]):
        y = 32 + j
        match, on = j < 2, j == 0
        if on:
            c.put(X + 1, y, "▸", fg=A)
        c.put(X + 3, y, cmd, fg=(A if on else WHITE) if match else FAINT, b=on)
        c.put(X + 13, y, desc, fg=(FG if on else GREY) if match else FAINT)
        c.rt(X + 59, y, src, fg=SRC[src] if match else FAINT)
    c.put(X + 1, 31, " /mo ", fg=A)
    inputbox(c, "/mo")
    c.put(X - 1, 36, "├", fg=DGREY)
    c.put(X + 60, 36, "┴", fg=DGREY)
    notes = ("A permanent chat sidebar (t3code-like) lists today's and earlier chats with the "
             "current one marked by a mint bar; the main pane has a title bar carrying the "
             "status. Your messages sit on a faint green tinted strip (painted, one row each), "
             "tools are grouped behind a thin rail, and / menu sources are colour-coded.")
    return "exp-14", "Chat sidebar", notes, s, c


# ================================================================ exp-15
@variant
def exp15():
    """Document mode: prompts are headlines, the answer is the article."""
    A = "#c5d94a"
    X = 3

    def chrome(g, crumb, ctx, cost):
        g.put(1, 0, "h7", fg=A, b=1)
        g.put(4, 0, crumb, fg=DGREY)
        g.hl(X, 38, W - 2 * X, "═", fg=A)
        g.put(X, 39, "enter send · tab accept · ctrl+r recent · ? shortcuts", fg=DGREY)
        g.rt(117, 39, "%s · %s context · %s · default" % (MODEL, ctx, cost), fg=GREY)

    def chip(g, x, y, segs):
        x = g.put(x, y, "[", fg=FAINT)
        x = g.rich(x, y, segs)
        return g.put(x, y, "]", fg=FAINT)

    # start
    s = Grid()
    chrome(s, "/ h7-test / new chat", "0%", "$0.00")
    s.put(X, 3, "h7", fg=WHITE, b=1)
    s.put(X, 4, "══", fg=A)
    s.put(X + 4, 3, VERSION, fg=DGREY)
    s.rich(X, 6, [("Working in ", dict(fg=GREY)), (FOLDER, dict(fg=FG)), (" with ", dict(fg=GREY)),
                  (MODEL, dict(fg=FG)), (". Write a headline below to start.", dict(fg=GREY))])
    s.put(X, 9, "start", fg=FG, b=1)
    s.hl(X, 10, 5, fg=A)
    for j, (k, v) in enumerate(WAYS):
        s.put(X, 11 + j, "•", fg=DGREY)
        s.put(X + 2, 11 + j, k, fg=A if j else WHITE)
        s.put(X + 20, 11 + j, v, fg=GREY)
    s.put(X, 17, "recent", fg=FG, b=1)
    s.hl(X, 18, 6, fg=A)
    for j, (n, t) in enumerate(RECENT):
        s.put(X, 19 + j, "•", fg=DGREY)
        s.put(X + 2, 19 + j, n, fg=FG)
        s.put(X + 30, 19 + j, t, fg=DGREY)
    s.put(X, 36, "new headline", fg=DGREY)
    s.cursor(X, 37)
    s.put(X + 2, 37, "type a message", fg=DGREY)

    # chat
    c = Grid()
    chrome(c, "/ h7-test / " + USER1, "12%", "$0.04")

    def headline(y, t, when):
        c.put(X, y, t, fg=WHITE, b=1)
        c.hl(X, y + 1, len(t), "═", fg=A)
        c.rt(117, y, "you · " + when, fg=DGREY)

    headline(2, USER1, "14:02")
    x = chip(c, X, 5, [("✓ ", dict(fg=GREEN)), ("read ", dict(fg=GREY)), ("hello.py", dict(fg=FG)),
                       (" · 6 lines", dict(fg=DGREY))])
    x = chip(c, x + 2, 5, [("✓ ", dict(fg=GREEN)), ("edit ", dict(fg=GREY)), ("hello.py ", dict(fg=FG)),
                           ("+2", dict(fg=GREEN)), (" -1", dict(fg=RED))])
    chip(c, x + 2, 5, [("✓ ", dict(fg=GREEN)), ("run ", dict(fg=GREY)), ("python hello.py Ada", dict(fg=FG)),
                       (" · exit 0", dict(fg=DGREY))])
    for j, (sg, t) in enumerate(DIFF):
        c.put(X + 2, 6 + j, sg + t, fg=GREEN if sg == "+" else RED)
    c.put(X + 2, 9, "$ python hello.py Ada  →  hello, Ada", fg=GREY)
    c.md(X, 11, TEXT1, cfg=A)
    c.put(X, 13, HEAD, fg=FG, b=1)
    c.hl(X, 14, len(HEAD), fg=A)
    for j, bl in enumerate(BULLETS):
        c.put(X, 15 + j, "•", fg=DGREY)
        c.md(X + 2, 15 + j, bl, cfg=A)
    for j, ln in enumerate(CODE):
        c.code(X + 2, 18 + j, ln)
    headline(23, USER2, "14:03")
    x = chip(c, X, 26, [(SPIN + " ", dict(fg=A)), ("run ", dict(fg=GREY)), ("cargo test", dict(fg=FG)),
                        (" · 12s", dict(fg=A))])
    c.put(x + 2, 26, "working · esc to interrupt", fg=DGREY)
    # menu: compact list; the best match is ghosted into the input
    for j, (cmd, desc, src) in enumerate(MENU + OTHER[:2]):
        y = 30 + j
        match, on = j < 2, j == 0
        c.put(X, y, cmd, fg=(A if on else WHITE) if match else FAINT, b=on)
        c.put(X + 11, y, desc, fg=(FG if on else GREY) if match else FAINT)
        c.put(X + 40, y, src, fg=DGREY if match else FAINT)
        if on:
            c.put(X + 46, y, "tab", fg=A)
    c.put(X, 36, "new headline", fg=DGREY)
    c.put(X, 37, "/mo", fg=WHITE, b=1)
    c.cursor(X + 3, 37)
    c.put(X + 4, 37, "del", fg=DGREY)
    notes = ("Document mode: each prompt becomes a headline with a chartreuse double underline, "
             "h7's reply reads as the article beneath it, and tool calls are a single row of "
             "bracketed chips with the diff and output under them. The input is the next "
             "headline, writing on a full-width double rule, with the top / match ghosted in.")
    return "exp-15", "Document headlines", notes, s, c


# ================================================================ exp-16
@variant
def exp16():
    """HUD: status in the four corners, / commands as a row of tiles."""
    import textwrap
    T, AM = "#2bb5c4", "#e0a050"
    X0, X1 = 10, 110

    def hud(g, ctx, cost):
        g.put(0, 0, "┌─", fg=DGREY)
        g.put(3, 0, "h7", fg=T, b=1)
        g.put(6, 0, VERSION, fg=DGREY)
        g.rt(117, 0, MODEL, fg=FG)
        g.put(118, 0, "─┐", fg=DGREY)
        g.put(0, 1, "│", fg=DGREY)
        g.put(119, 1, "│", fg=DGREY)
        g.put(0, 38, "│", fg=DGREY)
        g.put(119, 38, "│", fg=DGREY)
        g.put(0, 39, "└─", fg=DGREY)
        g.put(3, 39, "default", fg=T)
        g.rt(117, 39, "%s context · %s" % (ctx, cost), fg=FG)
        g.put(118, 39, "─┘", fg=DGREY)
        g.ct(39, FOLDER, fg=FAINT)
        g.put(X0, 36, "›", fg=T, b=1)
        g.hl(X0, 37, X1 - X0, fg=FAINT)
        g.ct(38, "enter send · tab complete · ←→ pick a tile", fg=DGREY)

    def tile(g, x, y, w, title, body, right, bd, tf, bf, tb=0):
        g.box(x, y, w, 5, fg=bd)
        g.put(x + 2, y + 1, title, fg=tf, b=tb)
        if right:
            g.rt(x + w - 2, y + 1, right, fg=bf if bd != T else T)
        for j, ln in enumerate(textwrap.wrap(body, w - 4)[:2]):
            g.put(x + 2, y + 2 + j, ln, fg=bf)

    # start
    s = Grid()
    hud(s, "0%", "$0.00")
    s.ct(11, "h  7", fg=T, b=1)
    s.ct(13, FOLDER, fg=FG)
    s.ct(14, MODEL, fg=GREY)
    crich(s, 18, [("type a message", dict(fg=WHITE)), ("   ·   ", dict(fg=FAINT)),
                  ("ctrl+r", dict(fg=T)), (" recent", dict(fg=GREY)), ("   ·   ", dict(fg=FAINT)),
                  ("/", dict(fg=T)), (" commands", dict(fg=GREY)), ("   ·   ", dict(fg=FAINT)),
                  ("?", dict(fg=T)), (" shortcuts", dict(fg=GREY))])
    s.put(X0, 28, "recent", fg=DGREY)
    for j, (n, t) in enumerate(RECENT):
        on = j == 0
        tile(s, X0 + j * 25, 29, 24, t, n, None, T if on else FAINT,
             T if on else DGREY, WHITE if on else FG)
    s.cursor(X0 + 2, 36)
    s.put(X0 + 4, 36, "type a message", fg=DGREY)

    # chat
    c = Grid()
    hud(c, "12%", "$0.04")
    UX, AX = X0, X0 + 4

    def you(y, t, when):
        c.put(UX, y, t, fg=T, b=1)
        c.rt(X1, y, when, fg=DGREY)

    def tool(y, tag, arg, meta, tfg=AM):
        e = c.put(AX, y, "[" + tag + "]", fg=tfg)
        c.put(AX + 7, y, arg, fg=FG)
        c.rrich(X1, y, meta)

    you(3, USER1, "14:02")
    tool(5, "read", "hello.py", [("✓ ", dict(fg=GREEN)), ("6 lines", dict(fg=DGREY))])
    tool(6, "edit", "hello.py", [("✓ ", dict(fg=GREEN)), ("+2", dict(fg=GREEN)), (" -1", dict(fg=RED))])
    for j, (sg, t) in enumerate(DIFF):
        c.put(AX + 7, 7 + j, sg + t, fg=GREEN if sg == "+" else RED)
    tool(10, "run", "python hello.py Ada", [("✓ ", dict(fg=GREEN)), ("exit 0", dict(fg=DGREY))])
    c.put(AX + 7, 11, "→ hello, Ada", fg=GREY)
    c.md(AX, 13, TEXT1, cfg=T)
    c.put(AX, 15, HEAD, fg=T, b=1)
    for j, bl in enumerate(BULLETS):
        c.put(AX, 16 + j, "•", fg=DGREY)
        c.md(AX + 2, 16 + j, bl, cfg=T)
    for j, ln in enumerate(CODE):
        c.code(AX + 2, 19 + j, ln)
    you(24, USER2, "14:03")
    tool(26, "run", "cargo test", [(SPIN + " ", dict(fg=T)), ("12s", dict(fg=T))])
    c.rich(AX, 27, [("working", dict(fg=T)), (" · esc to interrupt", dict(fg=DGREY))])
    items = MENU + OTHER[:3]
    for j, (cmd, desc, src) in enumerate(items):
        match, on = j < 2, j == 0
        bd = T if on else (DGREY if match else FAINT)
        tile(c, X0 + j * 20, 30, 19, cmd, desc, src, bd,
             T if on else (WHITE if match else FAINT), (FG if match else FAINT), tb=on)
    c.put(X0 + 2, 36, "/mo", fg=WHITE)
    c.cursor(X0 + 5, 36)
    notes = ("A HUD: the four corners carry h7 and version, model, mode, and context/cost "
             "inside short bracket marks, leaving the middle for the conversation (you flush in "
             "teal, h7 indented, tools as amber [tags]). The / menu is a row of tiles above "
             "the input, and the start screen shows recent chats as tiles too.")
    return "exp-16", "HUD corners + tiles", notes, s, c


def main():
    global PREVIEW
    args = sys.argv[1:]
    if "--preview" in args:
        PREVIEW = args[args.index("--preview") + 1]
    if "--check" not in args:
        for fn in VARIANTS:
            vid, title, notes, s, c = fn()
            write(vid, title, notes, s, c)
            dump(vid, s, c)
    sys.exit(0 if check() else 1)


if __name__ == "__main__":
    main()
