"""Generator for the `min` batch (Minimal & calm) of the H7 UI lab.

Each screen is an exact 120x40 grid of styled cells, rendered to a <pre>.
Run: python gen/min.py   (writes variants/min-01 .. min-16)
"""
import html
import json
import pathlib
import re
import sys
from dataclasses import dataclass

W, H = 120, 40
BG, FG = '#0c0c0c', '#cccccc'
ROOT = pathlib.Path(__file__).resolve().parent.parent
OUT = ROOT / 'variants'

ALLOWED = set(chr(c) for c in range(32, 127))
ALLOWED |= set('─│┌┐└┘├┤┬┴┼╭╮╰╯═║╔╗╚╝╠╣█▀▄▌▐░▒▓●○◆◇▸▹►❯›•·…↑↓←→✓×⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏★☆♦¶§')

WARN = []


@dataclass(frozen=True)
class St:
    fg: str = FG
    bg: str = None
    b: bool = False
    i: bool = False
    u: bool = False
    s: bool = False
    rev: bool = False


def S(fg=FG, **kw):
    return St(fg, **kw)


DEF = St()
G0 = S('#ececec')
G0B = S('#ececec', b=True)
G1 = S(FG)
G2 = S('#8c8c8c')
G3 = S('#5f5f5f')
G4 = S('#363636')
SP = G1
RED = S('#cf8585')
GRN = S('#8fbf8a')
CUR = S('#cccccc')

FOLDER = '~\\Documents\\workspaces\\h7-test'
RECENT = [('fix login button', '2m ago'), ('add goodbye function', '1h ago'),
          ('refactor parser', 'yesterday'), ('write the release notes', '3d ago')]
T_INTRO = "I'll update **hello.py** to read a name from the command line."
T_HEAD = 'What changed'
T_B = ['reads the **first argument** with `sys.argv`', 'falls back to `world` when none is given']
CODE = ['import sys',
        'def main():',
        "    name = sys.argv[1] if len(sys.argv) > 1 else 'world'",
        "    print(f'hello, {name}')"]
DIFF = [('-', "    print('hello')"),
        ('+', "    name = sys.argv[1] if len(sys.argv) > 1 else 'world'"),
        ('+', "    print(f'hello, {name}')")]
MENU = [('/model', 'switch the model', 'h7'), ('/mode', 'switch the permission mode', 'h7')]
MENU_CTX = [('/memory', 'edit memory files', 'claude'), ('/commit', 'write a commit message', 'skill'),
            ('/todo', 'list open todos', 'user')]


def slen(segs):
    return sum(len(t) for t, _ in segs)


class Scr:
    def __init__(self, name):
        self.name = name
        self.c = [[(' ', DEF) for _ in range(W)] for _ in range(H)]

    def put(self, r, c, t, st=DEF):
        for ch in t:
            if st is SKIP:
                pass
            elif 0 <= r < H and 0 <= c < W:
                self.c[r][c] = (ch, st)
            elif ch != ' ':
                WARN.append(f'{self.name}: out of grid r{r} c{c} {t!r}')
            c += 1
        return c

    def segs(self, r, c, sg):
        for t, st in sg:
            c = self.put(r, c, t, st)
        return c

    def rsegs(self, r, end, sg):
        c = end - slen(sg)
        self.segs(r, c, sg)
        return c

    def csegs(self, r, sg, c0=0, c1=W):
        c = c0 + (c1 - c0 - slen(sg)) // 2
        self.segs(r, c, sg)
        return c

    def hl(self, r, c0, c1, ch='─', st=G4):
        self.put(r, c0, ch * max(0, c1 - c0), st)

    def vl(self, c, r0, r1, ch='│', st=G4):
        for r in range(r0, r1):
            self.put(r, c, ch, st)

    def box(self, r0, c0, r1, c1, st=G4, rounded=True):
        tl, tr, bl, br = ('╭', '╮', '╰', '╯') if rounded else ('┌', '┐', '└', '┘')
        self.put(r0, c0, tl + '─' * (c1 - c0 - 1) + tr, st)
        self.put(r1, c0, bl + '─' * (c1 - c0 - 1) + br, st)
        for r in range(r0 + 1, r1):
            self.put(r, c0, '│', st)
            self.put(r, c1, '│', st)

    def flow(self, r0, r1, c, lines):
        n = len(lines)
        if n > r1 - r0:
            WARN.append(f'{self.name}: flow cropped {n} > {r1 - r0}')
            lines = lines[n - (r1 - r0):]
        for i, ln in enumerate(lines):
            if callable(ln):
                ln(self, r0 + i)
            else:
                self.segs(r0 + i, c, ln)
        return r0 + len(lines)


# ---------- content helpers ----------

def md(text, base, bold, code, wrap=''):
    out = []
    for p in re.split(r'(\*\*[^*]+\*\*|`[^`]+`)', text):
        if not p:
            continue
        if p.startswith('**'):
            out.append((p[2:-2], bold))
        elif p.startswith('`'):
            out.append((wrap + p[1:-1] + wrap, code))
        else:
            out.append((p, base))
    return out


KW = {'import', 'def', 'if', 'else'}


def code_segs(line, base, kw, st, num=None):
    out = []
    for tok in re.findall(r"f?'[^']*'|\d+|\w+|\s+|.", line):
        if tok in KW:
            out.append((tok, kw))
        elif tok.startswith("'") or tok.startswith("f'"):
            out.append((tok, st))
        elif tok.isdigit() and num:
            out.append((tok, num))
        else:
            out.append((tok, base))
    return out


def diffstat(sep=' '):
    return [('+2', GRN), (sep, SP), ('-1', RED)]


def diff_line(sign, txt, red=RED, grn=GRN):
    return [(sign + txt, red if sign == '-' else grn)]


def mname(name, base, hi):
    if name.startswith('/mo'):
        return [('/', base), ('mo', hi), (name[3:], base)]
    return [(name, base)]


SKIP = St(fg='skip')


def P(n):
    return (' ' * n, SKIP)


# ---------- rendering ----------

def css(st):
    fg, bg = st.fg, st.bg
    if st.rev:
        fg, bg = (bg or BG), fg
    out = []
    if fg != FG:
        out.append(f'color:{fg}')
    if bg:
        out.append(f'background:{bg}')
    if st.b:
        out.append('font-weight:bold')
    if st.i:
        out.append('font-style:italic')
    dec = [x for x, on in (('underline', st.u), ('line-through', st.s)) if on]
    if dec:
        out.append('text-decoration:' + ' '.join(dec))
    return ';'.join(out)


def render(scr):
    rows = []
    for row in scr.c:
        assert len(row) == W
        parts, cur, buf = [], None, ''
        for ch, st in row:
            k = css(st) if ch != ' ' or st.bg or st.rev or st.u or st.s else ''
            if k != cur and buf:
                parts.append(f'<span style="{cur}">{html.escape(buf)}</span>' if cur else html.escape(buf))
                buf = ''
            cur = k
            buf += ch
        if buf:
            parts.append(f'<span style="{cur}">{html.escape(buf)}</span>' if cur else html.escape(buf))
        rows.append(''.join(parts))
    return '\n'.join(rows)


PAGE = '''<!DOCTYPE html>
<html><head><meta charset="utf-8"><title>{id}</title>
<style>
html,body{{margin:0;background:#0c0c0c}}
.wrap{{display:flex;flex-direction:column;gap:8px}}
pre{{margin:0;font-family:"Cascadia Mono",Consolas,monospace;font-size:calc(100vw / 120 / 0.6);line-height:1.25;color:#cccccc;background:#0c0c0c;white-space:pre;overflow:hidden}}
</style></head>
<body><div class="wrap">
<pre>{a}</pre>
<pre>{b}</pre>
</div></body></html>
'''


def check(scr):
    bad = set()
    for r, row in enumerate(scr.c):
        if len(row) != W:
            WARN.append(f'{scr.name}: row {r} has {len(row)} cells')
        for ch, _ in row:
            if len(ch) != 1 or ch not in ALLOWED:
                bad.add(ch)
    if len(scr.c) != H:
        WARN.append(f'{scr.name}: {len(scr.c)} rows')
    if bad:
        WARN.append(f'{scr.name}: glyphs not allowed: {sorted(bad)!r}')


def cursor(s, r, c):
    s.put(r, c, '█', CUR)


# ======================================================================
# min-01  Neovim buffer
# ======================================================================

