#!/usr/bin/env python3
"""H7 UI lab, batch `pow` (dense power-user). Stdlib only.

Builds every screen as an exact 120x40 grid of styled cells, then writes
variants/pow-NN/{index.html,meta.json}.

    python gen/pow.py            build all 16 variants, then check them
    python gen/pow.py --dump 03  also print variant 03 as plain text
"""
import html
import json
import os
import re
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
OUT = os.path.join(ROOT, 'variants')
W, H = 120, 40
BG, FG = '#0c0c0c', '#cccccc'

# neutrals
D1 = '#34383e'   # faint rules / inactive borders
D2 = '#5f6670'   # dim text
D3 = '#8d949e'   # muted text
TX = FG          # body text
HI = '#eeeeee'   # bright text
OKC = '#8cc265'  # success green
ADD = '#87c96b'
DEL = '#e06c75'
SPIN = '⠼'

ALLOWED = set(chr(c) for c in range(32, 127))
ALLOWED |= set('─│┌┐└┘├┤┬┴┼╭╮╰╯═║╔╗╚╝╠╣█▀▄▌▐░▒▓')
ALLOWED |= set('●○◆◇▸▹►❯›•·…↑↓←→✓×⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏★☆♦¶§')
ALLOWED |= set('−')  # U+2212, used by the brief's own "+2 −1"


def S(fg=None, bg=None, b=False, d=False, i=False, u=False, s=False, r=False):
    return (fg, bg, b, d, i, u, s, r)


P = S()


def with_bg(style, bg):
    return style[:1] + (bg,) + style[2:]


# ---------------------------------------------------------------- segments

def slen(segs):
    return sum(len(t) for t, _ in segs)


def lr(left, right, w, fill=' ', fill_style=P):
    """left segs, padding, right segs: exactly w cells (left clipped)."""
    room = w - slen(right)
    left = clip(left, room - 1 if right and slen(left) >= room else room)
    return left + [(fill * (room - slen(left)), fill_style)] + right


def clip(segs, w, ell=True):
    if slen(segs) <= w:
        return list(segs)
    out, n = [], 0
    for t, s in segs:
        if n + len(t) >= w:
            keep = w - n - (1 if ell else 0)
            out.append((t[:max(keep, 0)] + ('…' if ell else ''), s))
            return out
        out.append((t, s))
        n += len(t)
    return out


def padto(segs, w, style=P):
    segs = clip(segs, w)
    return segs + [(' ' * (w - slen(segs)), style)]


def wrap(segs, w):
    cells = [(ch, s) for t, s in segs for ch in t]
    lines = []
    while len(cells) > w:
        cut = w
        for i in range(w, 0, -1):
            if cells[i][0] == ' ':
                cut = i
                break
        lines.append(cells[:cut])
        cells = cells[cut:]
        while cells and cells[0][0] == ' ':
            cells = cells[1:]
    lines.append(cells)
    out = []
    for line in lines:
        segs2 = []
        for ch, s in line:
            if segs2 and segs2[-1][1] == s:
                segs2[-1] = (segs2[-1][0] + ch, s)
            else:
                segs2.append((ch, s))
        out.append(segs2)
    return out


def hexrgb(c):
    c = c.lstrip('#')
    return tuple(int(c[i:i + 2], 16) for i in (0, 2, 4))


def mix(a, b, t):
    ra, rb = hexrgb(a), hexrgb(b)
    return '#%02x%02x%02x' % tuple(round(x + (y - x) * t) for x, y in zip(ra, rb))


def grad(text, c1, c2, b=False):
    n = max(len(text) - 1, 1)
    return [(ch, S(mix(c1, c2, i / n), b=b)) for i, ch in enumerate(text)]


# ---------------------------------------------------------------- grid

BOX = {
    'round': '╭╮╰╯─│',
    'single': '┌┐└┘─│',
    'double': '╔╗╚╝═║',
}


