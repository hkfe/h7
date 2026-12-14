#!/usr/bin/env python3
"""H7 UI lab, batch `mod` ("Polished modern app").

Builds each mockup screen as an exact 120x40 grid of styled cells and writes
variants/mod-NN/index.html + meta.json.  Stdlib only.

    python gen/mod.py          # build all 16 and verify
"""
import html
import json
import os
import re
import sys
from collections import namedtuple

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
OUT = os.path.join(ROOT, 'variants')
W, H = 120, 40

# ---------------------------------------------------------------- palette
BG = '#0c0c0c'
FG = '#cccccc'
HI = '#ededed'
MUT = '#8d939c'
DIM = '#60656e'
FAINT = '#2c3036'
FAINT2 = '#41464d'
ADD = '#73d69b'
DEL = '#f2777a'
ADD_BG = '#11241a'
DEL_BG = '#2a1517'

APP, VER = 'h7', 'v0.1.0'
DIR = '~\\Documents\\workspaces\\h7-test'
MODEL = 'opus 5.5'
RECENTS = [('fix login button', '2m ago'), ('add goodbye function', '1h ago'),
           ('refactor parser', 'yesterday'), ('write the release notes', '3d ago')]
WAYS = [('type a message', 'start a chat'), ('ctrl+r', 'recent chats'),
        ('/', 'commands'), ('?', 'shortcuts')]
MENU = [('/model', 'switch the model', 'h7'), ('/mode', 'switch the permission mode', 'h7')]
MENU_DIM = [('/smoke-test', 'run the smoke tests', 'user'),
            ('/promote', 'promote staging to master', 'skill'),
            ('/memory', 'edit memory files', 'claude')]
U1, U2 = 'make hello.py take a name', 'now run the tests'
SPIN = '⠹'
DIFF = [('-', 4, "    print('hello')"),
        ('+', 4, "    name = sys.argv[1] if len(sys.argv) > 1 else 'world'"),
        ('+', 5, "    print(f'hello, {name}')")]

Style = namedtuple('Style', 'fg bg b d i u s r', defaults=(None,) * 2 + (False,) * 6)


def st(fg=None, bg=None, b=False, d=False, i=False, u=False, s=False, r=False):
    return Style(fg, bg, b, d, i, u, s, r)


def T(text, fg=None, bg=None, **kw):
    return (text, st(fg, bg, **kw))


def segw(segs):
    return sum(len(t) for t, _ in segs)


def hx(c):
    c = c.lstrip('#')
    return tuple(int(c[i:i + 2], 16) for i in (0, 2, 4))


def mix(a, b, t):
    """t=0 -> a, t=1 -> b"""
    ra, rb = hx(a), hx(b)
    return '#%02x%02x%02x' % tuple(round(x + (y - x) * t) for x, y in zip(ra, rb))


def ramp(cols, n):
    """n colours across a multi-stop gradient."""
    out = []
    for i in range(n):
        p = i / max(1, n - 1) * (len(cols) - 1)
        k = min(int(p), len(cols) - 2)
        out.append(mix(cols[k], cols[k + 1], p - k))
    return out