def v01():
    A = '#5fd7d7'
    a, aB, NT = S(A), S(A, b=True), S('#2a4545')

    def statusline(s, left, right):
        lc = s.segs(38, 1, left)
        rc = s.rsegs(38, W - 1, right)
        s.hl(38, lc + 2, rc - 2, '─', G4)

    # start
    s = Scr('min-01 start')
    for r in range(38):
        s.put(r, 0, '~', NT)
    bw = 44
    c0 = (W - bw) // 2
    s.csegs(10, [('h7', aB)])
    s.csegs(11, [('v0.1.0', G3)])
    s.csegs(13, [(FOLDER, G2)])
    s.csegs(14, [('opus 5.5', G2)])
    for i, (v, k, d) in enumerate([('type  ', 'a message<Enter>', 'to start a chat'),
                                   ('press ', 'ctrl+r', 'for recent chats'),
                                   ('press ', '/', 'for commands'),
                                   ('press ', '?', 'for shortcuts')]):
        s.segs(17 + i, c0, [(v, G3), (k.ljust(22), a), (d, G2)])
    s.put(23, c0, 'recent', G3)
    for i, (n, t) in enumerate(RECENT):
        s.put(24 + i, c0, n, G1)
        s.rsegs(24 + i, c0 + bw, [(t, G3)])
    statusline(s, [('default', aB), ('  ', SP), (FOLDER, G2)], [('opus 5.5', G2)])
    s.put(39, 1, '❯', a)
    cursor(s, 39, 3)
    start = s

    # chat
    s = Scr('min-01 chat')

    def U(t):
        return [P(1), ('❯', a), P(2), (t, G0B)]

    def tool(sign, sst, verb, obj, meta=None):
        out = [P(1), (sign, sst), P(2), (verb.ljust(6), G3), (obj, G1)]
        return out + ([P(3)] + meta if meta else [])

    sst = S('#9fc4c4')
    lines = [U('make hello.py take a name'), [],
             tool('·', G3, 'read', 'hello.py', [('6 lines', G3)]),
             tool('·', G3, 'edit', 'hello.py', diffstat())]
    for num, (sg, t) in zip(['5', '5', '6'], DIFF):
        lines.append([P(10), (num.rjust(2), G4), P(2)] + diff_line(sg, t))
    lines += [tool('·', G3, 'run', 'python hello.py Ada'),
              [P(10), ('→ ', G3), ('hello, Ada', G2)], [],
              [P(4)] + md(T_INTRO, G1, G0B, sst), [],
              [P(4), (T_HEAD, G0B)]]
    lines += [[P(4), ('• ', G3)] + md(b, G1, G0B, sst) for b in T_B]
    lines.append([])
    lines += [[P(4), (str(i + 1).rjust(2), G4), P(3)] + code_segs(c, G1, G0B, sst) for i, c in enumerate(CODE)]
    lines += [[], U('now run the tests'), [],
              tool('⠹', a, 'run', 'cargo test', [('running', G3)])]
    end = s.flow(1, 32, 0, lines)
    for r in range(end, 38):
        s.put(r, 0, '~', NT)
    items = [(n, d, src, 'match') for n, d, src in MENU] + [(n, d, src, 'ctx') for n, d, src in MENU_CTX]
    for i, (n, d, src, kind) in enumerate(items):
        r = 33 + i
        if i == 0:
            s.put(r, 3, '▸', a)
            s.segs(r, 5, mname(n, aB, S(A, b=True, u=True)))
            s.put(r, 16, d, G1)
            s.put(r, 46, src, G2)
        elif kind == 'match':
            s.segs(r, 5, mname(n, G1, S(FG, u=True)))
            s.put(r, 16, d, G2)
            s.put(r, 46, src, G3)
        else:
            s.put(r, 5, n, G4)
            s.put(r, 16, d, G4)
            s.put(r, 46, src, G4)
    statusline(s, [('default', aB), ('   ', SP), ('⠹', a), (' working 12s', G2), ('  esc to interrupt', G3)],
               [('opus 5.5', G2), ('   12% context', G2), ('   $0.04', G2)])
    s.put(39, 1, '❯', a)
    s.put(39, 3, '/mo', G0)
    cursor(s, 39, 6)
    return start, s, 'Neovim buffer', (
        'Neovim as the template: no top bar, `~` marks empty buffer lines, the statusline (mode, folder, '
        'rule, model/context/cost) sits above a cmdline-style input. The sign column carries roles: teal ❯ '
        'for you, a dot for finished tools and the spinner for a live one; code and diff get line numbers.')


# ======================================================================
# min-02  iA margin
# ======================================================================

def v02():
    A = '#d7a95f'
    a = S(A)
    M, C, E = 20, 24, 96

    def mg(s, r, sg):
        s.rsegs(r, M, sg)

    s = Scr('min-02 start')
    s.segs(11, C, [('h7', G0B), ('  v0.1.0', G3)])
    mg(s, 13, [('folder', G3)])
    s.put(13, C, FOLDER, G1)
    mg(s, 14, [('model', G3)])
    s.put(14, C, 'opus 5.5', G1)
    s.put(17, C, 'Type a message to begin.', G1)
    for i, (k, d) in enumerate([('ctrl+r', 'recent chats'), ('/', 'commands'), ('?', 'shortcuts')]):
        mg(s, 19 + i, [(k, a)])
        s.put(19 + i, C, d, G2)
    s.put(24, C, 'Recent', G3)
    for i, (n, t) in enumerate(RECENT):
        mg(s, 25 + i, [(t, G3)])
        s.put(25 + i, C, n, G1)
    mg(s, 36, [('you', G3)])
    cursor(s, 36, C)
    s.hl(37, C, E, '─', a)
    s.put(39, C, 'h7-test', G3)
    s.rsegs(39, E, [('opus 5.5 · default', G3)])
    start = s

    s = Scr('min-02 chat')
    sst = S('#c9b48a')

    def row(m, sg, col=C, right=None):
        def f(s, r):
            if m:
                mg(s, r, m)
            s.segs(r, col, sg)
            if right:
                s.rsegs(r, E, right)
        return f

    def tool(m, verb, obj, right=None):
        return row(m, [(verb.ljust(8), G3), (obj, G1)], right=right)

    lines = [row([('you', a)], [('make hello.py take a name', G0)]), [],
             tool([('h7', G3)], 'read', 'hello.py', [('6 lines', G3)]),
             tool(None, 'edit', 'hello.py', diffstat())]
    lines += [row(None, diff_line(sg, t), C + 8) for sg, t in DIFF]
    lines += [tool(None, 'run', 'python hello.py Ada'),
              row(None, [('hello, Ada', G2)], C + 8), [],
              row(None, md(T_INTRO, G1, G0B, sst)), [],
              row(None, [(T_HEAD, G0B)])]
    for b in T_B:
        def f(s, r, b=b):
            s.put(r, C - 2, '•', G3)
            s.segs(r, C, md(b, G1, G0B, sst))
        lines.append(f)
    lines.append([])
    lines += [row(None, code_segs(c, G2, G1, sst), C + 4) for c in CODE]
    lines += [[], row([('you', a)], [('now run the tests', G0)]), [],
              tool([('⠹ ', a), ('h7', G3)], 'run', 'cargo test', [('running', G3)])]
    s.flow(1, 29, 0, lines)
    items = MENU + MENU_CTX
    for i, (n, d, src) in enumerate(items):
        r = 30 + i
        if i < 2:
            if i == 0:
                s.put(r, C - 2, '›', a)
            s.segs(r, C, mname(n, G0B if i == 0 else G1, S(A, u=True, b=i == 0)))
            s.put(r, C + 12, d, G1 if i == 0 else G2)
            s.rsegs(r, E, [(src, G3)])
        else:
            s.put(r, C, n, G3)
            s.put(r, C + 12, d, G4)
            s.rsegs(r, E, [(src, G4)])
    mg(s, 36, [('you', G3)])
    s.put(36, C, '/mo', G0)
    cursor(s, 36, C + 3)
    s.hl(37, C, E, '─', a)
    s.segs(39, C, [('⠹', a), (' working 12s', G2), (' · esc to interrupt', G3)])
    s.rsegs(39, E, [('opus 5.5 · 12% · $0.04 · default', G3)])
    return start, s, 'iA margin', (
        'An iA Writer page: one 72-column text measure, with names, keys and times hung in the left margin '
        '(amber "you", grey "h7", bullets and the menu selection hang there too). The input is a single '
        'amber underline; status is one quiet line under it. No top bar, no boxes, no paint.')


# ======================================================================
# min-03  Conversation sides
# ======================================================================

def v03():
    A = '#7aa2f7'
    a, aB = S(A), S(A, b=True)

    def bottom(s, status):
        s.hl(37, 0, W, '─', G4)
        s.put(38, 4, '›', a)
        s.csegs(39, status)

    s = Scr('min-03 start')
    s.put(0, 2, 'h7', aB)
    s.rsegs(0, 118, [(FOLDER, G3)])
    s.csegs(11, [('h7', aB)])
    s.csegs(12, [('v0.1.0', G3)])
    s.csegs(14, [('opus 5.5', G1), (' in ', G3), (FOLDER, G2)])
    s.csegs(17, [('type a message', G1), ('     ctrl+r', a), (' recent', G2), ('     /', a), (' commands', G2),
                 ('     ?', a), (' shortcuts', G2)])
    bw = 44
    c0 = (W - bw) // 2
    s.csegs(21, [('recent', G3)])
    for i, (n, t) in enumerate(RECENT):
        s.put(23 + i, c0, n, G1)
        s.rsegs(23 + i, c0 + bw, [(t, G3)])
    bottom(s, [('opus 5.5', G3), ('   ·   ', G4), ('default', G3)])
    cursor(s, 38, 6)
    start = s

    s = Scr('min-03 chat')
    s.put(0, 2, 'h7', aB)
    s.csegs(0, [('make hello.py take a name', G2)])
    s.rsegs(0, 118, [(FOLDER, G3)])
    sst = S('#a9b8e8')

    def U(t):
        def f(s, r):
            s.rsegs(r, 113, [(t, G0)])
            s.put(r, 115, '│', a)
        return f

    def tool(verb, obj, meta=None):
        return [P(4), ('→ ', G4), (verb + ' ', G2), (obj, G1)] + ([('  ·  ', G4)] + meta if meta else [])

    lines = [U('make hello.py take a name'), [],
             tool('read', 'hello.py', [('6 lines', G3)]),
             tool('edit', 'hello.py', diffstat())]
    lines += [[P(8)] + diff_line(sg, t) for sg, t in DIFF]
    lines += [tool('run', 'python hello.py Ada'), [P(8), ('hello, Ada', G2)], [],
              [P(4)] + md(T_INTRO, G1, G0B, sst), [], [P(4), (T_HEAD, G0B)]]
    lines += [[P(4), ('• ', G3)] + md(b, G1, G0B, sst) for b in T_B]
    lines += [[], [P(6), ('python', G3)]]
    lines += [[P(6), ('│ ', G4)] + code_segs(c, G1, G0B, sst) for c in CODE]
    lines += [[], U('now run the tests'), [],
              [P(4), ('⠹ ', a), ('run ', G2), ('cargo test', G1)],
              [P(6), ('working  ', G3), ('12s', G2), ('  esc to interrupt', G3)]]
    s.flow(2, 32, 0, lines)
    s.segs(33, 4, [('› ', a)] + mname('/model', aB, S(A, b=True, u=True)))
    s.put(33, 16, 'switch the model', G1)
    s.put(33, 50, 'h7', G3)
    s.segs(34, 6, mname('/mode', G1, S(FG, u=True)))
    s.put(34, 16, 'switch the permission mode', G2)
    s.put(34, 50, 'h7', G3)
    s.segs(35, 6, [('2 matches', G3), ('   tab complete   ↑↓ move   esc close', G4)])
    bottom(s, [('opus 5.5', G3), ('   ·   ', G4), ('12% context', G3), ('   ·   ', G4), ('$0.04', G3),
               ('   ·   ', G4), ('default', G3)])
    s.put(38, 6, '/mo', G0)
    cursor(s, 38, 9)
    return start, s, 'Two sides', (
        'You and the agent sit on opposite sides: your messages are right-aligned with a periwinkle edge mark, '
        'the agent writes from the left with no marker at all. A one-line top bar (name, chat title, folder) '
        'and a centred status line frame a ruled input; the menu shows only matches plus a quiet key legend.')