class Grid:
    def __init__(g):
        g.c = [[(' ', P) for _ in range(W)] for _ in range(H)]

    def put(g, x, y, text, style=P):
        if 0 <= y < H:
            for ch in text:
                if 0 <= x < W:
                    g.c[y][x] = (ch, style)
                x += 1
        return x

    def segs(g, x, y, segs, w=None):
        if w is not None:
            segs = clip(segs, w)
        for t, s in segs:
            x = g.put(x, y, t, s)
        return x

    def segsr(g, xr, y, segs):
        """right-align segs so the last cell is at xr-1."""
        g.segs(xr - slen(segs), y, segs)

    def center(g, x, w, y, segs):
        if isinstance(segs, str):
            segs = [(segs, P)]
        g.segs(x + (w - slen(segs)) // 2, y, segs)

    def fill(g, x, y, w, h, ch=' ', style=P):
        for yy in range(y, y + h):
            g.put(x, yy, ch * w, style)

    def paint(g, x, y, w, color, h=1):
        for yy in range(y, y + h):
            for xx in range(x, x + w):
                if 0 <= xx < W and 0 <= yy < H:
                    ch, st = g.c[yy][xx]
                    g.c[yy][xx] = (ch, with_bg(st, color))

    def recolor(g, x, y, w, fg=None, bg=None, b=None):
        for xx in range(x, x + w):
            ch, st = g.c[y][xx]
            st = list(st)
            if fg:
                st[0] = fg
            if bg:
                st[1] = bg
            if b is not None:
                st[2] = b
            st[3] = False
            g.c[y][xx] = (ch, tuple(st))

    def hl(g, x, y, w, style, ch='─'):
        g.put(x, y, ch * w, style)

    def vl(g, x, y, h, style, ch='│'):
        for yy in range(y, y + h):
            g.put(x, yy, ch, style)

    def box(g, x, y, w, h, style, kind='round', clear=True):
        tl, tr, bl, br, hz, vt = BOX[kind]
        if clear:
            g.fill(x + 1, y + 1, w - 2, h - 2)
        g.put(x, y, tl + hz * (w - 2) + tr, style)
        g.put(x, y + h - 1, bl + hz * (w - 2) + br, style)
        g.vl(x, y + 1, h - 2, style, vt)
        g.vl(x + w - 1, y + 1, h - 2, style, vt)

    def lines(g, x, y, w, h, lines, bottom=False):
        if bottom:
            lines = lines[-h:]
            y += h - len(lines)
        for i, line in enumerate(lines[:h]):
            g.segs(x, y + i, line, w)

    def text(g):
        return [''.join(ch for ch, _ in row) for row in g.c]


def meter(w, frac, on, off, ch_on='█', ch_off='░'):
    n = round(w * frac)
    if frac > 0 and n == 0:
        n = 1
    return [(ch_on * n, on), (ch_off * (w - n), off)]


def gmeter(w, frac, c1, c2, off, ch_on='█', ch_off='░'):
    n = max(1, round(w * frac)) if frac > 0 else 0
    out = [(ch_on, S(mix(c1, c2, i / max(w - 1, 1)))) for i in range(n)]
    return out + [(ch_off * (w - n), off)]


# ---------------------------------------------------------------- html

def css(style):
    fg, bg, b, d, i, u, s, r = style
    fg = fg or FG
    if r:
        fg, bg = (bg or BG), fg
    if d:
        fg = mix(fg, BG, 0.45)
    parts = []
    if fg.lower() != FG:
        parts.append('color:' + fg)
    if bg:
        parts.append('background:' + bg)
    if b:
        parts.append('font-weight:bold')
    if i:
        parts.append('font-style:italic')
    deco = [n for n, f in (('underline', u), ('line-through', s)) if f]
    if deco:
        parts.append('text-decoration:' + ' '.join(deco))
    return ';'.join(parts), bool(bg)


def norm(ch, st):
    fg, bg, b, d, i, u, s, r = st
    if ch == ' ' and not (bg or u or s or r):
        return P
    return st


def render(g):
    rows = []
    for row in g.c:
        out, i = [], 0
        cells = [(ch, norm(ch, st)) for ch, st in row]
        while i < W:
            st = cells[i][1]
            j = i
            while j < W and cells[j][1] == st:
                j += 1
            txt = html.escape(''.join(ch for ch, _ in cells[i:j]), quote=False)
            c, hasbg = css(st)
            if c:
                cls = ' class="k"' if hasbg else ''
                out.append(f'<span{cls} style="{c}">{txt}</span>')
            else:
                out.append(txt)
            i = j
        rows.append(''.join(out))
    return '\n'.join(rows)


PAGE = '''<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8">
<title>{title}</title>
<style>
html,body{{margin:0;background:#0c0c0c}}
pre.scr{{margin:0;padding:0;font-family:"Cascadia Mono",Consolas,monospace;font-size:calc(100vw / 120 / 0.6);line-height:1.25;color:#cccccc;background:#0c0c0c;overflow:hidden;white-space:pre}}
pre.scr+pre.scr{{margin-top:8px}}
.k{{display:inline-block;height:1.25em;vertical-align:top}}
</style>
</head>
<body>
{screens}
</body>
</html>
'''


def write_variant(vid, meta, grids):
    d = os.path.join(OUT, vid)
    os.makedirs(d, exist_ok=True)
    screens = '\n'.join(f'<pre class="scr">{render(g)}</pre>' for g in grids)
    with open(os.path.join(d, 'index.html'), 'w', encoding='utf-8', newline='\n') as f:
        f.write(PAGE.format(title=html.escape(f'{vid} {meta["title"]}'), screens=screens))
    with open(os.path.join(d, 'meta.json'), 'w', encoding='utf-8', newline='\n') as f:
        json.dump(meta, f, indent=2, ensure_ascii=False)
        f.write('\n')


def check_variant(vid):
    """Re-read the written HTML: 2 screens, 40 rows of 120 allowed cells."""
    path = os.path.join(OUT, vid, 'index.html')
    with open(path, encoding='utf-8') as f:
        doc = f.read()
    screens = re.findall(r'<pre class="scr">(.*?)</pre>', doc, re.S)
    errs = []
    if len(screens) != 2:
        errs.append(f'{len(screens)} screens')
    for n, sc in enumerate(screens):
        rows = html.unescape(re.sub(r'<[^>]+>', '', sc)).split('\n')
        if len(rows) != H:
            errs.append(f'screen {n}: {len(rows)} rows')
        for y, row in enumerate(rows):
            if len(row) != W:
                errs.append(f'screen {n} row {y}: {len(row)} cells')
            bad = set(row) - ALLOWED
            if bad:
                errs.append(f'screen {n} row {y}: glyphs {sorted(bad)!r}')
    return errs


# ---------------------------------------------------------------- content

APP, VER = 'h7', 'v0.1.0'
FOLDER = '~\\Documents\\workspaces\\h7-test'
MODEL, MODE, CTX, COST = 'opus 5.5', 'default', '12%', '$0.04'
U1, U2 = 'make hello.py take a name', 'now run the tests'
T1, T2 = '14:02', '14:04'
P1 = "I'll update **hello.py** to read a name from the command line."
HEAD = 'What changed'
B1 = 'reads the **first argument** with `sys.argv`'
B2 = 'falls back to `world` when none is given'
CODE = [
    'import sys',
    'def main():',
    "    name = sys.argv[1] if len(sys.argv) > 1 else 'world'",
    "    print(f'hello, {name}')",
]
READ = dict(kind='read', target='hello.py', meta='6 lines', st='ok', dur='0.1s', body=[])
EDIT = dict(kind='edit', target='hello.py', meta='+2 −1', st='ok', dur='0.2s', body=[
    ('del', 4, "    print('hello')"),
    ('add', 4, "    name = sys.argv[1] if len(sys.argv) > 1 else 'world'"),
    ('add', 5, "    print(f'hello, {name}')"),
])
RUN = dict(kind='run', target='python hello.py Ada', meta='exit 0', st='ok', dur='0.4s',
           body=[('out', None, 'hello, Ada')])
CARGO = dict(kind='run', target='cargo test', meta='running', st='run', dur='12s', body=[])
TOOLS1 = [READ, EDIT, RUN]

RECENT = [('fix login button', '2m ago', '2m'), ('add goodbye function', '1h ago', '1h'),
          ('refactor parser', 'yesterday', '1d'), ('write the release notes', '3d ago', '3d')]
WAYS = [('type a message', 'start a chat'), ('ctrl+r', 'recent chats'),
        ('/', 'commands'), ('?', 'shortcuts')]
Q = '/mo'
MATCH = [('/model', 'switch the model', 'h7'), ('/mode', 'switch the permission mode', 'h7')]
OTHER = [('/compact', 'summarise the chat so far', 'claude'), ('/cost', 'show what this chat cost', 'claude'),
         ('/release-notes', 'draft the release notes', 'user'), ('/review', 'review the current diff', 'skill')]
SOURCES = ['h7', 'claude', 'user', 'skill']

CARGO_OUT = [
    ('   Compiling', ' h7-test v0.1.0'),
    ('    Finished', ' `test` profile in 3.21s'),
    ('     Running', ' unittests src\\lib.rs'),
    ('', ''),
    ('', 'running 6 tests'),
    ('', 'test parser::empty ... ok'),
    ('', 'test parser::nested ... ok'),
    ('', 'test hello::default_name ... ok'),
    ('', 'test hello::takes_name ... '),
]

LOGO3 = ['█    ▀▀▀█', '█▄▄▄   █ ', '█  █  █  ']
LOGO5 = ['██      ██████', '██          ██', '█████▄     ██ ', '██  ██    ██  ', '██  ██   ██   ']

PYKW = {'import', 'def', 'if', 'else', 'return', 'for', 'in', 'from', 'not', 'and', 'or'}
PYBI = {'print', 'len', 'main'}


def pyhl(line, syn):
    out = []
    for m in re.finditer(r"(f?'[^']*')|([A-Za-z_]\w*)|(\d+)|(\s+)|(.)", line):
        s, w, n, sp, o = m.groups()
        if s:
            out.append((s, S(syn['str'])))
        elif w:
            out.append((w, S(syn['kw'] if w in PYKW else syn['fn'] if w in PYBI else syn['fg'])))
        elif n:
            out.append((n, S(syn['num'])))
        elif sp:
            out.append((sp, P))
        else:
            out.append((o, S(syn['p'])))
    return out


def cmd_segs(cmd, hi, base, q=Q):
    if cmd.startswith(q):
        return [(cmd[:len(q)], hi), (cmd[len(q):], base)]
    return [(cmd, base)]


class Fmt:
    """Lays the chat out as a list of lines (each a list of segments).
    Variants subclass and override the pieces they style differently."""
    acc = '#2ec4b6'
    ind = 2            # agent body indent
    bind = 6           # tool body indent
    lnum = True
    guide = None       # segs drawn before each tool-body line
    outmark = '→ '
    codebar = '│ '
    codelabel = True
    bulletch = '•'
    syn = dict(kw='#c678dd', str='#98c379', fn='#61afef', num='#d19a66', p='#9aa3ad', fg='#d7dae0')
    gaps = True

    def __init__(f, w, **kw):
        f.w = w
        f.__dict__.update(kw)

    # text helpers
    def md(f, text, base=None, bold=None, code=None):
        base = base or S(TX)
        bold = bold or S(HI, b=True)
        code = code or S(f.acc)
        out = []
        for part in re.split(r'(\*\*[^*]+\*\*|`[^`]+`)', text):
            if not part:
                continue
            if part.startswith('**'):
                out.append((part[2:-2], bold))
            elif part.startswith('`'):
                out.append((part[1:-1], code))
            else:
                out.append((part, base))
        return out

    def pre(f):
        return [(' ' * f.ind, P)]

    def gap(f):
        return [[]] if f.gaps else []

    # pieces
    def user(f, text, t):
        return [[('❯ ', S(f.acc, b=True)), (text, S(HI, b=True))]]

    def agent_head(f, n):
        return []

    def icon(f, t):
        return (SPIN, S(f.acc, b=True)) if t['st'] == 'run' else ('✓', S(OKC))

    def tool_head(f, t):
        return f.pre() + [f.icon(t), (' ', P), (t['kind'].ljust(5), S(f.acc)), (t['target'], S(HI)),
                          ('  ' + t['meta'], S(D2))]

    def body_line(f, kind, ln, text):
        pre = [(' ' * f.bind, P)] + (f.guide or [])
        if kind == 'out':
            return pre + [(f.outmark, S(D2)), (text, S(TX))]
        c = ADD if kind == 'add' else DEL
        num = [(f'{ln:>2} ', S(D2))] if f.lnum else []
        return pre + num + [(('+' if kind == 'add' else '-') + text, S(c))]

    def tool(f, t):
        return [f.tool_head(t)] + [f.body_line(*b) for b in t['body']]

    def tools(f, ts):
        L = []
        for t in ts:
            L += f.tool(t)
        return L

    def para(f, text):
        return [f.pre() + seg for seg in wrap(f.md(text), f.w - f.ind)]

    def heading(f, text):
        return [f.pre() + [(text, S(f.acc, b=True))]]

    def bullet(f, text):
        return [f.pre() + [(f.bulletch + ' ', S(f.acc))] + f.md(text)]

    def code(f, lines):
        L = [f.pre() + [('python', S(D2))]] if f.codelabel else []
        for ln in lines:
            L.append(f.pre() + [(f.codebar, S(D1))] + pyhl(ln, f.syn))
        return L

    def working(f):
        return [f.pre() + [(SPIN, S(f.acc, b=True)), (' working ', S(TX)), ('12s', S(HI)),
                           (' · esc to interrupt', S(D2))]]

    def reply(f):
        return (f.para(P1) + f.gap() + f.heading(HEAD) + f.bullet(B1) + f.bullet(B2)
                + f.gap() + f.code(CODE))

    def build(f):
        L = f.user(U1, T1) + f.gap() + f.agent_head(1) + f.tools(TOOLS1) + f.gap()
        L += f.reply() + f.gap()
        L += f.user(U2, T2) + f.gap() + f.agent_head(2) + f.tool(CARGO) + f.working()
        return L


VARIANTS = []


def variant(fn):
    VARIANTS.append(fn)
    return fn


# ================================================================ variants

def ways_block(key_style, desc_style, kw=16):
    return [[(k.ljust(kw), key_style), (d, desc_style)] for k, d in WAYS]


# ---------------------------------------------------------------- pow-01
@variant
def v01():
    """lazygit: numbered rounded panels, focused panel lit in teal."""
    A, SEL = '#2ec4b6', '#123230'
    LW = 34

    def panel(g, x, y, w, h, num, name, active=False, right=None, foot=None):
        bc = S(A) if active else S(D1)
        g.box(x, y, w, h, bc)
        g.segs(x + 1, y, [('[', bc), (num, S(A if active else D3, b=True)), (']─', bc),
                          (name, S(HI if active else D3, b=active))])
        if right:
            g.segsr(x + w - 1, y, right + [('─', bc)])
        if foot:
            g.segsr(x + w - 1, y + h - 1, foot + [('─', bc)])

    class F(Fmt):
        acc = A

        def user(f, t, tm):
            return [lr([('❯ ', S(A, b=True)), (t, S(HI, b=True))], [(tm, S(D2))], f.w)]

    def frame(start):
        g = Grid()
        iw = LW - 4
        panel(g, 0, 0, LW, 7, '1', 'Session')
        g.segs(2, 1, lr([('h7-test', S(HI, b=True))], [(VER, S(D2))], iw))
        g.segs(2, 2, [(FOLDER, S(D3))])
        g.segs(2, 3, [('model   ', S(D2)), (MODEL, S(TX))])
        g.segs(2, 4, [('mode    ', S(D2)), (MODE, S(TX))])
        frac, pct, cost = (0, ' 0%', '$0.00') if start else (.12, ' 12%', COST)
        g.segs(2, 5, lr([('context ', S(D2))] + meter(10, frac, S(A), S(D1)) + [(pct, S(TX))],
                        [(cost, S(TX))], iw))

        panel(g, 0, 7, LW, 11, '2', 'Chats', right=[('5', S(D2))])
        first = ('+ ', 'new chat', '') if start else ('● ', U1, '')
        g.segs(1, 8, [(' ', P)] + lr([(first[0], S(A)), (first[1], S(HI, b=True))],
                                     [(first[2], S(D2)), (' ', P)], LW - 3))
        g.paint(1, 8, LW - 2, SEL)
        for i, (name, _, short) in enumerate(RECENT):
            g.segs(2, 9 + i, lr([('  ', P), (name, S(TX))], [(short, S(D2))], iw))
        g.segs(2, 16, [('ctrl+r', S(A)), (' search all chats', S(D2))])

        panel(g, 0, 18, LW, 7, '3', 'Files')
        if start:
            g.segs(2, 19, [('no changes yet', S(D2))])
        else:
            g.segs(2, 19, lr([('M ', S('#e5c07b')), ('hello.py', S(TX))],
                             [('+2', S(ADD)), (' ', P), ('−1', S(DEL))], iw))

        panel(g, 0, 25, LW, 14, '4', 'Tools')
        if start:
            g.segs(2, 26, [('no tool calls yet', S(D2))])
        else:
            for i, t in enumerate(TOOLS1 + [CARGO]):
                ic = (SPIN, S(A, b=True)) if t['st'] == 'run' else ('✓', S(OKC))
                g.segs(2, 26 + i, lr([ic, (' ', P), (t['kind'].ljust(5), S(A)),
                                      (t['target'][:15], S(TX))], [(t['dur'], S(D2))], iw))
            g.segs(2, 37, [('4 calls · 1 running', S(D2))])

        cx, cw = LW, W - LW
        right = [('new', S(D2))] if start else [('2 turns', S(D2))]
        panel(g, cx, 0, cw, 36, '0', 'Chat' if start else 'Chat─' + U1, right=right)
        panel(g, cx, 36, cw, 3, '5', 'Message', active=True, right=[(MODE, S(D3))],
              foot=[('enter send · shift+enter newline', S(D2))])
        if start:
            g.segs(cx + 2, 37, [('█', S(A)), ('type a message, / for commands, ? for keys', S(D2))])
        else:
            g.segs(cx + 2, 37, [('/mo', S(HI)), ('█', S(A))])

        hints = [('Send', 'enter'), ('Commands', '/'), ('Recent', 'ctrl+r'), ('Panels', 'tab'),
                 ('Interrupt', 'esc'), ('Keys', '?')]
        segs = []
        for i, (lab, key) in enumerate(hints):
            if i:
                segs.append((' | ', S(D1)))
            segs += [(lab + ': ', S(D3)), (key, S(A))]
        g.segs(1, 39, segs)
        if start:
            g.segsr(119, 39, [(APP + ' ', S(A, b=True)), (VER, S(D2))])
        else:
            g.segsr(119, 39, [(SPIN, S(A, b=True)), (' cargo test ', S(D3)), ('12s', S(HI))])
        return g

    s = frame(True)
    bx, bw = LW + 1, W - LW - 2
    lx = bx + (bw - 30) // 2
    for i, row in enumerate(LOGO3):
        s.center(bx, bw, 9 + i, [(row, S(A, b=True))])
    s.center(bx, bw, 13, [(APP, S(HI, b=True)), (' ' + VER, S(D2))])
    s.center(bx, bw, 14, [(FOLDER, S(D3))])
    s.center(bx, bw, 15, [(MODEL, S(D3))])
    for i, line in enumerate(ways_block(S(A), S(D3), 18)):
        s.segs(lx, 18 + i, line)

    c = frame(False)
    lines = F(82).build()
    c.lines(LW + 2, 1, 82, 26, lines, bottom=True)
    px, pw, py = LW + 2, 60, 27
    c.box(px, py, pw, 8, S(A))
    c.segs(px + 1, py, [('[', S(A)), ('/', S(A, b=True)), (']─', S(A)), ('Commands', S(HI, b=True))])
    c.segsr(px + pw - 1, py, [('2 of 6', S(D3)), ('─', S(A))])
    c.segsr(px + pw - 1, py + 7, [('tab complete · enter run · esc close', S(D2)), ('─', S(A))])
    for i, (cmd, desc, src) in enumerate(MATCH + OTHER):
        y = py + 1 + i
        m = i < 2
        base = S(HI if i == 0 else TX) if m else S(D2)
        hi = S(A, b=True, u=True) if m else S(D2)
        left = cmd_segs(cmd, hi, base) if m else [(cmd, base)]
        left = padto(left, 16) + [(desc, S(D3) if m else S(D2))]
        c.segs(px + 2, y, lr(left, [(src, S(A) if m else S(D2))], pw - 4))
    c.paint(px + 1, py + 1, pw - 2, SEL)
    meta = dict(title='Lazygit panels',
                notes='Lazygit-style numbered rounded panels: a left column of Session, Chats, Files and a live '
                      'Tools timeline beside a big Chat panel; the focused Message panel is lit teal and the '
                      'command popup is a lazygit list. Paints only the selected row in lists.')
    return meta, [s, c]


# ---------------------------------------------------------------- pow-02
@variant
def v02():
    """k9s: info header + keys + logo, the chat as a resource table."""
    O, K, CY, MG, FR = '#ff9f43', '#5fafff', '#5fd7d7', '#d787d7', '#2f5f8f'
    SELBG = '#3a2a12'
    AG = '#a9c7e6'

    def header(g, start):
        rows = [('Folder:', FOLDER), ('Model:', MODEL), ('Mode:', MODE),
                ('Context:', '0%' if start else CTX), ('Cost:', '$0.00' if start else COST), ('H7 Rev:', VER)]
        for i, (k, v) in enumerate(rows):
            g.segs(1, i, [(k.ljust(10), S(O)), (v, S(HI, b=True))])
        keys = [[('<enter>', 'Send'), ('</>', 'Commands'), ('<ctrl-r>', 'Recent'), ('<?>', 'Help')],
                [('<esc>', 'Interrupt'), ('<tab>', 'Focus'), ('<ctrl-n>', 'New chat'), ('<ctrl-d>', 'Diff')]]
        for c, col in enumerate(keys):
            for i, (k, v) in enumerate(col):
                g.segs(46 + c * 24, i, [(k.ljust(10), S(K)), (v, S(D3))])
        for i, l in enumerate(LOGO5):
            g.segsr(119, i, [(l, S(O, b=True))])

    def ktitle(name, scope, count):
        return [(' ', P), (name, S(CY, b=True)), ('(', S(HI)), (scope, S(MG, b=True)), (')', S(HI)),
                ('[', S(HI)), (str(count), S(HI, b=True)), (']', S(HI)), (' ', P)]

    def crumbs(g, items):
        x = 1
        for i, it in enumerate(items):
            last = i == len(items) - 1
            st = S('#0c0c0c', bg=O, b=True) if last else S(HI, bg=FR)
            x = g.put(x, 39, f' <{it}> ', st) + 1

    def frame(start):
        g = Grid()
        header(g, start)
        g.box(0, 6, W, 30, S(FR), 'single')
        g.box(0, 36, W, 3, S(O), 'single')
        return g

    # start
    s = frame(True)
    s.center(0, W, 6, ktitle('chats', 'recent', 4))
    s.segs(2, 7, [('NAME'.ljust(70), S(HI, b=True)), ('TURNS'.ljust(10), S(HI, b=True)),
                  ('TOOLS'.ljust(10), S(HI, b=True))])
    s.segsr(118, 7, [('AGE↑', S(HI, b=True))])
    for i, ((name, ago, short), tn, tl) in enumerate(zip(RECENT, (6, 3, 9, 2), (14, 5, 31, 1))):
        st = S(AG)
        s.segs(2, 8 + i, [(name.ljust(70), st), (str(tn).ljust(10), st), (str(tl).ljust(10), st)])
        s.segsr(118, 8 + i, [(short, st)])
    s.center(0, W, 19, [('no chat open', S(HI, b=True))])
    s.center(0, W, 20, [('type a message below to start one', S(D3))])
    s.center(0, W, 22, [('<ctrl-r>', S(K)), (' recent   ', S(D3)), ('</>', S(K)), (' commands   ', S(D3)),
                        ('<?>', S(K)), (' shortcuts', S(D3))])
    s.segs(2, 37, [('❯ ', S(O, b=True)), ('█', S(O)), ('type a message', S(D2))])
    crumbs(s, ['h7-test', 'new'])
    s.segsr(119, 39, [(MODEL, S(D3)), ('  ', P), (MODE, S(D3)), (' ', P)])

    # chat
    c = frame(False)
    c.center(0, W, 6, ktitle('chat', 'h7-test', 6))
    COLW = 84
    c.segs(2, 7, [('ROLE'.ljust(8), S(HI, b=True)), ('WHAT', S(HI, b=True))])
    c.segs(94, 7, [('STATUS', S(HI, b=True))])
    c.segsr(118, 7, [('AGE↑', S(HI, b=True))])
    f = Fmt(COLW, acc=CY, ind=0)
    agent = S(AG)
    done = [('Completed', S(D2))]
    rows = [
        ('you', [(U1, S(HI, b=True))], [('Sent', S(D3))], '2m'),
        ('tool', [('read ', S(K)), ('hello.py', S(TX)), ('  6 lines', S(D2))], done, '2m'),
        ('tool', [('edit ', S(K)), ('hello.py', S(TX)), ('  +2 −1', S(D2))], done, '2m'),
    ]
    for kind, ln, text in EDIT['body']:
        rows.append(('', [(f'  {ln} ', S(D2)), (('+' if kind == 'add' else '-') + text,
                                                 S(ADD if kind == 'add' else DEL))], None, ''))
    rows += [
        ('tool', [('run  ', S(K)), ('python hello.py Ada', S(TX)), ('  → ', S(D2)), ('hello, Ada', S(TX))], done, '2m'),
        ('h7', f.md(P1, base=agent), [('Replied', S(D3))], '2m'),
        ('', [(HEAD, S(CY, b=True))], None, ''),
        ('', [('• ', S(O))] + f.md(B1, base=agent), None, ''),
        ('', [('• ', S(O))] + f.md(B2, base=agent), None, ''),
        ('', [], None, ''),
    ]
    for ln in CODE:
        rows.append(('', [('│ ', S(D1))] + pyhl(ln, f.syn), None, ''))
    rows += [
        ('you', [(U2, S(HI, b=True))], [('Sent', S(D3))], '14s'),
        ('tool', [('run  ', S(K)), ('cargo test', S(HI, b=True))], [(SPIN + ' Running', S(O, b=True))], '12s'),
    ]
    rolest = {'you': S(HI, b=True), 'h7': S(CY, b=True), 'tool': S(D3)}
    y = 8
    for role, what, status, age in rows:
        c.segs(2, y, [(role.ljust(8), rolest.get(role, P))] + clip(what, COLW))
        if status:
            c.segs(94, y, status)
        c.segsr(118, y, [(age, S(D3))])
        y += 1
    c.paint(1, y - 1, W - 2, SELBG)
    # command popup, k9s style table
    px, py, pw, ph = 2, 26, 78, 9
    c.box(px, py, pw, ph, S(O), 'single')
    c.center(px, pw, py, ktitle('commands', Q, 2))
    c.segs(px + 2, py + 1, [('COMMAND'.ljust(18), S(HI, b=True)), ('DESCRIPTION', S(HI, b=True))])
    c.segsr(px + pw - 2, py + 1, [('SOURCE', S(HI, b=True))])
    for i, (cmd, desc, src) in enumerate(MATCH + OTHER):
        yy = py + 2 + i
        m = i < 2
        st = S(O, b=True) if i == 0 else (S(AG) if m else S(D2))
        c.segs(px + 2, yy, [(cmd.ljust(18), st), (desc, st)])
        c.segsr(px + pw - 2, yy, [(src, st)])
    c.paint(px + 1, py + 2, pw - 2, SELBG)
    c.segs(2, 37, [('❯ ', S(O, b=True)), ('/mo', S(HI)), ('d', S('#0c0c0c', bg=O)), ('el', S(D2))])
    c.segsr(118, 37, [('<tab>', S(K)), (' accept', S(D2))])
    crumbs(c, ['h7-test', 'chat'])
    c.segsr(119, 39, [(SPIN, S(O, b=True)), (' cargo test ', S(TX)), ('12s', S(HI, b=True)),
                      ('   <esc>', S(K)), (' interrupt ', S(D3))])
    meta = dict(title='k9s resource table',
                notes='k9s grammar end to end: an info header with key hints and a block logo, the chat as a '
                      'sortable table (ROLE, WHAT, STATUS, AGE) so tools read as resources with states, a '
                      'commands(/mo)[2] popup table, ghost-text completion and breadcrumb chips. Paints the '
                      'selected row and the two crumb chips.')
    return meta, [s, c]


# ---------------------------------------------------------------- pow-03
@variant
def v03():
    """btop: titled rounded boxes, gradient meters, hints set into borders."""
    C1, C2 = '#a98bff', '#ff7eb6'
    BX, BR, BI = '#4e4370', '#3e5670', '#6e3f5c'
    RAIL = S('#3a3150')
    SEL = '#231c36'

    def title(g, x, y, segs, bc):
        g.segs(x, y, [('┐', S(bc))] + segs + [('┌', S(bc))])

    def btitle(g, x, y, segs, bc):
        g.segs(x, y, [('┘', S(bc))] + segs + [('└', S(bc))])

    def numt(n, name):
        return [(n + ' ', S(C2, b=True)), (name, S(HI, b=True))]

    class F(Fmt):
        acc = C2
        ind = 3
        bind = 0
        guide = [(' ', P), ('│', RAIL), ('      ', P)]
        codelabel = False
        codebar = '▌ '

        def pre(f):
            return [(' ', P), ('│', RAIL), (' ', P)]

        def user(f, t, tm):
            return [lr([(' ', P)] + grad('you', C1, C2, b=True) + [(' › ', S(C2)), (t, S(HI, b=True))],
                       [(tm, S(D2))], f.w - 1)]

        def tool_head(f, t):
            bars = {'read': '▌', 'edit': '█', 'run': '█▌'}
            bar = '███' if t['st'] == 'run' else bars[t['kind']]
            left = f.pre() + [f.icon(t), (' ', P), (t['kind'].ljust(5), S(C1)), (t['target'], S(HI)),
                              ('  ' + t['meta'], S(D2))]
            return lr(left, [(t['dur'].rjust(5), S(D2)), (' ', P)] + grad(bar.ljust(3), C1, C2), f.w)

        def heading(f, text):
            return [f.pre() + grad(text, C1, C2, b=True)]

        def code(f, lines):
            return [f.pre() + [(f.codebar, S('#4a3f6a'))] + pyhl(ln, f.syn) for ln in lines]

        def working(f):
            return [f.pre() + [('  ', P)] + grad('working', C1, C2) + [(' 12s', S(HI)),
                                                                        (' · esc to interrupt', S(D2))]]

    def frame(start):
        g = Grid()
        g.box(0, 0, 84, 37, S(BX))
        title(g, 2, 0, numt('1', 'chat'), BX)
        g.center(0, 84, 0, [('┐', S(BX)), ('14:01:56' if start else '14:04:13', S(D3)), ('┌', S(BX))])
        g.segsr(82, 0, [('┐', S(BX)), (APP + ' ' + VER, S(D3)), ('┌', S(BX))])
        g.box(84, 0, 36, 11, S(BR))
        title(g, 86, 0, numt('2', 'ctx'), BR)
        g.box(84, 11, 36, 26, S(BR))
        title(g, 86, 11, numt('3', 'recent' if start else 'tools'), BR)
        g.box(0, 37, W, 3, S(BI))
        title(g, 2, 37, numt('4', 'input'), BI)
        g.segsr(118, 37, [('┐', S(BI)), (MODEL + ' · ' + MODE, S(D3)), ('┌', S(BI))])
        x = 2
        for k, lab in [('enter', 'send'), ('/', 'commands'), ('ctrl+r', 'recent'), ('?', 'keys'),
                       ('esc', 'interrupt')]:
            btitle(g, x, 39, [(k, S(C2, b=True)), (' ' + lab, S(D3))], BI)
            x += len(k) + len(lab) + 4
        # ctx box
        frac = 0 if start else .12
        iw, ix = 32, 86
        g.segs(ix, 1, lr([('context', S(D3))], [('0%' if start else CTX, S(HI, b=True))], iw))
        g.segs(ix, 2, gmeter(iw, frac, C1, C2, S('#2a2438')))
        g.segs(ix, 3, lr([('tokens', S(D3))], [('0 / 200k' if start else '24.1k / 200k', S(TX))], iw))
        g.segs(ix, 5, lr([('cost', S(D3))], [('$0.00' if start else COST, S(HI, b=True))], iw))
        g.segs(ix, 6, lr([('turns · tools', S(D3))], [('0 · 0' if start else '2 · 4', S(TX))], iw))
        g.segs(ix, 7, lr([('model', S(D3))], [(MODEL, S(TX))], iw))
        g.segs(ix, 8, lr([('mode', S(D3))], [(MODE, S(TX))], iw))
        g.segs(ix, 9, lr([('folder', S(D3))], [('h7-test', S(TX))], iw))
        return g

    def subsep(g, y, name):
        g.put(84, y, '├' + '─' * 34 + '┤', S(BR))
        title(g, 86, y, [(name, S(HI, b=True))], BR)

    s = frame(True)
    for i, row in enumerate(LOGO5):
        s.center(0, 84, 8 + i, [(ch, S(mix(C1, C2, j / 13), b=True)) for j, ch in enumerate(row)])
    s.center(0, 84, 15, grad(APP, C1, C2, b=True) + [(' ' + VER, S(D2))])
    s.center(0, 84, 16, [(FOLDER, S(D3))])
    s.center(0, 84, 17, [(MODEL, S(D3))])
    for i, (k, d) in enumerate(WAYS):
        s.segs(27, 20 + i, [(k.ljust(18), S(C2, b=True)), (d, S(D3))])
    for i, (name, ago, short) in enumerate(RECENT):
        s.segs(86, 12 + i, lr([('› ' if i == 0 else '  ', S(C2)), (name, S(HI if i == 0 else TX))],
                               [(ago, S(D2))], 32))
    s.paint(85, 12, 34, SEL)
    subsep(s, 18, 'files')
    s.segs(86, 19, [('nothing touched yet', S(D2))])
    s.segs(2, 38, [('█', S(C2)), ('type a message', S(D2))])

    c = frame(False)
    c.lines(1, 1, 81, 27, F(81).build(), bottom=True)
    px, py, pw = 2, 28, 58
    c.box(px, py, pw, 8, S(BI))
    title(c, px + 2, py, [('commands', S(HI, b=True))], BI)
    c.segsr(px + pw - 2, py, [('┐', S(BI)), ('2 of 6', S(D3)), ('┌', S(BI))])
    for i, (cmd, desc, src) in enumerate(MATCH + OTHER):
        y = py + 1 + i
        m = i < 2
        if i == 0:
            left = [('► ', S(C2, b=True))] + grad(cmd.ljust(16), C1, C2, b=True) + [(desc, S(HI))]
        elif m:
            left = [('  ', P)] + cmd_segs(cmd, S(C2, b=True), S(TX)) + [(' ' * (16 - len(cmd)) + desc, S(D3))]
        else:
            left = [('  ' + cmd.ljust(16) + desc, S(D2))]
        c.segs(px + 2, y, lr(left, [(src, S(C1) if m else S(D2))], pw - 4))
    c.paint(px + 1, py + 1, pw - 2, SEL)
    c.segs(2, 38, [('/mo', S(HI)), ('█', S(C2))])
    # tools panel
    c.segs(86, 12, lr([('   tool  target', S(D3, b=True))], [('time', S(D3, b=True)), ('    ', P)], 32))
    bars = ['▌', '█', '█▌', '███']
    for i, t in enumerate(TOOLS1 + [CARGO]):
        ic = (SPIN, S(C2, b=True)) if t['st'] == 'run' else ('✓', S(OKC))
        c.segs(86, 13 + i, lr([(' ', P), ic, (' ', P), (t['kind'].ljust(6), S(C1)),
                               (t['target'][:15], S(HI if t['st'] == 'run' else TX))],
                              [(t['dur'].rjust(5) + ' ', S(D2))] + grad(bars[i].ljust(3), C1, C2), 32))
    c.paint(85, 16, 34, SEL)
    subsep(c, 18, 'files')
    c.segs(86, 19, lr([('M ', S('#e5c07b')), ('hello.py', S(TX))], [('+2', S(ADD)), (' ', P), ('−1', S(DEL))], 32))
    subsep(c, 21, 'output')
    for i, (a, b) in enumerate(CARGO_OUT[1:]):
        line = (a.strip() + b) if a else b
        st = S(OKC, b=True) if a else S(D3)
        if a:
            c.segs(86, 22 + i, [(a.strip(), st), (b, S(D3))], 32)
        else:
            c.segs(86, 22 + i, [(line, S(D3))], 32)
    c.put(86 + len(CARGO_OUT[-1][1]), 22 + len(CARGO_OUT) - 2, SPIN, S(C2, b=True))
    meta = dict(title='btop boxes',
                notes='btop look: rounded boxes with ┐titles┌ set into the borders, a violet-to-pink gradient '
                      'for meters, headings and the selected command, key hints cut into the input box bottom '
                      'border, and a right column with ctx meters, a tools table with duration bars and live '
                      'cargo output. Agent text hangs off a faint rail. Paints only selected rows.')
    return meta, [s, c]


# ---------------------------------------------------------------- pow-04
@variant
def v04():
    """tmux: panes with border titles, a live tools pane, the classic green status bar."""
    G = '#87d75f'
    PB = '#5f87af'
    BAR = S('#0c0c0c', bg=G)

    class F(Fmt):
        acc = G
        bind = 4

        def user(f, t, tm):
            return [lr([('h7-test ', S(PB)), ('❯ ', S(G, b=True)), (t, S(HI, b=True))], [(tm, S(D2))], f.w)]

        def tool_head(f, t):
            return f.pre() + [('[', S(D2)), (t['kind'], S(G)), (']', S(D2)), (' ', P), (t['target'], S(HI)),
                              ('  ' + t['meta'], S(D2))]

        def heading(f, text):
            return [f.pre() + [(text, S(HI, b=True, u=True))]]

        def working(f):
            return [f.pre() + [('  ', P), (SPIN, S(G, b=True)), (' 12s', S(HI)), (' · esc to interrupt', S(D2))]]

    def frame(start):
        g = Grid()
        act, ina = S(G), S(D1)
        g.hl(0, 0, 80, act)
        g.put(80, 0, '┬', act)
        g.hl(81, 0, 39, ina)
        g.vl(80, 1, 38, act)
        g.put(80, 19, '├', act)
        g.hl(81, 19, 39, ina)
        g.segs(2, 0, [(' 0: ', act), ('new' if start else 'chat', S(HI, b=True)), (' ', P)])
        g.segs(83, 0, [(' 1: ', S(D3)), ('recent' if start else 'tools', S(D3)), (' ', P)])
        g.segs(83, 19, [(' 2: ', S(D3)), ('keys' if start else 'context', S(D3)), (' ', P)])
        g.fill(0, 39, W, 1, ' ', BAR)
        g.put(0, 39, '[h7-test] ', BAR)
        if start:
            g.put(10, 39, '0:new*', S('#0c0c0c', bg=G, b=True))
        else:
            x = g.put(10, 39, '0:chat*', S('#0c0c0c', bg=G, b=True))
            g.put(x, 39, '  1:diff  2:shell-', BAR)
        right = (f'"{MODEL}" 0% $0.00 {MODE}  14:01 14-Dec-26' if start
                 else f'"{MODEL}" {CTX} {COST} {MODE}  14:04 14-Dec-26')
        g.segsr(119, 39, [(right, BAR)])
        return g

    s = frame(True)
    for i, row in enumerate(LOGO5):
        s.center(0, 80, 9 + i, [(row, S(G, b=True))])
    s.center(0, 80, 16, [(APP, S(HI, b=True)), (' ' + VER, S(D2))])
    s.center(0, 80, 17, [(FOLDER, S(D3))])
    s.center(0, 80, 18, [(MODEL, S(D3))])
    for i, (k, d) in enumerate(WAYS):
        s.segs(24, 21 + i, [(k.ljust(18), S(G)), (d, S(D3))])
    s.segs(1, 38, [('h7-test ', S(PB)), ('❯ ', S(G, b=True)), ('█', S(G)), ('type a message', S(D2))])
    for i, (name, ago, _) in enumerate(RECENT):
        s.segs(82, 1 + i, lr([(f'({i}) ', S(G)), ('- ', S(D2)), (name, S(TX))], [(ago, S(D2))], 37))
    keys = [('enter', 'send'), ('/', 'commands'), ('ctrl+r', 'recent chats'), ('?', 'all shortcuts'),
            ('esc', 'interrupt'), ('ctrl+b o', 'next pane'), ('ctrl+b z', 'zoom pane')]
    for i, (k, d) in enumerate(keys):
        s.segs(82, 20 + i, [(k.ljust(10), S(G)), (d, S(D3))])

    c = frame(False)
    c.lines(1, 1, 78, 26, F(78).build(), bottom=True)
    # display-menu
    px, py, pw = 3, 28, 64
    c.box(px, py, pw, 9, S(D3), 'single')
    c.center(px, pw, py, [(' commands ', S(HI, b=True))])
    items = MATCH + [None] + OTHER
    y = py + 1
    for i, it in enumerate(items):
        if it is None:
            c.put(px, y, '├' + '─' * (pw - 2) + '┤', S(D3))
            y += 1
            continue
        cmd, desc, src = it
        m = i < 2
        st = S(TX) if m else S(D2)
        key = f'({i + 1})' if m else ''
        left = [(' ', P)] + (cmd_segs(cmd, S(G, b=True), st) if m else [(cmd, st)])
        left = padto(left, 17) + [(desc, S(D3) if m else S(D2))]
        c.segs(px + 1, y, lr(left, [(src.ljust(7), S(D3) if m else S(D2)), (key.rjust(4) + ' ', S(G))], pw - 2))
        y += 1
    c.recolor(px + 1, py + 1, pw - 2, fg='#0c0c0c', bg=G)
    c.segs(1, 38, [('h7-test ', S(PB)), ('❯ ', S(G, b=True)), ('/mo', S(HI)), ('█', S(G))])
    # tools pane: a live log
    log = [('14:02:11', 'read', 'hello.py', ('ok', S(OKC))), ('14:02:12', 'edit', 'hello.py', ('ok', S(OKC))),
           ('14:02:13', 'run', 'python hello.py Ada', ('exit 0', S(OKC))),
           ('14:04:01', 'run', 'cargo test', (SPIN, S(G, b=True)))]
    for i, (tm, k, tg, (r, rs)) in enumerate(log):
        c.segs(82, 1 + i, lr([(tm + ' ', S(D2)), (k.ljust(5), S(G)), (tg, S(TX))], [(r, rs)], 37))
    for i, (a, b) in enumerate(CARGO_OUT):
        c.segs(82, 6 + i, [(a, S(OKC, b=True)), (b, S(D3))], 37)
    c.put(82 + len(CARGO_OUT[-1][1]), 6 + len(CARGO_OUT) - 1, SPIN, S(G, b=True))
    ctx = [
        [('tokens   ', S(D2)), ('24.1k / 200k', S(TX))],
        [('context  ', S(D2))] + meter(16, .12, S(G), S(D1)) + [(' 12%', S(TX))],
        [('cost     ', S(D2)), (COST, S(TX))],
        [('mode     ', S(D2)), (MODE, S(TX))],
        [('model    ', S(D2)), (MODEL, S(TX))],
        [],
        [('files', S(D3, b=True))],
        lr([('M ', S('#e5c07b')), ('hello.py', S(TX))], [('+2', S(ADD)), (' ', P), ('−1', S(DEL))], 30),
    ]
    c.lines(82, 20, 37, 18, ctx)
    meta = dict(title='tmux panes',
                notes='A tmux session: the chat pane plus a live tools pane (timestamped log, then streaming '
                      'cargo output) and a context pane, titled in the pane borders, with the active border '
                      'green. You type at a shell-style prompt; the / menu is a tmux display-menu with (m) '
                      'shortcuts. Paints the one-row green status bar and the selected menu item.')
    return meta, [s, c]


# ---------------------------------------------------------------- pow-05
@variant
def v05():
    """ranger: miller columns (chats > events > preview), a full-width key drawer."""
    B, G = '#5fafff', '#87d75f'
    SELP = '#1d3350'
    KC = {'you': S(B, b=True), 'read': S('#87d7af'), 'edit': S('#87d7af'), 'run': S('#87d7af'),
          'h7': S('#d7d7af')}

    class F(Fmt):
        acc = B
        bind = 6

        def user(f, t, tm):
            return [lr([('› ', S(B, b=True)), (t, S(B, b=True))], [(tm, S(D2))], f.w)]

        def heading(f, text):
            return [f.pre() + [(text, S(HI, b=True))]]

    def frame(g, path_tail, sel_tail):
        g.segs(0, 0, [('h7 ', S(G, b=True)), (FOLDER + '\\' + path_tail, S(B, b=True)), (sel_tail, S(HI, b=True))])

    def cols(g, y0, y1):
        g.vl(21, y0, y1 - y0, S(D1))
        g.vl(51, y0, y1 - y0, S(D1))

    # start
    s = Grid()
    frame(s, '', '')
    cols(s, 2, 38)
    for i, it in enumerate(['chats', 'commands', 'plugins', 'settings']):
        s.segs(1, 2 + i, [(it.ljust(20), S(B, b=True))])
    s.recolor(1, 2, 20, bg=SELP)
    s.segs(23, 2, [(' + new chat'.ljust(27), S('#0c0c0c', bg=B, b=True))])
    for i, (name, ago, short) in enumerate(RECENT):
        s.segs(23, 3 + i, lr([(' ' + name, S(B, b=True))], [(short + ' ', S(D2))], 27))
    for i, row in enumerate(LOGO5):
        s.segs(55, 3 + i, [(row, S(B, b=True))])
    s.segs(55, 9, [(APP, S(HI, b=True)), (' ' + VER, S(D2))])
    s.segs(55, 10, [(FOLDER, S(D3))])
    s.segs(55, 11, [(MODEL + ' · ' + MODE, S(D3))])
    s.segs(55, 13, [('new chat', S(HI, b=True)), ('  ·  nothing here yet', S(D2))])
    for i, line in enumerate(ways_block(S(B), S(D3), 18)):
        s.segs(55, 15 + i, line)
    s.segs(0, 38, lr([(MODE, S(G)), ('  ' + MODEL, S(TX)), ('  2026-12-14 14:01', S(D2))],
                     [('0% context  $0.00', S(TX)), ('    1/5  All ', S(D2))], W))
    s.segs(0, 39, [('❯ ', S(B, b=True)), ('█', S(B)), ('type a message', S(D2))])

    # chat
    c = Grid()
    frame(c, 'chats\\', U1)
    cols(c, 2, 34)
    for i, name in enumerate([U1] + [r[0] for r in RECENT]):
        c.segs(1, 2 + i, [(name, S(B, b=True))], 20)
    c.recolor(1, 2, 20, bg=SELP)
    evs = [('you', U1, ''), ('read', 'hello.py', '6 ln'), ('edit', 'hello.py', '+2 −1'),
           ('run', 'python hello.py Ada', 'ok'), ('h7', "I'll update hello.py", '9 ln'),
           ('you', U2, ''), ('run', 'cargo test', SPIN + ' 12s')]
    for i, (k, t, info) in enumerate(evs):
        c.segs(23, 2 + i, lr([(' ' + k.ljust(5), KC[k]), (t, S(TX))], [(info + ' ', S(D2))], 27))
    c.recolor(23, 8, 27, fg='#0c0c0c', bg=B, b=True)
    c.lines(53, 2, 66, 32, F(66).build())
    # drawer
    c.hl(0, 34, W, S(D1))
    c.segs(2, 34, [(' commands ', S(HI, b=True)), ('matching ', S(D2)), (Q, S(B, b=True)),
                   (' · 2 of 6 ', S(D2))])
    items = MATCH + OTHER
    for i, (cmd, desc, src) in enumerate(items):
        col, row = divmod(i, 3)
        m = i < 2
        x, y = 2 + col * 60, 35 + row
        mark = ('› ', S(B, b=True)) if i == 0 else ('  ', P)
        left = [mark] + (cmd_segs(cmd, S(B, b=True, u=True), S(HI if i == 0 else TX)) if m else [(cmd, S(D2))])
        left = padto(left, 18) + [(desc, S(D3) if m else S(D2))]
        c.segs(x, y, lr(left, [(src, S(G) if m else S(D2))], 56))
    c.segs(0, 38, lr([(MODE, S(G)), ('  ' + MODEL, S(TX)), ('  2026-12-14 14:04', S(D2))],
                     [(CTX + ' context  ' + COST, S(TX)), ('    7/7  Bot ', S(D2))], W))
    c.segs(0, 39, [('❯ ', S(B, b=True)), ('/mo', S(HI)), ('█', S(B))])
    meta = dict(title='Ranger columns',
                notes='Miller columns like ranger: chats, then the events of the open chat as a file-like list '
                      '(you, read, edit, run, h7) with sizes, then a preview column holding the transcript. The '
                      '/ menu is a full-width key drawer that pushes the columns up; status sits in a ranger '
                      'statusbar over the input. Paints only the selected entries.')
    return meta, [s, c]


# ---------------------------------------------------------------- pow-06
@variant
def v06():
    """A timeline gutter: times and nodes down the left, a context column on the right."""
    A = '#56d4f0'
    NODE = 'node'

    def node(kind, tm=''):
        return ('', (NODE, kind, tm))

    class F(Fmt):
        acc = A
        ind = 0
        bind = 4
        codelabel = False

        def user(f, t, tm):
            return [[node('user', tm), (t, S(HI, b=True))]]

        def tool_head(f, t):
            return [node('run' if t['st'] == 'run' else 'tool'), (t['kind'].ljust(5), S(A)),
                    (t['target'], S(HI)), ('  ' + t['meta'], S(D2))]

        def para(f, text):
            ls = super().para(text)
            ls[0] = [node('agent')] + ls[0]
            return ls

        def working(f):
            return [[('     working ', S(D3)), ('12s', S(HI)), (' · esc to interrupt', S(D2))]]

    def gutter_place(g, lines, y0, h):
        lines = lines[-h:]
        y = y0 + h - len(lines)
        first = last = None
        marks = {}
        for i, line in enumerate(lines):
            if line and line[0][0] == '' and isinstance(line[0][1], tuple) and line[0][1][:1] == (NODE,):
                _, kind, tm = line[0][1]
                marks[y + i] = (kind, tm)
                line = line[1:]
                first = y + i if first is None else first
                last = y + i
            g.segs(10, y + i, line, 76)
        for yy in range(first, last + 1):
            g.put(7, yy, '│', S(D1))
        for yy, (kind, tm) in marks.items():
            ch, st = {'user': ('◆', S(A, b=True)), 'tool': ('●', S(OKC)), 'run': (SPIN, S(A, b=True)),
                      'agent': ('○', S(HI))}[kind]
            g.put(7, yy, ch, st)
            if tm:
                g.put(1, yy, tm, S(D2))
        return last

    def frame(start):
        g = Grid()
        right = [(MODEL, S(TX)), (' · ', S(D2)), (MODE, S(TX)), (' ', P)]
        left = [(' h7 ', S(A, b=True)), ('▸ ', S(D2)), ('h7-test', S(TX))]
        if not start:
            left += [(' ▸ ', S(D2)), (U1, S(HI))]
        g.segs(0, 0, lr(left, right, W))
        g.hl(0, 1, W, S(D1))
        g.put(87, 1, '┬', S(D1))
        g.vl(87, 2, 34, S(D1))
        g.hl(0, 36, W, S(D1))
        g.put(87, 36, '┴', S(D1))
        g.put(9, 37, '▌', S(A))
        g.put(9, 38, '▌', S(A))
        hints = [('enter', 'send'), ('/', 'commands'), ('ctrl+r', 'recent'), ('?', 'keys'), ('esc', 'interrupt')]
        x = 1
        for k, d in hints:
            x = g.segs(x, 39, [(k, S(A)), (' ' + d, S(D2))]) + 3
        return g

    def side(g, y, title, right=None):
        g.segs(89, y, lr([(title, S(D3, b=True))], right or [], 30))

    s = frame(True)
    for i, row in enumerate(LOGO3):
        s.segs(10, 8 + i, [(row, S(A, b=True))])
    s.segs(10, 12, [(APP, S(HI, b=True)), (' ' + VER, S(D2))])
    s.segs(10, 13, [(FOLDER, S(D3))])
    s.segs(10, 14, [(MODEL, S(D3))])
    for i, line in enumerate(ways_block(S(A), S(D3), 18)):
        s.segs(10, 17 + i, line)
    s.put(7, 37, '◇', S(A))
    s.put(1, 37, 'now', S(D2))
    s.segs(11, 37, [('█', S(A)), ('type a message', S(D2))])
    s.segs(11, 38, [('shift+enter for a new line', S(D1))])
    side(s, 3, 'RECENT')
    for i, (name, ago, short) in enumerate(RECENT):
        s.put(89, 4 + i * 2, '◇' if i else '◆', S(A) if i == 0 else S(D3))
        if i < 3:
            s.put(89, 5 + i * 2, '│', S(D1))
        s.segs(91, 4 + i * 2, lr([(name, S(TX))], [(short, S(D2))], 28))
    side(s, 13, 'CONTEXT', [('0%', S(TX))])
    s.segs(89, 14, meter(30, 0, S(A), S(D1)))
    side(s, 16, 'COST', [('$0.00', S(TX))])

    c = frame(False)
    lines = F(76).build()
    gutter_place(c, lines, 2, 26)
    c.hl(10, 28, 76, S(D1))
    c.segs(12, 28, [(' commands ', S(D3, b=True)), ('2 of 6 ', S(D2))])
    for i, (cmd, desc, src) in enumerate(MATCH + OTHER):
        y = 29 + i
        m = i < 2
        if i == 0:
            left = [('▌ ', S(A))] + cmd_segs(cmd, S(A, b=True), S(HI, b=True))
        elif m:
            left = [('  ', P)] + cmd_segs(cmd, S(A, b=True), S(TX))
        else:
            left = [('  ' + cmd, S(D2))]
        left = padto(left, 18) + [(desc, S(HI) if i == 0 else S(D3) if m else S(D2))]
        c.segs(10, y, lr(left, [(src, S(A) if m else S(D2))], 76))
    c.segs(11, 37, [('/mo', S(HI)), ('█', S(A))])
    c.vl(7, 27, 9, S(D1))
    c.put(7, 36, '┼', S(D1))
    c.put(7, 37, '◇', S(A))
    c.put(1, 37, 'now', S(D2))
    side(c, 3, 'CONTEXT', [(CTX, S(HI, b=True))])
    c.segs(89, 4, meter(30, .12, S(A), S(D1)))
    c.segs(89, 5, [('24.1k of 200k tokens', S(D2))])
    side(c, 7, 'COST', [(COST, S(HI, b=True))])
    c.segs(89, 8, [('2 turns · 4 tools', S(D2))])
    side(c, 10, 'FILES', [('1', S(D3))])
    c.segs(89, 11, lr([('M ', S('#e5c07b')), ('hello.py', S(TX))], [('+2', S(ADD)), (' ', P), ('−1', S(DEL))], 30))
    side(c, 13, 'TOOLS', [('1 running', S(A))])
    for i, t in enumerate(TOOLS1 + [CARGO]):
        ic = (SPIN, S(A, b=True)) if t['st'] == 'run' else ('●', S(OKC))
        c.segs(89, 14 + i, lr([ic, (' ', P), (t['kind'].ljust(5), S(A)), (t['target'][:16], S(TX))],
                              [(t['dur'], S(D2))], 30))
    side(c, 19, 'KEYS')
    for i, (k, d) in enumerate([('tab', 'complete'), ('enter', 'run command'), ('esc', 'close menu'),
                                ('ctrl+r', 'recent chats')]):
        c.segs(89, 20 + i, [(k.ljust(8), S(A)), (d, S(D3))])
    meta = dict(title='Timeline gutter',
                notes='A vertical timeline down the left: timestamps and nodes (◆ you, ○ h7, ● tool, spinner '
                      'for running) joined by a thin line, so turns read as events in time. A quiet right '
                      'column holds context, cost, files, tools and keys. The / menu grows up from a tall ▌ '
                      'input as an unboxed list. No painted cells.')
    return meta, [s, c]


# ---------------------------------------------------------------- pow-07
@variant
def v07():
    """htop: bracket meters, tree-drawn tool calls, painted F-key bar."""
    R, CL = '#ff5f5f', '#5fd7ff'
    BAND = '#2a1717'
    KEYBG = '#5fafaf'

    def hmeter(g, x, y, label, frac, val, color):
        inner = 50
        n = round(inner * frac)
        bars = '|' * n
        g.segs(x, y, [(label.rjust(3), S(CL)), ('[', S(HI, b=True)), (bars, S(color)),
                      (' ' * (inner - n - len(val)), P), (val, S(D3)), (']', S(HI, b=True))])

    def frame(start):
        g = Grid()
        z = start
        hmeter(g, 1, 0, 'ctx', 0 if z else .12, '0.0%' if z else '12.0%', '#5fd75f')
        hmeter(g, 1, 1, 'tok', 0 if z else .12, '0/200k' if z else '24.1k/200k', '#5f87ff')
        hmeter(g, 1, 2, 'usd', 0 if z else .04, '$0.00' if z else '$0.04', R)
        info = [('Model: ', MODEL), ('Mode: ', MODE),
                ('Turns: ', '0, 0 tools' if z else '2, 4 tools; 1 running'), ('Folder: ', FOLDER)]
        for i, (k, v) in enumerate(info):
            g.segs(62, i, [(k, S(CL)), (v, S(HI, b=True) if i < 2 else S(TX))])
        keys = [('?', 'Help'), ('/', 'Cmds'), ('^R', 'Recent'), ('^N', 'New'), ('Tab', 'Focus'),
                ('Esc', 'Stop'), ('^C', 'Quit')]
        x = 0
        for k, lab in keys:
            x = g.put(x, 39, k, S(HI, b=True))
            x = g.put(x, 39, lab.ljust(7), S('#0c0c0c', bg=KEYBG))
        g.paint(x, 39, W - x, KEYBG)
        g.segsr(119, 39, [(APP + ' ' + VER + ' ', S('#0c0c0c', bg=KEYBG))])
        return g

    def header(g, y, cols, w):
        g.segs(0, y, [(cols.ljust(w), S('#0c0c0c', bg=R, b=True))])

    s = frame(True)
    header(s, 5, '  #  AGE        CHAT', W)
    for i, (name, ago, short) in enumerate(RECENT):
        s.segs(0, 6 + i, [(f'  {i + 1}  ', S(D3)), (ago.ljust(11), S(CL)), (name, S(TX))])
    s.recolor(0, 6, W, fg='#0c0c0c', bg=CL)
    for i, line in enumerate(ways_block(S(HI, b=True), S(D3), 18)):
        s.segs(5, 13 + i, line)
    s.segs(5, 18, [('a new chat starts when you send the first message', S(D2))])
    s.segs(0, 38, [(' Send ', S('#0c0c0c', bg=R, b=True)), (' ', P), ('█', S(R)), ('type a message', S(D2))])

    c = frame(False)
    L = []

    def band(t, tm):
        return ('band', lr([(' you ', S(R, b=True)), (' ', P), (t, S(HI, b=True))], [(tm + ' ', S(D2))], W))

    def tl(lead, segs, right=None):
        segs = [(lead, S(CL, b=True) if lead.strip() else P)] + segs
        return ('', lr(segs, right or [], W - 1) if right else segs)

    syn = Fmt.syn
    f = Fmt(100, acc=R)
    L.append(band(U1, T1))
    tools = [(READ, '├─'), (EDIT, '├─'), (RUN, '├─')]
    for i, (t, br) in enumerate(tools):
        L.append(tl(' h7  ' if i == 0 else '     ', [(br + ' ', S(D2)), ('✓ ', S(OKC)), (t['kind'].ljust(6), S(CL)),
                                                    (t['target'], S(HI))], [(t['meta'], S(D3))]))
        for kind, ln, text in t['body']:
            if kind == 'out':
                L.append(tl('     ', [('│       → ', S(D2)), (text, S(TX))]))
            else:
                L.append(tl('     ', [('│     ', S(D2)), (f'{ln} ', S(D2)),
                                      (('+' if kind == 'add' else '-') + text, S(ADD if kind == 'add' else DEL))]))
    L.append(tl('     ', [('└─ ', S(D2)), ('¶ ', S(R)), ('reply', S(CL))]))
    body = [f.md(P1), [], [(HEAD, S(HI, b=True, u=True))], [('• ', S(R))] + f.md(B1, code=S(CL)),
            [('• ', S(R))] + f.md(B2, code=S(CL)), []] + [[('│ ', S(D1))] + pyhl(x, syn) for x in CODE]
    for b in body:
        L.append(tl('        ', b))
    L.append(('', []))
    L.append(band(U2, T2))
    L.append(tl(' h7  ', [('└─ ', S(D2)), (SPIN + ' ', S(R, b=True)), ('run'.ljust(6), S(CL)), ('cargo test', S(HI, b=True))],
                [('12s', S(HI)), (' · esc to interrupt', S(D2))]))
    rows = L[-24:]
    for i, (kind, segs) in enumerate(rows):
        y = 5 + i
        c.segs(0, y, segs, W)
        if kind == 'band':
            c.paint(0, y, W, BAND)
    header(c, 30, '  COMMAND         SOURCE   DESCRIPTION', 70)
    for i, (cmd, desc, src) in enumerate(MATCH + OTHER):
        m = i < 2
        st = S(TX) if m else S(D2)
        segs = [('  ', P)] + (cmd_segs(cmd, S(R, b=True), st) if m else [(cmd, st)])
        c.segs(0, 31 + i, padto(segs, 18) + [(src.ljust(9), S(CL) if m else S(D2)), (desc, st)])
    c.recolor(0, 31, 70, fg='#0c0c0c', bg=CL)
    c.segs(0, 38, [(' Send ', S('#0c0c0c', bg=R, b=True)), (' ', P), ('/mo', S(HI)), ('█', S(R))])
    c.segsr(119, 38, [(SPIN, S(R, b=True)), (' cargo test 12s ', S(D3))])
    meta = dict(title='htop meters and tree',
                notes='htop all the way: bracket meters for context, tokens and spend over a header line, tool '
                      'calls drawn as a process tree under each h7 turn, your messages as highlighted band rows, '
                      'a column-headed command list with a cyan selection, and the F-key bar. Paints the user '
                      'bands, header rows, selection and the bottom key bar.')
    return meta, [s, c]


# ---------------------------------------------------------------- pow-08
@variant
def v08():
    """Split: chat on the left, an inspector for the selected tool call on the right."""
    M = '#d16ee8'
    SELB = '#2a1830'
    CW, IX, IW = 63, 67, 52

    class F(Fmt):
        acc = M
        ind = 0
        bind = 3
        lnum = False
        n = 0

        def user(f, t, tm):
            return [lr([(tm, S(D2))], [(t, S(HI, b=True)), (' ', P), ('▐', S(M))], f.w)]

        def tool_head(f, t):
            F.n += 1
            sel = t['st'] == 'run'
            ic = (SPIN, S(M, b=True)) if sel else ('✓', S(OKC))
            return lr([('▸' if sel else ' ', S(M, b=True)), (f'[{F.n}] ', S(M if sel else D2)),
                       (t['kind'].ljust(5), S(M)), (t['target'], S(HI if sel else TX))],
                      [(t['meta'].ljust(8), S(D2)), ic], f.w)

        def working(f):
            return [[('      ', P), ('working ', S(D3)), ('12s', S(HI)), (' · esc to interrupt', S(D2))]]

    def frame(start, rtitle):
        g = Grid()
        g.segs(1, 0, [('chat', S(M, b=True)), ('  ' + ('new' if start else U1), S(D3))])
        g.segs(IX, 0, rtitle)
        g.hl(0, 1, W, S(D1))
        g.put(65, 1, '┬', S(D1))
        g.vl(65, 2, 34, S(D1))
        g.hl(0, 36, W, S(D1))
        g.put(65, 36, '┴', S(D1))
        keys = [('enter', 'send'), ('/', 'commands'), ('tab', 'inspector'), ('ctrl+r', 'recent'), ('?', 'keys')]
        x = 1
        for k, d in keys:
            x = g.segs(x, 39, [(k, S(M)), (' ' + d, S(D2))]) + 3
        z = start
        st = [(MODEL, S(TX)), ('  │  ', S(D1)), (MODE, S(TX)), ('  │  ', S(D1)),
              ('0%' if z else CTX, S(TX)), (' ctx', S(D2)), ('  │  ', S(D1)), ('$0.00' if z else COST, S(TX)), (' ', P)]
        g.segsr(W, 39, st)
        return g

    s = frame(True, [('recent', S(M, b=True)), ('  4 chats', S(D3))])
    for i, row in enumerate(LOGO5):
        s.segs(3, 5 + i, [(row, S(M, b=True))])
    s.segs(3, 11, [(APP, S(HI, b=True)), (' ' + VER, S(D2))])
    s.segs(3, 12, [(FOLDER, S(D3))])
    s.segs(3, 13, [(MODEL, S(D3))])
    for i, line in enumerate(ways_block(S(M), S(D3), 18)):
        s.segs(3, 16 + i, line)
    turns = ['6 turns · 14 tools', '3 turns · 5 tools', '9 turns · 31 tools', '2 turns · 1 tool']
    for i, ((name, ago, _), tt) in enumerate(zip(RECENT, turns)):
        y = 3 + i * 3
        s.segs(IX, y, lr([('▸ ' if i == 0 else '  ', S(M, b=True)), (name, S(HI if i == 0 else TX, b=i == 0))],
                         [(ago, S(D2))], IW))
        s.segs(IX, y + 1, [('  ' + tt, S(D2))])
    s.segs(IX, 16, [('enter', S(M)), (' open  ', S(D2)), ('d', S(M)), (' delete  ', S(D2)), ('/', S(M)),
                    (' filter', S(D2))])
    s.segs(1, 38, [('▸ ', S(M, b=True)), ('█', S(M)), ('type a message', S(D2))])

    c = frame(False, [('inspector', S(M, b=True)), ('  4 · run cargo test', S(D3))])
    F.n = 0
    c.lines(1, 2, CW, 26, F(CW).build(), bottom=True)
    for y in range(2, 28):
        if c.c[y][1][0] == '▸':
            c.paint(1, y, CW, SELB)
    # inspector
    ins = [
        [('run  ', S(M, b=True)), ('cargo test', S(HI, b=True))],
        [],
        [('status   ', S(D2)), (SPIN + ' running', S(M, b=True)), ('  12s', S(HI))],
        [('cwd      ', S(D2)), (FOLDER, S(TX))],
        [('started  ', S(D2)), ('14:04:01', S(TX))],
        [],
        [('output ', S(D3, b=True)), ('─' * (IW - 7), S(D1))],
    ]
    for a, b in CARGO_OUT:
        ins.append([(a, S(OKC, b=True)), (b, S(TX if a else D3))])
    ins[-1] = ins[-1] + [(SPIN, S(M, b=True))]
    ins += [[], [('files ', S(D3, b=True)), ('─' * (IW - 6), S(D1))],
            lr([('M ', S('#e5c07b')), ('hello.py', S(TX))], [('+2', S(ADD)), (' ', P), ('−1', S(DEL))], IW),
            [], [('esc', S(M)), (' interrupt  ', S(D2)), ('o', S(M)), (' full log  ', S(D2)), ('y', S(M)),
                 (' copy', S(D2))]]
    c.lines(IX, 2, IW, 34, ins)
    # two-pane command menu
    px, py, pw, ph = 1, 28, CW, 8
    lw = 24
    c.box(px, py, pw, ph, S(M))
    c.put(px + lw, py, '┬', S(M))
    c.vl(px + lw, py + 1, ph - 2, S(M))
    c.put(px + lw, py + ph - 1, '┴', S(M))
    c.segs(px + 2, py, [(' ' + Q + ' ', S(HI, b=True))])
    c.segsr(px + pw - 2, py, [(' 2 of 6 ', S(D3))])
    for i, (cmd, desc, src) in enumerate(MATCH + OTHER):
        m = i < 2
        left = [('▸ ' if i == 0 else '  ', S(M, b=True))] + (
            cmd_segs(cmd, S(M, b=True), S(HI if i == 0 else TX)) if m else [(cmd, S(D2))])
        c.segs(px + 1, py + 1 + i, lr(left, [(src + ' ', S(M) if m else S(D2))], lw - 1))
    c.paint(px + 1, py + 1, lw - 1, SELB)
    det = [[('/model', S(HI, b=True))], [('switch the model', S(TX))], [],
           [('current  ', S(D2)), (MODEL, S(TX))], [('usage    ', S(D2)), ('/model <name>', S(TX))],
           [('source   ', S(D2)), ('h7, built in', S(TX))]]
    c.lines(px + lw + 2, py + 1, pw - lw - 3, ph - 2, det)
    c.segs(1, 38, [('▸ ', S(M, b=True)), ('/mo', S(HI)), ('█', S(M))])
    meta = dict(title='Split inspector',
                notes='Two panes: a compact chat where tool calls are numbered one-liners and your messages sit '
                      'right-aligned against a magenta ▐ edge, and an inspector showing the selected call live '
                      '(status, cwd, streaming cargo output). The / menu is two-pane: list plus a detail card. '
                      'Paints only the selected rows.')
    return meta, [s, c]


def mark(kind, *extra):
    return ('', ('mark', kind) + extra)


def unmark(line):
    if line and line[0][0] == '' and isinstance(line[0][1], tuple) and line[0][1][:1] == ('mark',):
        return line[0][1][1:], line[1:]
    return None, line


# ---------------------------------------------------------------- pow-09
@variant
def v09():
    """mutt: help bar, message index, status bar, a pager where tools are quoted text."""
    A, Q1, Q2 = '#ffb454', '#87afaf', '#5f8787'
    BARBG = '#33270f'
    BAR = S(A, bg=BARBG)

    def bar(g, y, text, right=''):
        g.segs(0, y, [(text, BAR)])
        n = W - len(text) - len(right)
        g.segs(len(text), y, [('-' * n + right, BAR)])

    def helpbar(g):
        g.fill(0, 0, W, 1, ' ', BAR)
        x = 1
        for k, d in [('esc', 'Interrupt'), ('/', 'Commands'), ('^R', 'Recent'), ('?', 'Help'),
                     ('tab', 'Index'), ('^N', 'New')]:
            x = g.segs(x, 0, [(k, S(HI, bg=BARBG, b=True)), (':' + d, BAR)]) + 2

    def frm(tag, tm):
        return lr([('From: ', S(D2)), (tag, S(A, b=True) if tag == 'you' else S(Q1, b=True))], [(tm, S(D2))], 116)

    s = Grid()
    helpbar(s)
    s.segs(0, 1, [('   N  When       Chat', S(D3, b=True))])
    for i, ((name, ago, _), n) in enumerate(zip(RECENT, (12, 6, 18, 4))):
        s.segs(0, 2 + i, lr([(f'  {i + 1:>2}  ', S(D3)), (ago.ljust(11), S(D3)), (name, S(TX))],
                            [(f'({n} msgs) ', S(D2))], W))
    bar(s, 6, f'-*-h7: h7-test [Chats:4] ({MODEL}) [{MODE}] ', '(recent)---')
    for i, row in enumerate(LOGO5):
        s.segs(4, 9 + i, [(row, S(A, b=True))])
    s.segs(4, 15, [(APP, S(HI, b=True)), (' ' + VER, S(D2))])
    s.segs(4, 16, [('Folder: ', S(D2)), (FOLDER, S(TX))])
    s.segs(4, 17, [('Model:  ', S(D2)), (MODEL, S(TX))])
    s.segs(4, 19, [('No chat open. Write the first message below, or:', S(D3))])
    for i, line in enumerate(ways_block(S(A), S(D3), 18)):
        s.segs(6, 21 + i, line)
    s.hl(0, 38, W, S(D1))
    s.segs(0, 39, [('send: ', S(A, b=True)), ('█', S(A)), ('type a message', S(D2))])

    c = Grid()
    helpbar(c)
    c.segs(0, 1, [('   N  When   Who   Summary', S(D3, b=True))])
    idx = [(1, T1, 'you', U1, '', None), (2, T1, 'h7', 'updated hello.py and ran it', '3 tools ✓', None),
           (3, T2, 'you', U2, '', None), (4, T2, 'h7', 'running cargo test', '1 tool ' + SPIN, True)]
    for i, (n, tm, who, summ, tl, sel) in enumerate(idx):
        st = S(HI, b=True) if sel else S(TX)
        c.segs(0, 2 + i, lr([('->' if sel else '  ', S(A, b=True)), (f'{n:>2}  ', S(D3)), (tm + '  ', S(D3)),
                             (who.ljust(6), S(A) if who == 'you' else S(Q1)), (summ, st)], [(tl + ' ', S(D3))], W))
    c.paint(0, 5, W, '#2a2210')
    bar(c, 6, f'-*-h7: h7-test [Msgs:4 Tools:4] ({MODEL}) [{MODE}] [ctx {CTX}] [{COST}] ', '(all)---')
    f = Fmt(110, acc=A)

    def q(level, segs):
        marks = [('>', S(Q1 if lv == 0 else Q2)) for lv in range(level)]
        return [('  ', P)] + marks + [(' ', P)] + segs

    L = [frm('you', T1), [('  ', P), (U1, S(HI, b=True))], frm('h7', T1),
         q(1, [('read ', S(Q1)), ('hello.py', S(HI)), (' (6 lines)', S(D2))]),
         q(1, [('edit ', S(Q1)), ('hello.py', S(HI)), (' (+2 −1)', S(D2))])]
    for kind, ln, text in EDIT['body']:
        L.append(q(2, [(('+' if kind == 'add' else '-') + text, S(ADD if kind == 'add' else DEL))]))
    L += [q(1, [('run ', S(Q1)), ('python hello.py Ada', S(HI)), (' (exit 0)', S(D2))]),
          q(2, [('hello, Ada', S(TX))]), [],
          [('  ', P)] + f.md(P1), [], [('  ', P), (HEAD, S(A, b=True))],
          [('  * ', S(A))] + f.md(B1), [('  * ', S(A))] + f.md(B2)]
    L += [[('      ', P)] + pyhl(x, f.syn) for x in CODE]
    L += [[], frm('you', T2), [('  ', P), (U2, S(HI, b=True))], frm('h7', T2),
          q(1, [('run ', S(Q1)), ('cargo test', S(HI, b=True)), ('  ', P), (SPIN + ' running 12s', S(A, b=True))]),
          [('    esc to interrupt', S(D2))]]
    c.lines(2, 7, 116, 26, L, bottom=True)
    bar(c, 33, f'-- Commands: {Q} -- 2 of 6 match, 4 shown ', '(h7 claude user skill)---')
    for i, (cmd, desc, src) in enumerate((MATCH + OTHER)[:4]):
        m = i < 2
        st = S(HI) if i == 0 else S(TX) if m else S(D2)
        c.segs(0, 34 + i, lr([('->' if i == 0 else '  ', S(A, b=True)), ('  ', P), (cmd.ljust(18), S(A, b=True) if m else st),
                              (desc, st)], [(src.ljust(8), S(Q1) if m else S(D2))], 80))
    c.hl(0, 38, W, S(D1))
    c.segs(0, 39, [('send: ', S(A, b=True)), ('/mo', S(HI)), ('█', S(A))])
    c.segsr(119, 39, [(SPIN, S(A, b=True)), (' 12s ', S(D3))])
    meta = dict(title='Mutt index and pager',
                notes='Mail-client layout: a help bar, a message index of the turns with a -> cursor, a mutt '
                      'status bar, then a pager where each message has a From: line and tool calls appear as '
                      'quoted text (> call, >> its diff or output). The / menu is a mutt list under its own '
                      'bar. Paints the two amber-on-brown bars, the menu bar and the selected index row.')
    return meta, [s, c]


# ---------------------------------------------------------------- pow-10
@variant
def v10():
    """No panels: a sectioned side column with small-caps headings and dot leaders everywhere."""
    SA, SD = '#d8b98a', '#8a7650'
    LEAD = S(D1)

    def lead(k, v, w=31, ks=None, vs=None):
        return lr([(k, ks or S(D3)), (' ', P)], [(' ', P), (v, vs or S(TX))], w, '·', LEAD)

    class F(Fmt):
        acc = SA
        ind = 2
        bind = 8
        codelabel = False

        def user(f, t, tm):
            return [lr([('▌ ', S(SA)), (t, S(HI, b=True))], [(tm, S(D2))], f.w)]

        def tool_head(f, t):
            ic = f.icon(t)
            return lr(f.pre() + [ic, (' ', P), (t['kind'].ljust(5), S(SA)), (t['target'], S(HI)), (' ', P)],
                      [(' ' + t['meta'], S(D3))], 62, '·', LEAD)

        def code(f, lines):
            return ([f.pre() + [('python ', S(D2)), ('─' * 50, S(D1))]] +
                    [f.pre() + [('  ', P)] + pyhl(x, f.syn) for x in lines] +
                    [f.pre() + [('─' * 57, S(D1))]])

        def working(f):
            return [f.pre() + [('  working ', S(D3)), ('12s', S(HI)), (' · esc to interrupt', S(D2))]]

    def head(g, y, title):
        g.segs(88, y, [(title, S(SA, b=True)), (' ', P), ('─' * (30 - len(title)), S(D1))])

    def frame():
        g = Grid()
        g.vl(86, 0, H, S(D1))
        g.hl(2, 37, 82, S(D1))
        return g

    s = frame()
    for i, row in enumerate(LOGO5):
        s.center(2, 82, 9 + i, [(row, S(SA, b=True))])
    s.center(2, 82, 15, [(APP, S(HI, b=True)), (' ' + VER, S(D2))])
    for i, (k, d) in enumerate(WAYS):
        s.center(2, 82, 18 + i, lead(k, d, 40, S(SA), S(D3)))
    head(s, 1, 'SESSION')
    s.segs(88, 2, lr([('h7-test', S(HI, b=True))], [(VER, S(D2))], 31))
    s.segs(88, 3, [(FOLDER, S(D3))])
    s.segs(88, 4, [(MODEL + ' · ' + MODE, S(D3))])
    head(s, 7, 'RECENT')
    for i, (name, ago, _) in enumerate(RECENT):
        s.segs(88, 8 + i, lead(name, ago, 31, S(TX), S(D2)))
    head(s, 14, 'KEYS')
    for i, (k, d) in enumerate([('enter', 'send'), ('/', 'commands'), ('ctrl+r', 'recent'), ('?', 'shortcuts')]):
        s.segs(88, 15 + i, lead(k, d, 31, S(SA), S(D3)))
    s.segs(2, 38, [('› ', S(SA, b=True)), ('█', S(SA)), ('type a message', S(D2))])
    s.segsr(84, 38, [(MODE, S(D2))])
    s.segs(2, 39, [('enter send · shift+enter newline · / commands', S(D1))])

    c = frame()
    c.lines(2, 0, 82, 28, F(82).build(), bottom=True)
    px, py, pw = 2, 28, 64
    c.box(px, py, pw, 9, S(SD), 'double')
    c.segs(px + 2, py, [(' ' + Q + ' ', S(SA, b=True)), ('2 of 6 ', S(D3))])
    c.segsr(px + pw - 2, py, [(' tab complete ', S(D2))])
    for i, (cmd, desc, src) in enumerate(MATCH + OTHER):
        m = i < 2
        mk = ('› ', S(SA, b=True)) if i == 0 else ('  ', P)
        cs = cmd_segs(cmd, S(SA, b=True, u=True), S(HI if i == 0 else TX)) if m else [(cmd, S(D2))]
        left = lr([mk] + cs + [(' ', P)], [(' ', P)], 19, '·', LEAD) + [(desc, S(TX if m else D2)), (' ', P)]
        c.segs(px + 2, py + 1 + i, lr(left, [(' ' + src, S(SA) if m else S(D2))], pw - 4, '·', LEAD))
    c.segs(px + 2, py + 7, [('enter run · esc close', S(D2))])
    head(c, 1, 'SESSION')
    c.segs(88, 2, lr([('h7-test', S(HI, b=True))], [(VER, S(D2))], 31))
    c.segs(88, 3, [(FOLDER, S(D3))])
    c.segs(88, 4, [(MODEL + ' · ' + MODE, S(D3))])
    head(c, 6, 'USAGE')
    c.segs(88, 7, lead('context', CTX))
    c.segs(88, 8, lead('tokens', '24.1k / 200k'))
    c.segs(88, 9, lead('cost', COST))
    head(c, 11, 'FILES')
    c.segs(88, 12, lr([('hello.py ', S(TX))], [(' ', P), ('+2', S(ADD)), (' ', P), ('−1', S(DEL))], 31, '·', LEAD))
    head(c, 14, 'TOOLS')
    for i, t in enumerate(TOOLS1 + [CARGO]):
        ic = (SPIN, S(SA, b=True)) if t['st'] == 'run' else ('✓', S(OKC))
        tg = t['target'] if len(t['target']) <= 14 else t['target'][:13] + '…'
        c.segs(88, 15 + i, lr([ic, (' ', P), (t['kind'] + ' ' + tg + ' ', S(TX))],
                              [(' ' + t['dur'], S(D3))], 31, '·', LEAD))
    head(c, 20, 'KEYS')
    for i, (k, d) in enumerate([('enter', 'send'), ('/', 'commands'), ('ctrl+r', 'recent'), ('?', 'shortcuts'),
                                ('esc', 'interrupt')]):
        c.segs(88, 21 + i, lead(k, d, 31, S(SA), S(D3)))
    c.segs(2, 38, [('› ', S(SA, b=True)), ('/mo', S(HI)), ('█', S(SA))])
    c.segsr(84, 38, [(MODE, S(D2))])
    c.segs(2, 39, [('enter send · shift+enter newline · / commands', S(D1))])
    meta = dict(title='Ledger with dot leaders',
                notes='Panel-free and typographic: one hairline splits the chat from a side column of '
                      'SESSION / USAGE / FILES / TOOLS / KEYS sections, and dot leaders tie every label to its '
                      'value, including tool calls and the double-ruled / menu. Your messages hang on a sand ▌. '
                      'No painted cells.')
    return meta, [s, c]


# ---------------------------------------------------------------- pow-11
@variant
def v11():
    """Neovim: tabline, number + sign columns, quickfix tools window, wildmenu."""
    A = '#8bd5a0'
    NT = S('#2f3d4f')       # NonText ~
    SLA, SLI = '#24302a', '#1c1c1c'
    LW = 79

    class F(Fmt):
        acc = A
        ind = 0
        bind = 2
        codelabel = False

        def user(f, t, tm):
            return [[mark('user'), (t, S(HI, b=True))]]

        def tool_head(f, t):
            return [mark(t['st']), (t['kind'].ljust(5), S(A)), (t['target'], S(HI)), ('  ' + t['meta'], S(D2))]

        def working(f):
            return [[('  working ', S(D3)), ('12s', S(HI)), (' · esc to interrupt', S(D2))]]

    def tabline(g, tabs):
        x = 0
        for i, (t, active) in enumerate(tabs):
            st = S(HI, b=True) if active else S(D2)
            x0 = x
            x = g.segs(x, 0, [(f' {i + 1} ', S(A, b=True) if active else S(D2)), (t + ' ', st)])
            if active:
                g.paint(x0, 0, x - x0, SLA)
            x += 1
        g.segsr(W, 0, [(' h7 ', S(A, b=True))])

    def statusline(g, left, right, rleft, rright):
        g.fill(0, 37, LW + 1, 1, ' ', S(TX, bg=SLA))
        g.segs(0, 37, left)
        g.segsr(LW + 1, 37, right)
        g.fill(LW + 1, 37, W - LW - 1, 1, ' ', S(D3, bg=SLI))
        g.segs(LW + 1, 37, rleft)
        g.segsr(W, 37, rright)

    def windows(g):
        g.vl(LW, 1, 36, S(D1))

    sl = lambda t, **k: S(t, bg=SLA, **k)
    si = lambda t, **k: S(t, bg=SLI, **k)

    s = Grid()
    tabline(s, [('new chat', True)])
    windows(s)
    s.segs(0, 1, [('  1 ', S(A, b=True))])
    for y in range(2, 37):
        s.put(0, y, '~', NT)
        s.put(LW + 1, y, '~', NT)
    intro = [
        [(APP, S(A, b=True)), (' ' + VER, S(TX))],
        [],
        [(FOLDER, S(D3))],
        [(MODEL + ' · ' + MODE, S(D3))],
        [],
    ]
    for y, line in enumerate(intro):
        s.center(0, LW, 12 + y, line)
    rows = [('just type', '', 'to start a chat'), ('press', 'ctrl+r', 'for recent chats'),
            ('press', '/', 'for commands'), ('press', '?', 'for shortcuts')]
    for i, (a, k, d) in enumerate(rows):
        s.segs(21, 17 + i, [(a.ljust(10), S(D3)), (k.ljust(10), S(A, b=True)), (d, S(D3))])
    for i, (name, ago, _) in enumerate(RECENT):
        s.segs(LW + 1, 1 + i, lr([(f'{i + 1}: ', S('#d7d787')), (name, S('#87afd7'))], [(ago + ' ', S(D2))], 40))
    statusline(s, [(' NORMAL ', S('#0c0c0c', bg=A, b=True)), (' new chat', sl(HI))],
               [(f'{MODEL}  {MODE}  0%  $0.00 ', sl(D3))],
               [(' [oldfiles] ', si(D3, b=True)), ('recent', si(D3))], [('4 ', si(D3))])
    s.segs(0, 39, [('› ', S(A, b=True)), ('█', S(A)), ('type a message', S(D2))])

    c = Grid()
    tabline(c, [(U1, True), ('fix login button', False), ('add goodbye function', False)])
    windows(c)
    lines = F(LW - 7).build()
    for i, line in enumerate(lines[:36]):
        y = 1 + i
        m, rest = unmark(line)
        last = i == len(lines) - 1
        c.segs(0, y, [(f'{i + 1:>3} ', S(A, b=True) if last else S(D1))])
        if m:
            ch, st = {'user': ('►', S(A, b=True)), 'ok': ('✓', S(OKC)), 'run': (SPIN, S(A, b=True))}[m[0]]
            c.put(4, y, ch, st)
        c.segs(6, y, rest, LW - 7)
    for y in range(1 + len(lines), 37):
        c.put(0, y, '~', NT)
    qf = [('hello.py', '1-6', 'read 6 lines'), ('hello.py', '4-5', 'edit +2 −1'),
          ('shell', '', 'python hello.py Ada'), ('shell', '', 'cargo test')]
    for i, (fn, ln, txt) in enumerate(qf):
        c.segs(LW + 1, 1 + i, [(fn, S('#87afd7')), ('|', S(D2)), (ln, S('#d7d787')), ('| ', S(D2)), (txt, S(TX))])
    c.put(LW + 1 + len('shell|| python hello.py Ada') + 1, 3, '→ hello, Ada'[:12], S(D3))
    c.put(LW + 1 + len('shell|| cargo test') + 1, 4, SPIN + ' 12s', S(A, b=True))
    for y in range(6, 37):
        c.put(LW + 1, y, '~', NT)
    statusline(c, [(' INSERT ', S('#0c0c0c', bg=A, b=True)), (' chat ', sl(HI, b=True)), ('make hello.py take a name', sl(D3))],
               [(SPIN + ' 12s  ', sl(A, b=True)), (f'{MODEL}  {MODE}  {CTX}  {COST} ', sl(TX))],
               [(' [Quickfix List] ', si(D3, b=True)), ('tools', si(D3))], [('4/4 ', si(D3))])
    c.fill(0, 38, W, 1, ' ', si(TX))
    x = c.segs(0, 38, [(' /model ', S('#0c0c0c', bg=A, b=True)), ('  ', si(TX)), ('/mode', si(TX)), ('    ', si(TX))])
    c.segs(x, 38, [('│ ', si(D2)), ('switch the model', si(HI)), ('  h7', si(A))])
    c.segsr(W, 38, [('2 of 2 · tab next ', si(D2))])
    c.segs(0, 39, [('› ', S(A, b=True)), ('/mo', S(HI)), ('█', S(A))])
    meta = dict(title='Neovim splits',
                notes='Neovim honest: a tabline of chats, the chat as a buffer with a number column and sign '
                      'column (► you, ✓ tool, spinner running), ~ past the end, a quickfix window of tool calls, '
                      'statuslines with a mode chip, a horizontal wildmenu for / and a Neovim-intro start '
                      'screen. Paints the statuslines, wildmenu and the active tab.')
    return meta, [s, c]


# ---------------------------------------------------------------- pow-12
@variant
def v12():
    """Chat tabs, a live plan checklist column, user messages as cards, menu built into the input box."""
    PW = '#9a9cff'
    CX, CWD = 2, 82

    class F(Fmt):
        acc = PW
        ind = 0
        bind = 4
        codelabel = False

        def user(f, t, tm):
            w = len(t) + 4
            top = '╭─ you ' + '─' * (w - 8) + '╮'
            return [[(top, S(PW))] + [('  ' + tm, S(D2))],
                    [('│ ', S(PW)), (t, S(HI, b=True)), (' │', S(PW))],
                    [('╰' + '─' * (w - 2) + '╯', S(PW))]]

        def tool_head(f, t):
            return [('▸ ', S(PW)), (t['kind'].ljust(5), S(D3)), (t['target'], S(HI)), ('  ' + t['meta'], S(D2))]

        def heading(f, text):
            return [[(text, S(PW, b=True))]]

        def working(f):
            return [[('  working ', S(D3)), ('12s', S(HI)), (' · esc to interrupt', S(D2))]]

        def build(f):
            L = f.user(U1, T1) + f.tools(TOOLS1) + f.gap() + f.reply() + f.gap()
            return L + f.user(U2, T2) + f.tool(CARGO) + f.working()

    def tabs(g, items):
        x = 1
        for t, active in items:
            label = f' ● {t} ' if active else f'  {t}  '
            g.put(x, 0, label, S(PW, b=True) if active else S(D2))
            g.hl(x, 1, len(label), S(PW) if active else S(D1), '═' if active else '─')
            x += len(label) + 1
        g.put(x, 0, ' + ', S(PW))
        g.segsr(119, 0, [(APP + ' ', S(PW, b=True)), (VER, S(D2))])

    def frame(items):
        g = Grid()
        g.hl(0, 1, W, S(D1))
        tabs(g, items)
        g.put(85, 1, '┬', S(D1))
        g.vl(85, 2, 38, S(D1))
        return g

    def col_head(g, y, t, right=None):
        g.segs(87, y, lr([(t, S(PW, b=True))], right or [], 32))

    s = frame([('new chat', True)])
    for i, row in enumerate(LOGO3):
        s.center(CX, CWD, 10 + i, [(row, S(PW, b=True))])
    s.center(CX, CWD, 14, [(APP, S(HI, b=True)), (' ' + VER, S(D2))])
    s.center(CX, CWD, 15, [(FOLDER, S(D3))])
    s.center(CX, CWD, 16, [(MODEL, S(D3))])
    for i, line in enumerate(ways_block(S(PW), S(D3), 18)):
        s.segs(CX + 26, 19 + i, line)
    col_head(s, 3, 'recent', [('ctrl+r', S(D2))])
    for i, (name, ago, _) in enumerate(RECENT):
        s.segs(87, 5 + i, lr([('○ ', S(D2)), (name, S(TX))], [(ago, S(D2))], 32))
    col_head(s, 11, 'plan')
    s.segs(87, 13, [('the plan fills in as h7 works', S(D2))])
    s.box(CX - 1, 37, CWD + 1, 3, S(PW))
    s.segs(CX + 1, 37, [(' message ', S(HI, b=True))])
    s.segsr(CX + CWD - 2, 37, [(f' {MODEL} · {MODE} ', S(D3))])
    s.segs(CX + 1, 38, [('█', S(PW)), ('type a message', S(D2))])
    s.segs(CX + 1, 39, [(' enter send · / commands · ? keys ', S(D2))])

    c = frame([(U1, True), ('fix login button', False), ('add goodbye function', False)])
    c.lines(CX, 2, CWD, 28, F(CWD).build(), bottom=True)
    col_head(c, 3, 'plan', [('3 / 5', S(D3))])
    plan = [('✓', 'read hello.py', '', OKC), ('✓', 'edit hello.py', '+2 −1', OKC),
            ('✓', 'run python hello.py Ada', '', OKC), (SPIN, 'run cargo test', '12s', PW),
            ('○', 'report the results', '', D2)]
    for i, (ic, t, r, col) in enumerate(plan):
        st = S(HI, b=True) if ic == SPIN else S(D2) if ic == '○' else S(D3, s=False)
        c.segs(87, 5 + i, lr([(ic + ' ', S(col, b=ic == SPIN)), (t, st)], [(r, S(D2))], 32))
    col_head(c, 12, 'context', [(CTX, S(HI))])
    c.segs(87, 13, meter(32, .12, S(PW), S(D1)))
    c.segs(87, 14, [('24.1k of 200k tokens', S(D2))])
    col_head(c, 16, 'cost', [(COST, S(HI))])
    c.segs(87, 17, [('2 turns this chat', S(D2))])
    col_head(c, 19, 'files')
    c.segs(87, 20, lr([('M ', S('#e5c07b')), ('hello.py', S(TX))], [('+2', S(ADD)), (' ', P), ('−1', S(DEL))], 32))
    # input box with the menu built in
    bx, by, bw, bh = CX - 1, 30, CWD + 1, 10
    c.box(bx, by, bw, bh, S(PW))
    c.segs(bx + 2, by, [(' ' + Q + ' ', S(HI, b=True)), ('2 of 6 ', S(D3))])
    src = []
    for i, sname in enumerate(SOURCES):
        if i:
            src.append((' · ', S(D1)))
        src.append((sname, S(PW, b=True) if sname == 'h7' else S(D3)))
    c.segsr(bx + bw - 2, by, [(' ', P)] + src + [(' ', P)])
    for i, (cmd, desc, srcn) in enumerate(MATCH + OTHER):
        m = i < 2
        mk = ('► ', S(PW, b=True)) if i == 0 else ('  ', P)
        cs = cmd_segs(cmd, S(PW, b=True), S(HI if i == 0 else TX)) if m else [(cmd, S(D2))]
        left = [mk] + padto(cs, 16) + [(desc, S(TX if m else D2))]
        c.segs(bx + 2, by + 1 + i, lr(left, [(srcn, S(PW) if m else S(D2))], bw - 4))
    c.put(bx, by + 7, '├' + '─' * (bw - 2) + '┤', S(PW))
    c.segs(bx + 2, by + 8, [('/mo', S(HI)), ('█', S(PW))])
    c.segs(bx + 2, by + 9, [(' enter run · tab complete · esc close ', S(D2))])
    c.segsr(bx + bw - 2, by + 9, [(f' {MODEL} · {MODE} ', S(D3))])
    meta = dict(title='Tabs and live plan',
                notes='Chats as tabs along the top (the active one double-underlined), a right column whose '
                      'centrepiece is a live plan checklist (done, running, next) over context and cost, your '
                      'messages as periwinkle cards, and the / menu built into the input box itself, split '
                      'from the prompt by a rule. No painted cells.')
    return meta, [s, c]


# ---------------------------------------------------------------- pow-13
@variant
def v13():
    """weechat: buflist, nick column (tools are nicks), nicklist of files, status bar + input."""
    Y, LB, GR = '#ffd75f', '#87afd7', '#87d787'
    TBG, SELB = '#16202c', '#24303f'
    MX, MW = 38, 63
    NICK = {'you': S(Y, b=True), 'h7': S(LB, b=True), 'read': S(GR), 'edit': S(GR), 'run': S(GR),
            '--': S('#5f87af')}

    def frame(title, bufs, sel):
        g = Grid()
        g.fill(0, 0, W, 1, ' ', S(LB, bg=TBG))
        g.segs(0, 0, title)
        g.vl(20, 1, 37, S(D1))
        g.vl(102, 1, 37, S(D1))
        g.segs(1, 1, [('1.h7', S(LB, b=True))])
        for i, b in enumerate(bufs):
            g.segs(1, 2 + i, [(f'  {i + 2}.', S(D3)), (b, S(HI if i == sel else TX))], 19)
        g.paint(0, 2 + sel, 20, SELB)
        return g

    def tb(*parts):
        out = []
        for i, (t, st) in enumerate(parts):
            if i:
                out.append((' │ ', S(D2, bg=TBG)))
            out.append((t, with_bg(st, TBG)))
        return [(' ', S(LB, bg=TBG))] + out

    def status(g, items, right):
        g.fill(0, 38, W, 1, ' ', S(TX, bg=TBG))
        x = 1
        for it in items:
            x = g.segs(x, 38, [('[', S('#5f87af', bg=TBG)), (it, S(TX, bg=TBG)), ('] ', S('#5f87af', bg=TBG))])
        g.segsr(W - 1, 38, [(r[0], with_bg(r[1], TBG)) for r in right])

    def row(g, y, tm, nick, msg):
        if tm:
            g.put(22, y, tm, S(D2))
        g.segsr(35, y, [(nick, NICK.get(nick, S(D3)))])
        g.put(36, y, '│', S(D1))
        g.segs(MX, y, msg, MW)

    bufs = [r[0] for r in RECENT]
    s = frame(tb((' h7-test', S(LB, b=True)), ('new chat', S(HI)), (MODEL, S(TX))), ['new chat'] + bufs, 0)
    for i, l in enumerate(LOGO5):
        row(s, 3 + i, '', '', [(l, S(Y, b=True))])
    rows = [[(APP, S(HI, b=True)), (' ' + VER, S(D3))],
            [('folder ', S(D2)), (FOLDER, S(TX))],
            [('model ', S(D2)), (MODEL, S(TX)), ('  mode ', S(D2)), (MODE, S(TX))],
            [],
            [('type a message', S(Y)), (' to start a chat', S(D3))],
            [('ctrl+r', S(Y)), (' recent chats  ', S(D3)), ('/', S(Y)), (' commands  ', S(D3)), ('?', S(Y)),
             (' shortcuts', S(D3))]]
    for i, m in enumerate(rows):
        row(s, 9 + i, '14:01' if m else '', '--' if m else '', m)
    s.segs(104, 1, [('files', S(D3, b=True))])
    s.segs(104, 2, [('none yet', S(D2))])
    status(s, ['14:01', '1', 'h7', '1:new chat', 'ctx 0%', '$0.00', MODE], [(f'{{{MODEL}}}', S(D3))])
    s.segs(0, 39, [('[you] ', S(Y, b=True)), ('█', S(Y)), ('type a message', S(D2))])

    c = frame(tb((' h7-test', S(LB, b=True)), (U1, S(HI)), (MODEL, S(TX))), [U1] + bufs, 0)
    f = Fmt(MW, acc=Y)
    L = [('', '', [('-- Mon, 14 Dec 2026 --', S(D2))]),
         (T1, 'you', [(U1, S(HI, b=True))]),
         (T1, 'read', [('hello.py', S(TX)), ('  6 lines', S(D2))]),
         (T1, 'edit', [('hello.py', S(TX)), ('  +2 −1', S(D2))])]
    for kind, ln, text in EDIT['body']:
        L.append(('', '', [(f'  {ln} ', S(D2)), (('+' if kind == 'add' else '-') + text, S(ADD if kind == 'add' else DEL))]))
    L += [(T1, 'run', [('python hello.py Ada', S(TX)), ('  exit 0', S(D2))]),
          ('', '', [('  → ', S(D2)), ('hello, Ada', S(TX))]),
          (T1, 'h7', f.md(P1)), ('', '', []), ('', '', [(HEAD, S(LB, b=True))]),
          ('', '', [('• ', S(Y))] + f.md(B1)), ('', '', [('• ', S(Y))] + f.md(B2)), ('', '', [])]
    L += [('', '', [('│ ', S(D1))] + pyhl(x, f.syn)) for x in CODE]
    L += [(T2, 'you', [(U2, S(HI, b=True))]),
          (T2, 'run', [('cargo test', S(HI, b=True)), ('  ', P), (SPIN + ' running 12s', S(Y, b=True))]),
          ('', '', [('esc to interrupt', S(D2))])]
    y0 = 29 - len(L)
    for i, (tm, nick, msg) in enumerate(L):
        if i == 0:
            c.center(22, 79, y0 + i, msg)
        else:
            row(c, y0 + i, tm, nick, msg)
    c.hl(22, 30, 79, S(D1))
    c.segs(38, 30, [(' complete ', S(D3, b=True)), (Q, S(Y, b=True)), (' · 2 of 6 ', S(D2))])
    for i, (cmd, desc, src) in enumerate(MATCH + OTHER):
        y = 31 + i
        m = i < 2
        c.segsr(35, y, [(src, S(Y, b=True) if i == 0 else S(LB) if m else S(D2))])
        c.put(36, y, '│', S(D1))
        cs = cmd_segs(cmd, S(Y, b=True), S(HI if i == 0 else TX)) if m else [(cmd, S(D2))]
        c.segs(MX, y, padto(cs, 17) + [(desc, S(TX) if m else S(D2))])
    c.paint(21, 31, 81, SELB)
    nl = [[('files', S(D3, b=True))], [('*', S(Y, b=True)), ('hello.py', S(TX))], [],
          [('tools', S(D3, b=True))], [('@', S(Y, b=True)), ('run', S(TX)), (' ' + SPIN, S(Y))],
          [('+', S(GR)), ('read', S(D3))], [('+', S(GR)), ('edit', S(D3))], [('+', S(GR)), ('run', S(D3))]]
    c.lines(104, 1, 16, 12, nl)
    status(c, ['14:04', '2', 'h7', '2:' + U1, 'ctx ' + CTX, COST, MODE],
           [(SPIN + ' 12s', S(Y, b=True)), (' esc ', S(D3)), (f' {{{MODEL}}}', S(D3))])
    c.segs(0, 39, [('[you] ', S(Y, b=True)), ('/mo', S(HI)), ('█', S(Y))])
    meta = dict(title='Weechat nick column',
                notes='IRC-client layout like weechat: buflist of chats, a time + right-aligned nick column '
                      'where you, h7 and each tool (read, edit, run) are speakers, a nicklist of touched files '
                      'and active tools, and a completion list whose sources sit in the nick column. Paints '
                      'the title bar, status bar and selected rows.')
    return meta, [s, c]


# ---------------------------------------------------------------- pow-14
@variant
def v14():
    """Metric tiles under a breadcrumb, cards with rails, tool calls as inline pills, grouped menu."""
    R = '#ff6b9d'

    def crumbs(g, tail):
        left = [(' h7', S(R, b=True)), (' › ', S(D2)), ('h7-test', S(TX))]
        if tail:
            left += [(' › ', S(D2)), (tail, S(HI))]
        g.segs(0, 0, lr(left, [(VER, S(D2)), ('   ', P), ('?', S(R)), (' keys ', S(D2))], W))

    def tiles(g, items):
        x = 1
        for i, (lab, val, w) in enumerate(items):
            if i:
                g.put(x - 2, 1, '│', S(D1))
                g.put(x - 2, 2, '│', S(D1))
            g.put(x, 1, lab, S(D2))
            g.segs(x, 2, val)
            x += w + 3
        g.hl(0, 3, W, S(D1))

    def pill(icon, ist, kind, target, meta):
        return [('[', S(D2)), (icon + ' ', ist), (kind + ' ', S(R)), (target, S(HI)), (' · ' + meta, S(D2)), (']', S(D2))]

    def frame():
        g = Grid()
        g.hl(0, 37, W, S(D1))
        return g

    s = frame()
    crumbs(s, '')
    tiles(s, [('CONTEXT', meter(10, 0, S(R), S(D1)) + [(' 0%', S(HI))], 14), ('COST', [('$0.00', S(HI))], 6),
              ('MODEL', [(MODEL, S(HI))], 8), ('MODE', [(MODE, S(HI))], 7),
              ('FOLDER', [(FOLDER, S(HI))], 30), ('STATE', [('ready', S(OKC))], 10)])
    for i, row in enumerate(LOGO3):
        s.center(0, W, 6 + i, [(row, S(R, b=True))])
    s.center(0, W, 10, [(APP, S(HI, b=True)), (' ' + VER, S(D2))])
    s.segs(21, 13, [('recent', S(D3, b=True)), (' ', P), ('─' * 71, S(D1))])
    turns = ['6 turns', '3 turns', '9 turns', '2 turns']
    for i, ((name, ago, _), tt) in enumerate(zip(RECENT, turns)):
        x = 21 + (i % 2) * 40
        y = 15 + (i // 2) * 4
        s.box(x, y, 38, 4, S(R) if i == 0 else S(D1))
        s.segs(x + 2, y + 1, [(name, S(HI, b=True))])
        s.segs(x + 2, y + 2, [(ago + ' · ' + tt, S(D2))])
        s.segsr(x + 36, y + 1, [(f'{i + 1}', S(R) if i == 0 else S(D2))])
    s.segs(21, 25, [('start', S(D3, b=True)), (' ', P), ('─' * 72, S(D1))])
    x = 21
    for k, d in WAYS:
        x = s.segs(x, 27, [('[', S(D2)), (k, S(R)), (']', S(D2)), (' ' + d, S(D3))]) + 3
    s.segs(1, 38, [('› ', S(R, b=True)), ('█', S(R)), ('type a message', S(D2))])
    s.segs(1, 39, [('enter send · ctrl+r recent · 1-4 open a recent chat', S(D2))])

    c = frame()
    crumbs(c, U1)
    tiles(c, [('CONTEXT', meter(10, .12, S(R), S(D1)) + [(' 12%', S(HI))], 14), ('COST', [(COST, S(HI))], 6),
              ('TOKENS', [('24.1k', S(HI))], 6), ('MODEL', [(MODEL, S(HI))], 8), ('MODE', [(MODE, S(HI))], 7),
              ('TURN', [('2', S(HI))], 4), ('STATE', [(SPIN + ' working', S(R, b=True)), (' 12s', S(HI))], 14)])
    f = Fmt(110, acc=R)
    ur, ar = S(R), S(D1)

    def card(head_segs, rail, lines):
        return [[('╭─ ', rail)] + head_segs] + [[('│ ', rail)] + l for l in lines]

    agent1 = [pill('✓', S(OKC), 'read', 'hello.py', '6 lines') + [(' ', P)] +
              pill('✓', S(OKC), 'edit', 'hello.py', '+2 −1') + [(' ', P)] +
              pill('✓', S(OKC), 'run', 'python hello.py Ada', 'exit 0')]
    for kind, ln, text in EDIT['body']:
        agent1.append([(f'  {ln} ', S(D2)), (('+' if kind == 'add' else '-') + text, S(ADD if kind == 'add' else DEL))])
    agent1 += [[('  → ', S(D2)), ('hello, Ada', S(TX))], [], f.md(P1), [], [(HEAD, S(R, b=True))],
               [('• ', S(R))] + f.md(B1), [('• ', S(R))] + f.md(B2), []]
    agent1 += [[('▌ ', S('#3a2430'))] + pyhl(x, f.syn) for x in CODE]
    L = card([('you', S(R, b=True)), (' · ' + T1, S(D2))], ur, [[(U1, S(HI, b=True))]]) + [[]]
    L += card([('h7', S(HI, b=True)), (' · ' + T1 + ' · 3 tools · 4.1s', S(D2))], ar, agent1) + [[]]
    L += card([('you', S(R, b=True)), (' · ' + T2, S(D2))], ur, [[(U2, S(HI, b=True))]]) + [[]]
    L += card([('h7', S(HI, b=True)), (' · ' + T2 + ' · working', S(D2))], ar,
              [pill(SPIN, S(R, b=True), 'run', 'cargo test', '12s'), [('esc to interrupt', S(D2))]])
    c.lines(1, 4, 116, 27, L, bottom=True)
    px, py, pw = 2, 31, 80
    c.box(px, py, pw, 6, S(R))
    c.segs(px + 2, py, [(' ' + Q + ' ', S(HI, b=True))])
    c.segsr(px + pw - 2, py, [(' 2 of 6 ', S(D3))])
    c.segs(px + 2, py + 1, [('h7', S(R, b=True)), (' ', P), ('─' * 12, S(D1))])
    for i, (cmd, desc, src) in enumerate(MATCH):
        mk = ('› ', S(R, b=True)) if i == 0 else ('  ', P)
        c.segs(px + 2, py + 2 + i, [mk] + padto(cmd_segs(cmd, S(R, b=True), S(HI if i == 0 else TX)), 16) +
               [(desc, S(TX))])
    other = []
    for sname in ('claude', 'user', 'skill'):
        cmds = ' '.join(cmd for cmd, _, src in OTHER if src == sname)
        other += [(sname + ' ', S(D3)), (cmds + '    ', S(D2))]
    c.segs(px + 2, py + 4, other)
    c.segs(1, 38, [('› ', S(R, b=True)), ('/mo', S(HI)), ('█', S(R))])
    c.segs(1, 39, [('enter run · tab complete · esc close', S(D2))])
    meta = dict(title='Tiles, cards and pills',
                notes='A breadcrumb over a strip of metric tiles (context, cost, tokens, model, mode, turn, '
                      'state), turns as rail cards (rose for you, grey for h7), all tool calls of a turn packed '
                      'into one row of [pills] with the diff beneath, and a / menu grouped by source. Start '
                      'screen is a card grid of recent chats. No painted cells.')
    return meta, [s, c]


# ---------------------------------------------------------------- pow-15
@variant
def v15():
    """The chat as a foldable tree outline, with a right-aligned meta column; the menu is a tree too."""
    L_ = '#b8e04a'
    TR = S(D2)
    SELB = '#232f12'

    def bar(g, start):
        segs = [(' h7 ', S(L_, b=True))]
        for t in ['h7-test', MODEL, MODE, ('0% ctx' if start else CTX + ' ctx'), ('$0.00' if start else COST)]:
            segs += [('│', S(D1)), (' ' + t + ' ', S(TX))]
        right = [(VER + ' ', S(D2))] if start else [(SPIN, S(L_, b=True)), (' 12s', S(HI)), ('  esc ', S(D2))]
        g.segs(0, 0, lr(segs, right, W))
        g.hl(0, 1, W, S(D1))

    def node(prefix, fold, segs, right=''):
        pre = [(prefix, TR)]
        if fold:
            pre.append((fold + ' ', S(L_)))
        return lr(pre + segs, [(right, S(D3))], 118) if right else pre + segs

    def foot(g):
        g.hl(0, 37, W, S(D1))
        x = 1
        for k, d in [('space', 'fold'), ('enter', 'send'), ('/', 'commands'), ('ctrl+r', 'recent'), ('?', 'keys')]:
            x = g.segs(x, 39, [(k, S(L_)), (' ' + d, S(D2))]) + 3

    s = Grid()
    bar(s, True)
    T = [node('', '[-]', [(APP, S(L_, b=True)), (' ' + VER, S(D2))]),
         node(' ├── ', '', [('folder  ', S(D3)), (FOLDER, S(TX))]),
         node(' ├── ', '', [('model   ', S(D3)), (MODEL, S(TX))]),
         node(' ├── ', '', [('mode    ', S(D3)), (MODE, S(TX))]),
         node(' ├─', '[-]', [('start', S(L_, b=True))])]
    for i, (k, d) in enumerate(WAYS):
        T.append(node(' │    ' + ('└── ' if i == 3 else '├── '), '', [(k.ljust(18), S(L_)), (d, S(D3))]))
    T.append(node(' └─', '[-]', [('recent', S(L_, b=True))], 'ctrl+r'))
    for i, (name, ago, _) in enumerate(RECENT):
        T.append(node('      ' + ('└── ' if i == 3 else '├── '), '', [(name, S(TX))], ago))
    s.lines(1, 3, 118, 30, T)
    foot(s)
    s.segs(1, 38, [('> ', S(L_, b=True)), ('█', S(L_)), ('type a message', S(D2))])

    c = Grid()
    bar(c, False)
    f = Fmt(100, acc=L_)
    T = [node('', '[-]', [('you', S(L_, b=True)), ('  ', P), (U1, S(HI, b=True))], T1),
         node(' └─', '[-]', [('h7', S(HI, b=True)), ('  3 tools · reply', S(D2))], '4.1s'),
         node('     ├── ', '', [('✓ ', S(OKC)), ('read  ', S(L_)), ('hello.py', S(HI))], '6 lines'),
         node('     ├─', '[-]', [('✓ ', S(OKC)), ('edit  ', S(L_)), ('hello.py', S(HI))], '+2 −1')]
    for kind, ln, text in EDIT['body']:
        T.append([('     │     │ ', TR), (f'{ln} ', S(D2)), (('+' if kind == 'add' else '-') + text, S(ADD if kind == 'add' else DEL))])
    T += [node('     ├─', '[-]', [('✓ ', S(OKC)), ('run   ', S(L_)), ('python hello.py Ada', S(HI))], 'exit 0'),
          [('     │     │ ', TR), ('→ ', S(D2)), ('hello, Ada', S(TX))],
          node('     └─', '[-]', [('¶ ', S(L_)), ('reply', S(TX))], '9 lines')]
    rp = '           │ '
    body = [f.md(P1), [], [(HEAD, S(L_, b=True))], [('• ', S(L_))] + f.md(B1), [('• ', S(L_))] + f.md(B2), []]
    body += [[('  ', P)] + pyhl(x, f.syn) for x in CODE]
    T += [[(rp, TR)] + b for b in body]
    T += [node('', '[-]', [('you', S(L_, b=True)), ('  ', P), (U2, S(HI, b=True))], T2),
          node(' └─', '[-]', [('h7', S(HI, b=True)), ('  working', S(D2))], '12s'),
          node('     └── ', '', [(SPIN + ' ', S(L_, b=True)), ('run   ', S(L_)), ('cargo test', S(HI, b=True))],
               'esc to interrupt')]
    c.lines(1, 3, 118, 26, T)
    c.hl(0, 29, W, S(D1))
    M = [node('', '[-]', [('commands ', S(L_, b=True)), (Q, S(HI))], '2 of 6')]
    for i, (cmd, desc, src) in enumerate(MATCH):
        M.append(node(' ├── ', '', padto(cmd_segs(cmd, S(L_, b=True, u=True), S(HI if i == 0 else TX)), 16) +
                      [(desc, S(TX))], src))
    groups = [('claude', '/compact /cost', '2'), ('user', '/release-notes', '1'), ('skill', '/review', '1')]
    for i, (g_, cmds, n) in enumerate(groups):
        M.append(node(' └─' if i == 2 else ' ├─', '[+]', [(g_.ljust(8), S(D3)), (cmds, S(D2))], n + ' hidden'))
    c.lines(1, 30, 118, 7, M)
    c.paint(0, 31, W, SELB)
    foot(c)
    c.segs(1, 38, [('> ', S(L_, b=True)), ('/mo', S(HI)), ('█', S(L_))])
    meta = dict(title='Foldable tree outline',
                notes='The whole chat is an outline tree: each turn is a [-] node, tool calls are children '
                      'with their diff or output folded beneath, the reply is a node too, and a right-aligned '
                      'column carries times, sizes and exit codes. The start screen and the / menu (with '
                      'non-matching sources folded as [+]) use the same tree. Paints only the selected row.')
    return meta, [s, c]


# ---------------------------------------------------------------- pow-16
@variant
def v16():
    """Top status bar, always-on key column, turn rules, and a command palette with a preview pane."""
    G, T = '#e5c07b', '#4fd1c5'
    CW = 89
    RX = 94

    class F(Fmt):
        acc = G
        ind = 2
        bind = 6
        codelabel = False

        def user(f, t, tm):
            return [lr([('── ', S(D1)), ('you', S(G, b=True)), (' ', P)], [(' ' + tm, S(D2)), (' ──', S(D1))], f.w, '─', S(D1)),
                    [('  ', P), (t, S(HI, b=True))]]

        def agent_head(f, n):
            meta = ' 3 tools · 4.1s' if n == 1 else ' working'
            return [lr([('── ', S(D1)), ('h7', S(T, b=True)), (' ', P)], [(meta, S(D2)), (' ──', S(D1))], f.w, '─', S(D1))]

        def tool_head(f, t):
            return lr(f.pre() + [f.icon(t), (' ', P), (t['kind'].ljust(5), S(T)), (t['target'], S(HI))],
                      [(t['meta'], S(D2))], f.w)

        def heading(f, text):
            return [f.pre() + [(text, S(G, b=True))]]

        def working(f):
            return [f.pre() + [('  working ', S(D3)), ('12s', S(HI)), (' · esc to interrupt', S(D2))]]

        def build(f):
            L = f.user(U1, T1) + f.agent_head(1) + f.tools(TOOLS1) + f.gap() + f.reply() + f.gap()
            return L + f.user(U2, T2) + f.agent_head(2) + f.tool(CARGO) + f.working()

    def frame(start, tail):
        g = Grid()
        left = [(' h7 ', S('#0c0c0c', bg=G, b=True)), (' h7-test', S(TX)), (' │ ', S(D1)), (tail, S(D3 if start else HI))]
        right = [(MODEL, S(TX)), (' │ ', S(D1)), (MODE, S(TX)), (' │ ', S(D1)), ('ctx ', S(D2)),
                 ('0%' if start else CTX, S(TX)), (' │ ', S(D1)), ('$0.00' if start else COST, S(TX)), (' ', P)]
        g.segs(0, 0, lr(left, right, W))
        g.hl(0, 1, W, S(D1))
        g.put(92, 1, '┬', S(D1))
        g.vl(92, 2, 38, S(D1))
        g.hl(0, 37, 92, S(D1))
        g.put(92, 37, '┤', S(D1))
        keys = [('enter', 'send'), ('S-enter', 'newline'), ('/', 'commands'), ('ctrl+p', 'palette'),
                ('ctrl+r', 'recent'), ('esc', 'interrupt'), ('tab', 'focus'), ('?', 'all keys')]
        g.segs(RX, 3, [('KEYS', S(G, b=True))])
        for i, (k, d) in enumerate(keys):
            g.segs(RX, 4 + i, [(k.ljust(9), S(G)), (d, S(D3))])
        return g

    def hints(g, items):
        x = 1
        for k, d in items:
            x = g.segs(x, 39, [(k, S(G)), (' ' + d, S(D2))]) + 3

    def rule(label, w):
        return lr([('── ', S(D1)), (label, S(D3, b=True)), (' ', P)], [], w, '─', S(D1))

    s = frame(True, 'new chat')
    for i, row in enumerate(LOGO5):
        s.segs(4, 4 + i, [(row, S(G, b=True))])
    s.segs(4, 10, [(APP, S(HI, b=True)), (' ' + VER, S(D2))])
    s.segs(4, 11, [(FOLDER, S(D3))])
    s.segs(4, 12, [(MODEL, S(D3))])
    s.segs(2, 15, rule('start', 60))
    for i, line in enumerate(ways_block(S(G), S(D3), 18)):
        s.segs(4, 16 + i, line)
    s.segs(2, 22, rule('recent', 60))
    for i, (name, ago, _) in enumerate(RECENT):
        s.segs(4, 23 + i, lr([(name, S(TX))], [(ago, S(D2))], 58))
    s.segs(RX, 14, [('SESSION', S(G, b=True))])
    s.segs(RX, 15, [('nothing yet', S(D2))])
    s.segs(2, 38, [('❯ ', S(G, b=True)), ('█', S(G)), ('type a message', S(D2))])
    hints(s, [('enter', 'send'), ('/', 'commands'), ('ctrl+r', 'recent'), ('?', 'keys')])

    c = frame(False, U1)
    c.lines(1, 2, CW, 27, F(CW).build(), bottom=True)
    st = [('turns', '2'), ('tools', '4 · 1 running'), ('tokens', '24.1k / 200k'), ('files', '1')]
    c.segs(RX, 14, [('SESSION', S(G, b=True))])
    for i, (k, v) in enumerate(st):
        c.segs(RX, 15 + i, [(k.ljust(9), S(D3)), (v, S(TX))])
    c.segs(RX, 20, [('FILES', S(G, b=True))])
    c.segs(RX, 21, lr([('M ', S('#e5c07b')), ('hello.py', S(TX))], [('+2', S(ADD)), (' ', P), ('−1', S(DEL))], 24))
    px, py, pw, ph = 1, 29, 90, 8
    lw = 55
    c.box(px, py, pw, ph, S(G))
    c.put(px + lw, py, '┬', S(G))
    c.vl(px + lw, py + 1, ph - 2, S(G))
    c.put(px + lw, py + ph - 1, '┴', S(G))
    c.segs(px + 2, py, [(' ' + Q + ' ', S(HI, b=True)), ('2 of 6 ', S(D3))])
    c.segs(px + lw + 2, py, [(' preview ', S(D3))])
    for i, (cmd, desc, src) in enumerate(MATCH + OTHER):
        m = i < 2
        mk = ('❯ ', S(G, b=True)) if i == 0 else ('  ', P)
        cs = cmd_segs(cmd, S(G, b=True, u=True), S(HI if i == 0 else TX)) if m else [(cmd, S(D2))]
        c.segs(px + 2, py + 1 + i, lr([mk] + padto(cs, 16) + [(desc, S(D3) if m else S(D2))],
                                      [(src + ' ', S(T) if m else S(D2))], lw - 2))
    c.paint(px + 1, py + 1, lw - 1, '#2a2416')
    pv = [[('/model', S(G, b=True)), ('  h7, built in', S(D2))], [('switch the model', S(HI))], [],
          [('current  ', S(D3)), (MODEL, S(TX))], [('usage    ', S(D3)), ('/model <name>', S(TX))],
          [('enter opens the model picker', S(D2))]]
    c.lines(px + lw + 2, py + 1, pw - lw - 3, ph - 2, pv)
    c.segs(2, 38, [('❯ ', S(G, b=True)), ('/mo', S(HI)), ('█', S(G))])
    hints(c, [('enter', 'run'), ('tab', 'complete'), ('↑↓', 'move'), ('esc', 'close')])
    c.segsr(91, 39, [(SPIN, S(G, b=True)), (' cargo test 12s', S(D3))])
    meta = dict(title='Palette with preview',
                notes='Everything about the session in one top bar (folder, chat, model, mode, ctx, cost), an '
                      'always-visible KEYS cheat column, turns separated by labelled rules (gold you, teal h7) '
                      'and a two-pane command palette whose right side previews the highlighted command. The '
                      'bottom hint line changes with context. Paints the h7 chip and selected row.')
    return meta, [s, c]


# ---------------------------------------------------------------- main

def main(argv):
    dump = set(argv[argv.index('--dump') + 1:]) if '--dump' in argv else set()
    failed = 0
    for n, fn in enumerate(VARIANTS, 1):
        vid = f'pow-{n:02d}'
        m, grids = fn()
        meta = {'title': m['title'], 'direction': 'Dense power-user', 'notes': m['notes']}
        write_variant(vid, meta, grids)
        errs = check_variant(vid)
        failed += bool(errs)
        print(vid, 'OK' if not errs else errs)
        if f'{n:02d}' in dump:
            for g in grids:
                print('\n'.join(g.text()), end='\n\n')
    return 1 if failed else 0


if __name__ == '__main__':
    sys.exit(main(sys.argv[1:]))
