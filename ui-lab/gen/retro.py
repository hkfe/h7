#!/usr/bin/env python3
"""Generator for the retro-* variants of the H7 UI lab (stdlib only).

Each screen is an exact 120x40 grid of styled cells. Run:
    python gen/retro.py            # writes variants/retro-NN/{index.html,meta.json}
    python gen/retro.py --dump 07  # prints the plain text of a variant's screens
"""
import colorsys
import html
import json
import math
import os
import re
import sys
from collections import namedtuple

W, H = 120, 40
ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
OUT = os.path.join(ROOT, 'variants')
DEF_FG, DEF_BG = '#cccccc', '#0c0c0c'
DIRECTION = 'Retro / hacker / character'

ALLOWED = set(chr(c) for c in range(32, 127)) | set(
    '─│┌┐└┘├┤┬┴┼╭╮╰╯═║╔╗╚╝╠╣█▀▄▌▐░▒▓●○◆◇▸▹►❯›•·…↑↓←→✓×⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏★☆♦¶§')

S = namedtuple('S', 'fg bg b d i u r s', defaults=(None, None, False, False, False, False, False, False))
PLAIN = S()

# ---------------------------------------------------------------- content
APP, VER, MODEL = 'h7', 'v0.1.0', 'opus 5.5'
DIR = '~\\Documents\\workspaces\\h7-test'
RECENT = [('fix login button', '2m ago'), ('add goodbye function', '1h ago'),
          ('refactor parser', 'yesterday'), ('write the release notes', '3d ago')]
STARTS = [('type', 'a message'), ('ctrl+r', 'recent chats'), ('/', 'commands'), ('?', 'shortcuts')]
U1, U2 = 'make hello.py take a name', 'now run the tests'
A_PARA = "I'll update **hello.py** to read a name from the command line."
A_HEAD = 'What changed'
A_B1 = 'reads the **first argument** with `sys.argv`'
A_B2 = 'falls back to `world` when none is given'
CODE = ['import sys', 'def main():',
        "    name = sys.argv[1] if len(sys.argv) > 1 else 'world'",
        "    print(f'hello, {name}')"]
DIFF = [(4, '-', "    print('hello')"),
        (4, '+', "    name = sys.argv[1] if len(sys.argv) > 1 else 'world'"),
        (5, '+', "    print(f'hello, {name}')")]
MATCH = [('/model', 'switch the model', 'h7'), ('/mode', 'switch the permission mode', 'h7')]
CTX = [('/memory', 'edit the memory files', 'claude'), ('/compact', 'summarise the chat so far', 'claude'),
       ('/review', 'review the current diff', 'skill'), ('/standup', 'my standup notes', 'user')]
SPIN = '⠹'

# ---------------------------------------------------------------- pixel logos
H_PIX = ['X....', 'X....', 'XXXX.', 'X...X', 'X...X', 'X...X']
S_PIX = ['XXXXX', '....X', '...X.', '..X..', '..X..', '..X..']
PIX = [h + '.' + s for h, s in zip(H_PIX, S_PIX)]  # 11 x 6

ANSI_SHADOW = [
    '██╗  ██╗███████╗',
    '██║  ██║╚════██║',
    '███████║    ██╔╝',
    '██╔══██║   ██╔╝ ',
    '██║  ██║   ██║  ',
    '╚═╝  ╚═╝   ╚═╝  ']
BIG = [
    ' _      ______ ',
    '| |    |____  |',
    '| |__      / / ',
    "| '_ \\    / /  ",
    '| | | |  / /   ',
    '|_| |_| /_/    ']


def halfblock(rows):
    rows = list(rows) + (['.' * len(rows[0])] if len(rows) % 2 else [])
    out = []
    for i in range(0, len(rows), 2):
        line = ''
        for a, b in zip(rows[i], rows[i + 1]):
            line += {(1, 1): '█', (1, 0): '▀', (0, 1): '▄', (0, 0): ' '}[(a == 'X', b == 'X')]
        out.append(line)
    return out


# ---------------------------------------------------------------- grid
def slen(ss):
    return sum(len(t) for t, _ in ss)


class Grid:
    def __init__(g, name):
        g.name = name
        g.c = [[(' ', PLAIN) for _ in range(W)] for _ in range(H)]

    def put(g, x, y, ch, s=None):
        if not (0 <= x < W and 0 <= y < H):
            raise ValueError(f'{g.name}: out of bounds at {x},{y} {ch!r}')
        if len(ch) != 1:
            raise ValueError('one char per cell')
        g.c[y][x] = (ch, s or PLAIN)

    def text(g, x, y, t, s=None):
        for i, ch in enumerate(t):
            g.put(x + i, y, ch, s)
        return x + len(t)

    def segs(g, x, y, ss):
        for t, s in ss:
            x = g.text(x, y, t, s)
        return x

    def center(g, y, t, s=None, x0=0, w=W):
        x = x0 + (w - len(t)) // 2
        g.text(x, y, t, s)
        return x

    def csegs(g, y, ss, x0=0, w=W):
        x = x0 + (w - slen(ss)) // 2
        g.segs(x, y, ss)
        return x

    def rtext(g, xr, y, t, s=None):
        return g.text(xr - len(t), y, t, s)

    def rsegs(g, xr, y, ss):
        return g.segs(xr - slen(ss), y, ss)

    def hline(g, x, y, w, ch='─', s=None):
        g.text(x, y, ch * w, s)

    def vline(g, x, y, h, ch='│', s=None):
        for j in range(h):
            g.put(x, y + j, ch, s)

    def fill(g, x, y, w, h, ch=' ', s=None):
        for j in range(h):
            g.text(x, y + j, ch * w, s)

    def restyle(g, x, y, w, fn):
        for i in range(w):
            ch, s = g.c[y][x + i]
            g.c[y][x + i] = (ch, fn(s))

    def paint(g, x, y, w, bg, fg=None):
        g.restyle(x, y, w, lambda s: s._replace(bg=bg, fg=fg or s.fg))

    def box(g, x, y, w, h, kind='single', s=None):
        tl, tr, bl, br, hz, vt = BOX[kind]
        g.text(x, y, tl + hz * (w - 2) + tr, s)
        g.text(x, y + h - 1, bl + hz * (w - 2) + br, s)
        for j in range(1, h - 1):
            g.put(x, y + j, vt, s)
            g.put(x + w - 1, y + j, vt, s)

    def corners(g, x, y, w, h, s=None, arm=2):
        g.text(x, y, '┌' + '─' * (arm - 1), s)
        g.text(x + w - arm, y, '─' * (arm - 1) + '┐', s)
        g.text(x, y + h - 1, '└' + '─' * (arm - 1), s)
        g.text(x + w - arm, y + h - 1, '─' * (arm - 1) + '┘', s)

    def art(g, x, y, lines, fn):
        """Draw art; fn(ch,row,col) -> style. Spaces are transparent."""
        for r, line in enumerate(lines):
            for col, ch in enumerate(line):
                if ch != ' ':
                    g.put(x + col, y + r, ch, fn(ch, r, col))

    def pix(g, x, y, rows, on, fn, offs=None):
        for r, row in enumerate(rows):
            dx = offs[r] if offs else 0
            for col, p in enumerate(row):
                if p == 'X':
                    g.text(x + dx + col * len(on), y + r, on, fn(r, col))


BOX = {'single': '┌┐└┘─│', 'double': '╔╗╚╝═║', 'round': '╭╮╰╯─│', 'ascii': '++++-|'}


def leader(g, x, y, w, L, R, dot='.', ds=None):
    xl = g.segs(x, y, L)
    xr = x + w - slen(R)
    g.segs(xr, y, R)
    if xr - xl > 2:
        g.text(xl + 1, y, dot * (xr - xl - 2), ds)


def md(t, base, bold, code, tick=None):
    out = []
    for tok in re.split(r'(\*\*[^*]+\*\*|`[^`]+`)', t):
        if not tok:
            continue
        if tok.startswith('**'):
            out.append((tok[2:-2], bold))
        elif tok.startswith('`'):
            if tick:
                out += [('`', tick), (tok[1:-1], code), ('`', tick)]
            else:
                out.append((tok[1:-1], code))
        else:
            out.append((tok, base))
    return out


KW = {'import', 'def', 'if', 'else', 'return', 'for', 'in'}
FN = {'print', 'len', 'main'}


def hl(line, P):
    """Tiny python highlighter. P keys: b kw s n f p."""
    out, i = [], 0
    while i < len(line):
        c = line[i]
        if c in '\'"' or (c == 'f' and line[i + 1:i + 2] in ('\'', '"')):
            j = i + (2 if c == 'f' else 1)
            q = line[j - 1]
            while j < len(line) and line[j] != q:
                j += 1
            out.append((line[i:j + 1], P['s']))
            i = j + 1
        elif c.isalpha() or c == '_':
            j = i
            while j < len(line) and (line[j].isalnum() or line[j] == '_'):
                j += 1
            w = line[i:j]
            out.append((w, P['kw'] if w in KW else P['f'] if w in FN else P['b']))
            i = j
        elif c.isdigit():
            out.append((c, P['n']))
            i += 1
        elif c == ' ':
            out.append((c, P['b']))
            i += 1
        else:
            out.append((c, P.get('p', P['b'])))
            i += 1
    return out


def hexc(rgb):
    return '#%02x%02x%02x' % tuple(max(0, min(255, round(v * 255))) for v in rgb)


def blend(a, b, t):
    pa = [int(a[i:i + 2], 16) for i in (1, 3, 5)]
    pb = [int(b[i:i + 2], 16) for i in (1, 3, 5)]
    return '#%02x%02x%02x' % tuple(round(x * t + y * (1 - t)) for x, y in zip(pa, pb))


# ---------------------------------------------------------------- render
def css(s):
    fg, bg = s.fg or DEF_FG, s.bg
    if s.r:
        fg, bg = (bg or DEF_BG), fg
    if s.d:
        fg = blend(fg, bg or DEF_BG, 0.55)
    p = ['color:' + fg]
    if bg:
        p.append('background:' + bg)
    if s.b:
        p.append('font-weight:bold')
    if s.i:
        p.append('font-style:italic')
    dec = [n for n, f in (('underline', s.u), ('line-through', s.s)) if f]
    if dec:
        p.append('text-decoration:' + ' '.join(dec))
    return ';'.join(p)


def span(t, s):
    t = html.escape(t, quote=False)
    return t if s == PLAIN else f'<span style="{css(s)}">{t}</span>'


def render(g):
    rows = []
    for row in g.c:
        out, cur, buf = [], None, ''
        for ch, s in row:
            if s != cur:
                if buf:
                    out.append(span(buf, cur))
                cur, buf = s, ''
            buf += ch
        out.append(span(buf, cur))
        rows.append(''.join(out))
    return '\n'.join(rows)


PAGE = '''<!DOCTYPE html>
<html lang="en"><head><meta charset="utf-8"><title>{title}</title>
<style>
html,body{{margin:0;background:#0c0c0c}}
pre{{margin:0;font-family:"Cascadia Mono",Consolas,monospace;font-size:calc(100vw / 120 / 0.6);line-height:1.25;color:#cccccc;background:#0c0c0c;white-space:pre;overflow:hidden}}
.gap{{height:8px}}
</style></head><body>
<pre>{a}</pre>
<div class="gap"></div>
<pre>{b}</pre>
</body></html>
'''


def chips_ok():
    pass


# ================================================================ variants
VARIANTS = {}


def variant(num, title, notes):
    def deco(fn):
        VARIANTS[num] = (title, notes, fn)
        return fn
    return deco


# ---------------------------------------------------------------- 01 amber DOS
@variant(1, 'Amber DOS shell',
         'Monochrome amber phosphor: one hue in four intensities, nothing else. You are the echoed DOS-style prompt '
         '(h7-test> in bright bold), the agent is indented plain amber; tools are [VERB] rows with dotted leaders and '
         'removed diff lines are struck through. Paints only the reverse-video status bar on the bottom row.')
def v01(a, c):
    AM, HI, LO, VLO = '#ffb000', '#ffd27a', '#a87400', '#5e4100'
    n, hb, d, dd = S(AM), S(HI, b=True), S(LO), S(VLO)
    SB, SBb, SBd = S('#1a1200', bg=AM), S('#1a1200', bg=AM, b=True), S('#7a5400', bg=AM)
    P = {'b': n, 'kw': hb, 's': S(AM, i=True), 'n': S(HI), 'f': S(HI), 'p': d}

    def status(g, ctx, cost):
        g.fill(0, 39, W, 1, ' ', SB)
        g.segs(1, 39, [('opus 5.5', SBb), (' │ ', SBd), (ctx + ' context', SB), (' │ ', SBd), (cost, SB),
                       (' │ ', SBd), ('mode default', SB)])
        g.rsegs(119, 39, [('?', SBb), (' shortcuts  ', SB), ('ctrl+r', SBb), (' recent ', SB)])

    # start
    a.art(52, 8, ANSI_SHADOW, lambda ch, r, col: S(AM) if ch == '█' else S(LO))
    a.center(15, 'v0.1.0  ·  opus 5.5', d)
    a.center(16, DIR, n)
    lx, rx = 26, 64
    a.text(lx, 19, 'START', hb); a.hline(lx + 6, 19, 26, '─', dd)
    a.text(rx, 19, 'RECENT', hb); a.hline(rx + 7, 19, 26, '─', dd)
    for i, (k, v) in enumerate(STARTS):
        a.text(lx, 21 + i, k, S(HI)); a.text(lx + 9, 21 + i, v, n)
    for i, (t, w) in enumerate(RECENT):
        leader(a, rx, 21 + i, 33, [(t, n)], [(w, d)], '.', dd)
    a.hline(0, 37, W, '─', dd)
    a.segs(0, 38, [('h7-test> ', d), ('█', n), (' type a message', dd)])
    status(a, '0%', '$0.00')

    # chat
    c.segs(0, 0, [(' H7 ', S(AM, r=True, b=True)), ('  make hello.py take a name', d)])
    c.rtext(120, 0, DIR + ' ', dd)
    c.hline(0, 1, W, '─', dd)

    def echo(y, t):
        c.segs(0, y, [('h7-test> ', d), (t, hb)])

    def tool(y, verb, arg, res):
        leader(c, 2, y, 72, [('[', dd), (verb.ljust(4), S(HI)), (']', dd), (' ' + arg, n)], res, '.', dd)

    echo(2, U1)
    tool(4, 'READ', 'hello.py', [('6 lines', d)])
    tool(5, 'EDIT', 'hello.py', [('+2 -1', d)])
    for i, (ln, sg, t) in enumerate(DIFF):
        c.segs(9, 6 + i, [(str(ln) + ' ', dd), (sg + ' ', S(HI) if sg == '+' else d),
                          (t, S(HI) if sg == '+' else S(LO, s=True))])
    tool(9, 'RUN', 'python hello.py Ada', [('exit 0', d)])
    c.segs(9, 10, [('→ ', dd), ('hello, Ada', n)])
    c.segs(2, 12, md(A_PARA, n, hb, S(HI)))
    c.text(2, 14, A_HEAD, S(HI, b=True, u=True))
    c.segs(2, 15, [('• ', d)] + md(A_B1, n, hb, S(HI), dd))
    c.segs(2, 16, [('• ', d)] + md(A_B2, n, hb, S(HI), dd))
    c.box(2, 18, 74, 6, 'single', dd); c.text(4, 18, ' python ', d)
    for i, line in enumerate(CODE):
        c.segs(4, 19 + i, hl(line, P))
    echo(25, U2)
    tool(27, 'RUN', 'cargo test', [(SPIN + ' running', S(HI))])
    c.segs(9, 28, [(SPIN + ' ', S(HI)), ('working', n), ('  12s', S(HI)), ('  ·  esc to interrupt', d)])
    # menu
    c.box(8, 31, 62, 6, 'single', d); c.text(10, 31, ' commands ', S(HI))
    SEL, SELd = S('#0c0c0c', bg=AM, b=True), S('#5e4100', bg=AM)
    c.fill(9, 32, 60, 1, ' ', SEL)
    c.segs(10, 32, [('/model'.ljust(10), SEL), ('switch the model'.ljust(36), S('#0c0c0c', bg=AM))])
    c.rtext(68, 32, 'h7', SELd)
    c.segs(10, 33, [('/mo', hb), ('de'.ljust(7), n), ('switch the permission mode', n)]); c.rtext(68, 33, 'h7', d)
    for i, (cmd, desc, src) in enumerate(CTX[:2]):
        c.segs(10, 34 + i, [(cmd.ljust(10), dd), (desc, dd)]); c.rtext(68, 34 + i, src, dd)
    c.hline(0, 37, W, '─', dd)
    c.segs(0, 38, [('h7-test> ', d), ('/mo', hb), ('█', n)])
    status(c, '12%', '$0.04')


