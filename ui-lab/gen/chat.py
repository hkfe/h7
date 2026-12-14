#!/usr/bin/env python3
"""Generator for the `chat-*` batch of the H7 UI lab ("Chat-first" direction).

Every screen is an exact 120x40 grid of styled cells. Run:
    python gen/chat.py            build all variants + verify
    python gen/chat.py --text     also dump plain-text previews to stdout
Stdlib only.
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
BG, FG = '#0c0c0c', '#cccccc'

St = namedtuple('St', 'fg bg b d i u s r')


def S(fg=None, bg=None, b=False, d=False, i=False, u=False, s=False, r=False):
    return St(fg, bg, b, d, i, u, s, r)


PLAIN = S()
ALLOWED = set(chr(c) for c in range(32, 127)) | set(
    '─│┌┐└┘├┤┬┴┼╭╮╰╯═║╔╗╚╝╠╣█▀▄▌▐░▒▓●○◆◇▸▹►❯›•·…↑↓←→✓×⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏★☆♦¶§')

# ---------------------------------------------------------------- content
VER = 'v0.1.0'
FOLDER = '~\\Documents\\workspaces\\h7-test'
MODEL = 'opus 5.5'
CTX, COST, MODE = '12% context', '$0.04', 'default'
RECENT = [('fix login button', '2m ago'), ('add goodbye function', '1h ago'),
          ('refactor parser', 'yesterday'), ('write the release notes', '3d ago')]
U1, U2 = 'make hello.py take a name', 'now run the tests'
DIFF = [('-', "    print('hello')"),
        ('+', "    name = sys.argv[1] if len(sys.argv) > 1 else 'world'"),
        ('+', "    print(f'hello, {name}')")]
CODE = ["import sys", "def main():",
        "    name = sys.argv[1] if len(sys.argv) > 1 else 'world'",
        "    print(f'hello, {name}')"]
INTRO = "I'll update **hello.py** to read a name from the command line."
BULLETS = ["reads the **first argument** with `sys.argv`",
           "falls back to `world` when none is given"]
CMDS = [('/model', 'switch the model', 'h7'),
        ('/mode', 'switch the permission mode', 'h7')]
CTXCMDS = [('/compact', 'summarise the chat so far', 'claude'),
           ('/standup', 'draft my standup notes', 'user'),
           ('/review', 'review the current diff', 'skill')]
SOURCES = ['h7', 'claude', 'user', 'skill']
SPIN = '⠹'
STARTS = [('type a message', 'to start'), ('ctrl+r', 'recent chats'),
          ('/', 'commands'), ('?', 'shortcuts')]

# ---------------------------------------------------------------- palette
T = S('#cccccc')
HI = S('#ececec')
MUT = S('#8f8f8f')
DIM = S('#626262')
FAINT = S('#3a3a3a')
RED, GREEN = '#f7768e', '#9ece6a'
INLINE = '#e2c08d'
KW, STR, FN, NUM = '#c792ea', '#c3e88d', '#82aaff', '#f78c6c'


def B(st):
    return st._replace(b=True)


def fg(c, **kw):
    return S(c, **kw)


# ---------------------------------------------------------------- grid
class Grid:
    def __init__(self):
        self.c = [[(' ', PLAIN) for _ in range(W)] for _ in range(H)]

    def put(self, x, y, text, st=PLAIN):
        for k, ch in enumerate(text):
            xx = x + k
            if not (0 <= xx < W and 0 <= y < H):
                raise ValueError(f'out of bounds at {xx},{y}: {text!r}')
            self.c[y][xx] = (ch, st)
        return x + len(text)

    def segs(self, x, y, sg):
        for t, st in sg:
            x = self.put(x, y, t, st)
        return x

    def rsegs(self, xend, y, sg):
        """Place segments so the last cell is at column xend."""
        return self.segs(xend - slen(sg) + 1, y, sg)

    def csegs(self, y, sg, x0=0, x1=W):
        return self.segs(x0 + (x1 - x0 - slen(sg)) // 2, y, sg)

    def hline(self, x, y, w, ch='─', st=FAINT):
        self.put(x, y, ch * w, st)

    def vline(self, x, y, h, ch='│', st=FAINT):
        for k in range(h):
            self.put(x, y + k, ch, st)

    def fill(self, x, y, w, h, bg):
        for yy in range(y, y + h):
            for xx in range(x, x + w):
                ch, st = self.c[yy][xx]
                self.c[yy][xx] = (ch, st._replace(bg=bg))

    def box(self, x, y, w, h, st=FAINT, kind='round'):
        tl, tr, bl, br, hz, vt = BOXES[kind]
        self.put(x, y, tl + hz * (w - 2) + tr, st)
        for k in range(1, h - 1):
            self.put(x, y + k, vt, st)
            self.put(x + w - 1, y + k, vt, st)
        self.put(x, y + h - 1, bl + hz * (w - 2) + br, st)

    def text(self):
        return '\n'.join(''.join(ch for ch, _ in row) for row in self.c)


BOXES = {'round': '╭╮╰╯─│', 'square': '┌┐└┘─│', 'double': '╔╗╚╝═║'}


def slen(sg):
    return sum(len(t) for t, _ in sg)


def withbg(sg, bg):
    return [(t, s if s.bg else s._replace(bg=bg)) for t, s in sg]


def blit(g, x, y, lines):
    for k, l in enumerate(lines):
        g.segs(x, y + k, l)
    return y + len(lines)


def md(text, base=T, bold=None, code=None):
    bold = bold or B(HI)
    code = code or S(INLINE)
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


def plainlen(text):
    return slen(md(text))


def hl(line, base=T):
    out, pos = [], 0
    pat = re.compile(r"(f?'[^']*')|\b(import|def|if|else)\b|\b(print|len|main)\b|\b(\d+)\b")
    for m in pat.finditer(line):
        if m.start() > pos:
            out.append((line[pos:m.start()], base))
        tok = m.group(0)
        c = STR if m.group(1) else KW if m.group(2) else FN if m.group(3) else NUM
        out.append((tok, S(c)))
        pos = m.end()
    if pos < len(line):
        out.append((line[pos:], base))
    return out


def diff(prefix=(), dimtext=False):
    rows = []
    for sign, text in DIFF:
        c = RED if sign == '-' else GREEN
        rows.append(list(prefix) + [(sign, S(c, b=True)), (text, S(c))])
    return rows


def dots(n):
    return '·' * n


# ---------------------------------------------------------------- shared blocks
def body(A, heading='bar', bullet='•', code='bar', gap=True, codegap=True,
         width=None, base=T, boldfg=None):
    """Agent prose: intro, heading, two bullets, 4-line python block."""
    a = S(A)
    bold = B(S(boldfg or '#f0f0f0'))
    L = [md(INTRO, base, bold)]
    if gap:
        L.append([])
    if heading == 'bar':
        L.append([('▌', a), (' What changed', B(HI))])
    elif heading == 'hash':
        L.append([('## ', S(A, d=True)), ('What changed', B(S(A)))])
    elif heading == 'under':
        L.append([('What changed', S('#f0f0f0', b=True, u=True))])
    elif heading == 'accent':
        L.append([('What changed', B(a))])
    elif heading == 'rule':
        L.append([('What changed ', B(HI)), ('─' * 30, FAINT)])
    elif heading == 'dia':
        L.append([('◆ ', a), ('What changed', B(HI))])
    for b in BULLETS:
        L.append([('  ' + bullet + ' ', a)] + md(b, base, bold))
    if codegap:
        L.append([])
    if code == 'bar':
        for c in CODE:
            L.append([('│ ', FAINT)] + hl(c, base))
    elif code == 'thick':
        for c in CODE:
            L.append([('▌ ', S(A, d=True))] + hl(c, base))
    elif code == 'num':
        for k, c in enumerate(CODE):
            L.append([(f'{k + 1:>2}  ', DIM)] + hl(c, base))
    elif code == 'plain':
        for c in CODE:
            L.append([('    ', T)] + hl(c, base))
    elif code == 'box':
        w = width or 62
        L.append([('╭─ ', FAINT), ('python', DIM), (' ' + '─' * (w - 12) + '╮', FAINT)])
        for c in CODE:
            row = [('│ ', FAINT)] + hl(c, base)
            row.append((' ' * (w - 2 - slen(row)) + ' │', FAINT))
            L.append(row)
        L.append([('╰' + '─' * (w - 2) + '╯', FAINT)])
    return L


def tools(style, A, mk='✓', mkc=None, merge=False):
    """The three finished tool calls, in several visual languages."""
    a = S(A)
    mks = S(mkc or GREEN)
    f = S('#e6e6e6')
    out = []
    if style == 'rows':      # marker, verb column, target, meta
        out.append([(mk + ' ', mks), ('read  ', MUT), ('hello.py', f), ('   6 lines', DIM)])
        out.append([(mk + ' ', mks), ('edit  ', MUT), ('hello.py', f), ('   ', T), ('+2', S(GREEN)), (' -1', S(RED))])
        out += diff([('      ', T)])
        if merge:
            out.append([(mk + ' ', mks), ('run   ', MUT), ('python hello.py Ada', f), ('   → ', DIM), ('hello, Ada', T)])
        else:
            out.append([(mk + ' ', mks), ('run   ', MUT), ('python hello.py Ada', f)])
            out.append([('      ', T), ('→ ', DIM), ('hello, Ada', T)])
    elif style == 'tree':
        out.append([('├─ ', FAINT), ('read ', a), ('hello.py', f), (' · 6 lines', DIM)])
        out.append([('├─ ', FAINT), ('edit ', a), ('hello.py', f), (' · ', DIM), ('+2', S(GREEN)), (' -1', S(RED))])
        out += diff([('│    ', FAINT)])
        out.append([('└─ ', FAINT), ('run  ', a), ('python hello.py Ada', f)])
        out.append([('     ', T), ('hello, Ada', MUT)])
    elif style == 'chips':
        out.append([('[', FAINT), ('read', a), (' hello.py · 6 lines', MUT), (']', FAINT), ('  ', T),
                    ('[', FAINT), ('edit', a), (' hello.py · ', MUT), ('+2', S(GREEN)), (' -1', S(RED)), (']', FAINT)])
        out += diff([('  ', T)])
        out.append([('[', FAINT), ('run', a), (' python hello.py Ada', MUT), (']', FAINT), (' → ', DIM), ('hello, Ada', T)])
    elif style == 'stage':
        it = S('#9a9184', i=True)
        out.append([('(reads ', it), ('hello.py', S('#c9bfae', i=True)), (', six lines)', it)])
        out.append([('(edits ', it), ('hello.py', S('#c9bfae', i=True)), (', ', it), ('+2', S(GREEN, i=True)),
                    (' ', it), ('-1', S(RED, i=True)), (')', it)])
        out += diff([('    ', T)])
        out.append([('(runs ', it), ('python hello.py Ada', S('#c9bfae', i=True)), (', which answers ', it),
                    ('hello, Ada', S('#e8dcc0', i=True)), (')', it)])
    elif style == 'table':
        def row(verb, target, res):
            return [(mk + ' ', mks), (f'{verb:<6}', a), (f'{target:<24}', f)] + res
        out.append(row('read', 'hello.py', [('6 lines', DIM)]))
        out.append(row('edit', 'hello.py', [('+2', S(GREEN)), (' -1', S(RED))]))
        out += diff([('  ', T), ('      ', T)])
        out.append(row('run', 'python hello.py Ada', [('hello, Ada', T)]))
    elif style == 'fold':
        out.append([('[+] ', DIM), ('read ', a), ('hello.py', f), ('  6 lines', DIM)])
        out.append([('[-] ', MUT), ('edit ', a), ('hello.py', f), ('  ', T), ('+2', S(GREEN)), (' -1', S(RED))])
        out += diff([('    ', T), ('│ ', FAINT)])
        out.append([('[+] ', DIM), ('run  ', a), ('python hello.py Ada', f), ('  → ', DIM), ('hello, Ada', T)])
    elif style == 'compact':
        out.append([(mk + ' ', mks), ('read ', MUT), ('hello.py', f), (' · 6 lines', DIM)])
        out.append([(mk + ' ', mks), ('edit ', MUT), ('hello.py', f), (' · ', DIM), ('+2', S(GREEN)), (' -1', S(RED))])
        out += diff([('  ', T)])
        out.append([(mk + ' ', mks), ('run ', MUT), ('python hello.py Ada', f), (' → ', DIM), ('hello, Ada', T)])
    elif style == 'leader':
        def row(verb, target, meta, w=56):
            head = [(mk + ' ', mks), (verb + ' ', a), (target + ' ', f)]
            fillw = w - slen(head) - slen(meta) - 1
            return head + [(dots(fillw) + ' ', FAINT)] + meta
        out.append(row('read', 'hello.py', [('6 lines', DIM)]))
        out.append(row('edit', 'hello.py', [('+2', S(GREEN)), (' -1', S(RED))]))
        out += diff([('  ', T)])
        out.append(row('run', 'python hello.py Ada', [('hello, Ada', T)]))
    elif style == 'embed':
        bar = ('▌ ', a)
        out.append([bar, ('read  ', B(HI)), ('hello.py', MUT), (' · 6 lines', DIM)])
        out.append([bar, ('edit  ', B(HI)), ('hello.py', MUT), (' · ', DIM), ('+2', S(GREEN)), (' -1', S(RED))])
        out += diff([bar, ('  ', T)])
        out.append([bar, ('run   ', B(HI)), ('python hello.py Ada', MUT)])
        out.append([bar, ('      ', T), ('hello, Ada', T)])
    return out


def running(style, A, label='running'):
    a = S(A)
    f = S('#e6e6e6')
    sp = (SPIN + ' ', a)
    if style == 'rows':
        return [sp, ('run   ', MUT), ('cargo test', f), ('   ' + label, DIM)]
    if style == 'tree':
        return [('└─ ', FAINT), (SPIN + ' ', a), ('run  ', a), ('cargo test', f), (' · ' + label, DIM)]
    if style == 'chips':
        return [('[', FAINT), (SPIN + ' run', a), (' cargo test', MUT), (']', FAINT), ('  ' + label, DIM)]
    if style == 'stage':
        it = S('#9a9184', i=True)
        return [(SPIN + ' ', a), ('(runs ', it), ('cargo test', S('#c9bfae', i=True)), (', still going)', it)]
    if style == 'table':
        return [sp, (f'{"run":<6}', a), (f'{"cargo test":<24}', f), (label, DIM)]
    if style == 'fold':
        return [(SPIN + '   ', a), ('run  ', a), ('cargo test', f), ('  ' + label, DIM)]
    if style == 'compact':
        return [sp, ('run ', MUT), ('cargo test', f), (' · ' + label, DIM)]
    if style == 'leader':
        head = [sp, ('run ', a), ('cargo test ', f)]
        return head + [(dots(56 - slen(head) - len(label) - 1) + ' ', FAINT), (label, DIM)]
    if style == 'embed':
        return [('▌ ', a), (SPIN + ' ', a), ('run   ', B(HI)), ('cargo test', MUT), (' · ' + label, DIM)]
    raise ValueError(style)


# avatars (2 rows x 4 cols)
RING = ['▄▀▀▄', '▀▄▄▀']
DISC = ['▄██▄', '▀██▀']


def pixels(rows, pal):
    """Half-block pixel art: two pixel rows per cell row. '.' is transparent."""
    out = []
    for y in range(0, len(rows), 2):
        top, bot = rows[y], rows[y + 1]
        line = []
        for t, b in zip(top, bot):
            if t == '.' and b == '.':
                line.append((' ', PLAIN))
            elif t == '.':
                line.append(('▄', S(pal[b])))
            elif b == '.':
                line.append(('▀', S(pal[t])))
            elif t == b:
                line.append(('█', S(pal[t])))
            else:
                line.append(('▀', S(pal[t], bg=pal[b])))
        out.append(line)
    return out


H7_SMALL = ['█▄▄ ▀▀█', '█ █  █ ']
H7_BIG = ['██      ██████',
          '██          ██',
          '██████     ██ ',
          '██  ██    ██  ',
          '██  ██    ██  ']


# ---------------------------------------------------------------- html
def blend(c1, c2, a):
    p = lambda c: [int(c[i:i + 2], 16) for i in (1, 3, 5)]
    x, y = p(c1), p(c2)
    return '#' + ''.join(f'{round(u * a + v * (1 - a)):02x}' for u, v in zip(x, y))


def css(st):
    f, b = st.fg or FG, st.bg
    if st.r:
        f, b = (b or BG), f
    if st.d:
        f = blend(f, b or BG, 0.55)
    p = [] if f == FG else [f'color:{f}']
    if b:
        p.append(f'background:{b}')
    if st.b:
        p.append('font-weight:bold')
    if st.i:
        p.append('font-style:italic')
    dec = [n for n, on in (('underline', st.u), ('line-through', st.s)) if on]
    if dec:
        p.append('text-decoration:' + ' '.join(dec))
    return ';'.join(p)


def row_html(row):
    out, i = [], 0
    while i < len(row):
        st = row[i][1]
        j = i
        while j < len(row) and row[j][1] == st:
            j += 1
        txt = html.escape(''.join(ch for ch, _ in row[i:j]), quote=False)
        c = css(st)
        out.append(f'<span style="{c}">{txt}</span>' if c else txt)
        i = j
    return '<div class="r">' + ''.join(out) + '</div>'


PAGE = '''<!DOCTYPE html>
<html lang="en"><head><meta charset="utf-8"><title>{title}</title>
<style>
html,body{{margin:0;background:#0c0c0c}}
.s{{font-family:"Cascadia Mono",Consolas,monospace;font-size:calc(100vw / 120 / 0.6);line-height:1.25;
color:#cccccc;background:#0c0c0c;white-space:pre;overflow:hidden;width:100vw}}
.r{{height:1.25em}}
.r span{{display:inline-block;height:1.25em;vertical-align:top}}
.gap{{height:8px;background:#1c1c1c}}
</style></head><body>
<div class="s">{a}</div>
<div class="gap"></div>
<div class="s">{b}</div>
</body></html>
'''


def write(vid, title, notes, start, chat):
    d = os.path.join(OUT, vid)
    os.makedirs(d, exist_ok=True)
    a = '\n'.join(row_html(r) for r in start.c)
    b = '\n'.join(row_html(r) for r in chat.c)
    with open(os.path.join(d, 'index.html'), 'w', encoding='utf-8', newline='\n') as fh:
        fh.write(PAGE.format(title=f'{vid}: {html.escape(title)}', a=a, b=b))
    with open(os.path.join(d, 'meta.json'), 'w', encoding='utf-8', newline='\n') as fh:
        json.dump({'title': title, 'direction': 'Chat-first', 'notes': notes}, fh, indent=2, ensure_ascii=False)
        fh.write('\n')


def verify(vid):
    """Re-parse the written HTML: 2 screens x 40 rows x 120 cells, allowed glyphs only."""
    p = os.path.join(OUT, vid, 'index.html')
    src = open(p, encoding='utf-8').read()
    rows = re.findall(r'<div class="r">(.*?)</div>', src)
    errs = []
    if len(rows) != 2 * H:
        errs.append(f'{len(rows)} rows')
    for n, r in enumerate(rows):
        text = html.unescape(re.sub(r'<[^>]+>', '', r))
        if len(text) != W:
            errs.append(f'row {n}: {len(text)} cells')
        bad = set(text) - ALLOWED
        if bad:
            errs.append(f'row {n}: glyphs {sorted(bad)}')
    return errs


VARIANTS = []


def variant(fn):
    VARIANTS.append(fn)
    return fn


# ================================================================ variants
def keyhints(pairs, kst, dst, sep='   '):
    out = []
    for n, (k, d) in enumerate(pairs):
        if n:
            out.append((sep, dst))
        out += [(k, kst), (' ' + d, dst)]
    return out


def join_border(g, x0, x1, y, st, left='├', right='┴', hz='─'):
    """Repaint a popup's bottom edge where it sits on an input box's top edge."""
    g.put(x0, y, left + hz * (x1 - x0 - 1) + right, st)


# ---------------------------------------------------------------- 01
@variant
def chat01():
    A = '#2dd4bf'
    a, ab = S(A), S('#1f5f58')

    def top(g):
        g.segs(2, 0, [('h7', B(a)), ('  ' + VER, DIM)])
        g.csegs(0, [(FOLDER, MUT)])
        g.rsegs(117, 0, [(MODEL, MUT)])
        g.hline(0, 1, W, '─', FAINT)

    def inp(g, y, typed=None):
        g.box(1, y, 118, 3, ab)
        if typed:
            g.segs(3, y + 1, [('› ', a), (typed, HI), ('█', a)])
        else:
            g.segs(3, y + 1, [('› ', a), ('█', a), (' message h7', DIM)])

    # start
    s = Grid()
    top(s)
    x0 = 32
    blit(s, x0, 11, [[(c, S(A))] for c in RING])
    s.put(x0 + 5, 12, '───', FAINT)
    s.box(x0 + 8, 10, 48, 5, FAINT)
    s.put(x0 + 8, 12, '┤', FAINT)
    s.segs(x0 + 10, 11, [('ready when you are.', HI)])
    s.segs(x0 + 10, 12, [('h7 ', B(a)), (VER, DIM), ('  ·  ', FAINT), (MODEL, MUT)])
    s.segs(x0 + 10, 13, [(FOLDER, DIM)])
    s.segs(x0 + 8, 17, [('recent chats', MUT)])
    s.rsegs(x0 + 55, 17, [('ctrl+r', a), (' to search', DIM)])
    for k, (t, w) in enumerate(RECENT):
        y = 18 + k
        s.segs(x0 + 8, y, [('○ ', ab), (t, T)])
        s.rsegs(x0 + 55, y, [(w, DIM)])
        s.put(x0 + 11 + len(t), y, ' ' + dots(55 - 11 - len(t) - len(w) - 2) + ' ', FAINT)
    s.csegs(24, keyhints([('type', 'a message'), ('/', 'commands'), ('?', 'shortcuts')], a, DIM, '    '))
    inp(s, 36)
    s.segs(2, 39, [(MODE, MUT)])
    s.rsegs(117, 39, [(MODEL, DIM)])

    # chat
    g = Grid()
    top(g)
    w = len(U1) + 4
    g.box(118 - w, 2, w, 3, ab)
    g.put(118 - w + 2, 2, ' you ', a)
    g.rsegs(115, 2, [(' 14:02 ', DIM)])
    g.segs(120 - w, 3, [(U1, HI)])
    # agent bubble
    lines = tools('rows', A, mkc=A, merge=True) + [[]] + body(A, heading='bar', code='bar')
    y0 = 6
    blit(g, 1, y0, [[(c, S('#8a8a8a'))] for c in RING])
    g.box(7, y0, 96, len(lines) + 2, FAINT)
    g.segs(9, y0, [(' h7 ', B(HI)), ('14:02 ', DIM)])
    blit(g, 9, y0 + 1, lines)
    y = y0 + len(lines) + 2 + 1
    w = len(U2) + 4
    g.box(118 - w, y, w, 3, ab)
    g.put(118 - w + 2, y, ' you ', a)
    g.segs(120 - w, y + 1, [(U2, HI)])
    y += 4
    blit(g, 1, y, [[(c, S('#8a8a8a'))] for c in RING])
    g.box(7, y, 96, 3, FAINT)
    g.segs(9, y, [(' h7 ', B(HI)), ('14:03 ', DIM)])
    g.segs(9, y + 1, running('rows', A))
    assert y + 3 <= 33, y
    inp(g, 36, '/mo')
    g.box(1, 33, 62, 4, ab)
    join_border(g, 1, 62, 36, ab)
    g.segs(3, 33, [(' commands ', a), ('· /mo ', DIM)])
    g.segs(3, 34, [('› ', a), ('/model', B(a)), ('   switch the model', HI)])
    g.segs(3, 35, [('  ', T), ('/mode', T), ('    switch the permission mode', MUT)])
    g.rsegs(60, 34, [('h7', DIM)])
    g.rsegs(60, 35, [('h7', DIM)])
    g.segs(2, 39, [(SPIN + ' ', a), ('working ', a), ('12s', HI), ('  ·  esc to interrupt', DIM)])
    g.rsegs(117, 39, [(MODE, MUT), ('  ·  ', FAINT), (MODEL, MUT), ('  ·  ', FAINT), (CTX, MUT),
                      ('  ·  ', FAINT), (COST, MUT)])
    return ('chat-01', 'Bubbles with ring avatars',
            'Classic messenger: your messages are teal-outlined bubbles on the right, the agent speaks from a grey '
            'bubble on the left with a block ring avatar and its name cut into the border. The / menu is fused onto '
            'the input box (shared edge); the busy indicator lives in the bottom status line. No painted areas.',
            s, g)


# ---------------------------------------------------------------- 02
@variant
def chat02():
    A = '#ffb454'
    you, agent = S(A), S('#a9b1d6')
    BAR = 16

    def row(g, y, time=None, name=None, nst=DIM, bst=FAINT, content=None, x=BAR + 2):
        if time:
            g.put(1, y, time, DIM)
        if name:
            g.rsegs(BAR - 2, y, [(name, nst)])
        g.put(BAR, y, '│', bst)
        if content:
            g.segs(x, y, content)

    def frame(g, top_y=2, bot_y=36):
        g.segs(1, 0, [])
        g.rsegs(BAR - 2, 0, [('h7', B(agent))])
        g.put(BAR, 0, '│', FAINT)
        g.segs(BAR + 2, 0, [('h7-test', B(HI)), ('   ' + FOLDER, DIM)])
        g.rsegs(118, 0, [(MODEL, MUT)])
        g.hline(0, 1, W)
        g.put(BAR, 1, '┼', FAINT)
        g.vline(BAR, 2, 34)
        g.hline(0, 36, W)
        g.put(BAR, 36, '┼', FAINT)
        g.hline(0, 38, W)
        g.put(BAR, 38, '┴', FAINT)

    s = Grid()
    frame(s)
    row(s, 12, name='h7', nst=B(agent), bst=agent, content=[('h7 ', B(HI)), (VER, DIM)])
    row(s, 13, bst=agent, content=[(FOLDER, MUT), ('  ·  ', FAINT), (MODEL, MUT)])
    row(s, 15, name='start', content=[('type a message below', T)])
    for k, (key, d) in enumerate(STARTS[1:]):
        row(s, 16 + k, content=[(f'{key:<8}', you), (d, MUT)])
    row(s, 20, name='recent', content=[])
    for k, (t, w) in enumerate(RECENT):
        row(s, 20 + k, content=[(t, T)])
        s.rsegs(62, 20 + k, [(w, DIM)])
    row(s, 37, name='you', nst=B(you), bst=you, content=[('█', you), (' message h7', DIM)])
    s.rsegs(BAR - 2, 39, [(MODE, DIM)])
    s.segs(BAR + 2, 39, [(MODEL, MUT), ('  ·  ', FAINT), ('0% context', DIM)])
    s.rsegs(118, 39, keyhints([('enter', 'send'), ('ctrl+r', 'recent')], MUT, DIM))

    g = Grid()
    frame(g)
    row(g, 2, '14:02', 'you', B(you), you, [(U1, HI)])
    f = S('#e6e6e6')
    row(g, 4, '14:02', 'read', DIM, agent, [('hello.py', f), ('  6 lines', DIM)])
    row(g, 5, None, 'edit', DIM, agent, [('hello.py', f), ('  ', T), ('+2', S(GREEN)), (' -1', S(RED))])
    for k, d in enumerate(diff([('  ', T)])):
        row(g, 6 + k, bst=agent, content=d)
    row(g, 9, None, 'run', DIM, agent, [('python hello.py Ada', f)])
    row(g, 10, bst=agent, content=[('→ ', DIM), ('hello, Ada', T)])
    lines = body(A, heading='accent', bullet='·', code='num', base=T)
    row(g, 12, None, 'h7', B(agent), agent, lines[0])
    for k, l in enumerate(lines[1:]):
        row(g, 13 + k, bst=agent, content=l)
    row(g, 23, '14:03', 'you', B(you), you, [(U2, HI)])
    row(g, 25, '14:03', 'run', DIM, agent, [(SPIN + ' ', you), ('cargo test', f), ('   running', DIM)])
    row(g, 26, None, 'h7', B(agent), agent, [('working ', DIM), ('12s', T), ('  ·  esc to interrupt', DIM)])
    # menu, in gutter form
    g.hline(0, 30, W)
    g.put(BAR, 30, '┼', FAINT)
    g.segs(BAR + 2, 30, [(' /mo ', you), ('2 of 5 ', DIM)])
    g.rsegs(BAR - 2, 30, [(' source ', DIM)])
    row(g, 31, None, 'h7', B(you), you, [('› ', you), (f'{"/model":<10}', B(you)), ('switch the model', HI)])
    row(g, 32, None, 'h7', MUT, FAINT, [('  ', T), (f'{"/mode":<10}', T), ('switch the permission mode', MUT)])
    for k, (c, d, src) in enumerate(CTXCMDS):
        row(g, 33 + k, None, src, FAINT, FAINT, [('  ', T), (f'{c:<10}', FAINT), (d, FAINT)])
    row(g, 37, None, 'you', B(you), you, [('/mo', HI), ('█', you)])
    g.rsegs(BAR - 2, 39, [(MODE, DIM)])
    g.segs(BAR + 2, 39, [(MODEL, MUT), ('  ·  ', FAINT), (CTX, MUT), ('  ·  ', FAINT), (COST, MUT)])
    g.rsegs(118, 39, keyhints([('tab', 'complete'), ('esc', 'close')], MUT, DIM))
    return ('chat-02', 'Name gutter',
            'Slack/IRC rhythm: a fixed gutter with time and speaker, and the vertical rule takes the speaker\'s '
            'colour (amber you, lavender h7) so turns read as coloured stripes. Tool rows put the verb in the '
            'gutter; the / menu reuses the gutter for its source column, and the input is just your next gutter row.',
            s, g)


# ---------------------------------------------------------------- 03
@variant
def chat03():
    A = '#a78bfa'
    a, ab = S(A), S('#4b3f72')

    def top(g, right):
        g.put(1, 0, ' h7 ', S('#16121f', bg=A, b=True))
        g.segs(6, 0, [('h7-test', MUT), (' › ', FAINT), ('new chat', T)])
        g.rsegs(118, 0, right)

    def inp(g, y, typed=None):
        g.box(1, y, 118, 3, ab, 'square')
        g.segs(3, y + 1, [('▸ ', a)] + ([(typed, HI), ('█', a)] if typed else [('█', a), (' write a message', DIM)]))
        g.segs(3, y + 2, [(' ' + MODE + ' ', MUT)])
        stat = f' {MODEL} · {CTX} · {COST} ' if typed else f' {MODEL} · 0% context '
        g.rsegs(115, y + 2, [(stat, MUT)])

    s = Grid()
    top(s, [(VER, DIM)])
    blit(s, 53, 6, [[(r, a)] for r in H7_SMALL])
    s.segs(62, 6, [('h7', B(HI))])
    s.segs(62, 7, [(VER, DIM)])
    s.csegs(9, [(FOLDER, MUT), ('  ·  ', FAINT), (MODEL, MUT)])
    s.csegs(11, keyhints([('type', 'a message'), ('ctrl+r', 'recent chats'), ('/', 'commands'), ('?', 'shortcuts')],
                         a, DIM, '   ·   '))
    s.segs(19, 14, [('recent chats', MUT)])
    for k, (t, w) in enumerate(RECENT):
        x = 19 + (k % 2) * 42
        y = 15 + (k // 2) * 5
        s.box(x, y, 40, 4, FAINT, 'square')
        s.segs(x + 2, y + 1, [(t, B(HI))])
        s.segs(x + 2, y + 2, [(w, DIM)])
        s.rsegs(x + 37, y + 2, [('↑', FAINT)] if False else [('open ›', DIM)])
    inp(s, 36)
    s.segs(2, 39, keyhints([('enter', 'send'), ('shift+enter', 'new line')], MUT, DIM))

    g = Grid()
    top(g, [('turn 2', MUT), (' · 14:03', DIM)])

    def card(y, n, time, user, h):
        g.box(1, y, 118, h, FAINT, 'square')
        g.segs(3, y, [(f' turn {n} ', MUT)])
        g.rsegs(116, y, [(f' {time} ', DIM)])
        g.rsegs(115, y + 1, [(user, HI), ('  ', T), ('● ', a), ('you', B(a))])
        g.put(1, y + 2, '├' + '─' * 116 + '┤', FAINT)
        g.segs(3, y + 3, [('◆ ', HI), ('h7', B(HI))])

    lines = tools('table', A, mkc=A) + [[]] + body(A, heading='rule', bullet='▸', code='thick')
    card(2, 1, '14:02', U1, len(lines) + 4)
    blit(g, 10, 5, lines)
    y = 2 + len(lines) + 4
    card(y, 2, '14:03', U2, 5)
    g.segs(10, y + 3, running('table', A))
    g.put(1, y + 4, '└─ ', FAINT)
    g.segs(4, y + 4, [(SPIN + ' working ', a), ('12s', HI), (' · esc to interrupt ', DIM)])
    g.put(118, y + 4, '┘', FAINT)
    g.put(1, y + 4, '└', FAINT)
    assert y + 5 <= 30, y
    inp(g, 36, '/mo')
    g.box(1, 30, 72, 7, ab, 'square')
    join_border(g, 1, 72, 36, ab)
    tabs = [(' commands ', B(a)), ('│', ab), (' all ', S('#16121f', bg=A)), (' ', T)]
    for src in SOURCES:
        tabs += [(src, MUT), ('  ', T)]
    g.segs(3, 30, tabs)
    g.segs(3, 31, [('▸ ', a), (f'{"/model":<10}', B(a)), (f'{"switch the model":<44}', HI), ('h7', a)])
    g.segs(3, 32, [('  ', T), (f'{"/mode":<10}', T), (f'{"switch the permission mode":<44}', MUT), ('h7', DIM)])
    g.put(1, 33, '├' + '─' * 70 + '┤', FAINT)
    for k, (c, d, src) in enumerate(CTXCMDS[:2]):
        g.segs(3, 34 + k, [('  ', T), (f'{c:<10}', FAINT), (f'{d:<44}', FAINT), (src, FAINT)])
    g.segs(2, 39, keyhints([('↑↓', 'choose'), ('tab', 'next source'), ('enter', 'run'), ('esc', 'close')], MUT, DIM))
    return ('chat-03', 'Turn cards',
            'Each exchange is one card: your message sits top-right under the card edge, a divider, then the '
            'agent\'s answer below. Tools are a tidy aligned table; the open turn\'s bottom edge carries the busy '
            'indicator. The / menu is a card with source tabs, and status is printed into the input\'s bottom border.',
            s, g)


# ---------------------------------------------------------------- 04
@variant
def chat04():
    A, U = '#7dcfff', '#e9b872'
    a, u = S(A), S(U)
    RING3 = [' ▄▀▀▄ ', '█    █', ' ▀▄▄▀ ']
    DISC3 = [' ▄██▄ ', '██████', ' ▀██▀ ']
    PILL = '#16232c'

    def top(g, pills):
        g.segs(2, 0, [('h7', B(a)), ('  h7-test', MUT)])
        x = 118
        for p, st in reversed(pills):
            txt = f' {p} '
            g.put(x - len(txt) + 1, 0, txt, st._replace(bg=PILL))
            x -= len(txt) + 1

    def agent_av(g, y):
        blit(g, 1, y, [[(r, a)] for r in RING3])

    def user_av(g, y):
        blit(g, 113, y, [[(r, u)] for r in DISC3])

    def user_bubble(g, y, text):
        w = len(text) + 4
        g.box(112 - w, y, w, 3, S('#6b5733'))
        g.segs(114 - w, y + 1, [(text, HI)])
        g.put(111, y + 1, '├', S('#6b5733'))
        g.put(112, y + 1, '─', S('#6b5733'))
        user_av(g, y)

    def compose(g, y, typed=None):
        g.box(8, y, 104, 3, S('#6b5733'))
        g.put(111, y + 1, '├', S('#6b5733'))
        g.put(112, y + 1, '─', S('#6b5733'))
        user_av(g, y)
        g.segs(10, y + 1, [(typed, HI), ('█', u)] if typed else [('█', u), (' say something…', DIM)])

    s = Grid()
    top(s, [(MODEL, a), (MODE, MUT)])
    x = 32
    blit(s, x - 8, 9, [[(r, a)] for r in RING3])
    s.box(x, 8, 60, 5, S('#2b4250'))
    s.put(x, 10, '┤', S('#2b4250'))
    s.put(x - 1, 10, '─', S('#2b4250'))
    s.segs(x + 2, 9, [('hi. I\'m ', T), ('h7', B(a)), (', working in ', T), ('h7-test', HI), ('.', T)])
    s.segs(x + 2, 10, [('ask me anything, or pick up a chat below.', T)])
    s.segs(x + 2, 11, [(f'{VER}  ·  {MODEL}  ·  {FOLDER}', DIM)])
    s.segs(x, 15, [('recent', MUT)])
    s.rsegs(x + 59, 15, [('ctrl+r', a), (' all chats', DIM)])
    for k, (t, w) in enumerate(RECENT):
        s.segs(x, 16 + k, [('› ', S('#2b4250')), (t, T)])
        s.rsegs(x + 59, 16 + k, [(w, DIM)])
    s.segs(x, 22, keyhints([('/', 'commands'), ('?', 'shortcuts')], a, DIM, '     '))
    compose(s, 36)
    s.csegs(39, keyhints([('enter', 'send'), ('shift+enter', 'new line')], MUT, DIM, '   ·   '))

    g = Grid()
    top(g, [(MODEL, a), (CTX, MUT), (COST, MUT), (MODE, MUT)])
    user_bubble(g, 2, U1)
    lines = tools('chips', A) + [[]] + body(A, heading='dia', bullet='•', code='bar')
    y = 6
    g.box(8, y, 96, len(lines) + 2, S('#2b4250'))
    g.put(8, y + 1, '┤', S('#2b4250'))
    g.put(7, y + 1, '─', S('#2b4250'))
    g.segs(10, y, [(' h7 ', B(a)), ('14:02 ', DIM)])
    agent_av(g, y)
    blit(g, 10, y + 1, lines)
    y += len(lines) + 3
    user_bubble(g, y, U2)
    y += 4
    g.box(8, y, 96, 3, S('#2b4250'))
    g.put(8, y + 1, '┤', S('#2b4250'))
    g.put(7, y + 1, '─', S('#2b4250'))
    g.segs(10, y, [(' h7 ', B(a)), ('14:03 ', DIM)])
    agent_av(g, y)
    g.segs(10, y + 1, running('chips', A))
    g.rsegs(101, y + 1, [(SPIN + ' ', a), ('12s', HI), ('  esc to interrupt', DIM)])
    assert y + 3 <= 33, y
    compose(g, 36, '/mo')
    g.box(52, 33, 60, 4, S('#6b5733'))
    join_border(g, 52, 111, 36, S('#6b5733'), left='┴', right='┤')
    g.segs(54, 33, [(' / commands ', u)])
    g.segs(54, 34, [('› ', u), (f'{"/model":<8}', B(u)), (f'{"switch the model":<44}', HI), ('h7', DIM)])
    g.segs(54, 35, [('  ', T), (f'{"/mode":<8}', T), (f'{"switch the permission mode":<44}', MUT), ('h7', DIM)])
    g.csegs(39, keyhints([('enter', 'send'), ('tab', 'complete'), ('esc', 'close')], MUT, DIM, '   ·   '))
    return ('chat-04', 'Avatars with speech tails',
            'Big block avatars anchor each side: a sky ring for h7 on the left, a warm disc for you on the right, '
            'and every bubble has a tail into its avatar. Even the input is your bubble, so the / menu pops out of '
            'it on the right. Tools are inline chips. Small painted pills in the top bar for status.',
            s, g)



# ---------------------------------------------------------------- 05
@variant
def chat05():
    A = '#ff7f6e'
    a = S(A)
    RAIL = 9
    agent = S('#d8d8d8')

    def rail(g, y0, y1):
        g.vline(RAIL, y0, y1 - y0)

    def head(g):
        g.put(RAIL, 0, '◆', a)
        g.segs(RAIL + 3, 0, [('h7', B(HI)), ('  ·  h7-test', MUT), ('  ·  new chat', DIM)])
        g.rsegs(117, 0, [(MODEL, MUT), ('  ·  ', FAINT), (MODE, MUT)])

    def user_node(g, y, time, text):
        g.rsegs(RAIL - 2, y, [(time, DIM)])
        g.put(RAIL, y, '○', B(a))
        lab = [(text, HI), ('  ', T), ('you', B(a))]
        end = 117
        x = end - slen(lab) + 1
        g.put(RAIL + 2, y, dots(x - RAIL - 4), FAINT)
        g.segs(x, y, lab)

    def input_node(g, typed=None):
        g.rsegs(RAIL - 2, 37, [('now', DIM)])
        g.put(RAIL, 37, '○', B(a))
        g.segs(RAIL + 3, 37, [(typed, HI), ('█', a)] if typed else [('█', a), (' your next message', DIM)])
        g.hline(RAIL + 3, 38, 106, '─', FAINT)

    # start
    s = Grid()
    head(s)
    rail(s, 1, 37)
    blit(s, RAIL + 4, 4, [[(r, a)] for r in H7_BIG])
    s.segs(RAIL + 4, 10, [(VER, DIM), ('  ·  ', FAINT), (MODEL, MUT)])
    s.segs(RAIL + 4, 11, [(FOLDER, DIM)])
    for k, (key, d) in enumerate(STARTS):
        s.segs(RAIL + 4, 14 + k, [(f'{key:<16}', a), (d, MUT)])
    s.segs(RAIL + 4, 21, [('earlier', DIM), ('  ·  ctrl+r for all', FAINT)])
    for k, (t, w) in enumerate(reversed(RECENT)):
        y = 23 + k * 3
        s.put(RAIL, y, '•', DIM)
        s.segs(RAIL + 3, y, [(t, T)])
        s.put(RAIL + 4 + len(t), y, dots(51 - len(t) - len(w)), FAINT)
        s.rsegs(RAIL + 57, y, [(w, DIM)])
    input_node(s)
    s.segs(RAIL + 3, 39, [('enter', MUT), (' send   ', DIM), ('/', MUT), (' commands   ', DIM), ('?', MUT), (' shortcuts', DIM)])

    # chat
    g = Grid()
    head(g)
    rail(g, 1, 37)
    f = S('#e6e6e6')
    user_node(g, 2, '14:02', U1)
    g.rsegs(RAIL - 2, 4, [('14:02', DIM)])
    g.put(RAIL, 4, '●', agent)
    g.segs(RAIL + 3, 4, [('h7', B(HI))])
    tl = [
        [('├─ ', FAINT), ('✓ ', a), ('read ', MUT), ('hello.py', f), (' · 6 lines', DIM)],
        [('├─ ', FAINT), ('✓ ', a), ('edit ', MUT), ('hello.py', f), (' · ', DIM), ('+2', S(GREEN)), (' -1', S(RED))],
    ] + diff([('│      ', FAINT)]) + [
        [('├─ ', FAINT), ('✓ ', a), ('run  ', MUT), ('python hello.py Ada', f), (' → ', DIM), ('hello, Ada', T)],
    ]
    blit(g, RAIL, 5, tl)
    lines = body(A, heading='under', bullet='–'.replace('–', '-'), code='bar')
    blit(g, RAIL + 3, 12, lines)
    user_node(g, 23, '14:03', U2)
    g.rsegs(RAIL - 2, 25, [('14:03', DIM)])
    g.put(RAIL, 25, SPIN, B(a))
    g.segs(RAIL + 3, 25, [('h7', B(HI)), ('  working ', DIM), ('12s', T), ('  ·  esc to interrupt', DIM)])
    g.segs(RAIL, 26, [('├─ ', FAINT), (SPIN + ' ', a), ('run  ', MUT), ('cargo test', f), (' · running', DIM)])
    # menu branches off the rail
    mx, my = RAIL + 3, 30
    g.box(mx, my, 60, 6, S('#5a3530'))
    g.segs(mx + 2, my, [(' /mo ', a)])
    g.put(RAIL, my + 1, '├', FAINT)
    g.put(RAIL + 1, my + 1, '──', S('#5a3530'))
    g.put(mx, my + 1, '┤', S('#5a3530'))
    g.segs(mx + 2, my + 1, [('› ', a), (f'{"/model":<9}', B(a)), (f'{"switch the model":<41}', HI), ('h7', DIM)])
    g.segs(mx + 2, my + 2, [('  ', T), (f'{"/mode":<9}', T), (f'{"switch the permission mode":<41}', MUT), ('h7', DIM)])
    g.segs(mx + 2, my + 3, [('  ', T), ('claude, user, skill', FAINT), (': nothing starts with /mo', FAINT)])
    g.segs(mx + 2, my + 4, [('  ', T), ('tab', MUT), (' complete  ', DIM), ('esc', MUT), (' close', DIM)])
    input_node(g, '/mo')
    g.segs(RAIL + 3, 39, [(MODEL, MUT), ('  ·  ', FAINT), (CTX, MUT), ('  ·  ', FAINT), (COST, MUT),
                          ('  ·  ', FAINT), (MODE, MUT)])
    return ('chat-05', 'Timeline rail',
            'The chat is a vertical timeline. Your messages are hollow coral nodes with the text pulled to the right '
            'edge by a dotted leader; h7 is a solid node on the left with its tools branching off the rail. While '
            'busy, the agent\'s node becomes the spinner. The input is the next (empty) node and the / menu branches '
            'off the rail above it. No top bar: the rail starts at a session node.',
            s, g)


# ---------------------------------------------------------------- 06
@variant
def chat06():
    A = '#f472b6'
    a = S(A)
    AG = S('#5c5c5c')

    def top(g, stat):
        g.segs(1, 0, [('h7', B(a)), ('  h7-test', MUT)])
        g.rsegs(118, 0, stat)
        g.put(1, 1, ' '.join('·' * 59), FAINT)

    def you(g, y, time, text):
        g.rsegs(116, y, [('14:' + time, DIM), ('  ', T), ('you', B(a))])
        g.rsegs(116, y + 1, [(text, HI)])
        g.put(118, y, '▐', a)
        g.put(118, y + 1, '▐', a)

    def inp(g, typed=None):
        g.hline(1, 36, 118, '─', FAINT)
        g.segs(1, 37, [('› ', a)] + ([(typed, HI), ('█', a)] if typed else [('█', a), (' message', DIM)]))
        g.put(118, 37, '▐', a)
        g.put(118, 38, '▐', a)
        g.rsegs(116, 38, [('you', DIM)])

    stat_full = [(MODEL, MUT), ('  ·  ', FAINT), (CTX, MUT), ('  ·  ', FAINT), (COST, MUT), ('  ·  ', FAINT), (MODE, MUT)]
    s = Grid()
    top(s, [(MODEL, MUT), ('  ·  ', FAINT), (MODE, MUT)])
    blit(s, 53, 8, [[(r, a)] for r in H7_BIG])
    s.csegs(14, [(VER, DIM)])
    s.csegs(16, [(FOLDER, MUT)])
    s.csegs(17, [(MODEL, DIM)])
    for k, (key, d) in enumerate(STARTS):
        s.rsegs(57, 20 + k, [(key, a)])
        s.segs(60, 20 + k, [(d, MUT)])
    s.csegs(26, [('recent', DIM)])
    for k, (t, w) in enumerate(RECENT):
        s.rsegs(57, 27 + k, [(t, T)])
        s.segs(60, 27 + k, [(w, DIM)])
    inp(s)
    s.segs(1, 39, [('enter', MUT), (' send', DIM)])

    g = Grid()
    top(g, stat_full)
    you(g, 2, '02', U1)
    lines = [[('h7', B(HI)), ('  14:02', DIM)]] + tools('rows', A, mk='›', mkc='#6a6a6a') + [[]] + \
        body(A, heading='accent', bullet='•', code='plain')
    y = blit(g, 2, 5, lines)
    g.vline(0, 5, len(lines), '▌', AG)
    you(g, y + 1, '03', U2)
    y += 4
    lines = [[('h7', B(HI)), ('  14:03', DIM)], running('rows', A),
             [('  working ', DIM), ('12s', T), ('  ·  esc to interrupt', DIM)]]
    blit(g, 2, y, lines)
    g.vline(0, y, 3, '▌', AG)
    assert y + 3 <= 32, y
    g.segs(2, 32, [('commands', DIM), ('  /mo', a)])
    g.put(0, 33, '▌', a)
    g.segs(2, 33, [(f'{"/model":<10}', B(a)), (f'{"switch the model":<32}', HI), ('h7', DIM)])
    g.segs(2, 34, [(f'{"/mode":<10}', T), (f'{"switch the permission mode":<32}', MUT), ('h7', DIM)])
    g.segs(2, 35, [('nothing from claude, user or skill', FAINT)])
    inp(g, '/mo')
    g.segs(1, 39, [('enter', MUT), (' run   ', DIM), ('tab', MUT), (' complete   ', DIM), ('esc', MUT), (' close', DIM)])
    return ('chat-06', 'Margin bars',
            'No boxes at all: who is speaking is told by which screen edge a message hugs. Your messages are '
            'right-aligned with a pink half-block bar on the right edge; h7 sits on the left with a grey bar. The '
            'input carries your pink bar too. Start screen is a calm, centred Neovim-style intro.',
            s, g)


# ---------------------------------------------------------------- 07
@variant
def chat07():
    A = '#d4a373'
    a = S(A)
    FR = S('#5b4a38')

    def frame(g, bottom):
        g.box(0, 0, W, H, FR, 'double')
        g.segs(2, 0, [(' h7 ', B(a)), ('═', FR), (f' {VER} ', DIM)])
        g.csegs(0, [(f' {FOLDER} ', MUT)])
        g.rsegs(117, 0, [(f' {MODEL} ', MUT)])
        g.put(0, 36, '╠' + '═' * 118 + '╣', FR)
        x = 2
        for n, (t, st) in enumerate(bottom):
            if n:
                x = g.put(x, 39, '═', FR)
            x = g.put(x, 39, f' {t} ', st)

    def inp(g, typed=None):
        g.segs(2, 37, [('> ', a)] + ([(typed, HI), ('█', a)] if typed else [('█', a), (' write to h7', DIM)]))

    s = Grid()
    frame(s, [(MODE, MUT), (MODEL, DIM)])
    blit(s, 56, 9, [[(r, a)] for r in H7_SMALL])
    s.csegs(12, [(VER, DIM)])
    s.csegs(16, [('─── ', FR), ('start', MUT), (' ───', FR)])
    for k, (key, d) in enumerate(STARTS):
        s.rsegs(57, 18 + k, [(key, a)])
        s.segs(60, 18 + k, [(d, MUT)])
    s.csegs(24, [('─── ', FR), ('recent', MUT), (' ───', FR)])
    for k, (t, w) in enumerate(RECENT):
        s.segs(38, 26 + k, [(str(k + 1), a), ('  ' + t, T)])
        s.put(42 + len(t), 26 + k, dots(34 - len(t)), FAINT)
        s.rsegs(81, 26 + k, [(w, DIM)])
    inp(s)
    s.rsegs(117, 38, [('1-4 open a recent chat', DIM)])

    g = Grid()
    frame(g, [(MODE, a), (MODEL, MUT), (CTX, MUT), (COST, MUT)])
    g.rsegs(117, 39, [(' ' + SPIN + ' working 12s ', a), ('═', FR), (' esc to interrupt ', DIM)])

    def agent_head(y, time):
        g.segs(2, y, [('h7 ', B(HI)), ('─' * (112 - len(time)), FAINT), (' ' + time, DIM)])

    def user_head(y, time):
        g.rsegs(117, y, [(time + ' ', DIM), ('─' * 40, S('#6b5238')), (' you', B(a))])

    user_head(2, '14:02')
    g.rsegs(117, 3, [(U1, HI)])
    agent_head(5, '14:02')
    lines = tools('fold', A) + [[]] + body(A, heading='rule', bullet='·', code='bar')
    y = blit(g, 2, 6, lines)
    user_head(y + 1, '14:03')
    g.rsegs(117, y + 2, [(U2, HI)])
    agent_head(y + 4, '14:03')
    g.segs(2, y + 5, running('fold', A))
    assert y + 6 <= 30, y
    g.box(2, 30, 62, 6, S('#6b5238'), 'square')
    g.segs(4, 30, [(' /mo ', a)])
    g.segs(4, 31, [('> ', a), (f'{"/model":<9}', B(a)), (f'{"switch the model":<41}', HI), ('h7', DIM)])
    g.segs(4, 32, [('  ', T), (f'{"/mode":<9}', T), (f'{"switch the permission mode":<41}', MUT), ('h7', DIM)])
    g.segs(4, 33, [('  ', T), (f'{"/compact":<9}', FAINT), (f'{"summarise the chat so far":<41}', FAINT), ('claude', FAINT)])
    g.segs(4, 34, [('  ', T), (f'{"/review":<9}', FAINT), (f'{"review the current diff":<41}', FAINT), ('skill', FAINT)])
    inp(g, '/mo')
    g.rsegs(117, 38, [('enter', MUT), (' run  ', DIM), ('esc', MUT), (' close', DIM)])
    return ('chat-07', 'Framed threads',
            'An email-thread rhythm inside a double-line app frame. Every message opens with a header rule: '
            'h7\'s runs from the left with its name first, yours is a short sand rule on the right ending in "you", '
            'with your text right-aligned below. Tools fold open/closed ([+]/[-]). Status and the busy indicator '
            'are printed into the frame\'s bottom edge.',
            s, g)


# ---------------------------------------------------------------- 08
@variant
def chat08():
    A = '#0a84ff'
    a = S(A)
    UB, AB = '#0a4a8c', '#1d1d20'
    CX0, CX1 = 28, 91

    def sides(g, ctx_pct, cost):
        g.vline(26, 0, H)
        g.vline(93, 0, H)
        lp = [[('session', DIM)], [], [('h7 ', B(HI)), (VER, DIM)], [],
              [('folder', DIM)], [('~\\Documents\\', MUT)], [('workspaces\\h7-test', MUT)], [],
              [('model', DIM)], [(MODEL, T)], [],
              [('context', DIM)],
              [('█' * (ctx_pct // 5), a), ('░' * (20 - ctx_pct // 5), FAINT), (f' {ctx_pct}%', MUT)], [],
              [('cost', DIM)], [(cost, T)], [],
              [('mode', DIM)], [(MODE, T)]]
        blit(g, 2, 1, lp)
        g.segs(95, 1, [('chats', DIM)])
        g.rsegs(118, 1, [('ctrl+r', DIM)])
        g.segs(95, 3, [('● ', a), ('new chat', B(HI))])
        g.segs(97, 4, [('now', DIM)])
        for k, (t, w) in enumerate(RECENT):
            g.segs(95, 6 + k * 3, [('○ ', FAINT), (t, T)])
            g.segs(97, 7 + k * 3, [(w, DIM)])

    def header(g, sub):
        g.csegs(0, [('h7', B(HI))], CX0, CX1 + 1)
        g.csegs(1, sub, CX0, CX1 + 1)
        g.hline(CX0, 2, CX1 - CX0 + 1)

    def pill(g, typed=None):
        g.box(CX0, 36, 56, 3, S('#2a3a50'))
        g.segs(CX0 + 2, 37, [(typed, HI), ('█', a)] if typed else [('█', a), (' message h7', DIM)])
        g.box(CX0 + 57, 36, 7, 3, a)
        g.put(CX0 + 60, 37, '↑', B(a))

    def bubble(g, lines, right, y, bg, base=T):
        w = max(slen(l) for l in lines) + 2
        x = CX1 - w + 1 if right else CX0
        for k, l in enumerate(lines):
            g.segs(x, y + k, withbg([(' ', T)] + l + [(' ' * (w - 1 - slen(l)), T)], bg))
        return y + len(lines)

    s = Grid()
    sides(s, 0, '$0.00')
    header(s, [('● ', S(GREEN)), ('ready', MUT), ('  ·  ' + MODEL, DIM)])
    blit(s, 53, 10, [[(r, a)] for r in H7_BIG])
    s.csegs(16, [('h7 ', B(HI)), (VER, DIM)], CX0, CX1 + 1)
    s.csegs(17, [('h7-test', MUT)], CX0, CX1 + 1)
    bubble(s, [[('say something to start a chat', T)]], False, 21, AB)
    for k, (key, d) in enumerate(STARTS[1:]):
        s.segs(CX0, 24 + k, [(f'{key:<8}', a), (d, MUT)])
    s.segs(CX0, 33, [('chats you had in this folder are on the right', FAINT)])
    pill(s)
    s.csegs(39, [('enter', MUT), (' send', DIM)], CX0, CX1 + 1)

    g = Grid()
    sides(g, 12, COST)
    header(g, [(SPIN + ' ', a), ('working ', a), ('12s', HI), ('  ·  esc to interrupt', DIM)])
    f = S('#e6e6e6')
    y = bubble(g, [[(U1, S('#ffffff'))]], True, 4, UB)
    g.rsegs(CX1, y, [('14:02  delivered', DIM)])
    lines = [[]] + tools('compact', A, mkc=A) + [[]] + body(A, heading='accent', bullet='•', code='plain',
                                                                  codegap=True) + [[]]
    y = bubble(g, lines, False, 7, AB)
    g.segs(CX0, y, [('h7 · 14:02', DIM)])
    y = bubble(g, [[(U2, S('#ffffff'))]], True, y + 2, UB)
    g.rsegs(CX1, y, [('14:03  read', DIM)])
    y = bubble(g, [[running('compact', A)[0], *running('compact', A)[1:], ('   ', T), ('●', a), (' ●', S(A, d=True)), (' ●', FAINT)]], False, y + 1, AB)
    assert y <= 31, y
    g.box(CX0, 31, 56, 5, S('#2a3a50'))
    g.segs(CX0 + 2, 31, [(' /mo ', a)])
    g.segs(CX0 + 2, 32, [('› ', a), (f'{"/model":<8}', B(a)), (f'{"switch the model":<40}', HI), ('h7', DIM)])
    g.segs(CX0 + 2, 33, [('  ', T), (f'{"/mode":<8}', T), (f'{"switch the permission mode":<40}', MUT), ('h7', DIM)])
    g.segs(CX0 + 2, 34, [('  ', T), ('3 more in claude, user, skill', FAINT)])
    pill(g, '/mo')
    g.csegs(39, [('tab', MUT), (' complete   ', DIM), ('esc', MUT), (' close', DIM)], CX0, CX1 + 1)
    return ('chat-08', 'Phone column',
            'A phone-sized conversation column in the middle with filled bubbles: yours are solid blue on the '
            'right, h7\'s dark grey on the left, with delivered/read receipts. Side columns hold the session '
            '(folder, model, context bar, cost, mode) and the chat list. Paints backgrounds inside bubbles only.',
            s, g)



# ---------------------------------------------------------------- 09
@variant
def chat09():
    A, C = '#f7768e', '#e8dcc0'
    a, c = S(A), S(C)
    it = S('#9a9184', i=True)

    def top(g, right):
        g.segs(2, 0, [('H7', B(c)), ('   a session in h7-test', it)])
        g.rsegs(117, 0, right)

    def foot(g, page, hints):
        g.put(10, 36, ' '.join('-' * 50), FAINT)
        g.csegs(39, [(f'- {page} -', DIM)])
        g.segs(2, 39, [(MODE, DIM)])
        g.rsegs(117, 39, hints)

    def inp(g, typed=None):
        g.segs(10, 37, [('YOU', B(a)), ('   ', T)] + ([(typed, HI), ('█', a)] if typed else [('█', a), (' (say something)', it)]))

    s = Grid()
    top(s, [(MODEL, DIM)])
    blit(s, 53, 8, [[(r, c)] for r in H7_BIG])
    s.csegs(14, [(VER, DIM)])
    s.csegs(17, [('a conversation in', it)])
    s.csegs(18, [(FOLDER, S(C, d=True))])
    s.csegs(19, [('with ' + MODEL, it)])
    s.csegs(23, [('PREVIOUSLY', B(DIM))])
    for k, (t, w) in enumerate(RECENT):
        s.csegs(24 + k, [(t, S(C, d=True)), (', ' + w, it)])
    s.csegs(30, [('type to begin', it), ('   ·   ', FAINT), ('ctrl+r', a), (' recent chats', it), ('   ·   ', FAINT),
                 ('/', a), (' commands', it), ('   ·   ', FAINT), ('?', a), (' shortcuts', it)])
    foot(s, 1, [('enter', MUT), (' send', DIM)])
    inp(s)

    g = Grid()
    top(g, [(MODEL, DIM), ('  ·  ', FAINT), (CTX, DIM), ('  ·  ', FAINT), (COST, DIM)])
    g.segs(10, 2, [('INT. ~\\DOCUMENTS\\WORKSPACES\\H7-TEST - 14:02', B(MUT))])
    g.rsegs(109, 4, [('YOU', B(a))])
    g.rsegs(109, 5, [(U1, HI)])
    g.segs(10, 7, [('H7', B(c))])
    blit(g, 10, 8, tools('stage', A))
    blit(g, 14, 15, body(A, heading='under', bullet='-', code='plain', base=c, boldfg='#fff4dc'))
    g.rsegs(109, 26, [('YOU', B(a))])
    g.rsegs(109, 27, [(U2, HI)])
    g.segs(10, 29, [('H7', B(c)), ('   12s', DIM), (' · esc to interrupt', FAINT)])
    g.segs(10, 30, running('stage', A))
    g.box(14, 31, 62, 5, S('#4a3a3e'), 'square')
    g.segs(16, 31, [(' (commands) ', it)])
    g.segs(16, 32, [('› ', a), (f'{"/model":<9}', B(a)), (f'{"switch the model":<45}', c), ('h7', DIM)])
    g.segs(16, 33, [('  ', T), (f'{"/mode":<9}', S(C, d=True)), (f'{"switch the permission mode":<45}', it), ('h7', DIM)])
    g.segs(16, 34, [('  ', T), ('(nothing from claude, user or skill)', S('#5a554d', i=True))])
    foot(g, 2, [('tab', MUT), (' complete   ', DIM), ('esc', MUT), (' close', DIM)])
    inp(g, '/mo')
    return ('chat-09', 'Screenplay',
            'The chat as a script. Character cues in caps tell who is speaking: YOU in red, right-aligned with your '
            'line under it; H7 on the left in cream, its tool calls written as italic stage directions '
            '("reads hello.py, six lines"). A slugline opens the scene, the start screen is a title page, the '
            'footer has a page number.',
            s, g)


# ---------------------------------------------------------------- 10
@variant
def chat10():
    A = '#ff9e64'
    a = S(A)
    BG2, BG3 = '#262626', '#3a3a3a'
    INK = '#161616'
    on_a = S(INK, bg=A, b=True)
    on2 = S('#d0d0d0', bg=BG2)

    def top(g):
        g.segs(0, 0, [(' h7 ', on_a), ('▌', S(A, bg=BG2)), (' h7-test ', on2), ('▌', S(BG2)), ('  new chat', MUT)])
        g.rsegs(119, 0, [('▐', S(BG2)), (f' {VER} ', S('#8a8a8a', bg=BG2))])

    def statusline(g, mid, right):
        g.segs(0, 39, [(f' {MODE.upper()} ', on_a), ('▌', S(A, bg=BG2)), (f' {mid} ', on2), ('▌', S(BG2))])
        g.rsegs(119, 39, [('▐', S(BG2)), (f' {right} ', on2)])

    def inp(g, typed=None):
        g.hline(0, 36, W, '─', FAINT)
        g.segs(1, 37, [(' YOU ', on_a), ('  ', T)] + ([(typed, HI), ('█', a)] if typed else [('█', a), (' type a message', DIM)]))
        g.hline(0, 38, W, '─', FAINT)

    def you(y, time, text):
        g.rsegs(117, y, [(time + '  ', DIM), (' YOU ', on_a)])
        g.rsegs(117, y + 1, [(text, HI)])

    def h7(y, time):
        g.segs(2, y, [(' H7 ', S('#e8e8e8', bg=BG3, b=True)), ('  ' + time, DIM)])

    s = Grid()
    top(s)
    blit(s, 53, 8, [[(r, a)] for r in H7_BIG])
    s.csegs(14, [(VER, DIM), ('  ·  ', FAINT), (MODEL, MUT)])
    s.csegs(15, [(FOLDER, DIM)])
    cap = S('#e0e0e0', bg=BG2)
    s.csegs(18, [(' enter ', cap), (' message   ', MUT), (' ctrl+r ', cap), (' recent chats   ', MUT),
                 (' / ', cap), (' commands   ', MUT), (' ? ', cap), (' shortcuts', MUT)])
    s.csegs(22, [('recent', DIM)])
    for k, (t, w) in enumerate(RECENT):
        s.segs(36, 23 + k, [(t, T)])
        s.rsegs(83, 23 + k, [(f' {w} ', S('#8a8a8a', bg='#1c1c1c'))])
    inp(s)
    statusline(s, 'ready', MODEL)

    g = Grid()
    top(g)
    you(2, '14:02', U1)
    h7(5, '14:02')
    y = blit(g, 2, 6, tools('tree', A) + [[]] + body(A, heading='bar', bullet='•', code='bar'))
    you(y + 1, '14:03', U2)
    h7(y + 4, '14:03')
    g.segs(2, y + 5, running('tree', A))
    assert y + 6 <= 31
    g.segs(2, 31, [('commands matching ', DIM), ('/mo', a)])
    tag = lambda t, st: (f' {t} ', st)
    g.segs(2, 32, [('› ', a), (f'{"/model":<10}', B(a)), (f'{"switch the model":<32}', HI), tag('h7', S('#d0d0d0', bg=BG3))])
    g.segs(2, 33, [('  ', T), (f'{"/mode":<10}', T), (f'{"switch the permission mode":<32}', MUT), tag('h7', S('#a0a0a0', bg=BG2))])
    g.segs(2, 34, [('  ', T), (f'{"/compact":<10}', FAINT), (f'{"summarise the chat so far":<32}', FAINT), tag('claude', S('#555555', bg='#1a1a1a'))])
    g.segs(2, 35, [('  ', T), (f'{"/standup":<10}', FAINT), (f'{"draft my standup notes":<32}', FAINT), tag('user', S('#555555', bg='#1a1a1a'))])
    inp(g, '/mo')
    statusline(g, f'{SPIN} working 12s · esc to interrupt', f'{MODEL} │ {CTX} │ {COST}')
    return ('chat-10', 'Badges and powerline',
            'Speaker badges do the talking: a solid orange YOU badge right-aligned above your message, a grey H7 '
            'badge on the left. Your input prompt is the same YOU badge. Powerline-style top bar and status line '
            'built from half-blocks, source tags in the / menu, tree-style tools. Paints small badges and the two '
            'one-row bars.',
            s, g)


# ---------------------------------------------------------------- 11
@variant
def chat11():
    A = '#22d3ee'
    a, ab = S(A), S('#1d5560')
    DV = 29
    P0 = 31

    def sidebar(g, ctx, cost):
        g.vline(DV, 0, H)
        g.segs(1, 0, [('h7', B(a)), ('  ' + VER, DIM)])
        g.segs(1, 1, [('h7-test', MUT)])
        g.hline(0, 2, DV)
        g.put(DV, 2, '┤', FAINT)
        g.put(0, 3, '▌', a)
        g.segs(2, 3, [('+ new chat', B(HI))])
        g.rsegs(27, 3, [('now', DIM)])
        g.segs(2, 5, [('recent', DIM)])
        g.rsegs(27, 5, [('ctrl+r', FAINT)])
        for k, (t, w) in enumerate(RECENT):
            g.segs(2, 6 + k * 3, [(t, T)])
            g.segs(2, 7 + k * 3, [(w, DIM)])
        g.hline(0, 32, DV)
        g.put(DV, 32, '┤', FAINT)
        g.segs(2, 33, [(MODEL, T)])
        n = round(ctx / 100 * 20)
        g.segs(2, 34, [('█' * n, a), ('░' * (20 - n), FAINT), (f' {ctx}%', MUT)])
        g.segs(2, 35, [(cost, T), (' spent', DIM)])
        g.segs(2, 36, [('mode ', DIM), (MODE, T)])
        g.segs(2, 39, [('?', MUT), (' shortcuts', DIM)])

    def header(g, title, right):
        g.segs(P0, 0, [(title, B(HI))])
        g.rsegs(118, 0, right)
        g.hline(DV + 1, 1, W - DV - 1)
        g.put(DV, 1, '├', FAINT)

    def inp(g, typed=None):
        g.box(P0, 36, 88, 3, ab)
        g.segs(P0 + 2, 37, [(typed, HI), ('█', a)] if typed else [('█', a), (' message h7', DIM)])

    def user(g, y, text, time):
        w = len(text) + 4
        g.box(118 - w, y, w, 3, ab)
        g.segs(120 - w, y + 1, [(text, HI)])
        g.rsegs(118 - w - 2, y + 1, [(time, DIM)])

    s = Grid()
    sidebar(s, 0, '$0.00')
    header(s, 'new chat', [(MODEL, DIM)])
    mid = (P0 + 119) // 2
    blit(s, mid - 4, 12, [[(r, a)] for r in H7_SMALL])
    s.csegs(15, [(VER, DIM), ('  ·  ', FAINT), (MODEL, MUT)], P0, W)
    s.csegs(16, [(FOLDER, DIM)], P0, W)
    for k, (key, d) in enumerate(STARTS):
        s.rsegs(mid - 1, 19 + k, [(key, a)])
        s.segs(mid + 2, 19 + k, [(d, MUT)])
    s.csegs(25, [('or pick a chat on the left', FAINT)], P0, W)
    inp(s)
    s.segs(P0, 39, [('enter', MUT), (' send   ', DIM), ('shift+enter', MUT), (' new line', DIM)])

    g = Grid()
    sidebar(g, 12, COST)
    header(g, U1, [(SPIN + ' ', a), ('working ', a), ('12s', HI), ('  ·  esc to interrupt', DIM)])
    user(g, 3, U1, '14:02')
    g.segs(P0, 7, [('● ', HI), ('h7', B(HI)), ('  14:02', DIM)])
    y = blit(g, P0 + 2, 8, tools('rows', A, mkc=A, merge=True) + [[]] + body(A, heading='bar', code='bar'))
    user(g, y + 1, U2, '14:03')
    y += 5
    g.segs(P0, y, [('● ', HI), ('h7', B(HI)), ('  14:03', DIM)])
    g.segs(P0 + 2, y + 1, running('rows', A))
    assert y + 2 <= 33, y
    inp(g, '/mo')
    g.box(P0, 33, 60, 4, ab)
    join_border(g, P0, P0 + 59, 36, ab)
    g.segs(P0 + 2, 33, [(' /mo ', a), ('· 2 matches ', DIM)])
    g.segs(P0 + 2, 34, [('› ', a), (f'{"/model":<9}', B(a)), (f'{"switch the model":<43}', HI), ('h7', DIM)])
    g.segs(P0 + 2, 35, [('  ', T), (f'{"/mode":<9}', T), (f'{"switch the permission mode":<43}', MUT), ('h7', DIM)])
    g.segs(P0, 39, [('enter', MUT), (' run   ', DIM), ('tab', MUT), (' complete   ', DIM), ('esc', MUT), (' close', DIM)])
    return ('chat-11', 'Inbox with sidebar',
            'A messaging app layout: a chat list on the left (new chat, recent chats, then model, context bar, '
            'cost and mode at the foot) and the conversation on the right. Your messages are cyan-outlined bubbles '
            'on the right with the time beside them; h7 replies flat on the left under a name line. The busy '
            'indicator sits in the conversation header.',
            s, g)


# ---------------------------------------------------------------- 12
@variant
def chat12():
    A, U = '#8c9eff', '#f0b37e'
    a, u = S(A), S(U)
    pal = {'A': A, 'e': '#1b1d2e', 'U': U, 'm': '#1b1d2e'}
    AV_A = pixels(['.AAAA.', 'AeAAeA', 'AAAAAA', 'A.AA.A'], pal)
    AV_U = pixels(['.UUUU.', '.UUUU.', '......', 'UUUUUU'], pal)
    BIG = pixels(['.....AA.....',
                  '.....AA.....',
                  '..AAAAAAAA..',
                  '.AAAAAAAAAA.',
                  '.AAeeAAeeAA.',
                  '.AAeeAAeeAA.',
                  '.AAAAAAAAAA.',
                  '.AAAmmmmAAA.',
                  '.AAAAAAAAAA.',
                  '..AAAAAAAA..',
                  '...AA..AA...',
                  '...AA..AA...'], pal)
    TAG = S('#111322', bg=A, b=True)

    def header(g):
        g.segs(1, 0, [('# ', DIM), ('h7-test', B(HI)), ('  │  ', FAINT), (MODEL, MUT), (' · ', DIM), (MODE, MUT)])
        g.hline(0, 1, W)

    def msg(g, y, who, time):
        if who == 'you':
            blit(g, 2, y, AV_U)
            g.segs(10, y, [('you', B(u)), ('  today at ' + time, DIM)])
        else:
            blit(g, 2, y, AV_A)
            g.segs(10, y, [('h7', B(a)), (' ', T), (' AGENT ', TAG), ('  today at ' + time, DIM)])

    def inp(g, typed=None):
        g.box(1, 36, 118, 3, S('#33384f'))
        g.segs(3, 37, [('+', MUT), ('  ', T)] + ([(typed, HI), ('█', a)] if typed else [('█', a), (' Message #h7-test', DIM)]))

    s = Grid()
    header(s)
    s.rsegs(118, 0, [('0% context', DIM)])
    blit(s, 2, 12, BIG)
    s.segs(2, 19, [('This is the start of ', B(HI)), ('#h7-test', B(a)), ('.', B(HI))])
    s.segs(2, 20, [('h7 ', MUT), (VER, DIM), ('  ·  ', FAINT), (MODEL, MUT), ('  ·  ', FAINT), (FOLDER, DIM)])
    s.segs(2, 22, keyhints(STARTS, a, MUT, '     '))
    s.segs(2, 25, [('JUMP BACK IN', B(DIM))])
    for k, (t, w) in enumerate(RECENT):
        s.segs(2, 26 + k, [('# ', FAINT), (t, T)])
        s.rsegs(44, 26 + k, [(w, DIM)])
    inp(s)
    s.segs(2, 39, [('enter', MUT), (' send   ', DIM), ('shift+enter', MUT), (' new line', DIM)])

    g = Grid()
    header(g)
    g.rsegs(118, 0, [(CTX, DIM), (' · ', DIM), (COST, DIM)])
    msg(g, 3, 'you', '14:02')
    g.segs(10, 4, [(U1, HI)])
    msg(g, 6, 'h7', '14:02')
    y = blit(g, 10, 7, tools('embed', A) + [[]] + body(A, heading='under', bullet='•', code='bar'))
    msg(g, y + 1, 'you', '14:03')
    g.segs(10, y + 2, [(U2, HI)])
    y += 4
    msg(g, y, 'h7', '14:03')
    g.segs(10, y + 1, running('embed', A))
    assert y + 2 <= 31, y
    g.box(1, 31, 118, 5, S('#33384f'))
    g.segs(3, 32, [('COMMANDS MATCHING ', B(DIM)), ('/mo', B(a))])
    g.rsegs(116, 32, [('claude · user · skill: no matches', FAINT)])
    g.segs(2, 33, withbg([(' ', T), ('/model', B(HI)), ('   switch the model', MUT), (' ' * 87, T), ('h7', a), (' ', T)], '#262a40'))
    g.segs(3, 34, [('/mode', T), ('    switch the permission mode', DIM)])
    g.rsegs(116, 34, [('h7', DIM)])
    inp(g, '/mo')
    g.segs(2, 39, [(SPIN + ' ', a), ('h7', B(HI)), (' is working…  ', MUT), ('12s', T), ('  ·  esc to interrupt', DIM)])
    return ('chat-12', 'Channel with pixel avatars',
            'Discord-like: everyone is left-aligned and told apart by tiny half-block pixel-art avatars (a blurple '
            'robot for h7, a warm bust for you), coloured names and an AGENT tag. Tools render as embeds with an '
            'accent bar, the / menu is a full-width popup, and "h7 is working…" sits under the input like a typing '
            'notice. Paints the pixel avatars, the tag and the selected menu row.',
            s, g)



# ---------------------------------------------------------------- 13
@variant
def chat13():
    A = '#25d366'
    a, ab = S(A), S('#1f6b43')
    GB = S('#4a4a4a')

    def inp(g, typed=None):
        g.box(1, 36, 110, 3, ab)
        g.segs(3, 37, [(typed, HI), ('█', a)] if typed else [('█', a), (' type a message to start a new chat', DIM)])
        g.box(112, 36, 7, 3, a)
        g.put(115, 37, '►', B(a))

    def user(g, y, text, time):
        inner = [(text, HI), ('   ' + time + ' ', DIM), ('✓✓', a)]
        w = slen(inner) + 4
        x = 118 - w
        g.box(x, y, w, 3, ab)
        g.put(x + w - 1, y + 2, '┘', ab)
        g.segs(x + 2, y + 1, inner)

    def agent(g, y, lines, w, time=None):
        g.box(2, y, w, len(lines) + 2, GB)
        g.put(2, y + len(lines) + 1, '└', GB)
        blit(g, 4, y + 1, lines)
        if time:
            g.rsegs(w - 1, y + len(lines) + 1, [(f' {time} ', DIM)])
        return y + len(lines) + 2

    s = Grid()
    s.segs(2, 0, [('chats', B(HI))])
    s.rsegs(117, 0, [(MODEL, DIM), ('  ·  ', FAINT), (MODE, DIM)])
    s.segs(2, 1, [('h7 ', a), (VER, DIM), ('  ·  ' + FOLDER, DIM)])
    s.hline(0, 2, W)
    blit(s, 2, 4, [[(r, a)] for r in DISC])
    s.segs(8, 4, [('new chat', B(HI))])
    s.segs(8, 5, [('start typing below', DIM)])
    s.rsegs(117, 4, [('now', a)])
    for k, (t, w) in enumerate(RECENT):
        y = 7 + k * 3
        blit(s, 2, y, [[(r, S('#5a5a5a'))] for r in RING])
        s.segs(8, y, [(t, T)])
        s.rsegs(117, y, [(w, DIM)])
        s.hline(8, y + 1, 110, '─', S('#1e1e1e'))
    s.csegs(32, keyhints([('ctrl+r', 'search chats'), ('/', 'commands'), ('?', 'shortcuts')], MUT, DIM, '    ·    '))
    inp(s)
    s.csegs(39, [('enter', MUT), (' send', DIM)])

    g = Grid()
    g.segs(2, 0, [('● ', a), ('h7', B(HI)), ('   ' + MODEL, DIM)])
    g.rsegs(117, 0, [(CTX, DIM), ('  ·  ', FAINT), (COST, DIM), ('  ·  ', FAINT), (MODE, DIM)])
    g.segs(4, 1, [('working… ', S(A, i=True)), ('12s', HI), ('  ·  esc to interrupt', DIM)])
    g.hline(0, 2, W)
    g.csegs(2, [(' today ', DIM)])
    user(g, 3, U1, '14:02')
    lines = tools('compact', A, mkc=A) + [[]] + body(A, heading='accent', code='bar', codegap=False)
    y = agent(g, 7, lines, 70, '14:02')
    user(g, y + 1, U2, '14:03')
    y += 5
    y = agent(g, y, [running('compact', A) + [('    ', T), ('●', a), (' ●', S(A, d=True)), (' ●', FAINT)]], 50)
    assert y <= 33, y
    inp(g, '/mo')
    g.box(1, 33, 60, 4, ab)
    join_border(g, 1, 60, 36, ab)
    g.segs(3, 34, [('› ', a), (f'{"/model":<9}', B(a)), (f'{"switch the model":<43}', HI), ('h7', DIM)])
    g.segs(3, 35, [('  ', T), (f'{"/mode":<9}', T), (f'{"switch the permission mode":<43}', MUT), ('h7', DIM)])
    g.segs(3, 33, [(' /mo ', a)])
    g.csegs(39, [('tab', MUT), (' complete   ', DIM), ('esc', MUT), (' close', DIM)])
    return ('chat-13', 'Messenger receipts',
            'WhatsApp grammar: your bubbles are green-outlined on the right with time and read ticks inside, h7\'s '
            'are grey on the left; the sharp corner marks each bubble\'s tail. While busy, the header says '
            '"working…" under h7\'s name like "typing…", and the open turn is a typing bubble with dots. The start '
            'screen is a chat list; the input has a round send button.',
            s, g)


# ---------------------------------------------------------------- 14
@variant
def chat14():
    A, U = '#89ddff', '#e0af68'
    a, u, ub = S(A), S(U), S('#6b5432')
    DX, RX0 = 72, 78

    def frame(g, left, right):
        g.segs(2, 0, left)
        g.segs(RX0, 0, right)
        g.rsegs(118, 0, [('h7-test', DIM)])
        g.hline(0, 1, W)
        g.put(DX, 1, '┼', FAINT)
        g.vline(DX, 2, 37)

    def inp(g, typed=None):
        g.box(RX0, 34, 41, 5, ub)
        g.segs(RX0 + 2, 35, [(typed, HI), ('█', u)] if typed else [('█', u), (' your turn', DIM)])

    def user(g, y, text, time):
        w = len(text) + 4
        g.box(119 - w, y, w, 3, ub)
        g.segs(121 - w, y + 1, [(text, HI)])
        g.segs(DX + 2, y + 1, [(time, DIM)])

    s = Grid()
    frame(s, [('◆ ', a), ('h7', B(a)), ('  ' + MODEL, DIM)], [('you', B(u)), ('  ·  ' + MODE, DIM)])
    blit(s, 3, 4, [[(r, a)] for r in H7_BIG])
    s.segs(3, 10, [(VER, DIM), ('  ·  ', FAINT), (MODEL, MUT)])
    s.segs(3, 11, [(FOLDER, DIM)])
    s.segs(3, 14, [('pick up where we left off', MUT)])
    s.rsegs(70, 14, [('ctrl+r', a), (' all', DIM)])
    for k, (t, w) in enumerate(RECENT):
        s.segs(3, 16 + k, [('○ ', S('#3b5560')), (t, T)])
        s.put(6 + len(t), 16 + k, dots(70 - 6 - len(t) - len(w) - 1), FAINT)
        s.rsegs(70, 16 + k, [(w, DIM)])
    s.segs(RX0, 3, [('start', MUT)])
    for k, (key, d) in enumerate(STARTS):
        s.segs(RX0, 5 + k, [(f'{key:<16}', u), (d, DIM)])
    s.segs(RX0, 31, [('h7 answers on the left,', FAINT)])
    s.segs(RX0, 32, [('you write on the right.', FAINT)])
    inp(s)
    s.segs(2, 39, [('enter', MUT), (' send   ', DIM), ('shift+enter', MUT), (' new line', DIM)])

    g = Grid()
    frame(g, [('◆ ', a), ('h7', B(a)), ('  ' + MODEL, DIM), ('  ·  ', FAINT), (CTX, DIM), ('  ·  ', FAINT), (COST, DIM)],
          [('you', B(u)), ('  ·  ' + MODE, DIM)])
    user(g, 3, U1, '14:02')
    g.rsegs(DX - 2, 6, [('14:02', DIM)])
    y = blit(g, 2, 6, tools('rows', A, mkc=A) + [[]] + body(A, heading='bar', code='bar'))
    user(g, y + 1, U2, '14:03')
    y += 4
    g.rsegs(DX - 2, y, [('14:03', DIM)])
    g.segs(2, y, running('rows', A))
    g.segs(2, y + 1, [('  working ', DIM), ('12s', T), ('  ·  esc to interrupt', DIM)])
    inp(g, '/mo')
    g.box(RX0, 29, 41, 6, ub)
    join_border(g, RX0, 118, 34, ub, left='├', right='┤')
    g.segs(RX0 + 2, 29, [(' /mo ', u)])
    g.segs(RX0 + 2, 30, [('h7', DIM)])
    g.segs(RX0 + 2, 31, [('› ', u), (f'{"/model":<8}', B(u)), ('switch the model', HI)])
    g.segs(RX0 + 2, 32, [('  ', T), (f'{"/mode":<8}', T), ('switch the permission mode', MUT)])
    g.segs(RX0 + 2, 33, [('claude · user · skill  none', FAINT)])
    g.segs(2, 39, [('enter', MUT), (' run   ', DIM), ('tab', MUT), (' complete   ', DIM), ('esc', MUT), (' close', DIM)])
    return ('chat-14', 'Two lanes',
            'The screen is split into lanes like a two-person chat: h7 owns the wide left lane (ice blue), you own '
            'the narrow right lane (warm sand), each with its own header. Timestamps sit on the speaker\'s side of '
            'the divider. Your input and the / menu (grouped by source) live in your lane, so the agent\'s live '
            'output is never covered.',
            s, g)


# ---------------------------------------------------------------- 15
@variant
def chat15():
    A = '#e6c84f'
    a = S(A)

    def header(g, ctx, cost):
        blit(g, 2, 0, [[(r, a)] for r in H7_SMALL])
        g.segs(11, 0, [('h7 ', B(HI)), (VER, DIM)])
        g.segs(11, 1, [(FOLDER, DIM)])
        g.rsegs(117, 0, [(MODEL, T), ('   ', T), (MODE, MUT)])
        n = round(ctx / 10)
        g.rsegs(117, 1, [('█' * n, a), ('░' * (10 - n), FAINT), (f' {ctx}% context   {cost}', MUT)])
        tabs = [(' new chat ', S(A, b=True, u=True))]
        for t, w in RECENT:
            tabs += [('│', FAINT), (f' {t} ', MUT), (w.replace(' ago', '') + ' ', DIM)]
        g.segs(1, 3, tabs)
        g.hline(0, 4, W)

    def inp(g, typed=None):
        g.hline(0, 36, W)
        g.put(1, 37, '▌', a)
        g.put(1, 38, '▌', a)
        g.segs(3, 37, [(typed, HI), ('█', a)] if typed else [('█', a), (' ask h7 something', DIM)])

    s = Grid()
    header(s, 0, '$0.00')
    s.csegs(10, [('new chat', B(HI))])
    s.csegs(11, [('in h7-test  ·  ' + MODEL, DIM)])
    keys = [('type', 'a message'), ('ctrl+r', 'recent chats'), ('/', 'commands'), ('?', 'shortcuts')]
    cw = 18
    x0 = (W - cw * 4) // 2
    for k, (key, d) in enumerate(keys):
        x = x0 + k * cw
        bw = len(key) + 4
        bx = x + (cw - bw) // 2
        s.box(bx, 14, bw, 3, FAINT, 'square')
        s.put(bx + 2, 15, key, B(a))
        s.put(x + (cw - len(d)) // 2, 17, d, MUT)
    s.csegs(21, [('recent', DIM)])
    for k, (t, w) in enumerate(RECENT):
        s.segs(38, 22 + k, [(t, T)])
        s.put(39 + len(t), 22 + k, dots(42 - len(t) - len(w) - 1), FAINT)
        s.rsegs(81, 22 + k, [(w, DIM)])
    inp(s)
    s.segs(1, 39, [('enter', MUT), (' send   ', DIM), ('ctrl+tab', MUT), (' next chat', DIM)])

    g = Grid()
    header(g, 12, COST)

    def you(y, time, text):
        g.rsegs(117, y, [(time + '  ', DIM), ('you ', B(HI)), ('●', a)])
        g.rsegs(117, y + 1, [(text, HI)])

    def h7(y, time, extra=()):
        g.segs(2, y, [('● ', HI), ('h7', B(HI)), ('  ' + time, DIM)] + list(extra))

    you(5, '14:02', U1)
    h7(8, '14:02')
    y = blit(g, 4, 9, tools('leader', A, mkc=A) + [[]] + body(A, heading='dia', bullet='·', code='num'))
    you(y + 1, '14:03', U2)
    h7(y + 4, '14:03', [('     ', T), (SPIN + ' working ', a), ('12s', HI), ('  ·  esc to interrupt', DIM)])
    g.segs(4, y + 5, running('leader', A))
    assert y + 6 <= 33, y
    g.segs(2, 33, [('/mo', a), ('  ·  2 from h7', DIM), ('   ·   claude 0  user 0  skill 0', FAINT)])
    chip = S('#1a1a1a', bg=A, b=True)
    g.segs(2, 34, [(' /model ', chip), (' switch the model ', S(A, bg='#2e2a16')), ('   ', T),
                   ('/mode', T), (' switch the permission mode', DIM), ('      ', T), ('← →', MUT), (' choose', DIM)])
    inp(g, '/mo')
    g.segs(1, 39, [('enter', MUT), (' run   ', DIM), ('tab', MUT), (' next   ', DIM), ('esc', MUT), (' close', DIM)])
    return ('chat-15', 'Command centre',
            'A dense header does the work: logo, folder, model, mode, a context meter, cost, and the recent chats '
            'as tabs. In the chat, you are right-aligned with a gold dot, h7 left-aligned with a white dot; tools '
            'use dotted leaders. The / menu is a horizontal strip of chips above the input. Start screen shows the '
            'ways in as keycaps. Paints the selected chip only.',
            s, g)


# ---------------------------------------------------------------- 16
@variant
def chat16():
    A = '#6ee7b7'
    a = S(A)
    PM, PMS, SL = '#17211d', '#2b4a3e', '#151a18'
    AGS = S('#4a4a4a')

    def tabline(g, chat):
        x = g.put(0, 0, ' 1 new chat ', S(A, bg='#1d2b26', b=True))
        for k, (t, w) in enumerate(RECENT[:3]):
            x = g.put(x, 0, f' {k + 2} {t} ', DIM)
        g.rsegs(119, 0, [(f' h7 {VER} ', DIM)])

    def statusline(g, mode, mid, right):
        g.put(0, 39, ' ' * W, S(bg=SL))
        g.segs(0, 39, [(f' {mode} ', S('#0c0c0c', bg=A, b=True)), (f' {mid} ', S('#bdbdbd', bg=SL))])
        g.rsegs(119, 39, withbg(right, SL))

    def tildes(g, y0, y1):
        for y in range(y0, y1):
            g.put(0, y, '~', S('#2f3a36'))

    def inp(g, typed=None):
        g.segs(0, 38, [('› ', a)] + ([(typed, HI), ('█', a)] if typed else [('█', a)]))

    s = Grid()
    tabline(s, False)
    tildes(s, 1, 38)
    cx = 40
    s.csegs(11, [('h7 ', B(a)), (VER, DIM)])
    s.csegs(13, [('a chat with your coding agent', MUT)])
    s.csegs(14, [(FOLDER, DIM)])
    s.csegs(15, [('model ' + MODEL, DIM)])
    rows = [('type', 'a message', 'to start a chat'), ('type', 'ctrl+r', 'for recent chats'),
            ('type', '/', 'for commands'), ('type', '?', 'for shortcuts')]
    for k, (t, key, d) in enumerate(rows):
        s.segs(cx, 18 + k, [(t + '  ', MUT), (f'{key:<16}', a), (d, MUT)])
    s.segs(cx, 23, [('recent', DIM)])
    for k, (t, w) in enumerate(RECENT):
        s.segs(cx, 24 + k, [(f'{k + 2}  ', DIM), (f'{t:<28}', T), (w, DIM)])
    inp(s)
    statusline(s, 'INSERT', 'new chat', [(f' {MODEL} │ {MODE} ', S('#8a8a8a'))])

    g = Grid()
    tabline(g, True)
    rows = []
    rows.append(('u', [(U1, a)], 'you · 14:02'))
    rows.append((None, [], None))
    tl = tools('rows', A, mkc=A)
    for k, l in enumerate(tl):
        rows.append(('h', l, 'h7 · 14:02' if k == 0 else None))
    rows.append(('h', [], None))
    for l in body(A, heading='hash', bullet='-', code='plain'):
        rows.append(('h', l, None))
    rows.append((None, [], None))
    rows.append(('u', [(U2, a)], 'you · 14:03'))
    rows.append((None, [], None))
    rows.append(('h', running('rows', A), 'h7 · 14:03'))
    rows.append(('h', [('  ', T), ('working ', DIM), ('12s', T), ('  ·  esc to interrupt', DIM)], None))
    for n, (who, l, virt) in enumerate(rows):
        y = 1 + n
        if who:
            g.put(0, y, '▌', a if who == 'u' else AGS)
        g.rsegs(4, y, [(str(n + 1), S('#3f4a46') if n + 1 != len(rows) else B(S(A)))])
        g.segs(6, y, l)
        if virt:
            g.rsegs(118, y, [(virt, S('#4f5a56', i=True))])
    tildes(g, 1 + len(rows), 38)
    # pmenu
    items = [('/model', 'switch the model', 'h7', True), ('/mode', 'switch the permission mode', 'h7', False)] + \
            [(c, d, src, None) for c, d, src in CTXCMDS]
    for k, (c, d, src, sel) in enumerate(items):
        bg = PMS if sel else PM
        st = S('#ffffff', bg=bg, b=True) if sel else S('#d0d0d0' if sel is False else '#55605b', bg=bg)
        g.segs(2, 33 + k, [(f' {c:<10}', st), (f'{d:<30}', st._replace(b=False)), (f'[{src}]'.ljust(9), S('#7f8f88' if sel is not None else '#4a5550', bg=bg))])
    inp(g, '/mo')
    statusline(g, 'INSERT', 'new chat', [(f'{SPIN} 12s  esc to interrupt ', S(A)), ('│', S('#3a3a3a')),
                                         (f' {MODEL} │ {CTX} │ {COST} │ {MODE} ', S('#8a8a8a'))])
    return ('chat-16', 'Neovim buffer',
            'The chat as a Neovim buffer: a sign column tells speakers apart (mint bar for you, grey for h7) and '
            'blame-style virtual text on the right says who and when. Tildes past the end, a tabline of recent '
            'chats, a pmenu-style / popup with [source] kinds, and an INSERT statusline at the very bottom. '
            'Paints the popup and the one-row statusline.',
            s, g)


def main():
    text = '--text' in sys.argv
    only = [a for a in sys.argv[1:] if not a.startswith('--')]
    bad = 0
    for fn in VARIANTS:
        vid, title, notes, s, g = fn()
        if only and vid not in only:
            continue
        write(vid, title, notes, s, g)
        errs = verify(vid)
        print(f'{vid}: {"ok" if not errs else errs}')
        bad += bool(errs)
        if text:
            print(s.text())
            print('=' * W)
            print(g.text())
            print()
    sys.exit(1 if bad else 0)


if __name__ == '__main__':
    main()