# ======================================================================
# min-04  Helix
# ======================================================================

def v04():
    A = '#b392f0'
    a, aB = S(A), S(A, b=True)

    def chrome(s, tabs, right):
        s.put(0, 1, 'h7', aB)
        s.put(0, 5, '│', G4)
        s.segs(0, 7, tabs)
        s.box(35, 0, 37, W - 1, G4, rounded=False)
        s.segs(38, 1, [('default', aB), ('  ', SP), (FOLDER, G2)])
        s.rsegs(38, W - 1, right)
        s.segs(39, 1, [('enter', G2), (' send    ', G3), ('shift+enter', G2), (' newline    ', G3),
                       ('tab', G2), (' complete    ', G3), ('esc', G2), (' close', G3)])

    s = Scr('min-04 start')
    chrome(s, [('● ', a), ('new chat', G0)], [('opus 5.5', G2), ('   0% context', G2), ('   $0.00', G2)])
    s.csegs(9, [('h7', aB), ('  v0.1.0', G3)])
    s.csegs(11, [(FOLDER, G2), ('  ·  ', G4), ('opus 5.5', G2)])
    c0 = 30
    for i, ((k1, d1), (k2, d2)) in enumerate([(('enter', 'type a message'), ('ctrl+r', 'recent chats')),
                                              (('/', 'commands'), ('?', 'shortcuts'))]):
        s.segs(15 + i, c0, [(k1.ljust(8), a), (d1.ljust(24), G1), (k2.ljust(8), a), (d2, G1)])
    s.put(19, c0, 'recent', G3)
    for i, (n, t) in enumerate(RECENT):
        s.segs(20 + i, c0, [(str(i + 1), a), P(7), (n, G1)])
        s.rsegs(20 + i, c0 + 58, [(t, G3)])
    cursor(s, 36, 2)
    start = s

    s = Scr('min-04 chat')
    chrome(s, [('● ', a), ('make hello.py take a name', G0), ('   │   ', G4), ('fix login button', G3),
               ('   │   ', G4), ('add goodbye function', G3)],
           [('⠹ ', a), ('working 12s', G2), ('  esc to interrupt', G3), ('     opus 5.5', G2),
            ('   12% context', G2), ('   $0.04', G2)])
    sst = S('#c8b8ee')

    def U(t):
        return [P(2), ('▌', a), P(1), (t, G0B)]

    def tool(dot, dst, verb, obj, meta=None):
        return [P(4), (dot, dst), P(1), (verb.ljust(5), G2), (obj, G1)] + ([P(3)] + meta if meta else [])

    lines = [U('make hello.py take a name'), [],
             tool('●', GRN, 'read', 'hello.py', [('6 lines', G3)]),
             tool('●', GRN, 'edit', 'hello.py', diffstat())]
    lines += [[P(8)] + diff_line(sg, t) for sg, t in DIFF]
    lines += [tool('●', GRN, 'run', 'python hello.py Ada'), [P(8), ('hello, Ada', G2)], [],
              [P(4)] + md(T_INTRO, G1, G0B, sst), [], [P(4), (T_HEAD, G0B)]]
    lines += [[P(4), ('• ', G3)] + md(b, G1, G0B, sst) for b in T_B]
    lines.append([])
    lines += [[P(4), (str(i + 1).rjust(2), G4), P(2)] + code_segs(c, G1, aB, sst) for i, c in enumerate(CODE)]
    lines += [[], U('now run the tests'), [],
              tool('⠹', a, 'run', 'cargo test', [('running', G3)])]
    s.flow(2, 27, 0, lines)
    s.box(27, 2, 33, 60, G4, rounded=False)
    for i, (n, d, src) in enumerate(MENU + MENU_CTX):
        r = 28 + i
        if i == 0:
            s.put(r, 4, '▸', a)
            s.segs(r, 6, mname(n, aB, S(A, b=True, u=True)))
            s.put(r, 17, d, G1)
            s.rsegs(r, 58, [(src, G2)])
        elif i == 1:
            s.segs(r, 6, mname(n, G1, S(FG, u=True)))
            s.put(r, 17, d, G2)
            s.rsegs(r, 58, [(src, G3)])
        else:
            s.put(r, 6, n, G4)
            s.put(r, 17, d, G4)
            s.rsegs(r, 58, [(src, G4)])
    s.put(36, 2, '/mo', G0)
    cursor(s, 36, 5)
    return start, s, 'Helix', (
        'Helix-flavoured: a bufferline on top turns recent chats into tabs, a statusline with mode and a '
        'progress spinner (like Helix LSP progress) sits under a boxed input, and the / menu is a boxed '
        'completion popup. You get a lilac half-block bar; finished tools get a green dot. Outlines only, no paint.')


# ======================================================================
# min-05  Zed outline
# ======================================================================

def v05():
    A = '#74ade8'
    a, aB = S(A), S(A, b=True)

    def top(s, crumb):
        s.segs(0, 2, [('h7-test', G2), ('  ›  ', G4), (crumb, G0)])
        s.rsegs(0, 118, [('opus 5.5', G2)])
        s.hl(1, 0, W, '─', G4)

    def inp(s, label, status):
        s.put(37, 0, '╭' + '─' * 118 + '╮', G4)
        if label:
            s.rsegs(37, 116, label)
        s.put(38, 0, '│', G4)
        s.put(38, 119, '│', G4)
        s.put(38, 2, '›', a)
        s.put(39, 0, '╰' + '─' * 118 + '╯', G4)
        s.segs(39, 2, status)

    def stat(ctx, cost):
        return [P(1), ('default', G2), (' ─ ', G4), (ctx, G2), (' ─ ', G4), (cost, G2), P(1)]

    s = Scr('min-05 start')
    top(s, 'new chat')
    c0, cw = 38, 44
    s.put(9, c0, 'h7', aB)
    s.segs(10, c0, [('v0.1.0', G3), ('   ', SP), (FOLDER, G3)])
    s.put(13, c0, 'Get started', G3)
    for i, (d, k) in enumerate([('Type a message', 'enter'), ('Recent chats', 'ctrl+r'),
                                ('Commands', '/'), ('Shortcuts', '?')]):
        s.put(14 + i, c0, d, G1)
        s.rsegs(14 + i, c0 + cw, [(k, a)])
    s.hl(19, c0, c0 + cw, '─', G4)
    s.put(20, c0, 'Recent', G3)
    for i, (n, t) in enumerate(RECENT):
        s.put(21 + i, c0, n, G1)
        s.rsegs(21 + i, c0 + cw, [(t, G3)])
    inp(s, None, stat('0% context', '$0.00'))
    cursor(s, 38, 4)
    start = s

    s = Scr('min-05 chat')
    top(s, 'make hello.py take a name')
    sst = S('#a8c8ec')

    def card(t):
        w = len(t) + 4
        return [[P(2), ('╭─ ', G4), ('you', a), (' ' + '─' * (w - 8) + '╮', G4)],
                [P(2), ('│ ', G4), (t, G0), (' │', G4)],
                [P(2), ('╰' + '─' * (w - 2) + '╯', G4)]]

    def tool(verb, obj, meta=None):
        return [P(2), ('▸ ', G3), (verb.ljust(6), G2), (obj, G1)] + ([P(3)] + meta if meta else [])

    lines = card('make hello.py take a name') + [[],
             tool('read', 'hello.py', [('6 lines', G3)]),
             tool('edit', 'hello.py', diffstat())]
    lines += [[P(4), ('│ ', G4)] + diff_line(sg, t) for sg, t in DIFF]
    lines += [tool('run', 'python hello.py Ada'), [P(4), ('│ ', G4), ('hello, Ada', G2)], [],
              [P(2)] + md(T_INTRO, G1, G0B, sst), [], [P(2), (T_HEAD, G0B)]]
    lines += [[P(2), ('• ', G3)] + md(b, G1, G0B, sst) for b in T_B]
    lines.append([])
    bw = 66
    lines.append([P(2), ('╭─ ', G4), ('python', G3), (' ' + '─' * (bw - 11) + '╮', G4)])
    for c in CODE:
        segs = code_segs(c, G1, G0B, sst)
        lines.append([P(2), ('│ ', G4)] + segs + [P(bw - 3 - slen(segs)), ('│', G4)])
    lines.append([P(2), ('╰' + '─' * (bw - 2) + '╯', G4)])
    lines += [[]] + card('now run the tests') + [[],
              [P(2), ('⠹ ', a), ('run'.ljust(6), G2), ('cargo test', G1), ('   running', G3)]]
    s.flow(2, 32, 0, lines)
    s.box(32, 2, 35, 62, G4)
    s.segs(33, 4, [('› ', a)] + mname('/model', aB, S(A, b=True, u=True)))
    s.put(33, 16, 'switch the model', G1)
    s.rsegs(33, 60, [('h7', G3)])
    s.segs(34, 6, mname('/mode', G1, S(FG, u=True)))
    s.put(34, 16, 'switch the permission mode', G2)
    s.rsegs(34, 60, [('h7', G3)])
    inp(s, [P(1), ('⠹ ', a), ('working 12s', G2), (' · esc to interrupt', G3), P(1)],
        stat('12% context', '$0.04'))
    s.put(38, 4, '/mo', G0)
    cursor(s, 38, 7)
    return start, s, 'Zed outline', (
        'Zed-like editor chrome: breadcrumb top bar over a hairline, your messages in outlined cards tagged '
        '"you", code in a labelled outline, and a full-width rounded input whose borders carry the live '
        'state (working timer on top, mode/context/cost on the bottom). Outlines only, nothing painted.')