# ---------------------------------------------------------------- 02 Turbo Vision
@variant(2, 'Turbo Vision IDE',
         'A 1990 Borland-style IDE: menu bar with red hotkeys, one double-framed window with close box and scrollbar, '
         'checkbox tool calls ([✓] / [⠹]), and a grey drop-down / menu with a green selection and a real character '
         'shadow. Paints the menu bar, the status line, the input field, the list selection and the popup.')
def v02(a, c):
    GRAY, BLK, RED, WH, CY, YE, GRN, DG, LG = ('#aaaaaa', '#000000', '#aa0000', '#ffffff', '#55ffff',
                                               '#ffff55', '#00aa00', '#555555', '#cccccc')
    MB, MBh = S(BLK, bg=GRAY), S(RED, bg=GRAY)
    FLD = '#0000aa'
    P = {'b': S(LG), 'kw': S(WH, b=True), 's': S(YE), 'n': S(CY), 'f': S(CY), 'p': S(GRAY)}

    def chrome(g, title, thumb, ctx, cost, field, esc):
        g.fill(0, 0, W, 1, ' ', MB)
        x = 1
        g.text(x, 0, ' h7 ', S(BLK, bg=GRAY, b=True)); x += 5
        for item in ['File', 'Chat', 'Model', 'Tools', 'Window', 'Help']:
            x = g.segs(x, 0, [(' ', MB), (item[0], MBh), (item[1:], MB), (' ', MB)])
        g.rtext(119, 0, '14:02 ', MB)
        g.box(0, 1, W, 37, 'double', S(WH))
        g.segs(3, 1, [('[', S(WH)), ('•', S(GRN, b=True)), (']', S(WH))])
        g.center(1, ' ' + title + ' ', S(WH, b=True))
        g.segs(113, 1, [('1', S(WH)), ('═', S(WH)), ('[', S(WH)), ('↑', S(GRN, b=True)), (']', S(WH))])
        g.put(119, 2, '↑', S(CY)); g.put(119, 36, '↓', S(CY))
        g.vline(119, 3, 33, '░', S(DG)); g.put(119, thumb, '█', S(CY))
        g.segs(1, 38, [('M', S(YE, b=True)), ('essage', S(LG))])
        g.fill(9, 38, 110, 1, ' ', S(WH, bg=FLD))
        g.segs(10, 38, field)
        g.fill(0, 39, W, 1, ' ', MB)
        x = 0
        keys = [('F1', 'Help'), ('Ctrl+R', 'Recent'), ('/', 'Commands'), ('?', 'Shortcuts')]
        if esc:
            keys.append(('Esc', 'Interrupt'))
        for k, v in keys:
            x = g.segs(x, 39, [(' ' + k, MBh), (' ' + v + ' ', MB)])
        g.rsegs(119, 39, [('opus 5.5', S(BLK, bg=GRAY, b=True)), (' │ ', MB), (ctx, MB), (' │ ', MB),
                          (cost, MB), (' │ ', MB), ('default ', MB)])

    # start
    chrome(a, 'h7-test', 3, '0%', '$0.00',
           [(' ', S(WH, bg=FLD)), ('_', S(YE, bg=FLD, b=True))], False)
    a.art(4, 3, BIG, lambda ch, r, col: S(CY))
    a.segs(24, 4, [('h7', S(WH, b=True)), ('  version 0.1.0', S(LG))])
    a.segs(24, 6, [('folder  ', S(DG)), (DIR, S(LG))])
    a.segs(24, 7, [('model   ', S(DG)), ('opus 5.5', S(LG))])
    a.box(4, 11, 50, 8, 'single', S(LG)); a.text(6, 11, ' Start ', S(WH, b=True))
    for i, (k, v) in enumerate(STARTS):
        a.text(7, 13 + i, k, S(YE)); a.text(18, 13 + i, v, S(LG))
    a.box(58, 11, 58, 8, 'single', S(LG)); a.text(60, 11, ' Recent chats ', S(WH, b=True))
    for i, (t, w) in enumerate(RECENT):
        if i == 0:
            a.fill(59, 13, 56, 1, ' ', S(BLK, bg='#00aaaa'))
            a.text(61, 13, t, S(BLK, bg='#00aaaa')); a.rtext(113, 13, w, S(BLK, bg='#00aaaa'))
        else:
            a.text(61, 13 + i, t, S(LG)); a.rtext(113, 13 + i, w, S(DG))
    for bx, label in ((84, '  ~O~pen  '), (99, ' All ~c~hats ')):
        segs, hot = [], False
        for part in re.split(r'(~.~)', label):
            if part.startswith('~'):
                segs.append((part[1], S(YE, bg=GRN, b=True)))
            elif part:
                segs.append((part, S(BLK, bg=GRN)))
        a.segs(bx, 20, segs)
        ln = slen(segs)
        a.put(bx + ln, 20, '▄', S(DG)); a.hline(bx + 1, 21, ln, '▀', S(DG))

    # chat
    chrome(c, 'make hello.py take a name', 27, '12%', '$0.04',
           [('/mo', S(WH, bg=FLD, b=True)), ('_', S(YE, bg=FLD, b=True))], True)
    YOU, AG = S(YE, b=True), S(CY, b=True)
    c.text(2, 3, 'you', YOU); c.text(7, 3, U1, S(WH, b=True))
    c.text(2, 5, 'h7', AG)

    def tool(y, mark, ms, verb, arg, res):
        c.segs(7, y, [('[', S(GRAY)), (mark, ms), (']', S(GRAY)), (' ' + verb.ljust(6), S(CY)), (arg, S(WH))])
        c.segs(48, y, res)

    tool(5, '✓', S(GRN, b=True), 'read', 'hello.py', [('6 lines', S(DG))])
    tool(6, '✓', S(GRN, b=True), 'edit', 'hello.py', [('+2', S('#55ff55')), (' -1', S('#ff5555'))])
    for i, (ln, sg, t) in enumerate(DIFF):
        col = '#55ff55' if sg == '+' else '#ff5555'
        c.segs(14, 7 + i, [(str(ln).rjust(2) + ' ', S(DG)), (sg + ' ', S(col)), (t, S(col))])
    tool(10, '✓', S(GRN, b=True), 'run', 'python hello.py Ada', [('exit 0', S(DG))])
    c.text(14, 11, 'hello, Ada', S(GRAY))
    c.segs(7, 13, md(A_PARA, S(LG), S(WH, b=True), S(YE)))
    c.text(7, 15, A_HEAD, S(YE, b=True))
    c.segs(7, 16, [('• ', S(CY))] + md(A_B1, S(LG), S(WH, b=True), S(YE)))
    c.segs(7, 17, [('• ', S(CY))] + md(A_B2, S(LG), S(WH, b=True), S(YE)))
    c.box(7, 19, 70, 6, 'single', S(DG)); c.text(9, 19, ' python ', S(GRAY))
    for i, line in enumerate(CODE):
        c.segs(9, 20 + i, hl(line, P))
    c.text(2, 26, 'you', YOU); c.text(7, 26, U2, S(WH, b=True))
    c.text(2, 28, 'h7', AG)
    tool(28, SPIN, S(YE, b=True), 'run', 'cargo test', [('running', S(YE))])
    c.segs(11, 29, [('working ', S(GRAY)), ('12s', S(WH)), ('  ·  esc to interrupt', S(DG))])
    # popup menu with shadow
    px, py, pw, ph = 10, 30, 50, 7
    PB, PBd, PBh = S(BLK, bg=GRAY), S(DG, bg=GRAY), S(RED, bg=GRAY)
    for j in range(ph + 1):
        for i in range(2):
            if j >= 1:
                c.restyle(px + pw + i, py + j, 1, lambda s: S('#3a3a3a'))
    c.restyle(px + 2, py + ph, pw, lambda s: S('#3a3a3a'))
    c.fill(px, py, pw, ph, ' ', PB)
    c.box(px, py, pw, ph, 'single', PB)
    c.text(px + 2, py, ' Commands ', PB)
    c.text(px, py + 3, '├' + '─' * (pw - 2) + '┤', PB)
    SEL, SELh = S(BLK, bg=GRN), S(WH, bg=GRN, b=True)
    c.fill(px + 1, py + 1, pw - 2, 1, ' ', SEL)
    c.segs(px + 2, py + 1, [('/mo', SELh), ('del'.ljust(8), SEL), ('switch the model', SEL)])
    c.rtext(px + pw - 2, py + 1, 'h7', SEL)
    c.segs(px + 2, py + 2, [('/mo', PBh), ('de'.ljust(8), PB), ('switch the permission mode', PB)])
    c.rtext(px + pw - 2, py + 2, 'h7', PB)
    for i, (cmd, desc, src) in enumerate(CTX[:2]):
        c.segs(px + 2, py + 4 + i, [(cmd.ljust(11), PBd), (desc, PBd)]); c.rtext(px + pw - 2, py + 4 + i, src, PBd)


# ---------------------------------------------------------------- 03 ANSI BBS
@variant(3, 'ANSI BBS',
         'A 1994 dial-up bulletin board: shaded block logo with an ANSI drop shadow, a hotkey main menu, recent chats '
         'as a message base. Speakers wear ░▒▓ labels in a left gutter (cyan you, magenta h7) and the / menu highlights '
         'the typed letters. Paints the two small speaker chips, the input chip and the menu selection.')