# ---------------------------------------------------------------- grid
class Grid:
    def __init__(self):
        self.ch = [[' '] * W for _ in range(H)]
        self.sty = [[Style()] * W for _ in range(H)]

    def put(self, x, y, segs, style=None):
        if isinstance(segs, str):
            segs = [(segs, style or Style())]
        for t, s in segs:
            for c in t:
                if 0 <= x < W and 0 <= y < H:
                    old = self.sty[y][x]
                    if s.bg is None and old.bg is not None:
                        s2 = s._replace(bg=old.bg)
                    else:
                        s2 = s
                    self.ch[y][x] = c
                    self.sty[y][x] = s2
                x += 1
        return x

    def rput(self, xr, y, segs, style=None):
        if isinstance(segs, str):
            segs = [(segs, style or Style())]
        return self.put(xr - segw(segs), y, segs)

    def cput(self, y, segs, x0=0, w=W):
        if isinstance(segs, str):
            segs = [(segs, Style())]
        return self.put(x0 + (w - segw(segs)) // 2, y, segs)

    def paint(self, x, y, w, h, bg):
        for yy in range(y, y + h):
            for xx in range(x, x + w):
                if 0 <= xx < W and 0 <= yy < H:
                    self.sty[yy][xx] = self.sty[yy][xx]._replace(bg=bg)

    def clear(self, x, y, w, h, bg=None):
        for yy in range(y, y + h):
            for xx in range(x, x + w):
                if 0 <= xx < W and 0 <= yy < H:
                    self.ch[yy][xx] = ' '
                    self.sty[yy][xx] = Style(bg=bg)

    def hline(self, x, y, w, fg, ch='─'):
        self.put(x, y, ch * w, st(fg))

    def vline(self, x, y, h, fg, ch='│'):
        for yy in range(y, y + h):
            self.put(x, yy, ch, st(fg))

    def box(self, x, y, w, h, fg, kind='round', clear=True, bg=None):
        tl, tr, bl, br, hz, vt = {
            'round': '╭╮╰╯─│', 'square': '┌┐└┘─│', 'double': '╔╗╚╝═║'}[kind]
        if clear:
            self.clear(x, y, w, h, bg)
        s = st(fg)
        self.put(x, y, tl + hz * (w - 2) + tr, s)
        self.put(x, y + h - 1, bl + hz * (w - 2) + br, s)
        for yy in range(y + 1, y + h - 1):
            self.put(x, yy, vt, s)
            self.put(x + w - 1, yy, vt, s)


class Ln:
    """One line of a scrolling viewport: positioned segments + paint."""

    def __init__(self, x=None, segs=None):
        self.items, self.paint = [], []
        if x is not None:
            self.items.append((x, segs))

    def at(self, x, segs):
        self.items.append((x, segs))
        return self

    def rat(self, xr, segs):
        self.items.append((xr - segw(segs), segs))
        return self

    def bg(self, x, w, c):
        self.paint.append((x, w, c))
        return self


WARN = []


def blit(g, lines, top, bot, tag):
    n = bot - top
    if len(lines) > n:
        WARN.append('%s: %d line(s) cropped' % (tag, len(lines) - n))
        lines = lines[-n:]
    y = bot - len(lines)
    for ln in lines:
        for x, w, c in ln.paint:
            g.paint(x, y, w, 1, c)
        for x, segs in ln.items:
            g.put(x, y, segs)
        y += 1
    return bot - len(lines)


# ---------------------------------------------------------------- content
def md(text, base, bold, code):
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


SYN = dict(kw='#c792ea', str='#a8d68a', fn='#82aaff', num='#f2a272', pu='#89929b', id='#d4d4d4')


def code_segs(syn=None):
    p = dict(SYN, **(syn or {}))
    kw, s_, fn, nm, pu, idf = (st(p[k]) for k in ('kw', 'str', 'fn', 'num', 'pu', 'id'))
    return [
        [('import', kw), (' sys', idf)],
        [],
        [('name', idf), (' = ', pu), ('sys', idf), ('.', pu), ('argv', idf), ('[', pu), ('1', nm),
         ('] ', pu), ('if ', kw), ('len', fn), ('(', pu), ('sys', idf), ('.', pu), ('argv', idf),
         (') > ', pu), ('1', nm), (' else ', kw), ("'world'", s_)],
        [('print', fn), ('(', pu), ("f'hello, {name}'", s_), (')', pu)],
    ]


ANS1 = "I'll update **hello.py** to read a name from the command line."
BUL = ["reads the **first argument** with `sys.argv`", "falls back to `world` when none is given"]


def answer(x, acc, head='acc', bullet='•', bfg=None, code='bar', codew=62, codebg='#151515',
           inl=None, syn=None, blank=True, codex=None):
    """The agent's markdown reply, as viewport lines."""
    base, bold = st(FG), st(HI, b=True)
    inl = inl or st(acc)
    L = [Ln(x, md(ANS1, base, bold, inl))]
    if blank:
        L.append(Ln())
    if head == 'acc':
        L.append(Ln(x, [T('What changed', acc, b=True)]))
    elif head == 'hi':
        L.append(Ln(x, [T('What changed', HI, b=True)]))
    elif head == 'hash':
        L.append(Ln(x, [T('## ', DIM), T('What changed', HI, b=True)]))
    elif head == 'under':
        L.append(Ln(x, [T('What changed', HI, b=True, u=True)]))
    elif head == 'rule':
        L.append(Ln(x, [T('What changed ', acc, b=True), T('─' * 24, FAINT2)]))
    elif head == 'caps':
        L.append(Ln(x, [T('WHAT CHANGED', acc, b=True)]))
    for b_ in BUL:
        L.append(Ln(x, [T(bullet + ' ', bfg or acc)] + md(b_, base, bold, inl)))
    if blank:
        L.append(Ln())
    cs = code_segs(syn)
    cx = x if codex is None else codex
    if code == 'bar':
        for c in cs:
            L.append(Ln(cx, [T('│ ', FAINT2)] + c))
    elif code == 'accbar':
        for c in cs:
            L.append(Ln(cx, [T('▌ ', mix(acc, BG, .45))] + c))
    elif code == 'nums':
        for i, c in enumerate(cs, 1):
            L.append(Ln(cx, [T('%2d  ' % i, DIM)] + c))
    elif code == 'paint':
        for i, c in enumerate(cs):
            ln = Ln().bg(cx, codew, codebg).at(cx + 2, c)
            if i == 0:
                ln.rat(cx + codew - 2, [T('python', DIM)])
            L.append(ln)
    elif code == 'box':
        L.append(Ln(cx, [T('╭─ ', FAINT2), T('python', DIM), T(' ' + '─' * (codew - 11) + '╮', FAINT2)]))
        for c in cs:
            L.append(Ln(cx, [T('│', FAINT2)]).at(cx + 2, c).at(cx + codew - 1, [T('│', FAINT2)]))
        L.append(Ln(cx, [T('╰' + '─' * (codew - 2) + '╯', FAINT2)]))
    elif code == 'plain':
        for c in cs:
            L.append(Ln(cx + 2, c))
    return L


def diff_lines(x, w=None, paint=True, nums=True, signfg=True):
    L = []
    for sign, n, code in DIFF:
        c = ADD if sign == '+' else DEL
        segs = []
        if nums:
            segs.append(T('%2d ' % n, DIM))
        segs += [T(sign + ' ', c), T(code, mix(c, FG, .55) if signfg else FG)]
        ln = Ln(x, segs)
        if paint and w:
            ln.bg(x, w, ADD_BG if sign == '+' else DEL_BG)
        L.append(ln)
    return L


def cursor():
    return T(' ', bg='#d0d0d0')


def meter(n, pct, on, off, ch_on='─', ch_off='─'):
    k = round(n * pct) if pct == 0 else max(1, round(n * pct))
    return [T(ch_on * k, on), T(ch_off * (n - k), off)]


def leader(g, x, y, w, left, right, fg=FAINT):
    a = g.put(x, y, left)
    b = x + w - segw(right)
    g.put(b, y, right)
    for xx in range(a + 1, b - 1):
        if (xx - x) % 2 == 0:
            g.put(xx, y, '·', st(fg))


LOGO = ['██        ████████',
        '██              ██',
        '███████        ██ ',
        '██    ██      ██  ',
        '██    ██     ██   ']
LOGO_S = ['█      ▀▀▀▀█',
          '█▀▀▀▄     █ ',
          '█   █    █  ']


def draw_logo(g, x, y, rows, colfn):
    for j, r in enumerate(rows):
        for i, c in enumerate(r):
            if c != ' ':
                g.put(x + i, y + j, c, st(colfn(i, j)))


# ================================================================= variants
VARIANTS = []


def variant(vid, title, notes):
    def deco(fn):
        VARIANTS.append((vid, title, notes, fn))
        return fn
    return deco


# ---------------------------------------------------------------- mod-01
@variant('mod-01', 'Rail and sidebar',
         'opencode-style layout: your messages wear a teal half-block rail, h7 answers sit unmarked with a '
         'small model footer, and a right sidebar holds the session (context meter, cost, model, mode, '
         'modified files). Bottom status bar with a painted mode chip; the only painted areas are that chip, '
         'the diff rows and the selected menu row.')
def v01():
    A = '#2dd4bf'
    AD = mix(A, BG, .8)
    # start
    s = Grid()
    draw_logo(s, (W - 18) // 2, 6, LOGO, lambda i, j: A)
    s.cput(12, [T(VER, DIM)])
    s.cput(14, [T(DIR, MUT), T('   ·   ', FAINT2), T(MODEL, MUT)])
    cx, cw = 37, 46
    y = 18
    for k, d in WAYS:
        leader(s, cx, y, cw, [T(k, HI if k == WAYS[0][0] else A)], [T(d, MUT)])
        y += 1
    s.put(cx, 24, [T('recent', DIM), T(' ' + '─' * (cw - 7), FAINT)])
    for i, (t, a) in enumerate(RECENTS):
        s.put(cx, 25 + i, t, st(FG))
        s.rput(cx + cw, 25 + i, a, st(DIM))
    s.box(0, 36, W, 3, FAINT2)
    s.put(2, 37, [T('› ', A, b=True), cursor(), T('type a message…', DIM)])
    s.put(0, 39, [T(' DEFAULT ', BG, A, b=True), T('  ' + MODEL, MUT)])
    s.rput(W - 1, 39, [T('ctrl+p', MUT), T(' commands   ', DIM), T('ctrl+r', MUT), T(' recent', DIM)])

    # chat
    c = Grid()
    SX = 86
    c.vline(SX, 0, 39, FAINT)
    sx = 89
    c.put(sx, 1, U1, st(HI, b=True))
    c.put(sx, 2, DIR, st(DIM))
    c.put(sx, 4, 'Context', st(MUT, b=True))
    c.put(sx, 5, meter(30, .12, A, FAINT2))
    c.put(sx, 6, [T('12%', FG), T(' of window used', DIM)])
    c.put(sx, 8, 'Cost', st(MUT, b=True))
    c.put(sx, 9, [T('$0.04', FG), T(' this chat', DIM)])
    c.put(sx, 11, 'Model', st(MUT, b=True))
    c.put(sx, 12, MODEL, st(FG))
    c.put(sx, 14, 'Mode', st(MUT, b=True))
    c.put(sx, 15, [T('default', FG), T('  shift+tab', DIM)])
    c.put(sx, 17, 'Modified', st(MUT, b=True))
    c.put(sx, 18, 'hello.py', st(FG))
    c.rput(W - 1, 18, [T('+2', ADD), T(' -1', DEL)])
    c.put(sx, 37, [T('h7 ', A, b=True), T(VER, DIM)])

    def user(t):
        return [Ln(1, [T('▌', A)]).at(3, [T(t, HI)]), Ln(1, [T('▌', A)]).at(3, [T('you · 14:02', DIM)])]

    def tool(icon, ic, verb, target, right, rc=DIM):
        return Ln(3, [T(icon + ' ', ic), T('%-5s' % verb, MUT), T(target, FG)]).rat(83, [T(right, rc)])

    L = [Ln()] + user(U1) + [Ln()]
    L.append(tool('◇', DIM, 'read', 'hello.py', '6 lines'))
    L.append(Ln(3, [T('◇ ', DIM), T('edit ', MUT), T('hello.py', FG)]).rat(83, [T('+2', ADD), T(' -1', DEL)]))
    L += diff_lines(5, 79)
    L.append(tool('◇', DIM, 'run', 'python hello.py Ada', 'exit 0'))
    L.append(Ln(5, [T('→ ', DIM), T('hello, Ada', FG)]))
    L.append(Ln())
    L += answer(3, A, head='acc', code='bar')
    L.append(Ln())
    L.append(Ln(3, [T('h7', A, b=True), T('  ' + MODEL + ' · 6.1s', DIM)]))
    L.append(Ln())
    L += [Ln(1, [T('▌', A)]).at(3, [T(U2, HI)]), Ln(1, [T('▌', A)]).at(3, [T('you · 14:03', DIM)])]
    L.append(Ln())
    L.append(Ln(3, [T(SPIN + ' ', A), T('run  ', MUT), T('cargo test', FG)]).rat(83, [T('running', A)]))
    blit(c, L, 0, 31, 'mod-01')
    # menu
    mw = 62
    c.box(0, 31, mw, 5, FAINT2)
    c.put(2, 31, [T(' commands ', MUT)])
    c.paint(1, 32, mw - 2, 1, AD)
    c.put(3, 32, [T('/model', HI, b=True)])
    c.put(14, 32, 'switch the model', st(FG))
    c.rput(mw - 3, 32, 'h7', st(A))
    c.put(3, 33, [T('/mode', FG)])
    c.put(14, 33, 'switch the permission mode', st(MUT))
    c.rput(mw - 3, 33, 'h7', st(DIM))
    c.put(3, 34, [T('2 of 31', DIM)])
    c.rput(mw - 3, 34, [T('↑↓', MUT), T(' select  ', DIM), T('tab', MUT), T(' complete  ', DIM), T('esc', MUT), T(' close', DIM)])
    c.box(0, 36, SX, 3, A)
    c.put(2, 37, [T('› ', A, b=True), T('/mo', HI), cursor()])
    c.put(0, 39, [T(' DEFAULT ', BG, A, b=True), T('  ' + SPIN + ' ', A), T('working', FG), T(' 12s', MUT),
                  T('   esc', MUT), T(' to interrupt', DIM)])
    c.rput(W - 1, 39, [T(MODEL, MUT), T('  ·  ', FAINT2), T('12% context', MUT), T('  ·  ', FAINT2), T('$0.04', MUT)])
    return s, c


# ---------------------------------------------------------------- mod-02
@variant('mod-02', 'Charm',
         "Charm/crush energy: a pink-to-violet gradient wordmark trailing a field of slashes, capitalised tool "
         "verbs with green ticks, a gradient 'Working' line, and crush's ':::' multi-line prompt with no box. "
         "The start screen is left-aligned like a poster, not centred. Only the selected completion row is painted.")
def v02():
    PK, VI = '#ff6ac1', '#9d7cff'
    GR = [PK, VI]

    def stripes(g, x, y, n, fade=True):
        cols = ramp([mix(PK, BG, .25), mix(VI, BG, .45), mix(VI, BG, .9)], n)
        for i in range(n):
            g.put(x + i, y, '/', st(cols[i]))

    def wordmark(g, x, y, text='h7'):
        cols = ramp(GR, len(text))
        for i, ch in enumerate(text):
            g.put(x + i, y, ch, st(cols[i], b=True))

    s = Grid()
    big = ramp([PK, VI], 18)
    draw_logo(s, 4, 3, LOGO, lambda i, j: big[i])
    for j in range(5):
        stripes(s, 25, 3 + j, 90 - j * 6)
    s.put(4, 9, [T('h7', PK, b=True), T(' ' + VER, DIM), T('  your agent, in your terminal', MUT)])
    s.put(4, 11, [T('cwd   ', DIM), T(DIR, FG)])
    s.put(4, 12, [T('model ', DIM), T(MODEL, FG)])

    def heading(g, x, y, t, w):
        g.put(x, y, [T(t + ' ', VI, b=True), T('─' * (w - len(t) - 1), FAINT)])
    heading(s, 4, 15, 'Start', 46)
    for i, (k, d) in enumerate(WAYS):
        s.put(4, 16 + i, [T('%-16s' % k, PK if i else HI, b=bool(i)), T(d, MUT)])
    heading(s, 58, 15, 'Recent', 46)
    for i, (t, a) in enumerate(RECENTS):
        s.put(58, 16 + i, [T('• ', VI), T(t, FG)])
        s.rput(104, 16 + i, a, st(DIM))
    s.put(2, 36, [T('> ', PK, b=True), cursor(), T('type a message…', DIM)])
    s.put(2, 37, ':::', st(FAINT2))
    s.put(2, 38, ':::', st(FAINT2))
    s.put(2, 39, [T('ctrl+r', MUT, b=True), T(' recent  ', DIM), T('/', MUT, b=True), T(' commands  ', DIM),
                  T('?', MUT, b=True), T(' shortcuts  ', DIM), T('ctrl+c', MUT, b=True), T(' quit', DIM)])
    s.rput(W - 2, 39, [T(MODEL, VI), T(' · ', DIM), T('default', MUT)])

    c = Grid()
    wordmark(c, 1, 0)
    stripes(c, 4, 0, 46)
    hdr = [T(DIR, MUT), T(' • ', DIM), T('12%', FG), T(' • ', DIM), T('$0.04', FG), T(' • ', DIM), T(MODEL, VI)]
    c.rput(W - 2, 0, hdr)

    def user(t):
        return [Ln(1, [T('│ ', PK)]).at(3, [T(t, HI)])]

    def ok(verb, arg, extra=''):
        return Ln(3, [T('✓ ', ADD), T(verb, HI, b=True), T(' ' + arg, MUT), T(extra, DIM)])

    L = [Ln()] + user(U1) + [Ln()]
    L.append(ok('Read', 'hello.py', '  6 lines'))
    L.append(ok('Edit', 'hello.py', '').at(3 + 2 + 4 + 9 + 2, [T('+2', ADD), T(' -1', DEL)]))
    for i, ln in enumerate(diff_lines(7, paint=False)):
        ln.items.insert(0, (5, [T('│', FAINT2)]))
        L.append(ln)
    L.append(ok('Bash', 'python hello.py Ada'))
    L.append(Ln(5, [T('└ ', FAINT2), T('hello, Ada', FG)]))
    L.append(Ln())
    L += answer(3, PK, head='acc', bullet='•', bfg=VI, code='box', codew=64, inl=st(VI))
    L.append(Ln(3, [T('◇ ', VI), T(MODEL, MUT), T('  6.1s', DIM)]))
    L.append(Ln())
    L += user(U2) + [Ln()]
    L.append(Ln(3, [T(SPIN + ' ', PK), T('Bash', HI, b=True), T(' cargo test', MUT)]))
    wl = Ln(3)
    word = 'Working…'
    cols = ramp(GR, len(word))
    wl.items = [(3 + i, [T(ch, cols[i], b=True)]) for i, ch in enumerate(word)]
    wl.at(12, [T(' 12s', MUT), T('  esc', FG), T(' to interrupt', DIM)])
    L.append(Ln())
    L.append(wl)
    blit(c, L, 1, 31, 'mod-02')
    mw = 46
    c.box(2, 31, mw, 5, VI)
    rows = MENU
    for i, (cmd, desc, src) in enumerate(rows):
        y = 32 + i
        sel = i == 0
        if sel:
            c.paint(3, y, mw - 2, 1, '#3a2b64')
        c.put(4, y, [T('/', HI if sel else FG), T('mo', PK, b=True), T(cmd[3:], HI if sel else FG)])
        c.put(12, y, desc, st(HI if sel else MUT))
        c.rput(2 + mw - 2, y, [T(src, PK if sel else DIM)])
    c.put(4, 34, [T('/smoke-test', DIM), T('  run the smoke tests', FAINT2)])
    c.rput(2 + mw - 2, 34, 'user', st(FAINT2))
    c.put(2, 36, [T('> ', PK, b=True), T('/mo', HI), cursor()])
    c.put(2, 37, ':::', st(FAINT2))
    c.put(2, 38, ':::', st(FAINT2))
    c.put(2, 39, [T('tab', MUT, b=True), T(' complete  ', DIM), T('↑↓', MUT, b=True), T(' choose  ', DIM),
                  T('esc', MUT, b=True), T(' interrupt  ', DIM), T('ctrl+r', MUT, b=True), T(' recent', DIM)])
    c.rput(W - 2, 39, [T('mode ', DIM), T('default', MUT)])
    return s, c


# ---------------------------------------------------------------- mod-03
@variant('mod-03', 'Blocks',
         'Warp-style blocks: every exchange is a block opened by a dim path/time line and your prompt in bold, '
         'closed by a full-width hairline; the live block carries an indigo edge and its own timer. Status lives '
         'in small painted context chips above the input, and the command menu is a two-column palette.')
def v03():
    A = '#8b7cff'
    CHIP = '#1b1b26'

    def chips(g, x, y, items):
        for t, fg in items:
            g.put(x, y, [T(' ' + t + ' ', fg, CHIP)])
            x += len(t) + 3
        return x

    s = Grid()
    draw_logo(s, 4, 2, LOGO_S, lambda i, j: A)
    s.put(18, 2, [T('h7', HI, b=True), T('  ' + VER, DIM)])
    s.put(18, 3, 'an agent CLI that wraps the tools you already use', st(MUT))
    s.hline(0, 6, W, FAINT)
    s.put(4, 8, [T('Get started', HI, b=True)])
    caps = [('type a message', 'start a chat'), ('ctrl+r', 'recent chats'), ('/', 'commands'), ('?', 'shortcuts')]
    x = 4
    for k, d in caps:
        x = s.put(x, 10, [T(' ' + k + ' ', HI, '#23232f'), T(' ' + d, MUT)]) + 5
    s.hline(0, 12, W, FAINT)
    s.put(4, 14, [T('Recent chats', HI, b=True)])
    for i, (t, a) in enumerate(RECENTS):
        y = 16 + i * 2
        s.put(4, y, [T('› ', A if i == 0 else FAINT2), T(t, HI if i == 0 else FG)])
        s.rput(115, y, a, st(DIM))
        s.hline(4, y + 1, 112, '#1c1e22')
    s.hline(0, 35, W, FAINT2)
    chips(s, 2, 36, [(DIR, MUT), (MODEL, A), ('default', MUT)])
    s.put(2, 38, [T('› ', A, b=True), cursor(), T('type a message, or / for commands', DIM)])
    s.rput(W - 2, 39, [T('ctrl+r', MUT), T(' recent  ', DIM), T('?', MUT), T(' shortcuts', DIM)])

    c = Grid()

    def block_head(t, time, live=False):
        x0 = 2
        h = Ln(x0, [T(DIR, DIM), T('  ' + time, FAINT2)])
        if live:
            h.rat(117, [T(SPIN + ' ', A), T('12s', FG), T('  esc to interrupt', DIM)])
        else:
            h.rat(117, [T('6.1s', DIM)])
        return [h, Ln(x0, [T(t, HI, b=True)]), Ln()]

    def toolbox():
        w = 112
        x = 2
        L = [Ln(x, [T('┌─ ', FAINT2), T('3 tools', MUT), T(' ' + '─' * (w - 12) + '┐', FAINT2)])]

        def row(verb, tgt, right):
            return Ln(x, [T('│', FAINT2)]).at(x + 2, [T('%-6s' % verb, A), T(tgt, FG)]).rat(
                x + w - 3, right).at(x + w - 1, [T('│', FAINT2)])
        L.append(row('read', 'hello.py', [T('6 lines', DIM)]))
        L.append(row('edit', 'hello.py', [T('+2', ADD), T(' -1', DEL)]))
        for ln in diff_lines(x + 10, paint=False):
            ln.items.insert(0, (x, [T('│', FAINT2)]))
            ln.at(x + w - 1, [T('│', FAINT2)])
            L.append(ln)
        L.append(row('run', 'python hello.py Ada', [T('hello, Ada', FG)]))
        L.append(Ln(x, [T('└' + '─' * (w - 2) + '┘', FAINT2)]))
        return L

    L = block_head(U1, '14:02')
    L += toolbox() + [Ln()]
    L += answer(2, A, head='hi', bullet='•', code='paint', codew=64, codebg='#14141b', blank=True)
    L += [Ln(0, [T('─' * W, FAINT)])]
    live = block_head(U2, '14:03', live=True)
    live.append(Ln(2, [T(SPIN + ' ', A), T('run   ', A), T('cargo test', FG)]).rat(117, [T('running', MUT)]))
    for ln in live:
        ln.items.insert(0, (0, [T('▌', A)]))
    L += live
    blit(c, L, 0, 27, 'mod-03')
    # palette
    mw = 116
    c.box(2, 27, mw, 8, FAINT2, kind='square')
    c.put(4, 27, [T(' commands matching ', DIM), T('mo', A, b=True), T(' ', DIM)])
    rows = [(m, True) for m in MENU] + [(m, False) for m in MENU_DIM]
    for i, ((cmd, desc, src), match) in enumerate(rows):
        y = 28 + i
        if i == 0:
            c.put(4, y, [T('▸ ', A)])
        fg = HI if i == 0 else (FG if match else DIM)
        c.put(6, y, [T(cmd, fg, b=(i == 0))])
        c.put(24, y, desc, st(MUT if match else FAINT2))
        c.rput(2 + mw - 3, y, [T(src, A if match else FAINT2)])
    c.vline(22, 28, 5, FAINT)
    c.put(4, 33, [T('enter', MUT), T(' run   ', DIM), T('tab', MUT), T(' complete   ', DIM), T('esc', MUT), T(' close', DIM)])
    c.hline(0, 35, W, FAINT2)
    chips(c, 2, 36, [(DIR, MUT), (MODEL, A), ('default', MUT), ('12% context', MUT), ('$0.04', MUT)])
    c.put(2, 38, [T('› ', A, b=True), T('/mo', HI), cursor()])
    c.rput(W - 2, 39, [T('enter', MUT), T(' send  ', DIM), T('shift+enter', MUT), T(' newline', DIM)])
    return s, c


# ---------------------------------------------------------------- mod-04
@variant('mod-04', 'Threads',
         't3code-like two-pane app: a thread sidebar on the left (recent chats live there, so the start screen '
         'only has to be calm), a centred 72-column reading column, your messages as right-aligned peach-tinted '
         'bubbles, and a composer whose footer holds model, mode, context and cost. Paints the user bubbles and the '
         'selected sidebar/menu rows.')
def v04():
    A = '#f6a76b'
    BUB = '#251b14'
    SEL = '#1e1915'
    SBW = 34
    MX, MW = 41, 72

    def sidebar(g, current=None):
        g.vline(SBW, 0, H, FAINT)
        g.put(2, 1, [T('h7', A, b=True), T('  ' + VER, DIM)])
        g.put(2, 3, [T('+ ', A), T('new chat', FG)])
        g.rput(SBW - 2, 3, 'ctrl+n', st(DIM))
        g.put(2, 5, 'THREADS', st(DIM, b=True))
        items = ([(current, 'now')] if current else []) + RECENTS
        for i, (t, a) in enumerate(items):
            y = 6 + i * 3
            if current and i == 0:
                g.paint(1, y, SBW - 2, 1, SEL)
                g.put(1, y, [T('▌', A), T(' ' + t, HI)])
            else:
                g.put(2, y, t, st(FG))
            g.put(4 if (current and i == 0) else 2, y + 1, a, st(A if (current and i == 0) else DIM))
            if current and i == 0:
                g.paint(1, y + 1, SBW - 2, 1, SEL)
                g.put(1, y + 1, '▌', st(A))
        g.put(2, H - 3, DIR, st(DIM))
        g.put(2, H - 2, [T('ctrl+b', MUT), T(' hide sidebar', DIM)])

    def composer(g, y, text_segs, footer=True):
        g.box(MX - 2, y, MW + 4, 4, FAINT2)
        g.put(MX, y + 1, text_segs)
        g.put(MX, y + 2, [T(MODEL, A), T(' ▸', DIM), T('   default', MUT)])
        g.rput(MX + MW, y + 2, [T('12% context', DIM), T('  ·  ', FAINT2), T('$0.04', DIM)])

    s = Grid()
    sidebar(s)
    draw_logo(s, MX + (MW - 12) // 2, 10, LOGO_S, lambda i, j: A)
    s.cput(14, [T(VER, DIM)], MX, MW)
    s.cput(16, [T(DIR, MUT)], MX, MW)
    s.cput(17, [T(MODEL, MUT)], MX, MW)
    for i, (k, d) in enumerate(WAYS):
        y = 20 + i
        s.put(MX + 16, y, '%14s' % k, st(HI if i == 0 else A))
        s.put(MX + 33, y, d, st(MUT))
    s.box(MX - 2, 34, MW + 4, 4, FAINT2)
    s.put(MX, 35, [cursor(), T('ask h7 to do something…', DIM)])
    s.put(MX, 36, [T(MODEL, A), T(' ▸', DIM), T('   default', MUT)])
    s.rput(MX + MW, 36, [T('enter', MUT), T(' send', DIM)])

    c = Grid()
    sidebar(c, current=U1)
    c.put(MX - 2, 0, U1, st(HI, b=True))
    c.rput(W - 2, 0, [T(DIR, DIM)])
    c.hline(SBW + 1, 1, W - SBW - 1, FAINT)

    def bubble(t):
        w = len(t) + 4
        x = MX + MW - w
        return [Ln().bg(x, w, BUB).at(x + 2, [T(t, HI)])]

    def coll(verb, tgt, right, open_=False):
        return Ln(MX, [T('▸ ' if not open_ else '↓ ', DIM), T(verb + ' ', MUT), T(tgt, FG)]).rat(MX + MW, right)

    L = [Ln()] + bubble(U1) + [Ln()]
    L.append(coll('read', 'hello.py', [T('6 lines', DIM)]))
    L.append(coll('edit', 'hello.py', [T('+2', ADD), T(' -1', DEL)], open_=True))
    L += diff_lines(MX + 2, MW - 2)
    L.append(coll('run', 'python hello.py Ada', [T('hello, Ada', MUT)]))
    L.append(Ln())
    L += answer(MX, A, head='hi', bullet='-', bfg=A, code='paint', codew=MW, codebg='#141414')
    L.append(Ln())
    L += bubble(U2) + [Ln()]
    L.append(Ln(MX, [T(SPIN + ' ', A), T('run ', MUT), T('cargo test', FG)]).rat(MX + MW, [T('running', A)]))
    L.append(Ln())
    L.append(Ln(MX, [T('Working for 12s', MUT), T('   esc to interrupt', DIM)]))
    blit(c, L, 2, 28, 'mod-04')
    c.box(MX - 2, 28, MW + 4, 6, FAINT2)
    for i, (cmd, desc, src) in enumerate(MENU + MENU_DIM[:2]):
        y = 29 + i
        match = i < 2
        if i == 0:
            c.paint(MX - 1, y, MW + 2, 1, SEL)
        c.put(MX, y, [T(cmd, HI if i == 0 else (FG if match else DIM))])
        c.put(MX + 14, y, desc, st(MUT if match else FAINT2))
        c.rput(MX + MW, y, src, st(A if i == 0 else (DIM if match else FAINT2)))
    composer(c, 34, [T('/mo', HI), cursor()])
    c.rput(MX + MW, 38, [T('↑↓', MUT), T(' choose  ', DIM), T('tab', MUT), T(' complete', DIM)])
    return s, c


# ---------------------------------------------------------------- mod-05
@variant('mod-05', 'Lualine',
         "Neovim done properly: a tabline on top, a gutter that labels speakers like line numbers and marks the "
         "diff like gitsigns, a powerline statusline carrying mode, model, context and the live task, and a "
         "one-row command line as the input. The '/' menu is a borderless pum. Paints the tab chips, the statusline "
         "and the pum.")
def v05():
    A = '#4ade80'
    S1, S2, S3 = '#24342b', '#1a1d21', '#141618'
    PUM, PSEL = '#1a1d21', '#1f4630'
    GW = 7  # gutter width; divider at GW

    def statusline(g, y, mode, mid, right):
        x = g.put(0, y, [T(' ' + mode + ' ', BG, A, b=True)])
        x = g.put(x, y, [T('▌', A, S1)])
        x = g.put(x, y, [T(' ' + MODEL + ' ', HI, S1)])
        x = g.put(x, y, [T('▌', S1, S2)])
        g.paint(x, y, W - x, 1, S2)
        g.put(x + 1, y, mid)
        rx = W
        for t, fg, bg in reversed(right):
            rx -= len(t) + 2
            g.put(rx, y, [T(' ' + t + ' ', fg, bg)])
            rx -= 1
            prev = S2
            g.put(rx, y, [T('▐', bg, prev)])

    s = Grid()
    s.put(0, 0, [T(' h7 ', BG, A, b=True), T(' [new] ', HI, S2)])
    s.paint(11, 0, W - 11, 1, S3)
    s.rput(W - 1, 0, [T(VER + ' ', DIM, S3)])
    for y in range(1, 38):
        s.put(0, y, '~', st('#2b4a37'))
    s.cput(9, [T('h7', A, b=True), T('  ' + VER, DIM)])
    s.cput(11, [T('an agent in your terminal', MUT)])
    s.cput(13, [T(DIR, MUT)])
    s.cput(14, [T(MODEL, MUT)])
    hx_ = 38
    lines = [('type  ', 'a message', '      to start a chat'), ('type  ', 'ctrl+r', '         for recent chats'),
             ('type  ', '/', '              for commands'), ('type  ', '?', '              for shortcuts')]
    for i, (a, k, d) in enumerate(lines):
        s.put(hx_, 17 + i, [T(a, MUT), T(k, A), T(d, MUT)])
    s.put(hx_, 23, 'recent', st(DIM))
    for i, (t, a) in enumerate(RECENTS):
        s.put(hx_, 24 + i, [T('%d  ' % (i + 1), A), T(t, FG)])
        s.rput(hx_ + 44, 24 + i, a, st(DIM))
    statusline(s, 38, 'DEFAULT', [T(DIR, MUT, S2)], [('0% ctx', MUT, S1), ('$0.00', MUT, S1)])
    s.put(0, 39, [T('❯ ', A, b=True), cursor()])

    c = Grid()
    c.put(0, 0, [T(' h7 ', BG, A, b=True), T(' 1 ' + U1 + ' ', HI, S2), T(' 2 fix login button ', DIM, S3)])
    x0 = 4 + len(U1) + 4 + 20
    c.paint(x0, 0, W - x0, 1, S3)
    c.rput(W - 1, 0, [T(DIR + ' ', DIM, S3)])

    def G(label=None, lfg=MUT, sign=None, sfg=None):
        ln = Ln()
        if label:
            ln.at(GW - 1 - len(label), [T(label, lfg, b=lfg == A)])
        if sign:
            ln.at(GW - 1, [T(sign, sfg)])
        ln.at(GW, [T('│', FAINT)])
        return ln

    X = GW + 2
    L = [G()]
    L.append(G('you', A).at(X, [T(U1, HI, b=True)]))
    L.append(G())
    L.append(G('h7', MUT).at(X, [T('read ', DIM), T('hello.py', FG), T('  6 lines', DIM)]))
    L.append(G().at(X, [T('edit ', DIM), T('hello.py', FG), T('  ', DIM), T('+2', ADD), T(' -1', DEL)]))
    for sign, n, code in DIFF:
        col = ADD if sign == '+' else DEL
        L.append(G(str(n), DIM, '▌', col).at(X + 2, [T(code, mix(col, FG, .55))]))
    L.append(G().at(X, [T('run  ', DIM), T('python hello.py Ada', FG), T('  → ', DIM), T('hello, Ada', FG)]))
    L.append(G())
    for ln in answer(X, A, head='hash', bullet='-', code='nums', blank=True):
        ln.at(GW, [T('│', FAINT)])
        L.append(ln)
    L.append(G())
    L.append(G('you', A).at(X, [T(U2, HI, b=True)]))
    L.append(G())
    L.append(G('h7', MUT, SPIN, A).at(X, [T('run  ', DIM), T('cargo test', FG)]).rat(W - 2, [T('running 12s', A)]))
    L.append(G())
    px, pw = 1, 52
    rows = MENU + MENU_DIM
    py = 38 - len(rows)
    blit(c, L, 1, py, 'mod-05')
    for i, (cmd, desc, src) in enumerate(rows):
        y = py + i
        bg = PSEL if i == 0 else PUM
        c.clear(px, y, pw, 1, bg)
        match = i < 2
        c.put(px + 1, y, [T(cmd, HI if i == 0 else (FG if match else DIM), b=i == 0)])
        c.put(px + 14, y, desc, st(FG if i == 0 else (MUT if match else DIM)))
        c.rput(px + pw - 1, y, '[' + src + ']', st(A if match else DIM))
    statusline(c, 38, 'DEFAULT', [T(SPIN + ' ', A, S2), T('cargo test', FG, S2), T('  12s · esc to interrupt', DIM, S2)],
               [('12% ctx', HI, S1), ('$0.04', HI, S1)])
    c.put(0, 39, [T('❯ ', A, b=True), T('/mo', HI), cursor()])
    c.rput(W - 1, 39, [T('2 matches', DIM)])
    return s, c


# ---------------------------------------------------------------- mod-06
@variant('mod-06', 'Cards',
         'Every turn is a rounded card titled in its border: your cards are amber-edged and fit their text, h7 '
         'cards span the width with tools drawn as a tick tree. The input card carries the mode in its top border '
         'and model/context/cost in its bottom border, so there is no separate status bar. No painted areas.')
def v06():
    A = '#f5b942'
    s = Grid()
    s.put(2, 0, [T('h7', A, b=True), T(' ' + VER, DIM)])
    s.rput(W - 2, 0, [T(DIR, DIM)])
    s.hline(0, 1, W, FAINT)
    draw_logo(s, (W - 18) // 2, 5, LOGO, lambda i, j: A)
    s.cput(11, [T(MODEL, MUT), T('  ·  ', FAINT2), T(DIR, MUT)])
    cw = 46
    lx = W // 2 - cw - 1
    rx = W // 2 + 1
    s.box(lx, 14, cw, 8, FAINT2)
    s.put(lx + 2, 14, [T(' start ', A, b=True)])
    for i, (k, d) in enumerate(WAYS):
        s.put(lx + 3, 16 + i, [T('%-16s' % k, HI if i == 0 else A), T(d, MUT)])
    s.box(rx, 14, cw, 8, FAINT2)
    s.put(rx + 2, 14, [T(' recent ', A, b=True)])
    for i, (t, a) in enumerate(RECENTS):
        s.put(rx + 3, 16 + i, t, st(FG))
        s.rput(rx + cw - 3, 16 + i, a, st(DIM))

    def inputcard(g, y, text, right):
        g.box(1, y, W - 2, 3, A)
        g.put(3, y, [T(' default ', A, b=True)])
        g.put(3, y + 1, text)
        g.rput(W - 4, y + 2, [T(' ', A)] + right + [T(' ', A)])
    inputcard(s, 35, [T('› ', A, b=True), cursor(), T('type a message…', DIM)],
              [T(MODEL, MUT), T(' · ', DIM), T('0% context', MUT)])
    s.put(3, 39, [T('ctrl+r', MUT), T(' recent   ', DIM), T('/', MUT), T(' commands   ', DIM), T('?', MUT), T(' shortcuts', DIM)])

    c = Grid()
    c.put(2, 0, [T('h7', A, b=True), T(' › ', DIM), T(U1, FG)])
    c.rput(W - 2, 0, [T(DIR, DIM)])
    c.hline(0, 1, W, FAINT)

    def ucard(t):
        w = max(len(t) + 6, 14)
        return [Ln(2, [T('╭─ ', A), T('you', A, b=True), T(' ' + '─' * (w - 8) + '╮', A)]),
                Ln(2, [T('│', A)]).at(5, [T(t, HI)]).at(2 + w - 1, [T('│', A)]),
                Ln(2, [T('╰' + '─' * (w - 2) + '╯', A)])]

    def acard(body, title, w=116, live=False):
        x = 2
        tcol = A if live else MUT
        L = [Ln(x, [T('╭─ ', FAINT2)] + title + [T(' ' + '─' * (w - 5 - segw(title)) + '╮', FAINT2)])]
        for ln in body:
            ln.items.insert(0, (x, [T('│', FAINT2)]))
            ln.at(x + w - 1, [T('│', FAINT2)])
            L.append(ln)
        L.append(Ln(x, [T('╰' + '─' * (w - 2) + '╯', FAINT2)]))
        return L

    B = []
    B.append(Ln(5, [T('✓ ', ADD), T('read ', MUT), T('hello.py', FG)]).rat(114, [T('6 lines', DIM)]))
    B.append(Ln(5, [T('✓ ', ADD), T('edit ', MUT), T('hello.py', FG)]).rat(114, [T('+2', ADD), T(' -1', DEL)]))
    for ln in diff_lines(9, paint=False):
        ln.at(5, [T('│', FAINT2)])
        B.append(ln)
    B.append(Ln(5, [T('✓ ', ADD), T('run  ', MUT), T('python hello.py Ada', FG)]).rat(114, [T('exit 0', DIM)]))
    B.append(Ln(5, [T('└ ', FAINT2), T('hello, Ada', FG)]))
    B.append(Ln())
    B += answer(5, A, head='acc', bullet='•', code='bar', blank=False)
    L = ucard(U1) + acard(B, [T('h7', MUT, b=True), T(' · 6.1s', DIM)])
    L += ucard(U2)
    B2 = [Ln(5, [T(SPIN + ' ', A), T('run  ', MUT), T('cargo test', FG)]).rat(114, [T('running', A)])]
    L += acard(B2, [T('h7', A, b=True), T(' ' + SPIN + ' working 12s', A), T(' · esc to interrupt', DIM)], live=True)
    blit(c, L, 2, 29, 'mod-06')
    mw = 60
    c.box(1, 29, mw, 6, FAINT2)
    c.put(3, 29, [T(' / commands ', MUT)])
    for i, (cmd, desc, src) in enumerate(MENU + MENU_DIM[:2]):
        y = 30 + i
        sel = i == 0
        match = i < 2
        c.put(3, y, [T('› ' if sel else '  ', A), T(cmd, A if sel else (FG if match else DIM), b=sel)])
        c.put(18, y, desc, st(FG if sel else (MUT if match else FAINT2)))
        c.rput(mw - 1, y, '[' + src + ']', st(A if sel else (DIM if match else FAINT2)))
    inputcard(c, 35, [T('› ', A, b=True), T('/mo', HI), cursor()],
              [T(MODEL, MUT), T(' · ', DIM), T('12% context', MUT), T(' · ', DIM), T('$0.04', MUT)])
    c.put(3, 39, [T('↑↓', MUT), T(' choose   ', DIM), T('tab', MUT), T(' complete   ', DIM), T('esc', MUT), T(' close', DIM)])
    return s, c


# ---------------------------------------------------------------- mod-07
@variant('mod-07', 'Timeline',
         'The conversation is a vertical timeline: times in a left column, a hairline rail with filled rose nodes '
         'for you, diamonds for h7 and hollow nodes for tools, and a spinner node for live work. On the start '
         'screen the rail shows your recent chats as past events. Inline menu with matched letters underlined. No paint.')
def v07():
    A = '#fb7185'
    RX = 8   # rail column
    CX = 11  # content column

    def top(g, mid):
        g.put(2, 0, [T('h7', A, b=True), T(' ' + VER, DIM)])
        g.cput(0, mid)
        g.rput(W - 2, 0, [T(MODEL, MUT)])
        g.hline(0, 1, W, FAINT)

    def bottom(g, text, status_l, status_r):
        g.hline(0, 36, W, FAINT)
        g.put(RX, 37, [T('›', A, b=True)])
        g.put(CX, 37, text)
        g.hline(0, 38, W, FAINT)
        g.put(2, 39, status_l)
        g.rput(W - 2, 39, status_r)

    s = Grid()
    top(s, [T(DIR, DIM)])
    s.vline(RX, 2, 34, FAINT)
    ev = [('3d', 'write the release notes'), ('yday', 'refactor parser'), ('1h', 'add goodbye function'),
          ('2m', 'fix login button')]
    y = 6
    s.put(CX, 4, 'recent chats', st(DIM))
    for i, (t, name) in enumerate(ev):
        s.put(RX - 1 - len(t), y, t, st(DIM))
        s.put(RX, y, '○', st(MUT))
        s.put(CX, y, name, st(FG))
        s.put(CX, y + 1, 'ctrl+r to reopen' if i == 3 else '', st(DIM))
        y += 3
    s.put(RX - 4, 20, 'now', st(A))
    s.put(RX, 20, '●', st(A))
    s.put(CX, 20, [T('new chat', HI, b=True), T('  in ', DIM), T(DIR, MUT)])
    s.put(CX, 22, [T('type a message', HI), T(' to begin   ', DIM), T('/', A), T(' commands   ', DIM), T('?', A), T(' shortcuts', DIM)])
    s.vline(RX, 21, 15, '#1c1e22')
    bottom(s, [cursor(), T('type a message…', DIM)], [T('default', MUT)], [T('ctrl+r', MUT), T(' recent chats', DIM)])

    c = Grid()
    top(c, [T(U1, FG)])

    def ev_(time, node, nfg, segs, right=None):
        ln = Ln()
        if time:
            ln.at(RX - 1 - len(time), [T(time, DIM)])
        ln.at(RX, [T(node, nfg)])
        ln.at(CX, segs)
        if right:
            ln.rat(117, right)
        return ln

    rail = lambda: Ln(RX, [T('│', FAINT)])
    L = [rail()]
    L.append(ev_('14:02', '●', A, [T(U1, HI, b=True)]))
    L.append(rail())
    L.append(ev_('', '○', FAINT2, [T('read ', MUT), T('hello.py', FG)], [T('6 lines', DIM)]))
    L.append(ev_('', '○', FAINT2, [T('edit ', MUT), T('hello.py', FG)], [T('+2', ADD), T(' -1', DEL)]))
    for ln in diff_lines(CX + 2, paint=False):
        ln.at(RX, [T('│', FAINT)])
        L.append(ln)
    L.append(ev_('', '○', FAINT2, [T('run ', MUT), T('python hello.py Ada', FG), T('  → ', DIM), T('hello, Ada', FG)], [T('0.2s', DIM)]))
    L.append(rail())
    for i, ln in enumerate(answer(CX, A, head='under', bullet='·', bfg=A, code='paint', codew=66, codebg='#161213')):
        ln.at(RX, [T('◆' if i == 0 else '│', MUT if i == 0 else FAINT)])
        if i == 0:
            ln.at(RX - 6, [T('14:02', DIM)])
        L.append(ln)
    L.append(rail())
    L.append(ev_('14:03', '●', A, [T(U2, HI, b=True)]))
    L.append(rail())
    L.append(ev_('', SPIN, A, [T('run ', MUT), T('cargo test', FG)], [T('12s', A)]))
    L.append(rail())
    blit(c, L, 2, 31, 'mod-07')
    rows = MENU + MENU_DIM[:2]
    c.clear(0, 31, W, 5)
    for i, (cmd, desc, src) in enumerate(rows):
        y = 31 + i
        sel = i == 0
        match = i < 2
        c.put(RX, y, '│', st(FAINT))
        if sel:
            c.put(CX - 2, y, '▸', st(A))
        if match:
            c.put(CX, y, [T('/', HI if sel else FG), T('mo', A, b=True, u=True), T(cmd[3:], HI if sel else FG)])
        else:
            k = cmd.index('mo')
            c.put(CX, y, [T(cmd[:k], DIM), T('mo', MUT, u=True), T(cmd[k + 2:], DIM)])
        c.put(CX + 14, y, desc, st(FG if sel else (MUT if match else FAINT2)))
        c.put(CX + 44, y, src, st(A if match else FAINT2))
    c.put(RX, 35, '│', st(FAINT))
    c.put(CX, 35, [T('↑↓ tab enter', DIM)])
    bottom(c, [T('/mo', HI), cursor()],
           [T('default', MUT), T('  ·  ', FAINT2), T('12% context', MUT), T('  ·  ', FAINT2), T('$0.04', MUT)],
           [T(SPIN + ' working 12s', A), T('   esc', MUT), T(' to interrupt', DIM)])
    return s, c


# ---------------------------------------------------------------- mod-08
@variant('mod-08', 'Labelled rules',
         'Status lives in the top bar as chips: a painted cyan brand chip, folder, a thin context meter, cost and '
         'mode. Messages are separated by labelled hairlines (cyan "you", grey "h7" with model and time) and tool '
         'calls line up as a table with durations. The command menu is a real table with column headers.')
def v08():
    A = '#22d3ee'
    SEL = '#0d3640'

    def topbar(g, pct, cost, title=None):
        x = g.put(0, 0, [T(' h7 ', BG, A, b=True)])
        x = g.put(x + 2, 0, [T(title or DIR, MUT if title is None else FG)])
        r = [T('ctx ', DIM)] + meter(10, pct, A, FAINT2) + [T(' %d%%' % round(pct * 100), FG),
                                                             T('   ', None), T(cost, FG), T('   ', None),
                                                             T(MODEL, MUT), T('   ', None), T('[default]', A)]
        g.rput(W - 1, 0, r)

    s = Grid()
    topbar(s, 0.0, '$0.00')
    draw_logo(s, 10, 8, LOGO, lambda i, j: A)
    s.put(10, 14, [T('h7 ', HI, b=True), T(VER, DIM)])
    s.put(10, 16, DIR, st(MUT))
    s.put(10, 17, MODEL, st(MUT))
    x = 54
    s.put(x, 8, [T('START', DIM, b=True)])
    s.hline(x, 9, 58, FAINT)
    for i, (k, d) in enumerate(WAYS):
        s.put(x, 10 + i, [T('%-18s' % k, HI if i == 0 else A), T(d, MUT)])
    s.put(x, 16, [T('RECENT', DIM, b=True)])
    s.rput(x + 58, 16, 'ctrl+r for all', st(DIM))
    s.hline(x, 17, 58, FAINT)
    for i, (t, a) in enumerate(RECENTS):
        s.put(x, 18 + i, [T(str(i + 1) + '  ', DIM), T(t, FG)])
        s.rput(x + 58, 18 + i, a, st(DIM))
    s.hline(0, 37, W, FAINT)
    s.put(1, 38, [T('❯ ', A, b=True), cursor(), T('type a message…', DIM)])
    s.put(3, 39, [T('enter', MUT), T(' send · ', DIM), T('/', MUT), T(' commands · ', DIM), T('?', MUT), T(' shortcuts', DIM)])

    c = Grid()
    topbar(c, .12, '$0.04', title=U1)

    def rule(label, lfg, meta):
        return Ln(1, [T(label, lfg, b=True), T(' ', None), T('─' * (W - 4 - len(label) - segw(meta)), FAINT), T(' ', None)] + meta)

    def trow(verb, tgt, res, t):
        return Ln(3, [T('%-6s' % verb, A), T('%-28s' % tgt, FG)] + res).rat(W - 2, [T(t, DIM)])

    L = []
    L.append(rule('you', A, [T('14:02', DIM)]))
    L.append(Ln(3, [T(U1, HI)]))
    L.append(Ln())
    L.append(rule('h7', HI, [T(MODEL + ' · 6.1s', DIM)]))
    L.append(trow('read', 'hello.py', [T('6 lines', DIM)], '0.1s'))
    L.append(trow('edit', 'hello.py', [T('+2', ADD), T(' -1', DEL)], '0.3s'))
    L += diff_lines(9, 80)
    L.append(trow('run', 'python hello.py Ada', [T('hello, Ada', FG)], '0.2s'))
    L.append(Ln())
    L += answer(3, A, head='caps', bullet='•', code='nums')
    L.append(Ln())
    L.append(rule('you', A, [T('14:03', DIM)]))
    L.append(Ln(3, [T(U2, HI)]))
    L.append(Ln())
    L.append(rule('h7', HI, [T(MODEL, DIM)]))
    L.append(Ln(3, [T('%-6s' % 'run', A), T('%-28s' % 'cargo test', FG), T(SPIN + ' running', A)]).rat(W - 2, [T('12s', A)]))
    L.append(Ln(3, [T('esc', MUT), T(' to interrupt', DIM)]))
    blit(c, L, 1, 29, 'mod-08')
    mw = 72
    c.box(0, 29, mw, 8, FAINT2, kind='square')
    c.put(2, 30, [T('%-14s' % 'COMMAND', DIM, b=True), T('%-40s' % 'DESCRIPTION', DIM, b=True)])
    c.rput(mw - 2, 30, [T('SOURCE', DIM, b=True)])
    for i, (cmd, desc, src) in enumerate(MENU + MENU_DIM):
        y = 31 + i
        sel = i == 0
        match = i < 2
        if sel:
            c.paint(1, y, mw - 2, 1, SEL)
        c.put(2, y, [T('%-14s' % cmd, HI if sel else (FG if match else DIM), b=sel),
                     T(desc, FG if sel else (MUT if match else FAINT2))])
        c.rput(mw - 2, y, src, st(A if match else FAINT2))
    c.hline(0, 37, W, FAINT)
    c.put(1, 38, [T('❯ ', A, b=True), T('/mo', HI), cursor()])
    c.put(3, 39, [T('tab', MUT), T(' complete · ', DIM), T('↑↓', MUT), T(' choose · ', DIM), T('esc', MUT), T(' close', DIM)])
    c.rput(W - 2, 39, [T('2 of 5 match', DIM)])
    return s, c


# ---------------------------------------------------------------- mod-09
@variant('mod-09', 'Inspector',
         'Chat on the left, a live inspector on the right: the chat keeps tool calls to one line each while the '
         'inspector shows the diff and the streaming cargo test output, plus the session meters. On the start '
         'screen the inspector becomes a recent-chats panel. Lime accent, no painted areas.')
def v09():
    A = '#a3e635'
    VX = 74  # divider
    IX = 76

    def frame(g, title):
        g.put(1, 0, [T('h7', A, b=True), T(' ' + VER, DIM), T('   ' + title, FG)])
        g.rput(W - 2, 0, [T(DIR, DIM)])
        g.hline(0, 1, W, FAINT)
        g.put(VX, 1, '┬', st(FAINT))
        g.vline(VX, 2, 38, FAINT)

    def tabs(g, y, items, sel):
        x = IX
        for i, t in enumerate(items):
            g.put(x, y, t, st(HI if i == sel else DIM, b=i == sel))
            if i == sel:
                g.put(x, y + 1, '─' * len(t), st(A))
            x += len(t) + 3
        g.put(x - 3 if False else x, y + 1, '', st())

    s = Grid()
    frame(s, 'new chat')
    s.put(4, 6, [T('Start a chat', HI, b=True)])
    s.put(4, 7, 'h7 reads, edits and runs things in this folder.', st(MUT))
    for i, (k, d) in enumerate(WAYS):
        s.put(4, 10 + i * 2, [T('%-16s' % k, HI if i == 0 else A), T(d, MUT)])
    s.put(4, 20, [T('folder  ', DIM), T(DIR, FG)])
    s.put(4, 21, [T('model   ', DIM), T(MODEL, FG)])
    tabs(s, 3, ['recent', 'session'], 0)
    for i, (t, a) in enumerate(RECENTS):
        y = 6 + i * 3
        s.put(IX, y, [T(t, HI if i == 0 else FG)])
        s.put(IX, y + 1, a, st(DIM))
        s.rput(W - 2, y, '↵' if False else ('ctrl+r' if i == 0 else ''), st(DIM))
    s.box(1, 36, VX - 2, 3, FAINT2, kind='square')
    s.put(3, 37, [T('› ', A, b=True), cursor(), T('type a message…', DIM)])
    s.put(IX, 37, [T('default', MUT), T('  ·  ', FAINT2), T(MODEL, MUT)])
    s.put(2, 39, [T('/', MUT), T(' commands  ', DIM), T('?', MUT), T(' shortcuts', DIM)])
    s.rput(W - 2, 39, [T('tab', MUT), T(' focus inspector', DIM)])

    c = Grid()
    frame(c, U1)

    def you(t):
        return [Ln(2, [T('you', A, b=True)]), Ln(2, [T(t, HI)])]

    def t1(icon, ic, verb, tgt, right, sel=False):
        ln = Ln(2, [T(icon + ' ', ic), T(verb + ' ', MUT), T(tgt, HI if sel else FG)]).rat(VX - 2, right)
        if sel:
            ln.at(VX - 1, [T('▶' if False else '›', A)])
        return ln

    L = [Ln()] + you(U1) + [Ln(), Ln(2, [T('h7', MUT, b=True)])]
    L.append(t1('✓', DIM, 'read', 'hello.py', [T('6 lines', DIM)]))
    L.append(t1('✓', DIM, 'edit', 'hello.py', [T('+2', ADD), T(' -1', DEL)]))
    L.append(t1('✓', DIM, 'run', 'python hello.py Ada', [T('hello, Ada', DIM)]))
    L.append(Ln())
    L += answer(2, A, head='hi', bullet='•', code='accbar', blank=True)
    L.append(Ln())
    L += you(U2) + [Ln(), Ln(2, [T('h7', MUT, b=True)])]
    L.append(t1(SPIN, A, 'run', 'cargo test', [T('12s', A)], sel=True))
    L.append(Ln(2, [T('working · ', DIM), T('esc', MUT), T(' to interrupt', DIM)]))
    blit(c, L, 2, 29, 'mod-09')
    # inspector
    tabs(c, 3, ['activity', 'diff', 'session'], 0)
    c.put(IX, 6, [T(SPIN + ' ', A), T('cargo test', HI, b=True)])
    c.rput(W - 2, 6, 'running 12s', st(A))
    out = ['   Compiling h7-test v0.1.0', '    Finished test profile in 3.1s',
           '     Running unittests src/main.rs', '', 'running 4 tests', 'test greet::default ... ok',
           'test greet::named ... ok']
    for i, t in enumerate(out):
        col = ADD if t.endswith('ok') else MUT
        c.put(IX + 1, 7 + i, t[:42], st(col))
    c.put(IX + 1, 14, '█', st(A))
    c.hline(IX, 16, W - IX - 1, FAINT)
    c.put(IX, 17, [T('edit ', MUT), T('hello.py', HI)])
    c.rput(W - 2, 17, [T('+2', ADD), T(' -1', DEL)])
    for i, (sign, n, code) in enumerate(DIFF):
        col = ADD if sign == '+' else DEL
        txt = code if len(code) <= 36 else code[:35] + '…'
        c.put(IX, 18 + i, [T('%2d ' % n, DIM), T(sign + ' ', col), T(txt, mix(col, FG, .55))])
    c.hline(IX, 22, W - IX - 1, FAINT)
    c.put(IX, 24, 'context', st(DIM))
    c.put(IX + 9, 24, meter(26, .12, A, FAINT2))
    c.rput(W - 2, 24, '12%', st(FG))
    c.put(IX, 25, [T('cost', DIM)])
    c.rput(W - 2, 25, '$0.04', st(FG))
    c.put(IX, 26, [T('model', DIM)])
    c.rput(W - 2, 26, MODEL, st(FG))
    c.put(IX, 27, [T('mode', DIM)])
    c.rput(W - 2, 27, 'default', st(A))
    # menu + input
    mw = VX - 2
    c.box(1, 29, mw, 7, FAINT2, kind='square')
    c.put(3, 29, [T(' / ', A), T('commands ', DIM)])
    for i, (cmd, desc, src) in enumerate(MENU + MENU_DIM[:3]):
        y = 30 + i
        sel = i == 0
        match = i < 2
        c.put(3, y, [T('› ' if sel else '  ', A), T(cmd, A if sel else (FG if match else DIM), b=sel)])
        c.put(19, y, desc, st(FG if sel else (MUT if match else FAINT2)))
        c.rput(mw - 1, y, src, st(MUT if match else FAINT2))
    c.box(1, 36, mw, 3, A, kind='square')
    c.put(3, 37, [T('› ', A, b=True), T('/mo', HI), cursor()])
    c.put(2, 39, [T('↑↓', MUT), T(' choose  ', DIM), T('tab', MUT), T(' complete  ', DIM), T('esc', MUT), T(' close', DIM)])
    c.rput(W - 2, 39, [T('ctrl+i', MUT), T(' toggle inspector', DIM)])
    return s, c


# ---------------------------------------------------------------- mod-10
@variant('mod-10', 'Bubbles',
         'Messenger clarity: your messages are right-aligned sky-tinted bubbles, h7 answers flow left under a '
         'small label, and tool calls are a row of compact pills. The input is a softly painted field with the '
         'menu growing out of it seamlessly. Paints the bubbles, pills, input field and menu.')
def v10():
    A = '#7dd3fc'
    BUB = '#13283a'
    FIELD = '#141a20'
    PSEL = '#1d3b52'
    PILL = '#1a1d22'

    s = Grid()
    s.cput(0, [T('h7', A, b=True), T('  ' + VER, DIM)])
    draw_logo(s, (W - 12) // 2, 9, LOGO_S, lambda i, j: A)
    s.cput(13, [T(DIR, MUT)])
    s.cput(14, [T(MODEL, MUT)])
    s.cput(17, [T('recent chats', DIM)])
    for i, (t, a) in enumerate(RECENTS):
        s.cput(18 + i, [T(t, FG), T('  ' + a, DIM)])
    x = 2
    s.paint(2, 35, W - 4, 3, FIELD)
    s.put(4, 36, [T('› ', A, b=True), cursor(), T('type a message…', DIM)])
    hints = [('ctrl+r', 'recent'), ('/', 'commands'), ('?', 'shortcuts')]
    segs = []
    for k, d in hints:
        segs += [T(' ' + k + ' ', HI, PILL), T(' ' + d + '   ', DIM)]
    s.cput(39, segs[:-1] + [T(' ' + hints[-1][1], DIM)])

    c = Grid()
    c.cput(0, [T('h7', A, b=True), T('  ·  ', DIM), T(U1, FG)])
    c.put(2, 0, DIR, st(DIM))
    c.rput(W - 2, 0, MODEL, st(DIM))
    c.hline(0, 1, W, FAINT)

    def bubble(t, time):
        w = len(t) + 4
        x = W - 3 - w
        return [Ln().bg(x, w, BUB).at(x + 2, [T(t, HI)]), Ln().rat(W - 3, [T(time, DIM)])]

    def pill(verb, tgt, extra=None):
        return [T(' ' + verb + ' ', A, PILL), T(tgt + ' ', FG, PILL)] + ([extra] if extra else [])

    L = [Ln()] + bubble(U1, '14:02')
    L.append(Ln(2, [T('h7', A, b=True)]))
    row = pill('read', 'hello.py') + [T('  ', None)] + pill('edit', 'hello.py') + \
        [T('+2', ADD, PILL), T(' -1 ', DEL, PILL), T('  ', None)] + pill('run', 'python hello.py Ada')
    L.append(Ln(2, row))
    L += diff_lines(4, paint=False)
    L.append(Ln(4, [T('$ python hello.py Ada  ', DIM), T('→ ', DIM), T('hello, Ada', FG)]))
    L.append(Ln())
    L += answer(2, A, head='hi', bullet='•', code='paint', codew=70, codebg='#11161b')
    L.append(Ln())
    L += bubble(U2, '14:03')
    L.append(Ln(2, [T('h7', A, b=True)]))
    L.append(Ln(2, [T(' ' + SPIN + ' run ', A, PILL), T('cargo test ', FG, PILL), T('  running', DIM)]))
    blit(c, L, 2, 28, 'mod-10')
    # menu grows out of the field
    rows = MENU + MENU_DIM
    my = 35 - len(rows) - 1
    c.clear(2, my, 64, len(rows) + 1, FIELD)
    for i, (cmd, desc, src) in enumerate(rows):
        y = my + i
        sel = i == 0
        match = i < 2
        if sel:
            c.paint(2, y, 64, 1, PSEL)
        c.put(4, y, [T(cmd, HI if sel else (FG if match else DIM), b=sel)])
        c.put(18, y, desc, st(FG if sel else (MUT if match else FAINT2)))
        c.rput(64, y, src, st(A if match else FAINT2))
    c.put(4, my + len(rows), [T('─' * 60, '#20272e')])
    c.paint(2, 35, W - 4, 3, FIELD)
    c.paint(66, my, 0, 0, FIELD)
    c.put(4, 36, [T('› ', A, b=True), T('/mo', HI), cursor()])
    c.put(3, 33 + 0, '', st())
    c.put(2, 34 + 0, '', st())
    c.rput(W - 4, 36, [T(SPIN + ' working 12s', A), T(' · esc to interrupt', DIM)])
    c.cput(39, [T(MODEL, MUT), T('   ·   ', FAINT2), T('default', MUT), T('   ·   ', FAINT2), T('12% context', MUT),
                T('   ·   ', FAINT2), T('$0.04', MUT)])
    return s, c


# ---------------------------------------------------------------- mod-11
@variant('mod-11', 'Quiet mono',
         'Restraint: everything is greyscale and a single gold accent marks only state (cursor, spinner, '
         'selection). You are bright, bold and flush-left; h7 is regular weight and indented one step deeper. The '
         'top bar is text set into a hairline, and the menu is a bare list. Calmest start screen of the batch; no paint.')
def v11():
    A = '#e2b84b'

    def rulebar(g, y, left, right):
        g.hline(0, y, W, FAINT)
        x = g.put(2, y, [T(' ', None)] + left + [T(' ', None)])
        g.rput(W - 2, y, [T(' ', None)] + right + [T(' ', None)])

    s = Grid()
    rulebar(s, 0, [T('h7', HI, b=True)], [T(VER, DIM)])
    s.cput(12, [T('h7', HI, b=True)])
    s.cput(13, [T(VER, DIM)])
    s.cput(15, [T(DIR, MUT)])
    s.cput(16, [T(MODEL, MUT)])
    for i, (k, d) in enumerate(WAYS):
        s.put(44, 19 + i, '%14s' % k, st(HI if i == 0 else FG, b=i == 0))
        s.put(61, 19 + i, d, st(DIM))
    for i, (t, a) in enumerate(RECENTS):
        s.put(44, 24 + i, '%14s' % a, st(DIM))
        s.put(61, 24 + i, t, st(FG))
    s.hline(0, 36, W, FAINT)
    s.put(2, 37, [T('› ', A), cursor()])
    s.hline(0, 38, W, FAINT)
    s.rput(W - 2, 39, [T('default', DIM), T('   ' + MODEL, DIM)])

    c = Grid()
    rulebar(c, 0, [T('h7', HI, b=True), T('  ' + DIR, DIM)], [T(MODEL, DIM)])
    UX, AX = 2, 6

    def you(t):
        return Ln(UX, [T(t, HI, b=True)])

    def tl(t, r):
        return Ln(AX, [T(t, MUT)] + ([T('  ·  ', FAINT2)] + r if r else []))

    L = [Ln(), you(U1), Ln()]
    L.append(tl('read hello.py', [T('6 lines', DIM)]))
    L.append(tl('edit hello.py', [T('+2', mix(ADD, MUT, .4)), T(' -1', mix(DEL, MUT, .4))]))
    for ln in diff_lines(AX + 2, paint=False, nums=False):
        L.append(ln)
    L.append(tl('run python hello.py Ada', [T('hello, Ada', FG)]))
    L.append(Ln())
    L += answer(AX, HI, head='hi', bullet='·', bfg=DIM, code='plain', inl=st(HI, i=True),
                syn=dict(kw='#b0b0b0', str='#9a9a9a', fn='#d8d8d8', num='#b0b0b0', pu='#6a6a6a', id='#c4c4c4'))
    L.append(Ln())
    L.append(Ln(AX, [T('· · ·', FAINT2)]))
    L.append(Ln())
    L.append(you(U2))
    L.append(Ln())
    L.append(Ln(AX, [T(SPIN + ' ', A), T('run cargo test', MUT)]))
    blit(c, L, 1, 31, 'mod-11')
    for i, (cmd, desc, src) in enumerate(MENU + MENU_DIM[:2]):
        y = 31 + i
        sel = i == 0
        match = i < 2
        c.put(2, y, [T('› ' if sel else '  ', A), T(cmd, A if sel else (FG if match else DIM)),
                     T('  ' + desc, MUT if match else FAINT2)])
        c.rput(60, y, src, st(DIM if match else FAINT2))
    c.hline(0, 36, W, FAINT)
    c.put(2, 37, [T('› ', A), T('/mo', HI), cursor()])
    c.hline(0, 38, W, FAINT)
    c.put(2, 39, [T(SPIN + ' ', A), T('12s', MUT), T('  esc to interrupt', DIM)])
    c.rput(W - 2, 39, [T('default', DIM), T('   12%', DIM), T('   $0.04', DIM)])
    return s, c


# ---------------------------------------------------------------- mod-12
@variant('mod-12', 'Window frame',
         'The whole terminal is one rounded window: title, folder and model are set into the top border, mode, '
         'context, cost and the live timer into the bottom border, and the input is a pane split off by a '
         'T-junction rule. Arrow-led tool lines, frost (Nord) accent, a docked popup menu. No paint.')
def v12():
    A = '#88c0d0'
    FR = '#3b4252'

    def frame(g, top_l, top_r, bot_l, bot_r, split=35):
        g.box(0, 0, W, H, FR, clear=False)
        g.put(2, 0, [T(' ', None)] + top_l + [T(' ', None)])
        g.rput(W - 2, 0, [T(' ', None)] + top_r + [T(' ', None)])
        g.put(2, H - 1, [T(' ', None)] + bot_l + [T(' ', None)])
        g.rput(W - 2, H - 1, [T(' ', None)] + bot_r + [T(' ', None)])
        g.put(0, split, '├' + '─' * (W - 2) + '┤', st(FR))

    s = Grid()
    frame(s, [T('h7', A, b=True), T(' ' + VER, DIM)], [T(DIR, MUT)], [T('default', MUT)], [T(MODEL, MUT)])
    s.put(60, 0, '┬', st(FR))
    s.vline(60, 1, 34, FR)
    s.put(60, 35, '┴', st(FR))
    draw_logo(s, (60 - 18) // 2, 8, LOGO, lambda i, j: A)
    s.cput(14, [T(VER, DIM)], 0, 60)
    s.cput(16, [T(DIR, MUT)], 0, 60)
    s.cput(17, [T(MODEL, MUT)], 0, 60)
    s.put(64, 3, 'start', st(A, b=True))
    for i, (k, d) in enumerate(WAYS):
        s.put(64, 5 + i, [T('%-16s' % k, HI if i == 0 else A), T(d, MUT)])
    s.put(64, 11, 'recent', st(A, b=True))
    for i, (t, a) in enumerate(RECENTS):
        s.put(64, 13 + i, [T('→ ', FAINT2), T(t, FG)])
        s.rput(116, 13 + i, a, st(DIM))
    s.put(2, 37, [T('▸ ', A, b=True), cursor(), T('type a message…', DIM)])

    c = Grid()
    frame(c, [T('h7', A, b=True), T(' · ', DIM), T(U1, FG)], [T(DIR, DIM), T(' · ', DIM), T(MODEL, MUT)],
          [T('default', MUT), T(' · ', DIM), T('12% context', MUT), T(' · ', DIM), T('$0.04', MUT)],
          [T(SPIN + ' working 12s', A), T(' · esc to interrupt', DIM)])

    def you(t):
        return Ln(2, [T('▸ ', A, b=True), T(t, HI, b=True)])

    def tl(verb, tgt, right, icon='→', ic=FAINT2):
        return Ln(4, [T(icon + ' ', ic), T(verb + ' ', A), T(tgt, FG)]).rat(116, right)

    L = [Ln(), you(U1), Ln()]
    L.append(tl('read', 'hello.py', [T('6 lines ', DIM), T('✓', ADD)]))
    L.append(tl('edit', 'hello.py', [T('+2', ADD), T(' -1 ', DEL), T('✓', ADD)]))
    L += diff_lines(8, paint=False)
    L.append(tl('run', 'python hello.py Ada', [T('exit 0 ', DIM), T('✓', ADD)]))
    L.append(Ln(8, [T('hello, Ada', FG)]))
    L.append(Ln())
    L += answer(4, A, head='rule', bullet='•', code='box', codew=64)
    L.append(Ln())
    L.append(you(U2))
    L.append(Ln())
    L.append(tl('run', 'cargo test', [T('running', A)], icon=SPIN, ic=A))
    blit(c, L, 1, 30, 'mod-12')
    mw = 62
    c.box(2, 30, mw, 6, A, kind='square')
    c.put(0, 35, '├' + '─' * (W - 2) + '┤', st(FR))
    c.put(2, 35, '┴', st(A))
    c.put(2 + mw - 1, 35, '┴', st(A))
    c.put(4, 30, [T(' commands ', A)])
    for i, (cmd, desc, src) in enumerate(MENU + MENU_DIM[:2]):
        y = 31 + i
        sel = i == 0
        match = i < 2
        c.put(4, y, [T('▸ ' if sel else '  ', A), T(cmd, HI if sel else (FG if match else DIM), b=sel)])
        c.put(20, y, desc, st(FG if sel else (MUT if match else FAINT2)))
        c.rput(2 + mw - 2, y, src, st(A if match else FAINT2))
    c.put(2, 37, [T('▸ ', A, b=True), T('/mo', HI), cursor()])
    c.rput(W - 3, 37, [T('tab', MUT), T(' complete   ', DIM), T('↑↓', MUT), T(' choose', DIM)])
    return s, c


# ---------------------------------------------------------------- mod-13
@variant('mod-13', 'Badges and tabs',
         'Chat tabs across the top, speakers as small painted badges (orange "you", graphite "h7") with text '
         'hanging after them, tool verbs as coloured tags, and a full-width command palette grouped into matches '
         'and other suggestions. Status sits on the input row itself. Paints the badges, active tab and selected row.')
def v13():
    A = '#ff8a3d'
    SEL = '#33200f'
    TAB = '#1a1a1a'
    VC = {'READ': '#7fb3ff', 'EDIT': '#f5c26b', 'RUN': '#7dd3a0'}

    def tabs(g, items):
        x = 0
        for i, t in enumerate(items):
            if i == 0:
                x = g.put(x, 0, [T(' ● ' + t + ' ', HI, TAB), T('× ', DIM, TAB)])
                g.hline(x - len(t) - 6, 1, len(t) + 5, A)
            else:
                x = g.put(x, 0, [T('  ' + t + '  ', DIM)])
            x += 1
        g.rput(W - 1, 0, [T('h7', A, b=True), T(' ' + VER, DIM)])

    s = Grid()
    tabs(s, ['new chat'] + [t for t, _ in RECENTS[:3]])
    s.hline(len('new chat') + 6, 1, W - len('new chat') - 6, FAINT)
    draw_logo(s, (W - 12) // 2, 6, LOGO_S, lambda i, j: A)
    s.cput(10, [T(DIR, MUT), T('  ·  ', FAINT2), T(MODEL, MUT)])
    bx, bw = 30, 60
    s.box(bx, 13, bw, 13, FAINT2)
    s.put(bx + 2, 13, ' start ', st(A, b=True))
    for i, (k, d) in enumerate(WAYS):
        s.put(bx + 3, 15 + i, [T('%-16s' % k, HI if i == 0 else A), T(d, MUT)])
    s.put(bx + 3, 20, 'recent', st(DIM))
    for i, (t, a) in enumerate(RECENTS):
        s.put(bx + 3, 21 + i, [T(str(i + 1), A), T('  ' + t, FG)])
        s.rput(bx + bw - 3, 21 + i, a, st(DIM))
    s.hline(0, 37, W, FAINT)
    s.put(1, 38, [T(' you ', BG, A, b=True), T(' ', None), cursor(), T('type a message…', DIM)])
    s.rput(W - 2, 38, [T(MODEL, MUT), T(' · ', DIM), T('default', MUT)])
    s.put(1, 39, [T('ctrl+t', MUT), T(' new tab  ', DIM), T('ctrl+r', MUT), T(' recent  ', DIM), T('/', MUT), T(' commands  ', DIM), T('?', MUT), T(' shortcuts', DIM)])

    c = Grid()
    tabs(c, [U1, 'fix login button', 'refactor parser'])
    c.hline(len(U1) + 6, 1, W - len(U1) - 6, FAINT)
    X = 8

    def you(t):
        return Ln(1, [T(' you ', BG, A, b=True)]).at(X, [T(t, HI)])

    def tag(v, tgt, right):
        return Ln(X, [T('%-5s' % v, VC[v], b=True), T(tgt, FG)]).rat(W - 2, right)

    L = [Ln(), you(U1), Ln()]
    L.append(Ln(1, [T(' h7  ', HI, '#2a2a2a', b=True)]).at(X, [T('%-5s' % 'READ', VC['READ'], b=True), T('hello.py', FG)]).rat(W - 2, [T('6 lines', DIM)]))
    L.append(tag('EDIT', 'hello.py', [T('+2', ADD), T(' -1', DEL)]))
    L += diff_lines(X + 5, 80)
    L.append(tag('RUN', 'python hello.py Ada', [T('hello, Ada', FG)]))
    L.append(Ln())
    L += answer(X, A, head='hi', bullet='•', code='nums', blank=True)
    L.append(Ln())
    L.append(you(U2))
    L.append(Ln())
    L.append(Ln(1, [T(' h7  ', HI, '#2a2a2a', b=True)]).at(X, [T('%-5s' % 'RUN', VC['RUN'], b=True), T('cargo test', FG), T('  ' + SPIN, A)]).rat(W - 2, [T('12s · esc to interrupt', DIM)]))
    blit(c, L, 2, 28, 'mod-13')
    c.box(0, 28, W, 9, FAINT2)
    c.put(2, 28, [T(' /mo ', A, b=True)])
    c.put(3, 29, 'H7', st(DIM, b=True))
    for i, (cmd, desc, src) in enumerate(MENU):
        y = 30 + i
        if i == 0:
            c.paint(1, y, W - 2, 1, SEL)
        c.put(3, y, [T(cmd, HI if i == 0 else FG, b=i == 0)])
        c.put(18, y, desc, st(FG if i == 0 else MUT))
        c.rput(W - 3, y, [T('enter ↵' if False else ('enter' if i == 0 else ''), DIM)])
    c.put(3, 32, 'OTHER SUGGESTIONS', st(DIM, b=True))
    for i, (cmd, desc, src) in enumerate(MENU_DIM):
        y = 33 + i
        c.put(3, y, [T(cmd, DIM)])
        c.put(18, y, desc, st(FAINT2))
        c.rput(W - 3, y, src, st(FAINT2))
    c.put(1, 38, [T(' you ', BG, A, b=True), T(' ', None), T('/mo', HI), cursor()])
    c.rput(W - 2, 38, [T(MODEL, MUT), T(' · ', DIM), T('default', MUT), T(' · ', DIM), T('12%', MUT), T(' · ', DIM), T('$0.04', MUT)])
    c.put(1, 39, [T('↑↓', MUT), T(' choose  ', DIM), T('tab', MUT), T(' complete  ', DIM), T('esc', MUT), T(' close', DIM)])
    return s, c


# ---------------------------------------------------------------- mod-14
@variant('mod-14', 'Dashboard',
         'jcode-flavoured dashboard: a strip of bordered widgets across the top (app, model, context meter, cost, '
         'mode), your prompts as full-width tinted strips, tool rows with durations and an indeterminate progress '
         'bar for live work, and a two-pane menu with a preview of the selected command. Paints the prompt strips.')
def v14():
    A = '#b18cff'
    STRIP = '#1a1626'

    def widgets(g, pct, cost):
        specs = [('h7', [T('h7 ', A, b=True), T(VER, DIM)], 18),
                 ('folder', [T(DIR, FG)], 36),
                 ('model', [T(MODEL, FG)], 14),
                 ('context', meter(12, pct, A, FAINT2) + [T(' %d%%' % round(pct * 100), FG)], 20),
                 ('cost', [T(cost, FG)], 11),
                 ('mode', [T('default', A)], 0)]
        g.box(0, 0, W, 3, FAINT2)
        x = 0
        for i, (t, body, w) in enumerate(specs):
            if i:
                g.put(x, 0, '┬', st(FAINT2))
                g.put(x, 1, '│', st(FAINT2))
                g.put(x, 2, '┴', st(FAINT2))
            g.put(x + 2, 0, [T(' ' + t + ' ', DIM)])
            g.put(x + 2, 1, body)
            x += w

    s = Grid()
    widgets(s, 0, '$0.00')
    draw_logo(s, (W - 18) // 2, 6, LOGO, lambda i, j: ramp([A, '#7c5cff'], 18)[i])
    bw = 50
    s.box(8, 14, bw, 10, FAINT2)
    s.put(10, 14, ' start ', st(A, b=True))
    for i, (k, d) in enumerate(WAYS):
        s.put(11, 16 + i * 2, [T('%-16s' % k, HI if i == 0 else A), T(d, MUT)])
    s.box(62, 14, bw, 10, FAINT2)
    s.put(64, 14, ' recent chats ', st(A, b=True))
    for i, (t, a) in enumerate(RECENTS):
        s.put(65, 16 + i * 2, t, st(FG))
        s.rput(62 + bw - 3, 16 + i * 2, a, st(DIM))
    s.box(0, 35, W, 3, A)
    s.put(2, 36, [T('▸ ', A, b=True), cursor(), T('type a message…', DIM)])
    s.put(2, 39, [T('ctrl+r', MUT), T(' recent  ', DIM), T('/', MUT), T(' commands  ', DIM), T('?', MUT), T(' shortcuts', DIM)])

    c = Grid()
    widgets(c, .12, '$0.04')

    def strip(t, time):
        return [Ln().bg(0, W, STRIP).at(2, [T('you ', A, b=True), T(t, HI)]).rat(W - 2, [T(time, DIM)])]

    def row(icon, ic, verb, tgt, res, t):
        return Ln(2, [T(icon + ' ', ic), T('%-5s' % verb, MUT), T('%-26s' % tgt, FG)] + res).rat(W - 2, [T(t, DIM)])

    L = [Ln()] + strip(U1, '14:02') + [Ln()]
    L.append(row('✓', ADD, 'read', 'hello.py', [T('6 lines', DIM)], '0.1s'))
    L.append(row('✓', ADD, 'edit', 'hello.py', [T('+2', ADD), T(' -1', DEL)], '0.3s'))
    L += diff_lines(10, paint=False)
    L.append(row('✓', ADD, 'run', 'python hello.py Ada', [T('hello, Ada', FG)], '0.2s'))
    L.append(Ln())
    L += answer(2, A, head='acc', bullet='▸', code='paint', codew=70, codebg='#15131c')
    L.append(Ln())
    L += strip(U2, '14:03') + [Ln()]
    bar = [T('░░░▒▒▓▓███▓▓▒▒░░░', A), T('░' * 7, FAINT)]
    L.append(row(SPIN, A, 'run', 'cargo test', bar + [T('  esc to interrupt', DIM)], '12s'))
    blit(c, L, 3, 28, 'mod-14')
    c.box(0, 28, W, 7, FAINT2)
    c.put(2, 28, [T(' commands ', A)])
    c.vline(56, 29, 5, FAINT)
    c.put(56, 28, '┬', st(FAINT2))
    c.put(56, 34, '┴', st(FAINT2))
    for i, (cmd, desc, src) in enumerate(MENU + MENU_DIM):
        y = 29 + i
        sel = i == 0
        match = i < 2
        c.put(2, y, [T('▸ ' if sel else '  ', A), T(cmd, HI if sel else (FG if match else DIM), b=sel)])
        c.put(18, y, desc, st(FG if sel else (MUT if match else FAINT2)))
        c.rput(54, y, src, st(A if match else FAINT2))
    c.put(59, 29, [T('/model', HI, b=True), T('  ·  h7', DIM)])
    c.put(59, 30, 'switch the model for this chat.', st(MUT))
    c.put(59, 32, [T('current  ', DIM), T(MODEL, A)])
    c.put(59, 33, [T('enter', MUT), T(' to pick from the list', DIM)])
    c.box(0, 35, W, 3, A)
    c.put(2, 36, [T('▸ ', A, b=True), T('/mo', HI), cursor()])
    c.put(2, 39, [T('↑↓', MUT), T(' choose  ', DIM), T('tab', MUT), T(' complete  ', DIM), T('esc', MUT), T(' close', DIM)])
    return s, c


# ---------------------------------------------------------------- mod-15
@variant('mod-15', 'Margin',
         'Editorial layout on one vertical hairline: a right-aligned margin holds who is speaking, the tool verb, '
         'the command source and the mode, while the content column holds only content. Every screen, menu and '
         'status included, snaps to the same two columns. Teal accent, no paint.')
def v15():
    A = '#2fb7a8'
    M = 12  # hairline column; labels end at M-2
    X = M + 2

    def lab(ln, t, fg=DIM, b=False):
        ln.at(M - 1 - len(t), [T(t, fg, b=b)])
        return ln

    def hair(g, y0, y1):
        g.vline(M, y0, y1 - y0, FAINT)

    s = Grid()
    hair(s, 0, H)
    s.put(M - 3, 0, 'h7', st(A, b=True))
    s.put(X, 0, [T(VER, DIM)])
    s.hline(0, 1, W, FAINT)
    s.put(M, 1, '┼', st(FAINT))
    rows = [(5, 'h7', [T('h7', HI, b=True), T('  your agent, in this terminal', MUT)], A),
            (7, 'folder', [T(DIR, FG)], DIM),
            (8, 'model', [T(MODEL, FG)], DIM)]
    for y, l, segs, lf in rows:
        s.put(M - 1 - len(l), y, l, st(lf, b=lf == A))
        s.put(X, y, segs)
    s.put(M - 6, 11, 'start', st(DIM))
    for i, (k, d) in enumerate(WAYS):
        s.put(X, 11 + i, [T('%-16s' % k, HI if i == 0 else A), T(d, MUT)])
    s.put(M - 7, 17, 'recent', st(DIM))
    for i, (t, a) in enumerate(RECENTS):
        s.put(M - 1 - len(a), 17 + i, a, st(FAINT2))
        s.put(X, 17 + i, t, st(FG))
    s.hline(0, 37, W, FAINT)
    s.put(M, 37, '┼', st(FAINT))
    s.put(M - 2, 38, '›', st(A, b=True))
    s.put(X, 38, [cursor(), T('type a message…', DIM)])
    s.put(M - 8, 39, 'default', st(DIM))
    s.put(X, 39, [T(MODEL, DIM)])
    s.rput(W - 2, 39, [T('?', MUT), T(' shortcuts', DIM)])

    c = Grid()
    hair(c, 0, H)
    c.put(M - 3, 0, 'h7', st(A, b=True))
    c.put(X, 0, U1, st(FG))
    c.rput(W - 2, 0, DIR, st(DIM))
    c.hline(0, 1, W, FAINT)
    c.put(M, 1, '┼', st(FAINT))
    L = [Ln()]
    L.append(lab(Ln(X, [T(U1, HI, b=True)]), 'you', A, True))
    L.append(lab(Ln(X, [T('14:02', FAINT2)]), ''))
    L.append(lab(Ln(X, [T('hello.py', FG)]).rat(W - 2, [T('6 lines', DIM)]), 'read'))
    L.append(lab(Ln(X, [T('hello.py', FG)]).rat(W - 2, [T('+2', ADD), T(' -1', DEL)]), 'edit'))
    L += diff_lines(X + 2, paint=False)
    L.append(lab(Ln(X, [T('python hello.py Ada', FG), T('  → ', DIM), T('hello, Ada', FG)]), 'run'))
    L.append(Ln())
    ans = answer(X, A, head='hi', bullet='-', code='bar', blank=True)
    lab(ans[0], 'h7', MUT, True)
    L += ans
    L.append(Ln())
    L.append(lab(Ln(X, [T(U2, HI, b=True)]), 'you', A, True))
    L.append(lab(Ln(X, [T('14:03', FAINT2)]), ''))
    L.append(lab(Ln(X, [T('cargo test', FG)]).rat(W - 2, [T(SPIN + ' running 12s', A)]), 'run'))
    blit(c, L, 2, 31, 'mod-15')
    c.hline(0, 31, W, FAINT)
    c.put(M, 31, '┼', st(FAINT))
    for i, (cmd, desc, src) in enumerate(MENU + MENU_DIM[:3]):
        y = 32 + i
        sel = i == 0
        match = i < 2
        c.put(M - 1 - len(src), y, src, st(A if sel else (DIM if match else FAINT2)))
        c.put(X, y, [T(cmd, HI if sel else (FG if match else DIM), b=sel)])
        c.put(X + 14, y, desc, st(FG if sel else (MUT if match else FAINT2)))
        if sel:
            c.put(M, y, '▌', st(A))
    c.rput(W - 2, 32, [T('tab', MUT), T(' complete', DIM)])
    c.rput(W - 2, 33, [T('esc', MUT), T(' close', DIM)])
    c.hline(0, 37, W, FAINT)
    c.put(M, 37, '┼', st(FAINT))
    c.put(M - 2, 38, '›', st(A, b=True))
    c.put(X, 38, [T('/mo', HI), cursor()])
    c.put(M - 8, 39, 'default', st(MUT))
    c.put(X, 39, [T(MODEL, MUT), T('  ·  ', FAINT2), T('12% context', MUT), T('  ·  ', FAINT2), T('$0.04', MUT)])
    c.rput(W - 2, 39, [T(SPIN + ' ', A), T('working 12s', FG), T('  esc to interrupt', DIM)])
    return s, c


# ---------------------------------------------------------------- mod-16
@variant('mod-16', 'Spectrum',
         'A signature magenta-to-cyan spectrum: the wordmark and a one-row gradient hairline under the top bar, '
         'your messages right-aligned with a magenta marker, h7 left with a cyan one, tool calls as two-line '
         'entries on a coloured edge. The start screen is a big gradient wordmark. Per-cell colour only, no paint.')
def v16():
    MG, CY = '#e879f9', '#22d3ee'
    SPEC = [MG, '#a78bfa', CY]

    def topbar(g, mid):
        cols = ramp(SPEC, 2)
        g.put(2, 0, [T('h', cols[0], b=True), T('7', cols[1], b=True)])
        g.put(6, 0, mid)
        g.rput(W - 2, 0, [T(MODEL, MUT), T('  ·  ', FAINT2), T('default', MUT)])
        gl = ramp([mix(MG, BG, .35), mix('#a78bfa', BG, .5), mix(CY, BG, .35)], W)
        for i in range(W):
            g.put(i, 1, '─', st(gl[i]))

    s = Grid()
    topbar(s, [T(VER, DIM)])
    big = ramp(SPEC, 36)
    BIG = [''.join(ch * 2 for ch in r) for r in LOGO]
    draw_logo(s, (W - 36) // 2, 5, BIG, lambda i, j: big[i])
    s.cput(11, [T(DIR, MUT), T('   ', None), T(MODEL, MUT)])
    for i, (k, d) in enumerate(WAYS):
        s.put(36, 14 + i, '%14s' % k, st(HI if i == 0 else ramp(SPEC, 4)[i]))
        s.put(53, 14 + i, d, st(MUT))
    s.put(36, 19, '%14s' % 'recent', st(DIM))
    for i, (t, a) in enumerate(RECENTS):
        s.put(53, 20 + i, t, st(FG))
        s.rput(84, 20 + i, a, st(DIM))
    gl = ramp([mix(MG, BG, .5), mix(CY, BG, .5)], W - 4)
    for i in range(W - 4):
        s.put(2 + i, 37, '─', st(gl[i]))
    s.put(2, 38, [T('◆ ', MG), cursor(), T('type a message…', DIM)])
    s.rput(W - 2, 38, [T('enter', MUT), T(' send', DIM)])

    c = Grid()
    topbar(c, [T(U1, FG)])

    def you(t):
        return [Ln().rat(W - 4, [T(t, HI)]).at(W - 3, [T('◆', MG)]),
                Ln().rat(W - 4, [T('you · 14:02' if t == U1 else 'you · 14:03', DIM)])]

    def tool(edge, verb, tgt, sub, right=None):
        a = Ln(3, [T('▌', edge), T(' ' + verb, edge, b=True), T('  ' + tgt, FG)])
        if right:
            a.rat(80, right)
        return [a, Ln(3, [T('▌', mix(edge, BG, .6)), T('  ', None)] + sub)]

    L = you(U1)
    L.append(Ln(1, [T('◇', CY)]).at(3, [T('h7', CY, b=True), T('  ' + MODEL, DIM)]))
    L += tool('#c38bf9', 'read', 'hello.py', [T('6 lines', DIM)])
    L += tool('#a78bfa', 'edit', 'hello.py', [T('+2', ADD), T(' -1', DEL)])
    for ln in diff_lines(6, paint=False):
        ln.at(3, [T('▌', mix('#a78bfa', BG, .6))])
        L.append(ln)
    L += tool('#5fb7f5', 'run', 'python hello.py Ada', [T('hello, Ada', FG)])
    L.append(Ln())
    L += answer(3, CY, head='acc', bullet='•', bfg=MG, code='accbar', inl=st(MG))
    L.append(Ln())
    L += you(U2)
    L.append(Ln(1, [T('◇', CY)]).at(3, [T('h7', CY, b=True)]))
    L += tool(CY, 'run', 'cargo test', [T(SPIN + ' running', CY), T('  12s · esc to interrupt', DIM)])
    blit(c, L, 2, 31, 'mod-16')
    mw = 58
    c.box(2, 31, mw, 6, FAINT2)
    for i, (cmd, desc, src) in enumerate(MENU + MENU_DIM[:2]):
        y = 32 + i
        sel = i == 0
        match = i < 2
        if sel:
            gc = ramp(SPEC, len(cmd))
            c.put(4, y, [T(ch, gc[k], b=True) for k, ch in enumerate(cmd)])
        else:
            c.put(4, y, cmd, st(FG if match else DIM))
        c.put(18, y, desc, st(FG if sel else (MUT if match else FAINT2)))
        c.rput(2 + mw - 2, y, src, st(CY if match else FAINT2))
    c.put(4, 31, [T(' commands ', MUT)])
    gl = ramp([mix(MG, BG, .3), mix(CY, BG, .3)], W - 4)
    for i in range(W - 4):
        c.put(2 + i, 37, '─', st(gl[i]))
    c.put(2, 38, [T('◆ ', MG), T('/mo', HI), cursor()])
    c.rput(W - 2, 38, [T('12% context', MUT), T('  ·  ', FAINT2), T('$0.04', MUT)])
    c.put(4, 39, [T('↑↓', MUT), T(' choose  ', DIM), T('tab', MUT), T(' complete  ', DIM), T('esc', MUT), T(' close', DIM)])
    return s, c


# ================================================================= output
ALLOWED = set(chr(c) for c in range(32, 127)) | set(
    '─│┌┐└┘├┤┬┴┼╭╮╰╯═║╔╗╚╝╠╣█▀▄▌▐░▒▓●○◆◇▸▹►❯›•·…↑↓←→✓×⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏★☆♦¶§')


def css(s):
    fg = s.fg or FG
    bg = s.bg
    if s.d:
        fg = mix(fg, bg or BG, .45)
    if s.r:
        fg, bg = (bg or BG), fg
    out = []
    if fg != FG:
        out.append('color:' + fg)
    if bg:
        out.append('background:' + bg)
    if s.b:
        out.append('font-weight:bold')
    if s.i:
        out.append('font-style:italic')
    dec = [n for n, f in (('underline', s.u), ('line-through', s.s)) if f]
    if dec:
        out.append('text-decoration:' + ' '.join(dec))
    return ';'.join(out)


def row_html(g, y):
    parts, cur, buf = [], None, []

    def flush():
        if buf:
            t = html.escape(''.join(buf), quote=False)
            c = css(cur)
            parts.append('<span style="%s">%s</span>' % (c, t) if c else '<span>%s</span>' % t)
    for x in range(W):
        s = g.sty[y][x]
        if s != cur:
            flush()
            cur, buf = s, []
        buf.append(g.ch[y][x])
    flush()
    return '<div class="r">' + ''.join(parts) + '</div>'


PAGE = '''<!DOCTYPE html>
<html lang="en"><head><meta charset="utf-8"><title>%s</title>
<style>
html,body{margin:0;background:#0c0c0c}
.scr{margin:0;padding:0;font-family:"Cascadia Mono",Consolas,monospace;font-size:calc(100vw / 120 / 0.6);line-height:1.25;color:#cccccc;background:#0c0c0c;white-space:pre;overflow:hidden;font-variant-ligatures:none}
.r{display:flex;height:1.25em;overflow:hidden}
.r span{flex:none;white-space:pre;height:1.25em;line-height:1.25em}
.gap{height:8px}
</style></head><body>
<div class="scr">%s</div>
<div class="gap"></div>
<div class="scr">%s</div>
</body></html>
'''


def verify_grid(vid, name, g):
    errs = []
    for y in range(H):
        if len(g.ch[y]) != W:
            errs.append('%s/%s row %d has %d cells' % (vid, name, y, len(g.ch[y])))
        for x, ch in enumerate(g.ch[y]):
            if ch not in ALLOWED:
                errs.append('%s/%s (%d,%d) glyph %r U+%04X' % (vid, name, x, y, ch, ord(ch)))
    return errs


def verify_html(vid, path):
    text = open(path, encoding='utf-8').read()
    rows = re.findall(r'<div class="r">(.*?)</div>', text)
    errs = []
    if len(rows) != 2 * H:
        errs.append('%s: %d rows in html' % (vid, len(rows)))
    for i, r in enumerate(rows):
        plain = html.unescape(re.sub(r'<[^>]+>', '', r))
        if len(plain) != W:
            errs.append('%s: html row %d is %d cells' % (vid, i, len(plain)))
        bad = [ch for ch in plain if ch not in ALLOWED]
        if bad:
            errs.append('%s: html row %d bad glyphs %r' % (vid, i, bad))
    return errs


def main():
    only = sys.argv[1:]
    errs = []
    for vid, title, notes, fn in VARIANTS:
        if only and vid not in only:
            continue
        s, c = fn()
        errs += verify_grid(vid, 'start', s) + verify_grid(vid, 'chat', c)
        d = os.path.join(OUT, vid)
        os.makedirs(d, exist_ok=True)
        body1 = ''.join(row_html(s, y) for y in range(H))
        body2 = ''.join(row_html(c, y) for y in range(H))
        p = os.path.join(d, 'index.html')
        with open(p, 'w', encoding='utf-8', newline='\n') as f:
            f.write(PAGE % ('h7 ' + vid + ' ' + title, body1, body2))
        with open(os.path.join(d, 'meta.json'), 'w', encoding='utf-8', newline='\n') as f:
            json.dump({'title': title, 'direction': 'Polished modern app', 'notes': notes}, f, ensure_ascii=False, indent=2)
            f.write('\n')
        errs += verify_html(vid, p)
    for w in WARN:
        print('warn:', w)
    for e in errs:
        print('ERROR:', e)
    print('built %d variant(s), %d error(s)' % (len([v for v in VARIANTS if not only or v[0] in only]), len(errs)))
    return 1 if errs else 0


if __name__ == '__main__':
    sys.exit(main())