# ======================================================================
# min-06  Linear
# ======================================================================

def v06():
    A = '#8b8cf8'
    a, aB = S(A), S(A, b=True)

    def top(s, right):
        s.segs(0, 2, [('h7', aB), ('   h7-test', G2)])
        s.rsegs(0, 118, right)
        s.hl(1, 0, W, '─', G4)

    def bottom(s, hints):
        s.hl(37, 0, W, '─', G4)
        s.put(38, 2, '›', a)
        s.rsegs(39, 118, hints)

    s = Scr('min-06 start')
    top(s, [('opus 5.5', G1), ('    default', G2)])
    logo = ['█    ▀▀▀█', '█▀▀█   ▄▀', '▀  ▀  ▀  ']
    for i, l in enumerate(logo):
        s.put(12 + i, 14, l, a)
    s.put(16, 14, 'v0.1.0', G3)
    s.put(17, 14, FOLDER, G2)
    s.put(18, 14, 'opus 5.5', G2)
    c0, c1 = 60, 104
    s.put(12, c0, 'Start', G3)
    for i, (k, d) in enumerate([('enter', 'type a message'), ('ctrl+r', 'recent chats'),
                                ('/', 'commands'), ('?', 'shortcuts')]):
        s.segs(13 + i, c0, [(k.ljust(10), a), (d, G1)])
    s.put(19, c0, 'Recent', G3)
    for i, (n, t) in enumerate(RECENT):
        s.put(20 + i, c0, n, G1)
        s.rsegs(20 + i, c1, [(t, G3)])
    bottom(s, [('enter', G2), (' send   ', G3), ('/', G2), (' commands   ', G3), ('?', G2), (' shortcuts', G3)])
    cursor(s, 38, 4)
    start = s

    s = Scr('min-06 chat')
    top(s, [('opus 5.5', G1), ('    12% context', G2), ('    $0.04', G2), ('    default', G2)])
    sst = S('#b4b5f9')

    def tree(g, verb, obj, meta=None):
        return [P(4), (g + ' ', G4), (verb.ljust(6), G3), (obj, G1)] + ([P(3)] + meta if meta else [])

    lines = [[P(4), ('you', G0B)], [P(4), ('make hello.py take a name', G0)], [],
             [P(4), ('h7', aB)],
             tree('├', 'read', 'hello.py', [('6 lines', G3)]),
             tree('├', 'edit', 'hello.py', diffstat())]
    lines += [[P(4), ('│ ', G4), P(6)] + diff_line(sg, t) for sg, t in DIFF]
    lines += [tree('└', 'run', 'python hello.py Ada'), [P(12), ('→ ', G3), ('hello, Ada', G2)], [],
              [P(4)] + md(T_INTRO, G1, G0B, sst), [], [P(4), (T_HEAD, G0B)]]
    lines += [[P(4), ('· ', G3)] + md(b, G1, G0B, sst) for b in T_B]
    lines.append([])
    lines += [[P(6)] + code_segs(c, G2, G1, sst) for c in CODE]
    lines += [[], [P(4), ('you', G0B)], [P(4), ('now run the tests', G0)], [],
              [P(4), ('h7', aB)],
              tree('└', 'run', 'cargo test', [('⠹', a), (' 12s', G2), ('   esc to interrupt', G3)])]
    s.flow(2, 31, 0, lines)
    for i, (n, d, src) in enumerate(MENU + MENU_CTX):
        r = 32 + i
        if i == 0:
            s.put(r, 2, '›', a)
            s.segs(r, 4, mname(n, aB, S(A, b=True, u=True)))
            s.put(r, 16, d, G1)
            s.rsegs(r, 60, [(src, G2)])
        elif i == 1:
            s.segs(r, 4, mname(n, G1, S(FG, u=True)))
            s.put(r, 16, d, G2)
            s.rsegs(r, 60, [(src, G3)])
        else:
            s.put(r, 4, n, G4)
            s.put(r, 16, d, G4)
            s.rsegs(r, 60, [(src, G4)])
    bottom(s, [('enter', G2), (' run   ', G3), ('tab', G2), (' complete   ', G3), ('esc', G2), (' close', G3)])
    s.put(38, 4, '/mo', G0)
    cursor(s, 38, 7)
    return start, s, 'Linear', (
        'Linear-style calm: every status figure lives in the top bar, the bottom is only a ruled input and key '
        'hints. Turns are named by small headers ("you" in white, "h7" in indigo) and tools collapse into a '
        'quiet tree whose last branch carries the live spinner. Start screen: block-letter mark left, lists right.')


# ======================================================================
# min-07  Document sections
# ======================================================================

def v07():
    A = '#98c379'
    a, aB = S(A), S(A, b=True)

    s = Scr('min-07 start')
    s.csegs(7, [('h7', G0B)])
    s.csegs(8, [('v0.1.0', S('#5f5f5f', i=True))])
    s.csegs(10, [('────────', G4)])
    s.csegs(12, [(FOLDER, G2)])
    s.csegs(13, [('opus 5.5', G2)])
    bw = 52
    c0 = (W - bw) // 2

    def leader(r, left, right, lst, rst):
        s.put(r, c0, left, lst)
        s.rsegs(r, c0 + bw, [(right, rst)])
        s.put(r, c0 + len(left) + 1, '·' * (bw - len(left) - len(right) - 2), G4)

    s.put(16, c0, 'Type below to begin a new section.', S(FG, i=True))
    for i, (d, k) in enumerate([('recent chats', 'ctrl+r'), ('commands', '/'), ('shortcuts', '?')]):
        leader(18 + i, d, k, G2, a)
    s.put(23, c0, 'Recent', G0B)
    for i, (n, t) in enumerate(RECENT):
        leader(25 + i, n, t, G1, G3)
    s.put(38, 2, '§', a)
    cursor(s, 38, 4)
    s.segs(39, 2, [('h7 v0.1.0', G3)])
    s.rsegs(39, 118, [('opus 5.5 · default', G3)])
    start = s

    s = Scr('min-07 chat')
    sst = S('#a7c79a')
    it2 = S('#8c8c8c', i=True)
    it3 = S('#5f5f5f', i=True)

    def sec(t, when):
        def f(s, r):
            s.put(r, 2, '§', a)
            c = s.put(r, 4, t, G0B)
            e = s.rsegs(r, 118, [(when, G3)])
            s.hl(r, c + 2, e - 2, '─', G4)
        return f

    lines = [sec('make hello.py take a name', '2m'), [],
             [P(4), ('read ', it3), ('hello.py', it2), (', 6 lines', it3)],
             [P(4), ('edited ', it3), ('hello.py', it2), (', ', it3)] + diffstat()]
    lines += [[P(8)] + diff_line(sg, t) for sg, t in DIFF]
    lines += [[P(4), ('ran ', it3), ('python hello.py Ada', it2)], [P(8), ('hello, Ada', G2)], [],
              [P(4)] + md(T_INTRO, G1, G0B, sst), [], [P(4), (T_HEAD, G0B)]]
    lines += [[P(4), ('• ', G3)] + md(b, G1, G0B, sst) for b in T_B]
    lines.append([])
    lines += [[P(8)] + code_segs(c, G1, S(FG, i=True), sst) for c in CODE]
    lines += [[], sec('now run the tests', 'now'), [],
              [P(4), ('⠹ ', a), ('running ', it3), ('cargo test', it2)]]
    s.flow(1, 31, 0, lines)
    for i, (n, d, src) in enumerate(MENU + MENU_CTX):
        r = 32 + i
        if i < 2:
            if i == 0:
                s.put(r, 2, '›', a)
            s.segs(r, 4, mname(n, G0B if i == 0 else G1, S(A, b=i == 0)))
            s.put(r, 14, d, S('#cccccc' if i == 0 else '#8c8c8c', i=True))
            s.put(r, 44, '(' + src + ')', G3)
        else:
            s.put(r, 4, n, G3)
            s.put(r, 14, d, S('#363636', i=True))
            s.put(r, 44, '(' + src + ')', G4)
    s.put(38, 2, '§', a)
    s.put(38, 4, '/mo', G0)
    cursor(s, 38, 7)
    s.segs(39, 2, [('⠹', a), (' working 12s', G2), (' · esc to interrupt', G3)])
    s.rsegs(39, 118, [('opus 5.5 · 12% context · $0.04 · default', G3)])
    return start, s, 'Sections', (
        'The chat reads like a document: each of your messages opens a section (green §, bold title, hairline '
        'rule, age at the right) and the agent writes the body. Tool calls become italic past-tense notes '
        '("read hello.py, 6 lines"). Start is a title page with a dotted-leader table of contents for recent chats.')