def v03(a, c):
    MAG, DMAG, CY, DCY, BL, YE, WH, GR, DG, GRN = ('#ff55ff', '#aa00aa', '#55ffff', '#00aaaa', '#5555ff',
                                                   '#ffff55', '#ffffff', '#aaaaaa', '#555555', '#55ff55')
    SH = '#2b2b80'
    P = {'b': S(GR), 'kw': S(MAG, b=True), 's': S(YE), 'n': S(CY), 'f': S(CY), 'p': S(DG)}

    def status(g, ctx, cost, right):
        x = 1
        for lab, val, col in (('', 'opus 5.5', MAG), ('ctx ', ctx, CY), ('', cost, YE), ('mode ', 'default', GRN)):
            x = g.segs(x, 39, [('[', S(BL)), (lab, S(DG)), (val, S(col)), (']', S(BL)), (' ', None)])
        g.rtext(119, 39, right, S(DG))

    def header(g, title):
        x = g.segs(0, 0, [('▓▒░', S(DMAG)), (' h7 ', S(WH, b=True)), ('░▒▓', S(DMAG)), (' ', None)])
        x = g.segs(x, 0, title)
        g.hline(x + 1, 0, 108 - x, '─', S(DG))
        g.rtext(120, 0, 'node 1 ', S(DG))

    # start
    header(a, [('v0.1.0', S(GR))])
    rowc = [WH, CY, CY, DCY, BL, BL]
    a.pix(8, 4, PIX, '▒▒', lambda r, col: S(SH))
    a.pix(6, 3, PIX, '██', lambda r, col: S(rowc[r]))
    a.segs(36, 4, [('h7', S(WH, b=True)), ('  v0.1.0', S(GR))])
    a.segs(36, 6, [('folder ', S(DG)), (DIR, S(CY))])
    a.segs(36, 7, [('model  ', S(DG)), ('opus 5.5', S(MAG))])
    a.segs(36, 8, [('sysop  ', S(DG)), ('you', S(YE))])

    def section(g, y, name):
        x = g.segs(4, y, [('░▒▓', S(DMAG)), (' ' + name + ' ', S(MAG, b=True)), ('▓▒░', S(DMAG))])
        g.hline(x + 1, y, 115 - x, '─', S(DG))

    section(a, 11, 'MAIN MENU')
    items = [('type', 'message', 'just start typing'), ('ctrl+r', 'recent chats', 'jump back in'),
             ('/', 'commands', 'everything h7 can do'), ('?', 'shortcuts', 'keys at a glance')]
    for i, (k, v, h) in enumerate(items):
        x, y = (6, 13 + i // 2 * 2) if i % 2 == 0 else (62, 13 + i // 2 * 2)
        a.segs(x, y, [('[', S(BL)), (k, S(YE, b=True)), (']', S(BL)), (' ' * (8 - len(k)), None), (v.ljust(15), S(WH)), (h, S(DG))])
    section(a, 18, 'MESSAGE BASE')
    a.segs(6, 20, [('#'.ljust(5), S(MAG)), ('subject'.ljust(34), S(MAG)), ('last post', S(MAG))])
    for i, (t, w) in enumerate(RECENT):
        a.segs(6, 21 + i, [(str(i + 1).ljust(5), S(YE)), (t.ljust(34), S(WH)), (w, S(GR))])
    a.text(4, 26, '░' * 112, S(SH))
    a.segs(4, 37, [('░▒▓', S(DMAG)), (' message ', S(WH, bg=DMAG, b=True)), ('▓▒░ ', S(DMAG)), ('█', S(WH))])
    status(a, '0%', '$0.00', 'ctrl+r recent · ? help ')

    # chat
    header(c, [('make hello.py take a name', S(WH))])

    def label(y, who):
        if who == 'you':
            c.segs(1, y, [('░▒▓', S(DCY)), (' you ', S(WH, bg=DCY, b=True)), ('▓▒░', S(DCY))])
        else:
            c.segs(1, y, [('░▒▓', S(DMAG)), (' h7  ', S(WH, bg=DMAG, b=True)), ('▓▒░', S(DMAG))])

    X = 14

    def tool(y, verb, arg, res):
        leader(c, X, y, 64, [('[', S(BL)), (verb, S(YE)), (']', S(BL)), (' ' + arg, S(WH))], res, '.', S(DG))

    label(2, 'you'); c.text(X, 2, U1, S(CY, b=True))
    label(4, 'h7')
    tool(4, 'read', 'hello.py', [('6 lines', S(GR))])
    tool(5, 'edit', 'hello.py', [('+2', S(GRN)), (' -1', S('#ff5555'))])
    for i, (ln, sg, t) in enumerate(DIFF):
        col = GRN if sg == '+' else '#ff5555'
        c.segs(X + 3, 6 + i, [(str(ln) + ' ', S(DG)), (sg + ' ', S(col)), (t, S(col))])
    tool(9, 'run', 'python hello.py Ada', [('exit 0', S(GR))])
    c.segs(X + 3, 10, [('hello, Ada', S(GR))])
    c.segs(X, 12, md(A_PARA, S(GR), S(WH, b=True), S(YE)))
    c.segs(X, 14, [('▄▄ ', S(MAG)), (A_HEAD, S(MAG, b=True))])
    c.segs(X, 15, [(' ■'[0] + '• ', S(MAG))] + md(A_B1, S(GR), S(WH, b=True), S(YE)))
    c.segs(X, 16, [(' • ', S(MAG))] + md(A_B2, S(GR), S(WH, b=True), S(YE)))
    c.text(X, 18, '▄' * 72, S('#1a1a4a'))
    for i, line in enumerate(CODE):
        c.segs(X, 19 + i, [('▌ ', S('#1a1a4a'))] + hl(line, P))
    c.text(X, 23, '▀' * 72, S('#1a1a4a'))
    label(25, 'you'); c.text(X, 25, U2, S(CY, b=True))
    label(27, 'h7')
    tool(27, 'run', 'cargo test', [(SPIN + ' running', S(YE))])
    c.segs(X + 3, 28, [(SPIN + ' ', S(YE)), ('working', S(GR)), ('  12s', S(WH)), ('  ·  esc to interrupt', S(DG))])
    # menu with shade
    mx, my, mw, mh = 14, 31, 60, 6
    c.fill(mx + mw, my + 1, 1, mh, '▒', S(DG))
    c.text(mx + 1, my + mh, '▒' * mw, S(DG))
    c.box(mx, my, mw, mh, 'single', S(MAG))
    c.segs(mx + 2, my, [('[ ', S(MAG)), ('commands', S(WH, b=True)), (' ]', S(MAG))])
    SEL = '#0000aa'
    c.fill(mx + 1, my + 1, mw - 2, 1, ' ', S(WH, bg=SEL))
    c.segs(mx + 2, my + 1, [('► ', S(YE, bg=SEL)), ('/mo', S(YE, bg=SEL, b=True)), ('del'.ljust(8), S(WH, bg=SEL, b=True)),
                            ('switch the model', S(WH, bg=SEL))])
    c.rtext(mx + mw - 2, my + 1, 'h7', S(CY, bg=SEL))
    c.segs(mx + 4, my + 2, [('/mo', S(YE, b=True)), ('de'.ljust(8), S(WH)), ('switch the permission mode', S(GR))])
    c.rtext(mx + mw - 2, my + 2, 'h7', S(DCY))
    for i, (cmd, desc, src) in enumerate(CTX[:2]):
        c.segs(mx + 4, my + 3 + i, [(cmd.ljust(11), S(DG)), (desc, S(DG))]); c.rtext(mx + mw - 2, my + 3 + i, src, S(DG))
    c.segs(1, 38, [('░▒▓', S(DCY)), (' you ', S(WH, bg=DCY, b=True)), ('▓▒░ ', S(DCY)), ('/mo', S(WH, b=True)),
                   ('█', S(WH))])
    status(c, '12%', '$0.04', 'esc interrupt · ? help ')
    c.text(4, 38 - 0, '', None)


# ---------------------------------------------------------------- 04 demoscene
def rb(t):
    h = 0.5 + 0.42 * (0.5 + 0.5 * math.cos(2 * math.pi * t))
    return hexc(colorsys.hsv_to_rgb(h, 0.75, 1.0))


@variant(4, 'Demoscene music disk',
         'A cracktro/music-disk feel: copper raster bars, a wavy ▓ logo with a water reflection, a colour-cycled '
         'scroller and recent chats as a tracklist. In chat you are right-aligned (pink ◆), h7 is left (cyan ◆), the '
         'code block has a raster bar spine and the / menu is a horizontal strip. Paints only the selected command chip.')
def v04(a, c):
    PK, CY, WH, GR, DG = '#ff4fa3', '#3de0ff', '#f4f4f4', '#9a9aa8', '#55556a'
    P = {'b': S(WH), 'kw': S(PK, b=True), 's': S('#ffd166'), 'n': S(CY), 'f': S(CY), 'p': S(GR)}

    def copper(g, y, ch):
        for x in range(W):
            g.put(x, y, ch, S(rb(x / W)))

    # start
    copper(a, 0, '▀')
    offs = [0, 1, 2, 2, 1, 0]
    a.pix(47, 3, PIX, '▓▓', lambda r, col: S(rb(0.08 + r / 10)), offs)
    refl = [PIX[5], PIX[4], PIX[3]]
    roffs = [1, 2, 2]
    a.pix(47, 9, refl, '░░', lambda r, col: S(blend(rb(0.3 - r / 10), DEF_BG, 0.45 - r * 0.12)), roffs)
    scroll = '·:·  h7 v0.1.0  ·:·  opus 5.5  ·:·  ' + DIR + '  ·:·  greets to all terminal dwellers  ·:·'
    x0 = (W - len(scroll)) // 2
    for i, ch in enumerate(scroll):
        a.put(x0 + i, 14, ch, S(rb(i / len(scroll) * 2), b=ch.isalnum()))
    a.segs(20, 18, [('▸ ', S(PK)), ('tracklist', S(WH, b=True)), ('  recent chats', S(DG))])
    for i, (t, w) in enumerate(RECENT):
        leader(a, 20, 20 + i, 44, [('%02d  ' % (i + 1), S(CY)), (t, S(WH))], [(w, S(GR))], '·', S(DG))
    a.segs(72, 18, [('▸ ', S(PK)), ('controls', S(WH, b=True))])
    for i, (k, v) in enumerate(STARTS):
        a.segs(72, 20 + i, [(k.ljust(9), S(PK)), (v, S(GR))])
    copper(a, 37, '▄')
    a.segs(1, 38, [('▸▸ ', S(PK, b=True)), ('█', S(WH)), (' type a message', S(DG))])
    st = [('opus 5.5', S(WH)), (' ◆ ', S(rb(0.1))), ('0% context', S(GR)), (' ◆ ', S(rb(0.3))),
          ('$0.00', S(GR)), (' ◆ ', S(rb(0.5))), ('default', S(GR))]
    a.csegs(39, st)

    # chat
    c.segs(1, 0, [('h', S(PK, b=True)), ('7', S(CY, b=True)), ('  make hello.py take a name', S(GR))])
    c.rsegs(119, 0, [('opus 5.5', S(WH)), (' ◆ ', S(rb(0.1))), ('12% context', S(GR)), (' ◆ ', S(rb(0.3))),
                     ('$0.04', S(GR)), (' ◆ ', S(rb(0.5))), ('default', S(GR))])
    copper(c, 1, '▀')

    def user(y, t):
        c.rsegs(115, y, [(t, S(WH, b=True))]); c.text(117, y, '◆', S(PK))
        c.rtext(115, y - 1, 'you', S(blend(PK, DEF_BG, 0.6)))

    def tool(y, verb, arg, res):
        c.segs(4, y, [(verb.ljust(5), S(CY)), (arg, S(WH)), ('  ·  ', S(DG))] + res)

    user(4, U1)
    c.text(1, 6, '◆', S(CY)); c.text(1, 5, 'h7', S(blend(CY, DEF_BG, 0.6)))
    tool(6, 'read', 'hello.py', [('6 lines', S(GR))])
    tool(7, 'edit', 'hello.py', [('+2', S('#7dff9a')), (' -1', S(PK))])
    for i, (ln, sg, t) in enumerate(DIFF):
        col = '#7dff9a' if sg == '+' else PK
        c.segs(8, 8 + i, [('│', S(col)), (' ' + str(ln) + ' ', S(DG)), (sg + ' ' + t, S(col))])
    tool(11, 'run', 'python hello.py Ada', [('hello, Ada', S(WH))])
    c.segs(4, 13, md(A_PARA, S(GR), S(WH, b=True), S(CY)))
    c.text(4, 15, A_HEAD, S(PK, b=True))
    c.segs(4, 16, [('• ', S(CY))] + md(A_B1, S(GR), S(WH, b=True), S(CY)))
    c.segs(4, 17, [('• ', S(CY))] + md(A_B2, S(GR), S(WH, b=True), S(CY)))
    for i, line in enumerate(CODE):
        c.segs(4, 19 + i, [('▌', S(rb(0.1 + i * 0.12))), ('  ', None)] + hl(line, P))
    user(25, U2)
    c.text(1, 27, '◆', S(CY)); c.text(1, 26, 'h7', S(blend(CY, DEF_BG, 0.6)))
    tool(27, 'run', 'cargo test', [(SPIN + ' running', S(PK))])
    eq = '░▒▓█▓▒░'
    x = c.segs(4, 28, [(SPIN + ' ', S(PK)), ('working  ', S(WH)), ('12s  ', S(CY))])
    for i, ch in enumerate(eq):
        c.put(x + i, 28, ch, S(rb(i / 7)))
    c.text(x + 9, 28, 'esc to interrupt', S(DG))
    # horizontal menu
    c.segs(4, 34, [('/mo', S(PK)), ('  ·  2 matches  ·  ← → choose  ·  enter run  ·  tab complete', S(DG))])
    chip = S('#0c0c0c', bg=PK, b=True)
    c.segs(4, 35, [(' /model ', chip), ('  switch the model', S(WH)), ('  h7', S(DG)), ('     │     ', S(DG)),
                   ('/mo', S(PK, b=True)), ('de', S(WH)), ('  switch the permission mode', S(GR)), ('  h7', S(DG))])
    c.segs(4, 36, [('/memory  /compact  /review  /standup', S('#3a3a48'))])
    copper(c, 37, '▄')
    c.segs(1, 38, [('▸▸ ', S(PK, b=True)), ('/mo', S(WH, b=True)), ('█', S(WH))])
    c.csegs(39, [('enter send', S(DG)), ('   ·   ', S('#3a3a48')), ('esc interrupt', S(DG)), ('   ·   ', S('#3a3a48')),
                 ('ctrl+r recent', S(DG))])


# ---------------------------------------------------------------- 05 cyberpunk HUD
@variant(5, 'Cyberpunk HUD',
         'Neon-yellow heads-up display: the status lives in the top frame line as bracketed readouts with a context '
         'meter, the screen has corner brackets instead of borders, and tools are hex-numbered EXEC log lines. You are '
         'red ►► OPERATOR, h7 is cyan ◆. No painted cells.')
def v05(a, c):
    YE, CY, RD, DIM, WH, DCY = '#fcee0a', '#00f0ff', '#ff2a6d', '#5a5f6e', '#e8e8e8', '#0a8f9a'
    P = {'b': S(WH), 'kw': S(RD, b=True), 's': S(YE), 'n': S(CY), 'f': S(CY), 'p': S(DIM)}

    def frame(g, ctx, pct, cost, keys):
        g.hline(0, 0, W, '─', S(DIM)); g.put(0, 0, '┌', S(DIM)); g.put(119, 0, '┐', S(DIM))
        meter = '█' * max(1, round(pct / 10)) if pct else ''
        meter = meter + '░' * (10 - len(meter))
        x = g.segs(2, 0, [('[ ', S(DIM)), ('H7', S(YE, b=True)), ('//', S(RD)), ('v0.1.0', S(CY)), (' ]', S(DIM))])
        x = g.segs(x + 3, 0, [('[ ', S(DIM)), ('CTX ', S(DIM)), (meter, S(YE)), (' ' + ctx, S(CY)), (' ]', S(DIM))])
        x = g.segs(x + 3, 0, [('[ ', S(DIM)), ('CR ', S(DIM)), (cost, S(CY)), (' ]', S(DIM))])
        x = g.segs(x + 3, 0, [('[ ', S(DIM)), ('CORE ', S(DIM)), ('opus 5.5', S(CY)), (' ]', S(DIM))])
        g.rsegs(117, 0, [('[ ', S(DIM)), ('MODE ', S(DIM)), ('default', S(YE)), (' ]', S(DIM))])
        g.hline(0, 39, W, '─', S(DIM)); g.put(0, 39, '└', S(DIM)); g.put(119, 39, '┘', S(DIM))
        ks = []
        for i, (k, v) in enumerate(keys):
            if i:
                ks.append(('──', S(DIM)))
            ks += [('[ ', S(DIM)), (k, S(YE)), (' ' + v, S(WH)), (' ]', S(DIM))]
        g.csegs(39, ks)
        for y in (1, 2, 37, 38):
            g.put(0, y, '│', S(DIM)); g.put(119, y, '│', S(DIM))

    def inputbox(g, content):
        g.segs(2, 34, [('┌─', S(DIM)), (' TX ', S(RD, b=True))]); g.text(115, 34, '─┐', S(DIM))
        g.segs(4, 35, content)
        g.text(2, 36, '└─', S(DIM)); g.text(115, 36, '─┘', S(DIM))

    # start
    frame(a, '0%', 0, '$0.00', [('ENTER', 'TRANSMIT'), ('/', 'COMMANDS'), ('CTRL+R', 'RECALL'), ('?', 'KEYS')])
    for r, line in enumerate(ANSI_SHADOW):
        dx = 2 if r == 2 else 0
        for col, ch in enumerate(line):
            if ch != ' ':
                a.put(10 + dx + col, 6 + r, ch, S(YE) if ch == '█' else S(DCY))
    a.text(7, 8, '▓▒', S(RD)); a.text(29, 9, '░', S(RD))
    rows = [('IDENT', [('h7 v0.1.0', S(WH))]), ('NODE', [(DIR, S(WH))]), ('CORE', [('opus 5.5', S(CY))]),
            ('CONTEXT', [('0%', S(CY))]), ('STATUS', [('AWAITING INPUT', S(YE, b=True)), ('_', S(YE))])]
    for i, (k, v) in enumerate(rows):
        a.segs(36, 6 + i, [('> ', S(RD)), ((k + ' ').ljust(14, '.'), S(DIM)), (' ', None)] + v)
    a.segs(10, 15, [('◆ ', S(CY)), ('MEMORY LOG', S(CY, b=True))]); a.hline(23, 15, 37, '─', S(DIM))
    for i, (t, w) in enumerate(RECENT):
        leader(a, 10, 17 + i, 50, [('0x%02X  ' % (i + 1), S(RD)), (t, S(WH))], [(w, S(CY))], '·', S(DIM))
    a.segs(68, 15, [('◆ ', S(CY)), ('INPUT PROTOCOLS', S(CY, b=True))]); a.hline(86, 15, 24, '─', S(DIM))
    for i, (k, v) in enumerate(STARTS):
        a.segs(68, 17 + i, [(k.upper().ljust(10), S(YE)), (v, S(WH))])
    inputbox(a, [('►► ', S(RD, b=True)), ('█', S(YE)), (' type a message', S(DIM))])

    # chat
    frame(c, '12%', 12, '$0.04', [('ENTER', 'TRANSMIT'), ('ESC', 'INTERRUPT'), ('TAB', 'COMPLETE'), ('?', 'KEYS')])

    def user(y, t):
        c.segs(2, y, [('►► ', S(RD, b=True)), (t, S(WH, b=True))]); c.rtext(117, y, 'OPERATOR', S(RD))

    def tool(y, i, verb, arg, res):
        leader(c, 5, y, 78, [('0x%02X ' % i, S(DIM)), (verb.ljust(5), S(YE)), (arg, S(WH))], res, '─', S('#2e313a'))

    user(2, U1)
    c.put(2, 4, '◆', S(CY)); c.rtext(117, 4, 'H7', S(CY))
    tool(4, 1, 'READ', 'hello.py', [('OK', S(CY)), (' · 6 lines', S(DIM))])
    tool(5, 2, 'EDIT', 'hello.py', [('OK', S(CY)), (' · +2 -1', S(DIM))])
    for i, (ln, sg, t) in enumerate(DIFF):
        col = CY if sg == '+' else RD
        c.segs(10, 6 + i, [(str(ln) + ' ', S(DIM)), (sg + ' ', S(col)), (t, S(col if sg == '+' else blend(RD, DEF_BG, .8)))])
    tool(9, 3, 'EXEC', 'python hello.py Ada', [('OK', S(CY)), (' · exit 0', S(DIM))])
    c.segs(10, 10, [('→ ', S(DIM)), ('hello, Ada', S(WH))])
    c.segs(5, 12, md(A_PARA, S(WH), S(YE, b=True), S(CY)))
    c.text(5, 14, A_HEAD.upper(), S(YE, b=True))
    c.segs(5, 15, [('◇ ', S(CY))] + md(A_B1, S(WH), S(YE, b=True), S(CY)))
    c.segs(5, 16, [('◇ ', S(CY))] + md(A_B2, S(WH), S(YE, b=True), S(CY)))
    c.text(5, 18, '// python', S(DIM))
    for i, line in enumerate(CODE):
        c.segs(5, 19 + i, [('▌ ', S(DCY))] + hl(line, P))
    user(24, U2)
    c.put(2, 26, '◆', S(CY)); c.rtext(117, 26, 'H7', S(CY))
    tool(26, 4, 'EXEC', 'cargo test', [(SPIN + ' RUNNING', S(YE, b=True))])
    c.segs(10, 27, [(SPIN + ' ', S(YE)), ('PROCESSING', S(YE)), (' · ', S(DIM)), ('12s', S(CY)),
                    (' · esc to interrupt', S(DIM))])
    # menu panel
    mx, my, mw = 4, 28, 60
    c.corners(mx, my, mw, 6, S(DIM))
    c.segs(mx + 2, my, [(' CMD ', S(RD, b=True)), ('// /mo ', S(DIM))])
    c.segs(mx + 2, my + 1, [('► ', S(RD, b=True)), ('/model'.ljust(10), S(YE, b=True)), ('switch the model', S(WH))])
    c.rtext(mx + mw - 3, my + 1, '<h7>', S(CY))
    c.segs(mx + 4, my + 2, [('/mode'.ljust(10), S(WH)), ('switch the permission mode', S(DIM))])
    c.rtext(mx + mw - 3, my + 2, '<h7>', S(DCY))
    for i, (cmd, desc, src) in enumerate(CTX[:2]):
        c.segs(mx + 4, my + 3 + i, [(cmd.ljust(10), S('#3e424d')), (desc, S('#3e424d'))])
        c.rtext(mx + mw - 3, my + 3 + i, '<' + src + '>', S('#3e424d'))
    inputbox(c, [('►► ', S(RD, b=True)), ('/mo', S(YE, b=True)), ('█', S(YE))])


# ---------------------------------------------------------------- 06 teletype
@variant(6, 'Teletype printout',
         'The chat is continuous-feed paper: tractor holes down both edges, a printout header, a `banner`-style logo '
         'made of its own letters, and a tear line above the keyboard. Two-colour ribbon: you type in red, h7 prints in '
         'cream; timestamps in the margin, struck-through removals, ASCII-only boxes. No painted cells.')
def v06(a, c):
    PAPER, RED, FAINT, HOLE, EDGE = '#e6dcc4', '#e0524a', '#7a7262', '#3d3a34', '#2a2824'
    p, pb, f, r = S(PAPER), S(PAPER, b=True), S(FAINT), S(RED)
    P = {'b': p, 'kw': pb, 's': S(PAPER, i=True), 'n': p, 'f': p, 'p': f}

    def paper(g):
        for y in range(H):
            if y % 2 == 0:
                g.put(1, y, '○', S(HOLE)); g.put(118, y, '○', S(HOLE))
            g.put(3, y, '│', S(EDGE)); g.put(116, y, '│', S(EDGE))

    def tear(g, y):
        g.text(6, y, ('- ' * 54)[:108], f)

    # start
    paper(a)
    a.text(6, 1, 'h7 teletype', f); a.center(1, DIR, f); a.rtext(114, 1, 'page 000', f)
    a.text(6, 2, '=' * 108, S(EDGE))
    a.pix(49, 5, H_PIX, 'hh', lambda rr, cc: pb)
    a.pix(61, 5, S_PIX, '77', lambda rr, cc: pb)
    a.center(13, 'v0.1.0  ·  opus 5.5', f)
    a.center(14, DIR, p)
    a.text(26, 18, 'to start', S(PAPER, u=True))
    for i, (k, v) in enumerate(STARTS):
        a.segs(26, 20 + i, [(k.ljust(9), r), (v, p)])
    a.text(62, 18, 'recent chats', S(PAPER, u=True))
    for i, (t, w) in enumerate(RECENT):
        leader(a, 62, 20 + i, 34, [(t, p)], [(w, f)], '.', S(EDGE))
    tear(a, 36)
    a.segs(6, 37, [('> ', r), ('_', r)])
    a.text(6, 39, 'opus 5.5   0% context   $0.00   default', f)
    a.rtext(114, 39, 'ribbon: red is you', f)

    # chat
    paper(c)
    c.segs(6, 1, [('h7', pb), ('  ·  make hello.py take a name', f)]); c.rtext(114, 1, 'page 001', f)
    c.text(6, 2, '=' * 108, S(EDGE))
    X = 13

    def stamp(y, t):
        c.text(6, y, t, f)

    def tool(y, verb, arg, res):
        leader(c, X, y, 60, [('-- ', f), (verb + ' ', p), (arg, p)], res, '.', S(EDGE))

    stamp(3, '14:02'); c.text(X, 3, '> ' + U1, r)
    stamp(5, '14:02'); tool(5, 'read', 'hello.py', [('6 lines', f)])
    tool(6, 'edit', 'hello.py', [('+2 -1', f)])
    for i, (ln, sg, t) in enumerate(DIFF):
        c.segs(X + 3, 7 + i, [(str(ln) + ' ', f), (sg + ' ', p if sg == '+' else f),
                              (t, p if sg == '+' else S(FAINT, s=True))])
    tool(10, 'run', 'python hello.py Ada', [('exit 0', f)])
    c.text(X + 3, 11, 'hello, Ada', S(PAPER, i=True))
    c.segs(X, 13, md(A_PARA, p, pb, p, f))
    c.text(X, 15, A_HEAD, S(PAPER, b=True, u=True))
    c.segs(X, 16, [('* ', f)] + md(A_B1, p, pb, p, f))
    c.segs(X, 17, [('* ', f)] + md(A_B2, p, pb, p, f))
    c.box(X, 19, 70, 6, 'ascii', f); c.text(X + 2, 19, ' python ', f)
    for i, line in enumerate(CODE):
        c.segs(X + 2, 20 + i, hl(line, P))
    stamp(26, '14:03'); c.text(X, 26, '> ' + U2, r)
    stamp(28, '14:03'); tool(28, 'run', 'cargo test', [(SPIN + ' running', p)])
    c.segs(X + 3, 29, [('working  ', f), ('12s', p), ('  ·  esc to interrupt', f)])
    c.box(7, 31, 62, 5, 'ascii', f); c.text(9, 31, ' commands ', p)
    c.segs(9, 32, [('> ', r), ('/model'.ljust(10), r), ('switch the model', r)]); c.rtext(67, 32, 'h7', r)
    c.segs(11, 33, [('/mo', pb), ('de'.ljust(7), p), ('switch the permission mode', p)]); c.rtext(67, 33, 'h7', f)
    c.segs(11, 34, [('/memory'.ljust(10), S(EDGE, b=False)._replace(fg='#4e493f')), ('edit the memory files', S('#4e493f'))])
    c.rtext(67, 34, 'claude', S('#4e493f'))
    tear(c, 36)
    c.segs(6, 37, [('> ', r), ('/mo', r), ('_', r)])
    c.text(6, 39, 'opus 5.5   12% context   $0.04   default', f)
    c.rtext(114, 39, 'esc to interrupt', f)


# ---------------------------------------------------------------- 07 Norton Commander
@variant(7, 'Norton Commander',
         'A two-panel file-manager layout: left panel lists chats (current one under the bar) with an info section '
         'for model, context, cost and mode; right panel is the chat. The DOS command line is the input and the '
         'F-key bar sits under it. Paints the panel title, chat cursor bar, menu selection and F-key labels.')
def v07(a, c):
    CY, DCY, YE, WH, GR, BLK, DG = '#55ffff', '#00aaaa', '#ffff55', '#ffffff', '#aaaaaa', '#000000', '#555555'
    FR = S(CY)
    BAR = S(BLK, bg=DCY)
    P = {'b': S(GR), 'kw': S(WH, b=True), 's': S(YE), 'n': S(CY), 'f': S(CY), 'p': S(DG)}
    PROMPT = DIR + '>'

    def fkeys(g):
        labels = ['Help', 'Recent', 'Files', 'Diff', 'Model', 'Mode', 'Find', 'Clear', 'Menu', 'Quit']
        for i, lab in enumerate(labels):
            g.text(i * 12, 39, str(i + 1).rjust(2), S(WH))
            g.text(i * 12 + 2, 39, lab.ljust(10), BAR)

    def left(g, rows, cur, ctx, cost, files):
        g.box(0, 0, 38, 38, 'double', FR)
        g.center(0, ' Chats ', S(CY), 0, 38)
        g.text(2, 1, 'Name', S(YE)); g.text(28, 1, 'When', S(YE))
        g.vline(26, 1, 25, '│', FR)
        for i, (t, w) in enumerate(rows):
            st = BAR if i == cur else S(WH)
            if i == cur:
                g.fill(1, 2 + i, 36, 1, ' ', BAR); g.put(26, 2 + i, '│', BAR)
            g.text(2, 2 + i, t if len(t) <= 24 else t[:23] + '…', st); g.text(28, 2 + i, w, st if i == cur else S(GR))
        g.text(0, 26, '╠' + '═' * 36 + '╣', FR)
        info = [('model', 'opus 5.5'), ('context', ctx), ('cost', cost), ('mode', 'default')]
        for i, (k, v) in enumerate(info):
            g.segs(2, 27 + i, [(k.ljust(9), S(GR)), (v, S(WH))])
        g.text(0, 31, '╠' + '═' * 36 + '╣', FR)
        for i, fl in enumerate(files):
            g.segs(2, 32 + i, fl)

    def right(g, title, active):
        g.box(38, 0, 82, 38, 'double', FR)
        t = ' ' + title + ' '
        x = 38 + (82 - len(t)) // 2
        g.text(x, 0, t, BAR if active else S(CY))

    # start
    left(a, RECENT, 0, '0%', '$0.00', [[('h7-test', S(WH))], [('~\\Documents\\workspaces', S(DG))]])
    right(a, 'h7-test', True)
    a.art(38 + (82 - 15) // 2, 4, BIG, lambda ch, r, col: S(CY))
    a.center(11, 'h7 v0.1.0', S(WH, b=True), 38, 82)
    a.center(12, 'opus 5.5', S(GR), 38, 82)
    a.center(13, DIR, S(DG), 38, 82)
    a.segs(58, 17, [('Key'.ljust(12), S(YE)), ('Action', S(YE))]); a.hline(58, 18, 42, '─', S(DG))
    for i, (k, v) in enumerate(STARTS):
        a.segs(58, 19 + i, [(k.ljust(12), S(WH)), (v, S(GR))])
    a.center(25, 'enter opens the chat under the bar', S(DG), 38, 82)
    a.segs(0, 38, [(PROMPT, S(GR)), ('_', S(WH))])
    fkeys(a)

    # chat
    rows = [('make hello.py take a name', 'now')] + RECENT[:3]
    left(c, rows, 0, '12% ' + '█' + '░' * 9, '$0.04',
         [[('hello.py', S(WH)), ('          ', None), ('+2', S('#55ff55')), (' -1', S('#ff5555'))]])
    right(c, 'make hello.py take a name', True)
    YOU, AG = S(YE, b=True), S(CY, b=True)
    X = 46

    def tool(y, verb, arg, res):
        leader(c, X, y, 66, [('▸ ', S(DCY)), (verb.ljust(5), S(CY)), (arg, S(WH))], res, ' ', None)

    c.text(40, 2, 'you', YOU); c.text(X, 2, U1, S(WH, b=True))
    c.text(40, 4, 'h7', AG)
    tool(4, 'read', 'hello.py', [('6 lines', S(GR))])
    tool(5, 'edit', 'hello.py', [('+2', S('#55ff55')), (' -1', S('#ff5555'))])
    for i, (ln, sg, t) in enumerate(DIFF):
        col = '#55ff55' if sg == '+' else '#ff5555'
        c.segs(X + 2, 6 + i, [(str(ln) + ' ', S(DG)), (sg + ' ' + t, S(col))])
    tool(9, 'run', 'python hello.py Ada', [('exit 0', S(GR))])
    c.text(X + 2, 10, 'hello, Ada', S(GR))
    c.segs(X, 12, md(A_PARA, S(GR), S(WH, b=True), S(YE)))
    c.text(X, 14, A_HEAD, S(YE, b=True))
    c.segs(X, 15, [('• ', S(CY))] + md(A_B1, S(GR), S(WH, b=True), S(YE)))
    c.segs(X, 16, [('• ', S(CY))] + md(A_B2, S(GR), S(WH, b=True), S(YE)))
    c.box(X, 18, 66, 6, 'single', S(DG)); c.text(X + 2, 18, ' python ', S(GR))
    for i, line in enumerate(CODE):
        c.segs(X + 2, 19 + i, hl(line, P))
    c.text(40, 25, 'you', YOU); c.text(X, 25, U2, S(WH, b=True))
    c.text(40, 27, 'h7', AG)
    tool(27, 'run', 'cargo test', [(SPIN + ' running', S(YE))])
    c.segs(X + 2, 28, [('working ', S(GR)), ('12s', S(WH)), ('  ·  esc to interrupt', S(DG))])
    mx, my, mw, mh = 46, 31, 60, 6
    c.fill(mx, my, mw, mh, ' ', None)
    c.box(mx, my, mw, mh, 'double', S(WH))
    c.center(my, ' Commands ', S(WH, b=True), mx, mw)
    c.fill(mx + 1, my + 1, mw - 2, 1, ' ', BAR)
    c.segs(mx + 2, my + 1, [('/model'.ljust(10), S(BLK, bg=DCY, b=True)), ('switch the model', BAR)])
    c.rtext(mx + mw - 2, my + 1, 'h7', BAR)
    c.segs(mx + 2, my + 2, [('/mo', S(YE, b=True)), ('de'.ljust(7), S(WH)), ('switch the permission mode', S(GR))])
    c.rtext(mx + mw - 2, my + 2, 'h7', S(GR))
    for i, (cmd, desc, src) in enumerate(CTX[:2]):
        c.segs(mx + 2, my + 3 + i, [(cmd.ljust(10), S(DG)), (desc, S(DG))]); c.rtext(mx + mw - 2, my + 3 + i, src, S(DG))
    c.segs(0, 38, [(PROMPT, S(GR)), ('/mo', S(WH, b=True)), ('_', S(WH))])
    fkeys(c)


# ---------------------------------------------------------------- 08 arcade
@variant(8, 'Arcade cabinet',
         'Attract-mode arcade: score header (context, cost, model, mode) across the top, a chunky shadowed logo, '
         '"type a message to start" as the insert-coin prompt and recent chats as a coloured high-score table. In chat '
         'you are a red 1P chip, h7 a yellow H7 chip; the working line has a TIME counter. Paints the two small chips.')
def v08(a, c):
    RD, YE, WH, CY, PK, GN, BL, DG = '#ff3b3b', '#ffe14d', '#ffffff', '#3de8ff', '#ff7ad9', '#4dff88', '#4d6bff', '#555566'
    P = {'b': S(WH), 'kw': S(PK, b=True), 's': S(YE), 'n': S(CY), 'f': S(CY), 'p': S(DG)}
    P1, AI = S(WH, bg=RD, b=True), S('#0c0c0c', bg=YE, b=True)

    def score(g, ctx, cost):
        for cx, lab, val in ((15, 'CONTEXT', ctx), (45, 'COST', cost), (75, 'MODEL', 'opus 5.5'), (105, 'MODE', 'default')):
            g.center(0, lab, S(RD, b=True), cx - 10, 20)
            g.center(1, val, S(WH, b=True), cx - 10, 20)

    # start
    score(a, '0%', '$0.00')
    a.pix(51, 6, PIX, '██', lambda r, col: S('#9a1f1f'))
    a.pix(49, 5, PIX, '██', lambda r, col: S(YE))
    a.csegs(13, [('v0.1.0', S(CY)), ('     ', None), (DIR, S(CY))])
    a.center(15, 'TYPE A MESSAGE TO START', S(YE, b=True))
    a.segs(30, 18, [('RANK'.ljust(8), S(WH)), ('CHAT', S(WH))]); a.rtext(90, 18, 'TIME', S(WH))
    ranks = ['1ST', '2ND', '3RD', '4TH']
    for i, ((t, w), col) in enumerate(zip(RECENT, [RD, PK, CY, YE])):
        leader(a, 30, 20 + i * 2, 60, [(ranks[i].ljust(8), S(col, b=True)), (t, S(col))], [(w, S(col))], '·', S(DG))
    a.csegs(30, [('CTRL+R', S(YE, b=True)), (' RECENT', S(WH)), ('      /', S(YE, b=True)), (' COMMANDS', S(WH)),
                 ('      ?', S(YE, b=True)), (' SHORTCUTS', S(WH))])
    a.hline(0, 37, W, '═', S(BL))
    a.segs(1, 38, [(' 1P ', P1), (' ► ', S(YE, b=True)), ('█', S(WH))])
    a.rtext(119, 39, 'CREDIT 01', S(DG))

    # chat
    score(c, '12%', '$0.04')
    c.hline(0, 2, W, '═', S(BL))
    X = 6

    def tool(y, verb, arg, res):
        leader(c, X, y, 66, [(verb.ljust(5), S(CY, b=True)), (arg, S(WH))], res, '·', S(DG))

    c.text(1, 4, ' 1P ', P1); c.text(X, 4, U1, S(WH, b=True))
    c.text(1, 6, ' H7 ', AI)
    tool(6, 'READ', 'hello.py', [('6 lines', S(YE))])
    tool(7, 'EDIT', 'hello.py', [('+2', S(GN, b=True)), (' -1', S(RD, b=True))])
    for i, (ln, sg, t) in enumerate(DIFF):
        col = GN if sg == '+' else RD
        c.segs(X + 4, 8 + i, [(str(ln) + ' ', S(DG)), (sg + ' ' + t, S(col))])
    tool(11, 'RUN', 'python hello.py Ada', [('exit 0', S(YE))])
    c.text(X + 4, 12, 'hello, Ada', S(WH))
    c.segs(X, 14, md(A_PARA, S('#d0d0d8'), S(YE, b=True), S(CY)))
    c.text(X, 16, A_HEAD.upper(), S(YE, b=True))
    c.segs(X, 17, [('• ', S(RD))] + md(A_B1, S('#d0d0d8'), S(YE, b=True), S(CY)))
    c.segs(X, 18, [('• ', S(RD))] + md(A_B2, S('#d0d0d8'), S(YE, b=True), S(CY)))
    c.box(X, 20, 66, 6, 'double', S(BL)); c.text(X + 2, 20, ' PYTHON ', S(CY, b=True))
    for i, line in enumerate(CODE):
        c.segs(X + 2, 21 + i, hl(line, P))
    c.text(1, 27, ' 1P ', P1); c.text(X, 27, U2, S(WH, b=True))
    c.text(1, 29, ' H7 ', AI)
    tool(29, 'RUN', 'cargo test', [(SPIN + ' running', S(YE, b=True))])
    c.segs(X + 4, 30, [(SPIN + ' ', S(YE)), ('WORKING   ', S(YE, b=True)), ('TIME ', S(RD, b=True)), ('12', S(WH, b=True)),
                       ('    esc to interrupt', S(DG))])
    mx, my, mw = 7, 32, 60
    c.box(mx, my, mw, 5, 'double', S(BL)); c.text(mx + 2, my, ' SELECT ', S(YE, b=True))
    c.segs(mx + 2, my + 1, [('► ', S(YE, b=True)), ('/model'.ljust(10), S(YE, b=True)), ('switch the model', S(WH))])
    c.rtext(mx + mw - 2, my + 1, 'h7', S(CY))
    c.segs(mx + 4, my + 2, [('/mo', S(YE)), ('de'.ljust(7), S(WH)), ('switch the permission mode', S('#a0a0b0'))])
    c.rtext(mx + mw - 2, my + 2, 'h7', S(CY))
    c.segs(mx + 4, my + 3, [('/memory'.ljust(10), S(DG)), ('edit the memory files', S(DG))])
    c.rtext(mx + mw - 2, my + 3, 'claude', S(DG))
    c.hline(0, 37, W, '═', S(BL))
    c.segs(1, 38, [(' 1P ', P1), (' ► ', S(YE, b=True)), ('/mo', S(WH, b=True)), ('█', S(WH))])
    c.text(1, 39, 'ESC INTERRUPT   TAB COMPLETE   ENTER SEND', S(DG))
    c.rtext(119, 39, 'CREDIT 01', S(DG))


# ---------------------------------------------------------------- 09 IRC
@variant(9, 'IRC client',
         'irssi-style: a topic bar, every line has a timestamp and a right-aligned nick column against a vertical rule, '
         'tool calls are /me actions ("* h7 reads hello.py"), and the status bar sits right above the input like a real '
         'IRC client. Teal accent. Paints the topic bar, the status bar and the menu selection.')
def v09(a, c):
    TEAL, DT, WH, GR, DG, YE = '#2ec4b6', '#1b7a72', '#e6e6e6', '#9a9a9a', '#5a5a5a', '#e9c46a'
    TOP = '#10282c'
    P = {'b': S(WH), 'kw': S(TEAL, b=True), 's': S(YE), 'n': S(TEAL), 'f': S(TEAL), 'p': S(GR)}

    def chrome(g, topic, ctx, cost, extra):
        g.fill(0, 0, W, 1, ' ', S(WH, bg=TOP))
        g.segs(1, 0, topic)
        g.vline(14, 1, 37, '│', S('#2a2a2a'))
        g.fill(0, 38, W, 1, ' ', S(WH, bg=TOP))
        items = [('14:03', S(WH, bg=TOP)), ('you(+default)', S(WH, bg=TOP)), ('1:h7-test', S(TEAL, bg=TOP, b=True)),
                 ('opus 5.5', S(WH, bg=TOP)), ('ctx ' + ctx, S(WH, bg=TOP)), (cost, S(WH, bg=TOP))] + extra
        x = 0
        for t, s in items:
            x = g.segs(x, 38, [('[', S(TEAL, bg=TOP)), (t, s), (']', S(TEAL, bg=TOP)), (' ', S(WH, bg=TOP))])

    def line(g, y, t, nick, ns, body):
        if t:
            g.text(0, y, t, S(DG))
        g.rtext(13, y, nick, ns)
        g.segs(16, y, body)

    # start
    chrome(a, [('h7 v0.1.0', S(TEAL, bg=TOP, b=True)), (' │ ', S(DG, bg=TOP)), (DIR, S(WH, bg=TOP)),
               (' │ ', S(DG, bg=TOP)), ('opus 5.5', S(WH, bg=TOP))], '0%', '$0.00', [])
    a.art(18, 2, BIG, lambda ch, r, col: S(TEAL))
    N = S(DT)
    line(a, 9, '14:01', '-!-', N, [('h7', S(TEAL, b=True)), (' v0.1.0', S(WH)), ('  coding agent shell', S(GR))])
    line(a, 10, '14:01', '-!-', N, [('folder ', S(GR)), (DIR, S(WH))])
    line(a, 11, '14:01', '-!-', N, [('model  ', S(GR)), ('opus 5.5', S(WH))])
    line(a, 13, '14:01', '-!-', N, [('type a message', S(WH)), (' to start  ·  ', S(GR)), ('ctrl+r', S(TEAL)),
                                    (' recent chats  ·  ', S(GR)), ('/', S(TEAL)), (' commands  ·  ', S(GR)),
                                    ('?', S(TEAL)), (' shortcuts', S(GR))])
    line(a, 15, '14:01', '-!-', N, [('recent chats', S(WH, b=True))])
    for i, (t, w) in enumerate(RECENT):
        a.text(16, 16 + i, '  ' + t, S(WH)); a.rtext(56, 16 + i, w, S(GR))
        a.text(19 + len(t), 16 + i, '.' * (56 - len(w) - 20 - len(t)), S('#333333'))
    a.segs(0, 39, [('[h7-test] ', S(TEAL)), ('█', S(GR))])

    # chat
    chrome(c, [('#h7-test', S(TEAL, bg=TOP, b=True)), (' │ ', S(DG, bg=TOP)), ('make hello.py take a name', S(WH, bg=TOP))],
           '12%', '$0.04', [('h7 is working ' + SPIN, S(YE, bg=TOP))])
    YOU, AG, ACT = S(YE, b=True), S(TEAL, b=True), S(DT)
    line(c, 2, '14:02', 'you', YOU, [(U1, S(WH))])
    line(c, 3, '14:02', '*', ACT, [('h7 ', AG), ('reads ', S(GR, i=True)), ('hello.py', S(WH)), ('  (6 lines)', S(DG))])
    line(c, 4, '', '*', ACT, [('h7 ', AG), ('edits ', S(GR, i=True)), ('hello.py', S(WH)), ('  (', S(DG)),
                              ('+2', S('#7ddc8a')), (' -1', S('#e06c75')), (')', S(DG))])
    for i, (ln, sg, t) in enumerate(DIFF):
        col = '#7ddc8a' if sg == '+' else '#e06c75'
        c.segs(19, 5 + i, [(str(ln) + ' ', S(DG)), (sg + ' ' + t, S(col))])
    line(c, 8, '', '*', ACT, [('h7 ', AG), ('runs ', S(GR, i=True)), ('python hello.py Ada', S(WH))])
    c.segs(19, 9, [('hello, Ada', S(GR))])
    line(c, 11, '14:02', 'h7', AG, md(A_PARA, S(WH), S(WH, b=True), S(TEAL)))
    c.text(16, 13, A_HEAD, S(WH, b=True, u=True))
    c.segs(16, 14, [('• ', S(TEAL))] + md(A_B1, S(WH), S(WH, b=True), S(TEAL)))
    c.segs(16, 15, [('• ', S(TEAL))] + md(A_B2, S(WH), S(WH, b=True), S(TEAL)))
    for i, l in enumerate(CODE):
        c.segs(16, 17 + i, [('▌ ', S(DT))] + hl(l, P))
    line(c, 22, '14:03', 'you', YOU, [(U2, S(WH))])
    line(c, 23, '14:03', '*', ACT, [('h7 ', AG), ('runs ', S(GR, i=True)), ('cargo test ', S(WH)), (SPIN, S(YE))])
    c.segs(19, 24, [('working ', S(GR)), ('12s', S(WH)), ('  ·  esc to interrupt', S(DG))])
    mx, my, mw = 9, 32, 62
    c.fill(mx, my, mw, 6, ' ', None)
    c.box(mx, my, mw, 6, 'single', S(DT)); c.text(mx + 2, my, ' /mo ', S(TEAL))
    SEL = S(WH, bg='#14403c')
    c.fill(mx + 1, my + 1, mw - 2, 1, ' ', SEL)
    c.segs(mx + 2, my + 1, [('/model'.ljust(10), S(TEAL, bg='#14403c', b=True)), ('switch the model', SEL)])
    c.rtext(mx + mw - 2, my + 1, 'h7', S(GR, bg='#14403c'))
    c.segs(mx + 2, my + 2, [('/mo', S(TEAL)), ('de'.ljust(7), S(WH)), ('switch the permission mode', S(GR))])
    c.rtext(mx + mw - 2, my + 2, 'h7', S(DG))
    for i, (cmd, desc, src) in enumerate(CTX[:2]):
        c.segs(mx + 2, my + 3 + i, [(cmd.ljust(10), S('#444444')), (desc, S('#444444'))])
        c.rtext(mx + mw - 2, my + 3 + i, src, S('#444444'))
    c.segs(0, 39, [('[h7-test] ', S(TEAL)), ('/mo', S(WH)), ('█', S(GR))])


# ---------------------------------------------------------------- 10 C64
@variant(10, 'Commodore 64',
         'The C64 boot screen in lavender on black: the header line carries the status, the start screen "loads" the '
         'recent chats as a disk directory (with "88% context free." as BLOCKS FREE) and lists ways to start as BASIC '
         'REM lines. Your messages are reverse-video like RVS ON typing. Paints only your message rows and the menu selection.')
def v10(a, c):
    LB, BR, DB, YE, LG, LR, CY, GY = '#a49dff', '#d6d1ff', '#5f53c9', '#eeee77', '#aaff66', '#ff7777', '#aaffee', '#8a8a8a'
    RV = S('#2a1f73', bg=LB, b=True)
    P = {'b': S(LB), 'kw': S(CY), 's': S(YE), 'n': S(LG), 'f': S(LG), 'p': S(DB)}
    X = 2

    # start
    a.center(1, '**** h7 agent v0.1.0 ****', S(LB))
    a.center(3, 'opus 5.5 system   ' + DIR, S(LB))
    a.text(X, 5, 'ready.', S(LB))
    a.text(X, 6, 'load"$",8', S(BR))
    a.text(X, 8, 'searching for $', S(LB))
    a.text(X, 9, 'loading', S(LB))
    a.text(X, 10, 'ready.', S(LB))
    a.text(X, 11, 'list', S(BR))
    a.segs(X, 13, [('0 ', S(LB)), ('"h7-test                  " v0.1', RV)])
    for i, (t, w) in enumerate(RECENT):
        a.segs(X, 14 + i, [(w.ljust(10), S(LB)), (('"' + t + '"').ljust(27), S(BR)), ('chat', S(LB))])
    a.text(X, 18, '100% context free.', S(LB))
    a.text(X, 19, 'ready.', S(LB))
    a.text(X, 20, 'list 10-40', S(BR))
    rem = [('10', 'type a message to start'), ('20', 'ctrl+r for recent chats'), ('30', '/      for commands'),
           ('40', '?      for shortcuts')]
    for i, (n, t) in enumerate(rem):
        a.segs(X, 22 + i, [(n + ' rem ', S(DB)), (t, S(LB))])
    a.text(X, 27, 'ready.', S(LB))
    a.text(X, 28, '█', S(LB))
    a.rtext(118, 39, 'opus 5.5  ·  0% context  ·  $0.00  ·  default', S(DB))

    # chat
    c.center(0, '**** h7 v0.1.0 ****  opus 5.5  ·  12% context  ·  $0.04  ·  default  ****', S(LB))

    def user(y, t):
        c.text(X, y - 1, 'ready.', S(DB))
        c.text(X, y, ' ' + t + ' ', RV)

    def tool(y, verb, arg, res):
        c.segs(X, y, [(verb.ljust(6), S(CY)), (('"' + arg + '"').ljust(30), S(BR))] + res)

    user(3, U1)
    tool(5, 'read', 'hello.py', [('6 lines', S(LB))])
    tool(6, 'edit', 'hello.py', [('+2', S(LG)), (' -1', S(LR))])
    for i, (ln, sg, t) in enumerate(DIFF):
        col = LG if sg == '+' else LR
        c.segs(X + 6, 7 + i, [(str(ln) + ' ', S(DB)), (sg + ' ' + t, S(col))])
    tool(10, 'run', 'python hello.py Ada', [('ok', S(LB))])
    c.text(X + 6, 11, 'hello, Ada', S(BR))
    c.segs(X, 13, md(A_PARA, S(LB), S(BR, b=True), S(YE)))
    c.text(X, 15, A_HEAD, S(YE, b=True))
    c.segs(X, 16, [('● ', S(DB))] + md(A_B1, S(LB), S(BR, b=True), S(YE)))
    c.segs(X, 17, [('● ', S(DB))] + md(A_B2, S(LB), S(BR, b=True), S(YE)))
    c.box(X, 19, 70, 6, 'round', S(DB)); c.text(X + 2, 19, ' python ', S(LB))
    for i, line in enumerate(CODE):
        c.segs(X + 2, 20 + i, hl(line, P))
    user(27, U2)
    tool(29, 'run', 'cargo test', [(SPIN + ' running', S(YE))])
    c.segs(X + 6, 30, [('working ', S(LB)), ('12s', S(BR)), ('  ·  esc (run/stop) to interrupt', S(DB))])
    mx, my, mw = X, 32, 60
    c.box(mx, my, mw, 4, 'round', S(LB))
    c.text(mx + 2, my, ' commands ', S(BR))
    c.fill(mx + 1, my + 1, mw - 2, 1, ' ', RV)
    c.segs(mx + 2, my + 1, [('/model'.ljust(10), RV), ('switch the model', S('#2a1f73', bg=LB))])
    c.rtext(mx + mw - 2, my + 1, 'h7', S('#2a1f73', bg=LB))
    c.segs(mx + 2, my + 2, [('/mo', S(BR, b=True)), ('de'.ljust(7), S(LB)), ('switch the permission mode', S(LB))])
    c.rtext(mx + mw - 2, my + 2, 'h7', S(DB))
    c.text(X, 37, 'ready.', S(DB))
    c.segs(X, 38, [('/mo', S(BR)), ('█', S(LB))])
    c.rtext(118, 39, 'ctrl+r recent  ·  ? shortcuts', S(DB))


# ---------------------------------------------------------------- 11 ISPF
@variant(11, 'ISPF / 3270 mainframe',
         'IBM ISPF panels: the start screen is a Primary Option Menu, the chat is an editor dataset with "Top of Data" '
         'and a label column (=YOU=> yellow, =H7==> green, =TOOL> pink, real diff line numbers), dot-leader field '
         'labels for status and the Command ===> line pinned at the bottom with PF keys. No painted cells.')
def v11(a, c):
    GN, TQ, BL, WH, YE, RD, PK = '#33dd55', '#40e0d0', '#7890ff', '#ffffff', '#ffff55', '#ff4040', '#ff80c0'
    P = {'b': S(GN), 'kw': S(WH, b=True), 's': S(YE), 'n': S(TQ), 'f': S(TQ), 'p': S(GN)}

    def pf(g, keys):
        x = 1
        for k, v in keys:
            x = g.segs(x, 39, [(k + '=', S(BL)), (v, S(BL)), ('   ', None)])

    def cmdline(g, label, val):
        g.segs(1, 38, [(label + ' ===> ', S(WH)), (val, S(TQ, u=True)), (' ' * (88 - len(val)), S(TQ, u=True))])
        g.segs(102, 38, [('Scroll ===> ', S(WH)), ('PAGE', S(TQ, u=True))])

    # start
    a.segs(1, 0, [('Menu', S(WH)), ('  Chat', S(WH)), ('  Model', S(WH)), ('  Options', S(WH)), ('  Help', S(WH))])
    a.hline(0, 1, W, '─', S(BL))
    a.center(2, 'h7 Primary Option Menu', S(WH, b=True))
    a.art(108, 2, halfblock(PIX), lambda ch, r, col: S(TQ))
    opts = [('0', 'Message', 'type', 'type a message to start'), ('1', 'Recent', 'ctrl+r', 'recent chats'),
            ('2', 'Commands', '/', 'command table'), ('3', 'Shortcuts', '?', 'keys and their actions')]
    for i, (n, nm, k, d) in enumerate(opts):
        a.segs(3, 5 + i, [(n.ljust(3), S(WH)), (nm.ljust(12), S(TQ)), (k.ljust(9), S(YE)), (d, S(GN))])
    info = [('Version', VER), ('Model', MODEL), ('Context', '0%'), ('Cost', '$0.00'), ('Mode', 'default'), ('Folder', DIR)]
    for i, (k, v) in enumerate(info):
        a.segs(72, 5 + i, [((k + ' ').ljust(10, '.'), S(GN)), (': ', S(GN)), (v, S(TQ))])
    a.text(3, 13, 'Recent chats', S(WH, b=True)); a.hline(16, 13, 101, '─', S(BL))
    a.segs(3, 15, [('Sel'.ljust(6), S(TQ)), ('Name'.ljust(34), S(TQ)), ('Last used', S(TQ))])
    for i, (t, w) in enumerate(RECENT):
        a.segs(3, 16 + i, [('_', S(TQ, u=True)), ('     ', None), (t.ljust(34), S(GN)), (w, S(GN))])
    a.text(3, 21, 'Enter S beside a chat to resume it, or a number above.', S(BL))
    cmdline(a, 'Option', '')
    pf(a, [('F1', 'Help'), ('F3', 'Exit'), ('F7', 'Up'), ('F8', 'Down'), ('^R', 'Recent'), ('/', 'Commands'), ('?', 'Keys')])

    # chat
    a2 = c
    a2.segs(1, 0, [('H7 CHAT', S(WH, b=True)), ('  ', None), ('make hello.py take a name', S(TQ))])
    a2.hline(37, 0, 60, '─', S(BL))
    a2.rtext(119, 0, 'Row 00001 of 00029', S(WH))
    st = [('Model', 'opus 5.5'), ('Context', '12%'), ('Cost', '$0.04'), ('Mode', 'default')]
    x = 1
    for k, v in st:
        x = a2.segs(x, 1, [((k + ' ').ljust(10, '.'), S(GN)), (' ', None), (v, S(TQ)), ('    ', None)])
    a2.segs(0, 2, [('****** ', S(BL)), ('*' * 50 + ' Top of Data ' + '*' * 50, S(BL))])

    def row(y, lab, ls, body):
        a2.text(0, y, lab, ls)
        a2.segs(7, y, body)

    YOU, AG, TL = S(YE, b=True), S(GN, b=True), S(PK)

    def tool(y, verb, arg, res):
        row(y, '=TOOL>', TL, [(verb.ljust(8), S(PK)), (arg.ljust(34), S(TQ))] + res)

    row(3, '=YOU=>', YOU, [(U1, S(WH, b=True))])
    tool(4, 'read', 'hello.py', [('6 lines', S(GN))])
    tool(5, 'edit', 'hello.py', [('+2 -1', S(GN))])
    for i, (ln, sg, t) in enumerate(DIFF):
        col = GN if sg == '+' else RD
        row(6 + i, '%06d' % ln, S(col), [(sg + ' ' + t, S(col if sg == '+' else RD))])
    tool(9, 'run', 'python hello.py Ada', [('RC=0', S(GN))])
    row(10, '=OUT=>', S(BL), [('hello, Ada', S(WH))])
    row(11, '=H7==>', AG, md(A_PARA, S(GN), S(WH, b=True), S(TQ)))
    row(12, '', None, [])
    row(13, '', None, [(A_HEAD, S(WH, b=True, u=True))])
    row(14, '', None, [('- ', S(TQ))] + md(A_B1, S(GN), S(WH, b=True), S(TQ)))
    row(15, '', None, [('- ', S(TQ))] + md(A_B2, S(GN), S(WH, b=True), S(TQ)))
    row(16, '', None, [])
    for i, l in enumerate(CODE):
        row(17 + i, '=CODE>' if i == 0 else '', S(BL), [('  ', None)] + hl(l, P))
    row(22, '=YOU=>', YOU, [(U2, S(WH, b=True))])
    tool(23, 'run', 'cargo test', [(SPIN + ' running', S(YE))])
    row(24, '==MSG>', S(RD), [('h7 is working  ', S(YE)), ('12s', S(WH)), ('  ·  esc to interrupt', S(BL))])
    mx, my, mw = 13, 31, 66
    c.box(mx, my, mw, 6, 'single', S(YE))
    c.center(my, ' Command Table: /mo ', S(WH, b=True), mx, mw)
    c.segs(mx + 2, my + 1, [('S', S(YE, b=True, u=True)), ('  ', None), ('/model'.ljust(10), S(WH, b=True)),
                            ('switch the model', S(GN))])
    c.rtext(mx + mw - 2, my + 1, 'h7', S(TQ))
    c.segs(mx + 2, my + 2, [('_', S(TQ, u=True)), ('  ', None), ('/mode'.ljust(10), S(TQ)), ('switch the permission mode', S(GN))])
    c.rtext(mx + mw - 2, my + 2, 'h7', S(TQ))
    for i, (cmd, desc, src) in enumerate(CTX[:2]):
        c.segs(mx + 5, my + 3 + i, [(cmd.ljust(10), S(BL)), (desc, S(BL))]); c.rtext(mx + mw - 2, my + 3 + i, src, S(BL))
    cmdline(c, 'Command', '/mo')
    pf(c, [('F1', 'Help'), ('F3', 'Exit'), ('F7', 'Up'), ('F8', 'Down'), ('^R', 'Recent'), ('Esc', 'Interrupt'),
           ('?', 'Keys')])


# ---------------------------------------------------------------- 12 synthwave
@variant(12, 'Synthwave sunset',
         'Outrun: the start screen is a striped half-sun over a perspective grid with the name on the horizon. In chat '
         'your messages sit in pink rounded bubbles while h7 writes unboxed on the dark; the working indicator rides the '
         'input box border. Magenta, purple and orange. No painted cells.')
def v12(a, c):
    PK, PU, DPU, OR, YE, CY, WH, GR = '#ff4fd8', '#9d4dff', '#3f2470', '#ff9f43', '#ffd23f', '#4df0ff', '#f2e9ff', '#a49bb8'
    P = {'b': S(WH), 'kw': S(PK, b=True), 's': S(OR), 'n': S(CY), 'f': S(CY), 'p': S(GR)}

    # start: sun
    R = 9
    stripes = ['█', '█', '█', '█', '▀', '█', '▀', '▄', '▀']
    sun_cols = [YE, YE, '#ffbf3a', OR, OR, '#ff7a6b', '#ff5f9a', PK, PK]
    for r in range(R):
        dy = R - r - 0.5
        hw = int(2 * math.sqrt(max(0, R * R - dy * dy)))
        a.text(60 - hw, 1 + r, stripes[r] * (2 * hw), S(sun_cols[r]))
    a.hline(0, 10, W, '─', S(PU))
    a.center(10, ' h7 ', S(PK, b=True))
    for y in range(11, 17):
        d = y - 10
        for k in range(-8, 9):
            x = 60 + round(k * d * 2.2)
            if 0 <= x < W:
                a.put(x, y, '│' if k == 0 else ('/' if k < 0 else '\\'), S(DPU))
    for y in (12, 15):
        for x in range(W):
            if a.c[y][x][0] == ' ':
                a.put(x, y, '─', S(DPU))
    a.csegs(18, [('v0.1.0', S(PK)), ('  ·  ', S(DPU)), ('opus 5.5', S(WH)), ('  ·  ', S(DPU)), (DIR, S(GR))])
    a.text(28, 21, 'start', S(OR, b=True))
    for i, (k, v) in enumerate(STARTS):
        a.segs(28, 23 + i, [(k.ljust(9), S(PK)), (v, S(WH))])
    a.text(62, 21, 'recent', S(OR, b=True))
    for i, (t, w) in enumerate(RECENT):
        leader(a, 62, 23 + i, 34, [(t, S(WH))], [(w, S(GR))], '·', S(DPU))
    a.box(1, 35, 118, 3, 'round', S(PK))
    a.segs(3, 36, [('❯ ', S(PK, b=True)), ('█', S(WH)), (' type a message', S(DPU))])
    a.rsegs(118, 39, [('opus 5.5', S(WH)), (' · ', S(PU)), ('0% context', S(GR)), (' · ', S(PU)), ('$0.00', S(GR)),
                      (' · ', S(PU)), ('default', S(OR))])

    # chat
    c.segs(1, 0, [('h7', S(PK, b=True)), (' ▸ ', S(PU)), ('make hello.py take a name', S(GR))])
    for x in range(W):
        c.put(x, 1, '▀', S(blend(PK, PU, x / W) if x < W // 2 else blend(OR, PK, (x - 60) / 60)))

    def bubble(y, t):
        w = len(t) + 4
        c.text(2, y, '╭─ ', S(PK)); c.text(5, y, 'you ', S(PK, b=True)); c.text(9, y, '─' * (w - 8) + '╮', S(PK))
        c.segs(2, y + 1, [('│ ', S(PK)), (t, S(WH, b=True)), (' │', S(PK))])
        c.text(2, y + 2, '╰' + '─' * (w - 2) + '╯', S(PK))

    def tool(y, verb, arg, res):
        c.segs(4, y, [('◆ ', S(OR)), (verb.ljust(5), S(OR)), (arg, S(WH)), ('   ', None)] + res)

    X = 4
    bubble(2, U1)
    tool(6, 'read', 'hello.py', [('6 lines', S(GR))])
    tool(7, 'edit', 'hello.py', [('+2', S(CY)), (' -1', S(PK))])
    for i, (ln, sg, t) in enumerate(DIFF):
        col = CY if sg == '+' else PK
        c.segs(X + 4, 8 + i, [(str(ln) + ' ', S(DPU)), (sg + ' ' + t, S(col))])
    tool(11, 'run', 'python hello.py Ada', [('→ ', S(DPU)), ('hello, Ada', S(WH))])
    c.segs(X, 13, md(A_PARA, S(GR), S(WH, b=True), S(CY)))
    c.text(X, 15, A_HEAD, S(PK, b=True))
    c.segs(X, 16, [('• ', S(PU))] + md(A_B1, S(GR), S(WH, b=True), S(CY)))
    c.segs(X, 17, [('• ', S(PU))] + md(A_B2, S(GR), S(WH, b=True), S(CY)))
    for i, line in enumerate(CODE):
        c.segs(X, 19 + i, [('▌ ', S(blend(PK, PU, 1 - i / 3)))] + hl(line, P))
    bubble(24, U2)
    tool(28, 'run', 'cargo test', [(SPIN + ' running', S(OR))])
    mx, my, mw = 3, 30, 60
    c.box(mx, my, mw, 5, 'round', S(PU))
    c.segs(mx + 2, my + 1, [('❯ ', S(PK, b=True)), ('/model'.ljust(10), S(PK, b=True)), ('switch the model', S(WH))])
    c.rtext(mx + mw - 2, my + 1, 'h7', S(PU))
    c.segs(mx + 4, my + 2, [('/mo', S(PK)), ('de'.ljust(7), S(WH)), ('switch the permission mode', S(GR))])
    c.rtext(mx + mw - 2, my + 2, 'h7', S(PU))
    c.segs(mx + 4, my + 3, [('/memory'.ljust(10), S(DPU)), ('edit the memory files', S(DPU))])
    c.rtext(mx + mw - 2, my + 3, 'claude', S(DPU))
    c.box(1, 35, 118, 3, 'round', S(PK))
    c.segs(3, 35, [(' ' + SPIN + ' ', S(OR)), ('working ', S(WH)), ('12s', S(OR)), ('  ·  esc to interrupt ', S(GR))])
    c.segs(3, 36, [('❯ ', S(PK, b=True)), ('/mo', S(WH, b=True)), ('█', S(WH))])
    c.rsegs(118, 39, [('opus 5.5', S(WH)), (' · ', S(PU)), ('12% context', S(GR)), (' · ', S(PU)), ('$0.04', S(GR)),
                      (' · ', S(PU)), ('default', S(OR))])


# ---------------------------------------------------------------- 13 SoftICE
@variant(13, 'Kernel debugger',
         'SoftICE-style stacked windows split by labelled rules: a register line for status, the chat as a '
         '"disassembly" with message:line addresses, tools as CALL instructions with ; comments, and a command window '
         'whose completions are plain lines above the : prompt. Paints only the bar behind your messages.')
def v13(a, c):
    CY, YE, WH, GR, GN, PU, RD, DG = '#00d7d7', '#ffff55', '#ffffff', '#a8a8a8', '#55ff55', '#d75fd7', '#ff5555', '#5f5f5f'
    BAR = '#1c2a48'
    P = {'b': S(GR), 'kw': S(PU, b=True), 's': S(YE), 'n': S(CY), 'f': S(CY), 'p': S(DG)}

    def regs(g, ctx, cost, extra):
        x = g.segs(0, 0, [('MDL', S(CY)), ('=', S(DG)), ('opus 5.5', S(WH)), ('   CTX', S(CY)), ('=', S(DG)), (ctx, S(WH)),
                          ('   USD', S(CY)), ('=', S(DG)), (cost, S(WH)), ('   MODE', S(CY)), ('=', S(DG)),
                          ('default', S(WH))])
        g.segs(x, 0, extra)
        g.segs(0, 1, [('DIR', S(CY)), ('=', S(DG)), (DIR, S(WH))])
        g.rtext(120, 1, 'h7 v0.1.0', S(DG))

    def rule(g, y, label):
        g.hline(0, y, W, '─', S(GN))
        g.text(104, y, label, S(GN))

    # start
    regs(a, '0%', '0.00', [])
    rule(a, 2, ' RECENT ')
    for i, (t, w) in enumerate(RECENT):
        a.segs(0, 3 + i, [('0000:%04X' % i, S(DG)), ('  ', None), (t.ljust(40), S(WH)), (w, S(CY))])
    rule(a, 8, ' CODE ')
    a.art(52, 13, ANSI_SHADOW, lambda ch, r, col: S(CY) if ch == '█' else S('#1f6f6f'))
    a.center(20, 'h7 v0.1.0  ·  opus 5.5', S(GR))
    a.center(21, DIR, S(DG))
    rule(a, 31, ' CMD ')
    a.segs(0, 32, [('h7 v0.1.0 loaded.', S(GN))])
    help_ = [('type', 'a message to start'), ('ctrl+r', 'recent chats'), ('/', 'commands'), ('?', 'shortcuts')]
    for i, (k, v) in enumerate(help_):
        a.segs(2, 33 + i, [(k.ljust(10), S(YE)), (v, S(GR))])
    a.segs(0, 38, [(':', S(WH)), ('█', S(WH))])
    a.segs(0, 39, [('enter a message or a / command', S(DG))]); a.rtext(120, 39, 'h7-test', S(DG))

    # chat
    regs(c, '12%', '0.04', [('   T', S(CY)), ('=', S(DG)), ('12s', S(YE))])
    rule(c, 2, ' CHAT ')

    def addr(y, m, l):
        c.text(0, y, '%04X:%04X' % (m, l), S(DG))

    def user(y, m, t):
        c.fill(0, y, W, 1, ' ', S(WH, bg=BAR))
        c.segs(0, y, [('%04X:0000' % m, S(GR, bg=BAR)), ('  ', None), ('INPUT'.ljust(8), S(YE, bg=BAR, b=True)),
                      (t, S(YE, bg=BAR, b=True))])
        c.paint(0, y, W, BAR)
        c.rtext(119, y, 'you', S(YE, bg=BAR))

    def call(y, m, l, verb, arg, comment, cs=None):
        addr(y, m, l)
        c.segs(11, y, [('CALL'.ljust(8), S(WH)), (verb.ljust(8), S(CY)), (arg, S(WH))])
        c.segs(60, y, [('; ', S(GN)), (comment, cs or S(GN))])

    user(3, 1, U1)
    call(5, 2, 0, 'read', 'hello.py', '6 lines')
    call(6, 2, 1, 'edit', 'hello.py', '+2 -1')
    for i, (ln, sg, t) in enumerate(DIFF):
        addr(7 + i, 2, 2 + i)
        col = GN if sg == '+' else RD
        c.segs(27, 7 + i, [(str(ln) + ' ', S(DG)), (sg + ' ' + t, S(col))])
    call(10, 2, 5, 'run', 'python hello.py Ada', 'exit 0')
    addr(11, 2, 6); c.segs(11, 11, [('RET'.ljust(8), S(WH)), ('hello, Ada', S(GR))])
    addr(13, 2, 7); c.segs(27, 13, md(A_PARA, S(GR), S(WH, b=True), S(YE)))
    addr(15, 2, 8); c.text(27, 15, A_HEAD, S(WH, b=True, u=True))
    addr(16, 2, 9); c.segs(27, 16, [('• ', S(CY))] + md(A_B1, S(GR), S(WH, b=True), S(YE)))
    addr(17, 2, 10); c.segs(27, 17, [('• ', S(CY))] + md(A_B2, S(GR), S(WH, b=True), S(YE)))
    for i, line in enumerate(CODE):
        addr(19 + i, 2, 11 + i); c.segs(27, 19 + i, hl(line, P))
    c.text(11, 19, 'DB', S(DG))
    user(24, 3, U2)
    call(26, 4, 0, 'run', 'cargo test', SPIN + ' running', S(YE))
    rule(c, 31, ' CMD ')
    c.segs(0, 32, [(SPIN + ' ', S(YE)), ('h7 is busy  ', S(YE)), ('12s', S(WH)), ('  ·  esc to interrupt', S(DG))])
    c.text(0, 33, ':/mo', S(DG))
    c.segs(2, 34, [('/model'.ljust(12), S(WH, b=True)), ('switch the model'.ljust(40), S(GR)), ('h7', S(CY))])
    c.put(0, 34, '►', S(YE))
    c.segs(2, 35, [('/mo', S(YE)), ('de'.ljust(9), S(WH)), ('switch the permission mode'.ljust(40), S(GR)), ('h7', S(CY))])
    c.segs(2, 36, [('/memory'.ljust(12), S(DG)), ('edit the memory files'.ljust(40), S(DG)), ('claude', S(DG))])
    c.segs(2, 37, [('/compact'.ljust(12), S(DG)), ('summarise the chat so far'.ljust(40), S(DG)), ('claude', S(DG))])
    c.segs(0, 38, [(':', S(WH)), ('/mo', S(WH, b=True)), ('█', S(WH))])
    c.segs(0, 39, [('tab complete  ·  ↑↓ choose  ·  esc interrupt', S(DG))]); c.rtext(120, 39, 'h7-test', S(DG))
    c.text(0, 33, '    ', None)


# ---------------------------------------------------------------- 14 NFO
@variant(14, 'Scene NFO',
         'A warez-scene .nfo file: block-art logo with a ░ drop shadow, ▄█▀ ornaments, [ SECTION ] rules and dotted '
         'info fields. In chat the speaker sits right-aligned in the left margin against a ▐ spine (ice-blue you, grey '
         'h7), and the / menu is a block-framed slab with a ░ shadow. No painted cells.')
def v14(a, c):
    G, WH, IC, BL, DB, DG = '#aaaaaa', '#ffffff', '#87d7ff', '#5f87ff', '#2f4f9f', '#4e4e4e'
    P = {'b': S(G), 'kw': S(IC, b=True), 's': S(WH), 'n': S(BL), 'f': S(IC), 'p': S(DG)}

    def chipbar(g, ctx, cost):
        g.rsegs(119, 0, [('[ ', S(DB)), ('opus 5.5', S(IC)), (' ][ ', S(DB)), (ctx + ' ctx', S(G)), (' ][ ', S(DB)),
                         (cost, S(G)), (' ][ ', S(DB)), ('default', S(G)), (' ]', S(DB))])

    def ornament(g, y, x0, w, top=True):
        if top:
            g.segs(x0, y, [('▄▄▄█', S(DB)), ('▀' * (w - 8), S(DG)), ('█▄▄▄', S(DB))])
        else:
            g.segs(x0, y, [('▀▀▀█', S(DB)), ('▄' * (w - 8), S(DG)), ('█▀▀▀', S(DB))])

    def section(g, y, name, x0, w):
        t = [('[ ', S(BL)), (name, S(WH, b=True)), (' ]', S(BL))]
        n = (w - slen(t) - 2) // 2
        g.segs(x0, y, [('─' * n + ' ', S(DG))] + t + [(' ' + '─' * (w - n - slen(t) - 2), S(DG))])

    # start
    a.text(1, 0, 'h7.nfo', S(DG)); chipbar(a, '0%', '$0.00')
    ornament(a, 2, 15, 90)
    shade = [WH, WH, IC, IC, BL, BL]
    a.pix(51, 5, PIX, '░░', lambda r, col: S(DB))
    a.pix(49, 4, PIX, '██', lambda r, col: S(shade[r]))
    a.csegs(11, [('░▒▓█ ', S(DB)), ('h7', S(WH, b=True)), ('  v0.1.0', S(IC)), (' █▓▒░', S(DB))])
    section(a, 13, 'INFO', 15, 90)
    for i, (k, v) in enumerate([('folder', DIR), ('model', MODEL), ('version', VER)]):
        a.segs(30, 15 + i, [((k + ' ').ljust(12, '.'), S(DG)), (': ', S(DG)), (v, S(WH))])
    section(a, 19, 'START', 15, 42)
    section(a, 19, 'RECENT', 63, 42)
    for i, (k, v) in enumerate(STARTS):
        a.segs(18, 21 + i, [((k + ' ').ljust(10, '.'), S(DG)), (' ', None), (v, S(G))])
    for i, (t, w) in enumerate(RECENT):
        leader(a, 64, 21 + i, 40, [(t, S(WH))], [(w, S(IC))], '.', S(DG))
    ornament(a, 26, 15, 90, False)
    a.rtext(12, 37, 'you', S(IC)); a.put(14, 37, '▐', S(IC)); a.segs(16, 37, [('█', S(WH)), (' type a message', S(DG))])
    a.segs(1, 39, [('ctrl+r', S(IC)), (' recent   ', S(DG)), ('/', S(IC)), (' commands   ', S(DG)), ('?', S(IC)),
                   (' shortcuts', S(DG))])

    # chat
    c.segs(1, 0, [('h7.nfo', S(DG)), ('  ·  ', S(DB)), ('make hello.py take a name', S(WH))]); chipbar(c, '12%', '$0.04')
    X = 16

    def speaker(y0, y1, who):
        col = IC if who == 'you' else DG
        c.rtext(12, y0, who, S(col, b=(who == 'you')))
        c.vline(14, y0, y1 - y0 + 1, '▐', S(col))

    def tool(y, verb, arg, res):
        leader(c, X, y, 70, [(verb.ljust(6), S(IC)), (arg, S(WH))], res, '·', S(DG))

    speaker(2, 2, 'you'); c.text(X, 2, U1, S(WH, b=True))
    speaker(4, 23, 'h7')
    tool(4, 'read', 'hello.py', [('6 lines', S(G))])
    tool(5, 'edit', 'hello.py', [('+2', S('#87ffaf')), (' -1', S('#ff8787'))])
    for i, (ln, sg, t) in enumerate(DIFF):
        col = '#87ffaf' if sg == '+' else '#ff8787'
        c.segs(X + 2, 6 + i, [(str(ln) + ' ', S(DG)), (sg + ' ' + t, S(col))])
    tool(9, 'run', 'python hello.py Ada', [('exit 0', S(G))])
    c.text(X + 2, 10, 'hello, Ada', S(G))
    c.segs(X, 12, md(A_PARA, S(G), S(WH, b=True), S(IC)))
    c.segs(X, 14, [('░▒▓ ', S(DB)), (A_HEAD, S(WH, b=True))])
    c.segs(X, 15, [('· ', S(IC))] + md(A_B1, S(G), S(WH, b=True), S(IC)))
    c.segs(X, 16, [('· ', S(IC))] + md(A_B2, S(G), S(WH, b=True), S(IC)))
    c.segs(X, 18, [('▄▄ ', S(DB)), ('python ', S(DG)), ('▄' * 60, S(DB))])
    for i, line in enumerate(CODE):
        c.segs(X + 3, 19 + i, hl(line, P))
    c.text(X, 23, '▀' * 70, S(DB))
    speaker(25, 25, 'you'); c.text(X, 25, U2, S(WH, b=True))
    speaker(27, 28, 'h7')
    tool(27, 'run', 'cargo test', [(SPIN + ' running', S(IC))])
    c.segs(X + 2, 28, [('working ', S(G)), ('12s', S(WH)), ('  ·  esc to interrupt', S(DG))])
    mx, my, mw = 15, 31, 60
    c.text(mx + 1, my + 5, '░' * mw, S(DB))
    c.vline(mx + mw, my + 1, 5, '░', S(DB))
    c.text(mx, my, '▄' * mw, S(BL))
    c.text(mx, my + 4, '▀' * mw, S(BL))
    for j in range(1, 4):
        c.put(mx, my + j, '█', S(BL)); c.put(mx + mw - 1, my + j, '█', S(BL))
    c.segs(mx + 2, my + 1, [('► ', S(IC)), ('/model'.ljust(10), S(WH, b=True)), ('switch the model', S(WH))])
    c.rtext(mx + mw - 3, my + 1, 'h7', S(IC))
    c.segs(mx + 4, my + 2, [('/mo', S(IC)), ('de'.ljust(7), S(G)), ('switch the permission mode', S(G))])
    c.rtext(mx + mw - 3, my + 2, 'h7', S(DG))
    c.segs(mx + 4, my + 3, [('/memory'.ljust(10), S(DG)), ('edit the memory files', S(DG))])
    c.rtext(mx + mw - 3, my + 3, 'claude', S(DG))
    c.rtext(12, 37, 'you', S(IC)); c.put(14, 37, '▐', S(IC)); c.segs(16, 37, [('/mo', S(WH, b=True)), ('█', S(WH))])
    c.segs(1, 39, [('tab', S(IC)), (' complete   ', S(DG)), ('esc', S(IC)), (' interrupt   ', S(DG)), ('ctrl+r', S(IC)),
                   (' recent', S(DG))])


# ---------------------------------------------------------------- 15 termlink
@variant(15, 'Green termlink',
         'A green-phosphor terminal with a Pip-Boy style tab strip as the top bar (the active tab breaks the line, the '
         'status rides its right end), an LED dot-matrix logo, and tools drawn as progress bars that fill as they run. '
         'Your messages are highlighted in reverse green. Paints only your message text and the menu selection.')
def v15(a, c):
    GN, HG, DG, VDG = '#33ff77', '#b8ffd0', '#1f9e4c', '#0f4d26'
    n, hb, d, dd = S(GN), S(HG, b=True), S(DG), S(VDG)
    RV = S('#06200f', bg=GN, b=True)
    P = {'b': n, 'kw': hb, 's': S(HG), 'n': S(HG), 'f': S(HG), 'p': d}

    def tabs(g, active, ctx, cost):
        names = ['HOME', 'CHAT', 'RECENT', 'COMMANDS', 'KEYS']
        g.hline(0, 1, W, '─', d)
        x = 3
        for nm in names:
            if nm == active:
                g.text(x - 2, 0, '┌' + '─' * (len(nm) + 2) + '┐', d)
                g.text(x - 2, 1, '┘ ', d); g.text(x, 1, nm, hb); g.text(x + len(nm), 1, ' └', d)
            else:
                g.text(x - 1, 1, ' ' + nm + ' ', d)
            x += len(nm) + 6
        g.rsegs(118, 1, [(' opus 5.5 ', n), ('──', d), (' ' + ctx + ' ', n), ('──', d), (' ' + cost + ' ', n), ('──', d),
                         (' default ', n)])

    # start
    tabs(a, 'HOME', '0%', '$0.00')
    a.text(4, 4, 'h7 termlink protocol', hb)
    a.text(4, 5, 'v0.1.0  ·  opus 5.5', d)
    a.text(4, 6, DIR, d)
    a.text(4, 9, 'RECENT CHATS', hb)
    for i, (t, w) in enumerate(RECENT):
        if i == 0:
            a.segs(4, 11, [('[' + t + ']', RV)]); a.text(40, 11, w, n)
        else:
            a.segs(4, 11 + i, [('[' + t + ']', n)]); a.text(40, 11 + i, w, d)
    a.text(4, 17, 'TO START', hb)
    for i, (k, v) in enumerate(STARTS):
        a.segs(4, 19 + i, [(k.ljust(9), n), (v, d)])
    for r, row in enumerate(PIX):
        for col, p in enumerate(row):
            a.text(78 + col * 2, 10 + r, '●' if p == 'X' else '·', n if p == 'X' else dd)
    a.text(78, 17, 'link stable  ·  0 errors', dd)
    a.hline(0, 37, W, '─', dd)
    a.segs(1, 38, [('> ', hb), ('█', n)])
    a.text(1, 39, 'enter select  ·  tab next  ·  ctrl+r recent', dd)

    # chat
    tabs(c, 'CHAT', '12%', '$0.04')
    X = 4

    def user(y, t):
        c.segs(1, y, [('> ', hb), (' ' + t + ' ', RV)])

    def bar(full, total=10):
        return [('[', d), ('█' * full, n), ('▒' * (2 if full < total else 0), d),
                ('░' * max(0, total - full - (2 if full < total else 0)), dd), (']', d)]

    def tool(y, verb, arg, full, res):
        c.segs(X, y, [(verb.ljust(6), hb), (arg, n)])
        c.segs(44, y, bar(full) + [(' ', None)] + res)

    user(3, U1)
    tool(5, 'READ', 'hello.py', 10, [('6 lines', d)])
    tool(6, 'EDIT', 'hello.py', 10, [('+2 -1', d)])
    for i, (ln, sg, t) in enumerate(DIFF):
        c.segs(X + 6, 7 + i, [(str(ln) + ' ', dd), (sg + ' ', S(HG) if sg == '+' else d),
                              (t, S(HG) if sg == '+' else S(DG, s=True))])
    tool(10, 'RUN', 'python hello.py Ada', 10, [('exit 0', d)])
    c.segs(X + 6, 11, [('→ ', dd), ('hello, Ada', n)])
    c.segs(X, 13, md(A_PARA, n, hb, S(HG)))
    c.text(X, 15, A_HEAD.upper(), hb)
    c.segs(X, 16, [('- ', d)] + md(A_B1, n, hb, S(HG)))
    c.segs(X, 17, [('- ', d)] + md(A_B2, n, hb, S(HG)))
    for i, line in enumerate(CODE):
        c.segs(X, 19 + i, [('│ ', dd)] + hl(line, P))
    user(25, U2)
    tool(27, 'RUN', 'cargo test', 4, [(SPIN + ' running', S(HG))])
    c.segs(X + 6, 28, [('PROCESSING... ', S(HG)), ('12s', n), ('   esc to interrupt', d)])
    c.text(X, 31, 'COMMANDS  /mo', hb)
    c.segs(X, 33, [('[/model]', RV), ('   switch the model', n)]); c.rtext(70, 33, 'h7', d)
    c.segs(X, 34, [('[/mode]', n), ('    switch the permission mode', d)]); c.rtext(70, 34, 'h7', d)
    c.segs(X, 35, [('[/memory]', dd), ('  edit the memory files', dd)]); c.rtext(70, 35, 'claude', dd)
    c.hline(0, 37, W, '─', dd)
    c.segs(1, 38, [('> ', hb), ('/mo', S(HG)), ('█', n)])
    c.text(1, 39, 'enter select  ·  tab complete  ·  esc interrupt', dd)


# ---------------------------------------------------------------- 16 teletext
@variant(16, 'Teletext page',
         'A Ceefax/Teletext page: the header row has a page number and clock, a mosaic logo, recent chats as an index '
         'with page numbers, and the four coloured Fastext links on the bottom row. Colour does the talking: you in '
         'cyan behind a ► marker, h7 in white, tools green, headings yellow. Paints the header strip and the menu selection.')
def v16(a, c):
    R, G, Y, B, M, C, Wt = '#ff3b3b', '#3bff3b', '#ffff3b', '#4a6bff', '#ff3bff', '#3bffff', '#ffffff'
    HD = '#101c5a'
    P = {'b': S(Wt), 'kw': S(M, b=True), 's': S(Y), 'n': S(C), 'f': S(C), 'p': S('#9a9a9a')}

    def header(g, page, sub):
        g.fill(0, 0, W, 1, ' ', S(Wt, bg=HD))
        g.segs(1, 0, [('P' + page, S(Wt, bg=HD, b=True)), ('   ', S(Wt, bg=HD)), ('h7text', S(Y, bg=HD, b=True)),
                      ('   ' + page + '   ', S(Wt, bg=HD)), ('Mon 14 Dec', S(Wt, bg=HD))])
        g.rsegs(119, 0, [(sub + '   ', S(C, bg=HD)), ('14:02/37', S(Y, bg=HD, b=True))])

    def fastext(g, items):
        cols = [R, G, Y, C]
        for i, t in enumerate(items):
            g.text(2 + i * 30, 39, t, S(cols[i], b=True))

    # start
    header(a, '100', '1/1')
    a.art(2, 2, halfblock(PIX), lambda ch, r, col: S(Y))
    a.art(14, 2, ['▄█▄', '▀█▀', ' ▀ '], lambda ch, r, col: S(C))
    a.segs(22, 2, [('h7', S(Y, b=True)), ('  v0.1.0', S(Wt))])
    a.segs(22, 3, [(DIR, S(C))])
    a.rtext(118, 2, 'opus 5.5', S(G))
    a.text(0, 5, '▀' * W, S(B))
    a.text(2, 7, 'RECENT CHATS', S(Y, b=True))
    for i, (t, w) in enumerate(RECENT):
        leader(a, 2, 9 + i, 60, [(t, S(Wt))], [(w, S(G)), ('   ' + str(101 + i), S(Y))], '.', S(B))
    a.text(2, 15, 'WAYS TO START', S(M, b=True))
    for i, (k, v) in enumerate(STARTS):
        leader(a, 2, 17 + i, 60, [(k.ljust(8), S(C)), (v, S(Wt))], [('', None)], ' ', None)
    a.text(70, 7, 'ON THIS SERVICE', S(C, b=True))
    for i, (t, p) in enumerate([('commands', '200'), ('shortcuts', '300'), ('models', '400'), ('settings', '500')]):
        leader(a, 70, 9 + i, 40, [(t, S(Wt))], [(p, S(Y))], '.', S(B))
    a.text(0, 36, '▄' * W, S(B))
    a.segs(1, 37, [('► ', S(C, b=True)), ('█', S(Wt)), (' type a message', S('#5a5a5a'))])
    a.segs(1, 38, [('opus 5.5', S(G)), ('   0% context', S(Wt)), ('   $0.00', S(Wt)), ('   default', S(Y))])
    fastext(a, ['Recent', 'Commands', 'Shortcuts', 'Model'])

    # chat
    header(c, '101', '2/2')
    c.segs(1, 1, [('make hello.py take a name', S(Y, b=True))])
    c.text(0, 2, '▀' * W, S(B))
    X = 3

    def user(y, t):
        c.segs(1, y, [('► ', S(C, b=True)), (t, S(C, b=True))])

    def tool(y, verb, arg, res):
        leader(c, X, y, 66, [(verb.ljust(5), S(G)), (arg, S(G))], res, '.', S(B))

    user(4, U1)
    tool(6, 'read', 'hello.py', [('6 lines', S(Wt))])
    tool(7, 'edit', 'hello.py', [('+2', S(G)), (' -1', S(R))])
    for i, (ln, sg, t) in enumerate(DIFF):
        col = G if sg == '+' else R
        c.segs(X + 5, 8 + i, [(str(ln) + ' ', S(B)), (sg + ' ' + t, S(col))])
    tool(11, 'run', 'python hello.py Ada', [('exit 0', S(Wt))])
    c.text(X + 5, 12, 'hello, Ada', S(Wt))
    c.segs(X, 14, md(A_PARA, S(Wt), S(Y, b=True), S(C)))
    c.text(X, 16, A_HEAD.upper(), S(Y, b=True))
    c.segs(X, 17, [('■'[0:0] + '▪'[0:0] + '• ', S(M))] + md(A_B1, S(Wt), S(Y, b=True), S(C)))
    c.segs(X, 18, [('• ', S(M))] + md(A_B2, S(Wt), S(Y, b=True), S(C)))
    for i, line in enumerate(CODE):
        c.segs(X, 20 + i, [('▐ ', S(M))] + hl(line, P))
    user(26, U2)
    tool(28, 'run', 'cargo test', [(SPIN + ' running', S(Y))])
    c.segs(X + 5, 29, [('working ', S(Wt)), ('12s', S(Y)), ('   esc to interrupt', S(C))])
    c.text(X, 31, 'COMMANDS  /mo', S(M, b=True))
    SEL = S(Wt, bg='#1f2f9a', b=True)
    c.fill(X, 32, 66, 1, ' ', SEL)
    leader(c, X + 1, 32, 64, [('/model', S(Y, bg='#1f2f9a', b=True)), ('  switch the model', SEL)], [('h7', SEL)], ' ', SEL)
    leader(c, X + 1, 33, 64, [('/mode', S(C)), ('   switch the permission mode', S(Wt))], [('h7', S(G))], '.', S(B))
    leader(c, X + 1, 34, 64, [('/memory', S('#5a5a5a')), (' edit the memory files', S('#5a5a5a'))], [('claude', S('#5a5a5a'))],
           ' ', None)
    c.text(0, 36, '▄' * W, S(B))
    c.segs(1, 37, [('► ', S(C, b=True)), ('/mo', S(C, b=True)), ('█', S(Wt))])
    c.segs(1, 38, [('opus 5.5', S(G)), ('   12% context', S(Wt)), ('   $0.04', S(Wt)), ('   default', S(Y))])
    fastext(c, ['Recent', 'Commands', 'Interrupt', 'Model'])


# ================================================================ build + check
def build(num):
    title, notes, fn = VARIANTS[num]
    vid = 'retro-%02d' % num
    a, c = Grid(vid + ' start'), Grid(vid + ' chat')
    fn(a, c)
    return vid, title, notes, a, c


def plain(g):
    return [''.join(ch for ch, _ in row) for row in g.c]


def validate(path):
    txt = open(path, encoding='utf-8').read()
    pres = re.findall(r'<pre>(.*?)</pre>', txt, re.S)
    problems = []
    if len(pres) != 2:
        problems.append('expected 2 <pre>, got %d' % len(pres))
    for k, p in enumerate(pres):
        text = html.unescape(re.sub(r'<[^>]+>', '', p))
        lines = text.split('\n')
        if len(lines) != H:
            problems.append(f'screen {k}: {len(lines)} rows')
        for i, line in enumerate(lines):
            if len(line) != W:
                problems.append(f'screen {k} row {i}: {len(line)} cells')
        bad = set(text) - ALLOWED - {'\n'}
        if bad:
            problems.append(f'screen {k}: disallowed glyphs {sorted(bad)!r}')
    return problems


def main():
    sys.stdout.reconfigure(encoding='utf-8')
    if len(sys.argv) > 2 and sys.argv[1] == '--dump':
        vid, title, notes, a, c = build(int(sys.argv[2]))
        sys.stdout.reconfigure(encoding='utf-8')
        print('=' * 122)
        for g in (a, c):
            for line in plain(g):
                print('|' + line + '|')
            print('-' * 122)
        return
    ok = True
    for num in sorted(VARIANTS):
        vid, title, notes, a, c = build(num)
        d = os.path.join(OUT, vid)
        os.makedirs(d, exist_ok=True)
        path = os.path.join(d, 'index.html')
        with open(path, 'w', encoding='utf-8', newline='\n') as fh:
            fh.write(PAGE.format(title=vid + ' ' + title, a=render(a), b=render(c)))
        with open(os.path.join(d, 'meta.json'), 'w', encoding='utf-8', newline='\n') as fh:
            json.dump({'title': title, 'direction': DIRECTION, 'notes': notes}, fh, ensure_ascii=False, indent=2)
            fh.write('\n')
        probs = validate(path)
        ok &= not probs
        print(vid, 'OK' if not probs else probs)
    print('all valid' if ok else 'PROBLEMS')


if __name__ == '__main__':
    main()