# ======================================================================
# min-08  Two dots
# ======================================================================

def v08():
    A = '#ff8b73'
    a, aB = S(A), S(A, b=True)

    s = Scr('min-08 start')
    s.rsegs(0, 118, [('default', G3)])
    s.segs(27, 4, [('h7', G0B), ('  v0.1.0', G3)])
    s.put(28, 4, FOLDER, G2)
    s.put(29, 4, 'opus 5.5', G2)
    for i, (n, t) in enumerate(RECENT):
        s.segs(31 + i, 2, [('○ ', G3), (n, G1)])
        s.put(31 + i, 32, t, G3)
    s.segs(37, 4, [('type a message', G2), ('   ·   ', G4), ('ctrl+r', G1), (' recent', G3), ('   ·   ', G4),
                   ('/', G1), (' commands', G3), ('   ·   ', G4), ('?', G1), (' shortcuts', G3)])
    s.put(39, 2, '●', a)
    cursor(s, 39, 4)
    start = s

    s = Scr('min-08 chat')
    s.put(0, 2, 'h7', G3)
    s.rsegs(0, 118, [('opus 5.5', G3), ('   12% context', G3), ('   $0.04', G3), ('   default', G3)])
    sst = S('#d9a89c')

    def tool(mark, mst, verb, obj, meta=None):
        return [P(2), (mark, mst), P(1), (verb.ljust(6), G3), (obj, G1)] + ([P(3)] + meta if meta else [])

    lines = [[P(2), ('●', a), P(1), ('make hello.py take a name', G0)], [],
             tool('○', G3, 'read', 'hello.py', [('6 lines', G3)]),
             tool(' ', G3, 'edit', 'hello.py', diffstat())]
    lines += [[P(10)] + diff_line(sg, t) for sg, t in DIFF]
    lines += [tool(' ', G3, 'run', 'python hello.py Ada'), [P(10), ('hello, Ada', G2)], [],
              [P(4)] + md(T_INTRO, G1, G0B, sst), [], [P(4), (T_HEAD, G0B)]]
    lines += [[P(4), ('· ', G3)] + md(b, G1, G0B, sst) for b in T_B]
    lines.append([])
    lines += [[P(6)] + code_segs(c, G1, G0B, sst) for c in CODE]
    lines += [[], [P(2), ('●', a), P(1), ('now run the tests', G0)], [],
              tool('⠹', a, 'run', 'cargo test', [('12s', G2), ('   esc to interrupt', G3)])]
    s.flow(2, 32, 0, lines)
    for i, (n, d, src) in enumerate(MENU + MENU_CTX):
        r = 33 + i
        if i == 0:
            s.segs(r, 4, mname(n, aB, S(A, b=True, u=True)))
        elif i == 1:
            s.segs(r, 4, mname(n, G1, S(FG, u=True)))
        else:
            s.put(r, 4, n, G4)
        s.put(r, 14, d, G1 if i == 0 else G3 if i == 1 else G4)
        s.put(r, 44, src, G3 if i < 2 else G4)
    s.put(39, 2, '●', a)
    s.put(39, 4, '/mo', G0)
    cursor(s, 39, 7)
    return start, s, 'Two dots', (
        'Almost nothing: a coral ● is you, a grey ○ is the agent, and while it works the ○ turns into the '
        'spinner. Status hides in the top-right corner, the input is a bare ● line at the very bottom. '
        'Start screen sits low, like a shell greeting right above the prompt, leaving the top calm and empty.')



# ======================================================================
# min-09  Sidebar
# ======================================================================

def v09():
    A = '#2ac3a2'
    a, aB = S(A), S(A, b=True)
    SEP, MC = 38, 40

    def side(s, chats, current, ctx, cost):
        s.vl(SEP, 0, H, '│', G4)
        s.segs(1, 2, [('h7', aB), ('  v0.1.0', G3)])
        s.put(2, 2, FOLDER, G3)
        r = 5
        s.put(r, 2, chats, G3)
        r += 1
        if current:
            s.segs(r, 2, [('▸ ', a), (current, G0)])
            r += 1
        for n, t in RECENT:
            s.put(r, 4, n, G2 if current else G1)
            s.rsegs(r, 36, [(t, G3)])
            r += 1
        for i, (k, v) in enumerate([('model', 'opus 5.5'), ('context', ctx), ('cost', cost), ('mode', 'default')]):
            s.put(34 + i, 2, k, G3)
            s.rsegs(34 + i, 36, [(v, G1)])
        s.hl(38, MC, 118, '─', G4)
        s.put(39, MC, '›', a)

    s = Scr('min-09 start')
    side(s, 'recent', None, '0%', '$0.00')
    s.csegs(15, [('type a message to start', G1)], MC, 118)
    bc = MC + (80 - 22) // 2
    for i, (k, d) in enumerate([('ctrl+r', 'recent chats'), ('/', 'commands'), ('?', 'shortcuts')]):
        s.segs(17 + i, bc, [(k.ljust(10), a), (d, G2)])
    cursor(s, 39, MC + 2)
    start = s

    s = Scr('min-09 chat')
    side(s, 'chats', 'make hello.py take a name', '12%', '$0.04')
    sst = S('#93d6c4')

    def tool(mark, mst, verb, obj, meta=None):
        return [P(MC + 2), (mark, mst), P(1), (verb.ljust(5), G3), (obj, G1)] + ([P(3)] + meta if meta else [])

    lines = [[P(MC), ('›', a), P(1), ('make hello.py take a name', G0B)], [],
             tool('✓', G3, 'read', 'hello.py', [('6 lines', G3)]),
             tool('✓', G3, 'edit', 'hello.py', diffstat())]
    lines += [[P(MC + 9)] + diff_line(sg, t) for sg, t in DIFF]
    lines += [tool('✓', G3, 'run', 'python hello.py Ada'), [P(MC + 9), ('hello, Ada', G2)], [],
              [P(MC + 2)] + md(T_INTRO, G1, G0B, sst), [], [P(MC + 2), (T_HEAD, G0B)]]
    lines += [[P(MC + 2), ('• ', G3)] + md(b, G1, G0B, sst) for b in T_B]
    lines.append([])
    lines += [[P(MC + 4)] + code_segs(c, G1, G0B, sst) for c in CODE]
    lines += [[], [P(MC), ('›', a), P(1), ('now run the tests', G0B)], [],
              tool('⠹', a, 'run', 'cargo test', [('running', G3)]),
              [P(MC + 9), ('working 12s', G2), ('  esc to interrupt', G3)]]
    s.flow(1, 31, 0, lines)
    for i, (n, d, src) in enumerate(MENU + MENU_CTX):
        r = 32 + i
        if i == 0:
            s.put(r, MC, '›', a)
            s.segs(r, MC + 2, mname(n, aB, S(A, b=True, u=True)))
        elif i == 1:
            s.segs(r, MC + 2, mname(n, G1, S(FG, u=True)))
        else:
            s.put(r, MC + 2, n, G4)
        s.put(r, MC + 13, d, G1 if i == 0 else G2 if i == 1 else G4)
        s.rsegs(r, MC + 62, [(src, G3 if i < 2 else G4)])
    s.put(39, MC + 2, '/mo', G0)
    cursor(s, 39, MC + 5)
    return start, s, 'Sidebar', (
        'A quiet left sidebar divided by a single hairline: name, folder, chat list (current chat marked in jade) '
        'and model/context/cost/mode as a key-value footer. The chat column stays clean: jade › for you, '
        'ticks for finished tools. Nothing painted; the start screen keeps the sidebar and centres the hints.')


# ======================================================================
# min-10  Timeline
# ======================================================================

def v10():
    A = '#56b6c2'
    a, aB = S(A), S(A, b=True)
    RC, TC = 3, 6

    def top(s):
        s.put(0, 2, 'h7', aB)
        s.rsegs(0, 118, [(FOLDER, G3)])

    def tl(s, r0, rows):
        s.vl(RC, r0, 38, '│', G4)
        for i, row in enumerate(rows):
            if not row:
                continue
            node, nst, segs = row
            if node:
                s.put(r0 + i, RC, node, nst)
            s.segs(r0 + i, TC, segs)
        s.put(38, RC, '●', a)

    s = Scr('min-10 start')
    top(s)
    rows = [('○', G2, [('h7', aB), ('  v0.1.0', G3)]), (None, None, [(FOLDER, G2)]),
            (None, None, [('opus 5.5', G2)]), None,
            ('·', G3, [('recent', G3)])]
    for n, t in RECENT:
        rows.append((None, None, [(n.ljust(34), G1), (t, G3)]))
    rows += [None, ('·', G3, [('start', G3)])]
    for k, d in [('enter', 'type a message'), ('ctrl+r', 'recent chats'), ('/', 'commands'), ('?', 'shortcuts')]:
        rows.append((None, None, [(k.ljust(10), a), (d, G2)]))
    tl(s, 2, rows)
    cursor(s, 38, TC)
    s.put(39, TC, 'opus 5.5 · default', G3)
    start = s

    s = Scr('min-10 chat')
    top(s)
    sst = S('#9ccdd3')

    def tool(verb, obj, meta=None):
        return ('·', G3, [(verb.ljust(5), G3), (obj, G1)] + ([P(3)] + meta if meta else []))

    rows = [('●', a, [('make hello.py take a name', G0B)]), None,
            tool('read', 'hello.py', [('6 lines', G3)]), tool('edit', 'hello.py', diffstat())]
    rows += [(None, None, [P(5)] + diff_line(sg, t)) for sg, t in DIFF]
    rows += [tool('run', 'python hello.py Ada'), (None, None, [P(5), ('hello, Ada', G2)]), None,
             ('○', G2, md(T_INTRO, G1, G0B, sst)), None, (None, None, [(T_HEAD, G0B)])]
    rows += [(None, None, [('• ', G3)] + md(b, G1, G0B, sst)) for b in T_B]
    rows.append(None)
    rows += [(None, None, [P(2)] + code_segs(c, G1, G0B, sst)) for c in CODE]
    rows += [None, ('●', a, [('now run the tests', G0B)]), None,
             ('⠹', a, [('run'.ljust(5), G3), ('cargo test', G1), ('   12s', G2), ('  esc to interrupt', G3)])]
    tl(s, 2, rows)
    for i, (n, d, src) in enumerate(MENU + MENU_CTX):
        r = 32 + i
        if i == 0:
            s.put(r, TC, '›', a)
            s.segs(r, TC + 2, mname(n, aB, S(A, b=True, u=True)))
        elif i == 1:
            s.segs(r, TC + 2, mname(n, G1, S(FG, u=True)))
        else:
            s.put(r, TC + 2, n, G4)
        s.put(r, TC + 13, d, G1 if i == 0 else G2 if i == 1 else G4)
        s.put(r, TC + 44, src, G3 if i < 2 else G4)
    s.put(38, TC, '/mo', G0)
    cursor(s, 38, TC + 3)
    s.segs(39, TC, [('opus 5.5', G3), ('  ·  ', G4), ('12% context', G3), ('  ·  ', G4), ('$0.04', G3),
                    ('  ·  ', G4), ('default', G3)])
    return start, s, 'Timeline', (
        'One faint vertical rail runs down the left like a git graph: cyan ● nodes are you, a hollow ○ starts the '
        "agent's reply, small dots are tool calls, and the spinner sits on the rail while it works. The rail "
        'flows into the input, which is itself the next ● node. Start screen is the top of that same timeline.')


# ======================================================================
# min-11  Marginalia
# ======================================================================

def v11():
    A = '#e5c07b'
    a, aB = S(A), S(A, b=True)
    MC, MR = 80, 118

    def bottom(s, status):
        s.hl(37, 0, W, '─', G4)
        s.put(38, 2, '›', a)
        s.put(39, 4, FOLDER, G3)
        s.rsegs(39, MR, status)

    s = Scr('min-11 start')
    s.segs(10, 4, [('h7', aB), ('  v0.1.0', G3)])
    s.put(12, 4, FOLDER, G2)
    s.put(13, 4, 'opus 5.5', G2)
    s.put(16, 4, 'type a message to begin', G1)
    for i, (k, d) in enumerate([('ctrl+r', 'recent chats'), ('/', 'commands'), ('?', 'shortcuts')]):
        s.segs(18 + i, 4, [(k.ljust(10), a), (d, G2)])
    s.put(10, MC, 'recent', G3)
    for i, (n, t) in enumerate(RECENT):
        s.put(12 + i, MC, n, G1)
        s.rsegs(12 + i, MR, [(t, G3)])
    bottom(s, [('opus 5.5 · default', G3)])
    cursor(s, 38, 4)
    start = s

    s = Scr('min-11 chat')
    s.put(0, MC, 'tools', G4)
    sst = S('#d8c08f')
    main = [[P(2), ('›', a), P(1), ('make hello.py take a name', G0B)], [],
            [P(4)] + md(T_INTRO, G1, G0B, sst), [], [P(4), (T_HEAD, G0B)]]
    main += [[P(4), ('• ', G3)] + md(b, G1, G0B, sst) for b in T_B]
    main.append([])
    main += [[P(6)] + code_segs(c, G1, G0B, sst) for c in CODE]
    main += [[], [P(2), ('›', a), P(1), ('now run the tests', G0B)], [],
             [P(4), ('working ', G2), ('12s', G1), ('  esc to interrupt', G3)]]
    s.flow(2, 30, 0, main)

    def mrow(r, segs, right=None):
        s.segs(r, MC, segs)
        if right:
            s.rsegs(r, MR, right)

    mrow(4, [('read'.ljust(5), G3), ('hello.py', G1)], [('6 lines', G3)])
    mrow(5, [('edit'.ljust(5), G3), ('hello.py', G1)], diffstat())
    for i, (sg, t) in enumerate(DIFF):
        txt = sg + ' ' + t.strip()
        if len(txt) > MR - MC - 2:
            txt = txt[:MR - MC - 3] + '…'
        mrow(6 + i, [P(2), (txt, RED if sg == '-' else GRN)])
    mrow(9, [('run'.ljust(5), G3), ('python hello.py Ada', G1)])
    mrow(10, [P(2), ('hello, Ada', G2)])
    mrow(15, [('run'.ljust(5), G3), ('cargo test', G1)], [('running', G3)])
    s.put(15, MC - 2, '⠹', a)
    for i, (n, d, src) in enumerate(MENU + MENU_CTX):
        r = 31 + i
        if i == 0:
            s.put(r, 2, '›', a)
            s.segs(r, 4, mname(n, aB, S(A, b=True, u=True)))
        elif i == 1:
            s.segs(r, 4, mname(n, G1, S(FG, u=True)))
        else:
            s.put(r, 4, n, G4)
        s.put(r, 16, d, G1 if i == 0 else G2 if i == 1 else G4)
        s.put(r, 48, src, G3 if i < 2 else G4)
    bottom(s, [('opus 5.5 · 12% context · $0.04 · default', G3)])
    s.put(38, 4, '/mo', G0)
    cursor(s, 38, 7)
    return start, s, 'Marginalia', (
        'Tool calls move out of the conversation into a right-hand margin, aligned with the turn that made them, '
        'like notes beside a manuscript: the left column is only what was said (gold › for you), the margin '
        'is what was done. Long diff lines truncate with an ellipsis. Start screen splits the same way: hints left, recent chats right.')


# ======================================================================
# min-12  Ruled
# ======================================================================

def ruled(s, r, left, right, c0=0, c1=W):
    lc = s.segs(r, c0, left)
    rc = s.rsegs(r, c1, right)
    s.hl(r, lc, rc, '─', G4)


def v12():
    A = '#73daca'
    a, aB = S(A), S(A, b=True)

    def top(s):
        ruled(s, 0, [('─ ', G4), ('h7', aB), (' ', SP), ('v0.1.0', G3), (' ', SP)],
              [(' ', SP), (FOLDER, G2), (' ─', G4)])

    def bottom(s, l37, r39):
        ruled(s, 37, l37, [(' ', SP), ('default', a), (' ─', G4)])
        s.put(38, 2, '›', a)
        ruled(s, 39, [('─', G4)], r39)

    def stat(ctx, cost):
        out = []
        for x in ('opus 5.5', ctx, cost):
            out += [(' ' + x + ' ', G2), ('─', G4)]
        return out

    s = Scr('min-12 start')
    top(s)
    s.csegs(12, [('───── ', G4), ('h7', aB), (' ─────', G4)])
    s.csegs(13, [('v0.1.0', G3)])
    s.csegs(15, [(FOLDER, G2)])
    s.csegs(16, [('opus 5.5', G2)])
    c0, bw = 36, 48
    ruled(s, 19, [('start ', G3)], [], c0, c0 + bw)
    for i, (k, d) in enumerate([('enter', 'type a message'), ('ctrl+r', 'recent chats'), ('/', 'commands'),
                                ('?', 'shortcuts')]):
        s.segs(20 + i, c0, [(k.ljust(10), a), (d, G1)])
    ruled(s, 26, [('recent ', G3)], [], c0, c0 + bw)
    for i, (n, t) in enumerate(RECENT):
        s.put(27 + i, c0, n, G1)
        s.rsegs(27 + i, c0 + bw, [(t, G3)])
    bottom(s, [('─', G4)], stat('0% context', '$0.00'))
    cursor(s, 38, 4)
    start = s

    s = Scr('min-12 chat')
    top(s)
    sst = S('#a6e3d8')

    def lab(name, st):
        def f(s, r):
            ruled(s, r, [P(2), (name, st), (' ', SP)], [], 0, 118)
        return f

    def tool(verb, obj, meta=None, mark=None):
        lead = [P(2), mark, P(1)] if mark else [P(4)]
        return lead + [(verb.ljust(5), G3), (obj, G1)] + ([P(3)] + meta if meta else [])

    lines = [lab('you', G0B), [P(4), ('make hello.py take a name', G0)], [], lab('h7', aB),
             tool('read', 'hello.py', [('6 lines', G3)]), tool('edit', 'hello.py', diffstat())]
    lines += [[P(9)] + diff_line(sg, t) for sg, t in DIFF]
    lines += [tool('run', 'python hello.py Ada'), [P(9), ('hello, Ada', G2)], [],
              [P(4)] + md(T_INTRO, G1, G0B, sst), [], [P(4), (T_HEAD, G0B)]]
    lines += [[P(4), ('• ', G3)] + md(b, G1, G0B, sst) for b in T_B]
    lines.append([])
    lines += [[P(6)] + code_segs(c, G1, G0B, sst) for c in CODE]
    lines += [[], lab('you', G0B), [P(4), ('now run the tests', G0)], [], lab('h7', aB),
              tool('run', 'cargo test', [('running', G3)], ('⠹', a))]
    s.flow(2, 30, 0, lines)
    for i, (n, d, src) in enumerate(MENU + MENU_CTX):
        r = 31 + i
        if i == 0:
            s.put(r, 2, '›', a)
            s.segs(r, 4, mname(n, aB, S(A, b=True, u=True)))
        elif i == 1:
            s.segs(r, 4, mname(n, G1, S(FG, u=True)))
        else:
            s.put(r, 4, n, G4)
        s.put(r, 16, d, G1 if i == 0 else G2 if i == 1 else G4)
        s.put(r, 48, src, G3 if i < 2 else G4)
    bottom(s, [('─ ', G4), ('⠹', a), (' working 12s', G2), (' · esc to interrupt', G3), (' ', SP)],
           stat('12% context', '$0.04'))
    s.put(38, 4, '/mo', G0)
    cursor(s, 38, 7)
    return start, s, 'Ruled', (
        'Everything is organised by hairline rules with labels set into them, like section rules in a manual: '
        'the top bar, each turn ("you" in white, "h7" in aqua), and the input, which sits between two labelled '
        'rules carrying the working timer and mode above, model/context/cost below.')


# ======================================================================
# min-13  Focus
# ======================================================================

def v13():
    A = '#61afef'
    a, aB = S(A), S(A, b=True)
    C0, C1 = 20, 100

    def bottom(s, status):
        s.hl(36, C0, C1, '─', G4)
        s.put(37, C0 - 2, '›', a)
        s.put(39, C0, 'h7', G4)
        s.rsegs(39, C1, status)

    s = Scr('min-13 start')
    s.csegs(13, [('h7', aB)])
    s.csegs(14, [('v0.1.0', G4)])
    s.csegs(16, [(FOLDER, G3), ('  ·  ', G4), ('opus 5.5', G3)])
    bw = 44
    c0 = (W - bw) // 2
    for i, (n, t) in enumerate(RECENT):
        s.put(20 + i, c0, n, G2)
        s.rsegs(20 + i, c0 + bw, [(t, G4)])
    s.csegs(26, [('ctrl+r', G2), (' recent', G3), ('    /', G2), (' commands', G3), ('    ?', G2),
                 (' shortcuts', G3)])
    bottom(s, [('opus 5.5 · default', G3)])
    cursor(s, 37, C0)
    s.put(37, C0 + 2, 'type a message', G3)
    start = s

    s = Scr('min-13 chat')
    d3, d4 = G3, G4
    dB = S('#8c8c8c', b=True)
    dRED, dGRN = S('#6e4c4c'), S('#4d6a4b')
    dst = S('#55626c')

    lines = [[P(C0 - 2), ('›', d3), P(1), ('make hello.py take a name', dB)], [],
             [P(C0), ('read  ', d4), ('hello.py', d3), ('   6 lines', d4)],
             [P(C0), ('edit  ', d4), ('hello.py', d3), ('   +2 -1', d4)]]
    lines += [[P(C0 + 6)] + diff_line(sg, t, dRED, dGRN) for sg, t in DIFF]
    lines += [[P(C0), ('run   ', d4), ('python hello.py Ada', d3)], [P(C0 + 6), ('hello, Ada', d4)], [],
              [P(C0)] + md(T_INTRO, d3, dB, dst), [], [P(C0), (T_HEAD, dB)]]
    lines += [[P(C0 - 2), ('• ', d4)] + md(b, d3, dB, dst) for b in T_B]
    lines.append([])
    lines += [[P(C0 + 4)] + code_segs(c, d3, S('#5f5f5f', b=True), dst) for c in CODE]
    lines += [[], [P(C0 - 2), ('›', a), P(1), ('now run the tests', G0B)], [],
              [P(C0), ('⠹ ', a), ('run ', G2), ('cargo test', G0)],
              [P(C0 + 2), ('working  ', G3), ('12s', G1), ('   esc to interrupt', G3)]]
    s.flow(2, 29, 0, lines)
    for i, (n, d, src) in enumerate(MENU + MENU_CTX):
        r = 30 + i
        if i == 0:
            s.put(r, C0 - 2, '›', a)
            s.segs(r, C0, mname(n, aB, S(A, b=True, u=True)))
        elif i == 1:
            s.segs(r, C0, mname(n, G1, S(FG, u=True)))
        else:
            s.put(r, C0, n, G4)
        s.put(r, C0 + 11, d, G1 if i == 0 else G2 if i == 1 else G4)
        s.rsegs(r, C1, [(src, G3 if i < 2 else G4)])
    bottom(s, [('opus 5.5 · 12% · $0.04 · default', G3)])
    s.put(37, C0, '/mo', G0)
    cursor(s, 37, C0 + 3)
    return start, s, 'Focus', (
        'iA-style focus mode on an 80-column measure: earlier turns fade to grey and only the current exchange '
        '(and the live tool) is at full brightness, so the eye lands on what is happening now. Blue › hangs in '
        'the margin for you. Start screen is dimmed everywhere except the name and the input.')


# ======================================================================
# min-14  Numbered turns
# ======================================================================

def v14():
    A = '#e88aa5'
    a, aB = S(A), S(A, b=True)
    TC = 6

    def top(s):
        s.put(0, 2, 'h7', aB)
        s.rsegs(0, 118, [('opus 5.5', G2)])

    def num(n, st):
        return [(str(n).rjust(3), st), P(TC - 3)]

    s = Scr('min-14 start')
    top(s)
    s.csegs(9, [('h7', aB)])
    s.csegs(10, [('v0.1.0', G3)])
    s.csegs(11, [(FOLDER, G3), ('  ·  ', G4), ('opus 5.5', G3)])
    bw = 46
    c0 = (W - bw) // 2
    for i, (d, k) in enumerate([('type a message', 'enter'), ('recent chats', 'ctrl+r'), ('commands', '/'),
                                ('shortcuts', '?')]):
        s.put(14 + i, c0, d, G1)
        s.rsegs(14 + i, c0 + bw, [(k, a)])
    s.put(20, c0, 'recent', G3)
    for i, (n, t) in enumerate(RECENT):
        s.segs(21 + i, c0, [(str(i + 1), a), P(3), (n, G1)])
        s.rsegs(21 + i, c0 + bw, [(t, G3)])
    s.hl(37, 0, W, '─', G4)
    s.segs(38, 0, num(1, aB))
    cursor(s, 38, TC)
    s.segs(39, TC, [('default', G3)])
    start = s

    s = Scr('min-14 chat')
    top(s)
    sst = S('#e7b3c2')
    blank = P(TC)

    def tool(lead, mk, mst, verb, obj, meta=None):
        return lead + [(mk, mst), P(1), (verb.ljust(5), G3), (obj, G1)] + ([P(3)] + meta if meta else [])

    lines = [num(1, aB) + [('make hello.py take a name', G0B)], [],
             tool(num(2, G4), '◇', G3, 'read', 'hello.py', [('6 lines', G3)]),
             tool([blank], '◇', G3, 'edit', 'hello.py', diffstat())]
    lines += [[P(TC + 8)] + diff_line(sg, t) for sg, t in DIFF]
    lines += [tool([blank], '◇', G3, 'run', 'python hello.py Ada'), [P(TC + 8), ('hello, Ada', G2)], [],
              [blank] + md(T_INTRO, G1, G0B, sst), [], [blank, (T_HEAD, G0B)]]
    lines += [[blank, ('• ', G3)] + md(b, G1, G0B, sst) for b in T_B]
    lines.append([])
    lines += [[P(TC + 2)] + code_segs(c, G1, G0B, sst) for c in CODE]
    lines += [[], num(3, aB) + [('now run the tests', G0B)], [],
              tool(num(4, G4), '◆', a, 'run', 'cargo test', [('running', G3)])]
    s.flow(2, 31, 0, lines)
    for i, (n, d, src) in enumerate(MENU + MENU_CTX):
        r = 32 + i
        if i == 0:
            s.put(r, TC - 2, '›', a)
            s.segs(r, TC, mname(n, aB, S(A, b=True, u=True)))
        elif i == 1:
            s.segs(r, TC, mname(n, G1, S(FG, u=True)))
        else:
            s.put(r, TC, n, G4)
        s.put(r, TC + 11, d, G1 if i == 0 else G2 if i == 1 else G4)
        s.put(r, TC + 42, src, G3 if i < 2 else G4)
    s.hl(37, 0, W, '─', G4)
    s.segs(38, 0, num(5, aB))
    s.put(38, TC, '/mo', G0)
    cursor(s, 38, TC + 3)
    s.segs(39, TC, [('default', G2), ('  ·  ', G4), ('12% context', G3), ('  ·  ', G4), ('$0.04', G3)])
    s.rsegs(39, 118, [('⠹', a), (' working 12s', G2), ('  esc to interrupt', G3)])
    return start, s, 'Numbered turns', (
        'Turns are numbered in a left gutter like line numbers: your turns get a bold rose number, agent turns a '
        'faint one, and the input already shows the next number (5). Tools are hollow ◇ when done and a rose ◆ '
        'when running. Start screen is a dashboard-style menu with keys right-aligned and numbered recents.')


# ======================================================================
# min-15  Manual page
# ======================================================================

def v15():
    A = '#5fd7ff'
    a, aB = S(A), S(A, b=True)
    IN = 7

    def head(s, centre):
        s.put(0, 1, 'h7(1)', G2)
        s.csegs(0, centre)
        s.rsegs(0, 119, [('h7(1)', G2)])

    def foot(s, ctx):
        s.put(39, 1, 'opus 5.5', G2)
        s.csegs(39, [('default', G2)])
        s.rsegs(39, 119, [(ctx, G2)])

    s = Scr('min-15 start')
    head(s, [('h7 manual', G3)])
    secs = [('NAME', [[('h7', G0B), (' - chat with a coding agent, v0.1.0', G1)]]),
            ('FOLDER', [[(FOLDER, G1)]]),
            ('MODEL', [[('opus 5.5', G1)]]),
            ('USAGE', [[('message', S(A, u=True)), P(9), ('type it below to start a chat', G1)],
                       [('ctrl+r', a), P(10), ('open a recent chat', G1)],
                       [('/', a), P(15), ('list commands', G1)],
                       [('?', a), P(15), ('show shortcuts', G1)]]),
            ('RECENT', [[(n.ljust(32), G1), (t, G3)] for n, t in RECENT])]
    r = 2
    for title, body in secs:
        s.put(r, 1, title, G0B)
        r += 1
        for b in body:
            s.segs(r, IN + 1, b)
            r += 1
        r += 1
    s.put(38, IN - 1, '›', a)
    cursor(s, 38, IN + 1)
    foot(s, '0% context · $0.00')
    start = s

    s = Scr('min-15 chat')
    head(s, [('make hello.py take a name', G3)])
    sst = S('#9ccfe0')
    X = IN + 1

    def tool(verb, obj, meta=None):
        return [P(X), (verb + ' ', G3), (obj, G2)] + ([P(3)] + meta if meta else [])

    lines = [[P(X), ('make hello.py take a name', a)], [],
             tool('read', 'hello.py', [('6 lines', G3)]), tool('edit', 'hello.py', diffstat())]
    lines += [[P(X + 4)] + diff_line(sg, t) for sg, t in DIFF]
    lines += [tool('run', 'python hello.py Ada'), [P(X + 4), ('hello, Ada', G2)], [],
              [P(X)] + md(T_INTRO, G1, G0B, sst), [], [P(4), (T_HEAD, G0B)]]
    lines += [[P(X - 2), ('· ', G3)] + md(b, G1, G0B, sst) for b in T_B]
    lines.append([])
    lines += [[P(X + 4)] + code_segs(c, G1, G0B, sst) for c in CODE]
    lines += [[], [P(X), ('now run the tests', a)], [],
              [P(X - 2), ('⠹ ', a), ('run ', G3), ('cargo test', G2), ('   12s', G1), ('  esc to interrupt', G3)]]
    s.flow(2, 31, 0, lines)
    for i, (n, d, src) in enumerate(MENU + MENU_CTX):
        r = 32 + i
        if i == 0:
            s.put(r, X - 2, '›', a)
            s.segs(r, X, mname(n, aB, S(A, b=True, u=True)))
        elif i == 1:
            s.segs(r, X, mname(n, a, S(A, u=True)))
        else:
            s.put(r, X, n, G4)
        s.put(r, X + 11, d, G1 if i == 0 else G2 if i == 1 else G4)
        s.put(r, X + 42, src, G3 if i < 2 else G4)
    s.put(38, IN - 1, '›', a)
    s.put(38, X, '/mo', a)
    cursor(s, 38, X + 3)
    foot(s, '12% context · $0.04')
    return start, s, 'Manual page', (
        'Unix man page as the identity: header and footer lines in the corners (status lives in the footer), '
        'body on the classic 8-column indent, subheadings outdented. Roles are colour only: whatever you type is '
        'cyan (messages, the input, the menu) and everything the agent says is grey. Start screen is h7(1).')


# ======================================================================
# min-16  Rail cards
# ======================================================================

def v16():
    A = '#9ece6a'
    a, aB = S(A), S(A, b=True)

    def top(s):
        s.segs(0, 2, [('h7', aB), ('   ', SP), (FOLDER, G3)])

    def bottom(s, status):
        s.hl(37, 0, W, '─', G4)
        s.put(38, 2, '›', a)
        s.rsegs(39, 118, status)

    s = Scr('min-16 start')
    top(s)
    c0, bw = 34, 52
    s.segs(9, c0, [('╭─ ', G4), ('h7', aB), ('  v0.1.0', G3)])
    body = [None, [(FOLDER, G2)], [('opus 5.5', G2)], None, [('start', G3)]]
    body += [[(k.ljust(10), a), (d, G1)] for k, d in [('enter', 'type a message'), ('ctrl+r', 'recent chats'),
                                                       ('/', 'commands'), ('?', 'shortcuts')]]
    body += [None, [('recent', G3)]]
    r = 10
    for row in body:
        s.segs(r, c0, [('│', G4), P(3)] + (row or []))
        r += 1
    for n, t in RECENT:
        s.segs(r, c0, [('│', G4), P(3), (n, G1)])
        s.rsegs(r, c0 + bw, [(t, G3)])
        r += 1
    s.put(r, c0, '╰─', G4)
    bottom(s, [('opus 5.5 · default', G3)])
    cursor(s, 38, 4)
    start = s

    s = Scr('min-16 chat')
    top(s)
    sst = S('#bcd99a')
    rail = [P(2), ('│', G4), P(3)]
    bar = [P(2), ('│', G4)]

    def tool(verb, obj, meta=None):
        return rail + [(verb.ljust(5), G3), (obj, G1)] + ([P(3)] + meta if meta else [])

    lines = [[P(2), ('›', a), P(1), ('make hello.py take a name', G0B)], [],
             [P(2), ('╭─ ', G4), ('h7', aB)],
             tool('read', 'hello.py', [('6 lines', G3)]), tool('edit', 'hello.py', diffstat())]
    lines += [rail + [P(5)] + diff_line(sg, t) for sg, t in DIFF]
    lines += [tool('run', 'python hello.py Ada'), rail + [P(5), ('hello, Ada', G2)], bar,
              rail + md(T_INTRO, G1, G0B, sst), bar, rail + [(T_HEAD, G0B)]]
    lines += [rail + [('• ', G3)] + md(b, G1, G0B, sst) for b in T_B]
    lines.append(bar)
    lines += [rail + [P(2)] + code_segs(c, G1, G0B, sst) for c in CODE]
    lines += [[P(2), ('╰─', G4)], [],
              [P(2), ('›', a), P(1), ('now run the tests', G0B)], [],
              [P(2), ('╭─ ', G4), ('h7', aB)],
              [P(2), ('⠹', a), P(3), ('run'.ljust(5), G3), ('cargo test', G1), ('   12s', G2),
               ('  esc to interrupt', G3)]]
    s.flow(2, 30, 0, lines)
    s.segs(30, 2, [('╭─ ', G4), ('commands', G3)])
    for i, (n, d, src) in enumerate(MENU + MENU_CTX):
        r = 31 + i
        s.put(r, 2, '│', G4)
        if i == 0:
            s.put(r, 4, '›', a)
            s.segs(r, 6, mname(n, aB, S(A, b=True, u=True)))
        elif i == 1:
            s.segs(r, 6, mname(n, G1, S(FG, u=True)))
        else:
            s.put(r, 6, n, G4)
        s.put(r, 17, d, G1 if i == 0 else G2 if i == 1 else G4)
        s.put(r, 48, src, G3 if i < 2 else G4)
    s.put(36, 2, '╰─', G4)
    bottom(s, [('opus 5.5 · 12% context · $0.04 · default', G3)])
    s.put(38, 4, '/mo', G0)
    cursor(s, 38, 7)
    return start, s, 'Rail cards', (
        'Each agent reply is an open-sided card: a hairline rail with a mint "h7" cap and a ╰─ foot, so your '
        'bold, uncarded lines stand clear of it. While the agent works the card stays open and the spinner '
        'replaces the rail at the live line. The / menu and the start screen reuse the same rail motif.')


VARIANTS = [v01, v02, v03, v04, v05, v06, v07, v08, v09, v10, v11, v12, v13, v14, v15, v16]


def main():
    for n, fn in enumerate(VARIANTS, 1):
        vid = f'min-{n:02d}'
        start, chat, title, notes = fn()
        for scr in (start, chat):
            check(scr)
        d = OUT / vid
        d.mkdir(parents=True, exist_ok=True)
        (d / 'index.html').write_text(PAGE.format(id=vid, a=render(start), b=render(chat)), encoding='utf-8')
        (d / 'meta.json').write_text(json.dumps({'title': title, 'direction': 'Minimal & calm', 'notes': notes},
                                                ensure_ascii=False, indent=2) + '\n', encoding='utf-8')
    for w in WARN:
        print('WARN', w)
    print(f'wrote {len(VARIANTS)} variants, {len(WARN)} warnings')
    return 1 if WARN else 0


if __name__ == '__main__':
    sys.exit(main())
