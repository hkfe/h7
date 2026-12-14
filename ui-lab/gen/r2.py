"""Generator for round 2 (`r2`) of the H7 UI lab.

Brief for this round: no tabs (one window = one chat), a calm centred start
screen in the spirit of min-04, and a chat built on iteration 01's design
(user band, `•` agent text, self-folding tool tree, tinted diffs, status rule
above the input, plugin slots), made better.

Each screen is an exact 120x40 grid of styled cells rendered to a <pre>.
Run: python gen/r2.py   (writes variants/r2-01 .. r2-10)
"""
import html
import json
import pathlib
import re
import sys
from dataclasses import dataclass, replace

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


def S(fg=FG, **kw):
    return St(fg, **kw)


DEF = St()
SKIP = St(fg='skip')
G0 = S('#ececec')
G0B = S('#f2f2f2', b=True)
G1 = S(FG)
G2 = S('#8c8c8c')
G3 = S('#5f5f5f')
G4 = S('#363636')
RED = S('#e08080')
GRN = S('#8fcf8a')
CUR = S('#d0d0d0')


def P(n):
    return (' ' * n, SKIP)


# ---------- exact content ----------

FOLDER = '~\\Documents\\workspaces\\h7-test'
CHAT = 'make hello.py take a name'
RECENT = [('fix login button', '2m ago'), ('add goodbye function', '1h ago'),
          ('refactor parser', 'yesterday'), ('write the release notes', '3d ago')]
T_INTRO = "I'll update **hello.py** to read a name from the command line."
T_HEAD = 'What changed'
T_B = ['reads the **first argument** with `sys.argv`', 'falls back to `world` when none is given']
CODE = ['import sys',
        'def main():',
        "    name = sys.argv[1] if len(sys.argv) > 1 else 'world'",
        "    print(f'hello, {name}')"]
DIFF = [('5', '-', "    print('hello')"),
        ('5', '+', "    name = sys.argv[1] if len(sys.argv) > 1 else 'world'"),
        ('6', '+', "    print(f'hello, {name}')")]
LIVE = [('running 3 tests', None),
        ('test greet::tests::default_name ... ', 'ok'),
        ('test greet::tests::reads_first_arg ... ', 'ok')]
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
                old = self.c[r][c][1]
                self.c[r][c] = (ch, st if st.bg or not old.bg else replace(st, bg=old.bg))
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

    def tint(self, r, c0, c1, bg):
        for c in range(max(0, c0), min(W, c1)):
            ch, st = self.c[r][c]
            self.c[r][c] = (ch, replace(st, bg=bg))


def md(text, base, bold, code):
    out = []
    for p in re.split(r'(\*\*[^*]+\*\*|`[^`]+`)', text):
        if not p:
            continue
        if p.startswith('**'):
            out.append((p[2:-2], bold))
        elif p.startswith('`'):
            out.append((p[1:-1], code))
        else:
            out.append((p, base))
    return out


KW = {'import', 'def', 'if', 'else'}


def code_segs(line, base, kw, st):
    out = []
    for tok in re.findall(r"f?'[^']*'|\d+|\w+|\s+|.", line):
        if tok in KW:
            out.append((tok, kw))
        elif tok.startswith("'") or tok.startswith("f'"):
            out.append((tok, st))
        else:
            out.append((tok, base))
    return out


def mname(name, base, hi):
    if name.startswith('/mo'):
        return [('/', base), ('mo', hi), (name[3:], base)]
    return [(name, base)]


# ---------- rendering ----------

def css(st):
    out = []
    if st.fg != FG:
        out.append(f'color:{st.fg}')
    if st.bg:
        out.append(f'background:{st.bg}')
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
        parts, cur, buf = [], None, ''
        for ch, st in row:
            k = css(st) if ch != ' ' or st.bg or st.u or st.s else ''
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


def text_dump(scr):
    return '\n'.join(''.join(ch for ch, _ in row).rstrip() for row in scr.c)


# ======================================================================
# The design system. One builder, many knobs; each variant is a config.
# ======================================================================

LOGO = ['█▄▄▄  ▀▀▀█',
        '█  █   █  ']


class V:
    """Variant config with defaults."""

    def __init__(self, **kw):
        self.id = 'r2-xx'
        self.title = ''
        self.notes = ''
        self.A = '#b392f0'         # accent: agent marker, edit dots, mode, keys
        self.U = '#82aaff'         # user colour: ▌ marker, read/search dots
        self.band = '#1d1f26'      # user message band
        self.add_bg = '#132017'
        self.del_bg = '#251416'
        self.sel = '#1e2029'       # selected menu row
        self.box = 'square'        # square | round | half | open
        self.rule = 'rule'         # rule | plain | border  (status rule above input)
        self.status = 'below'      # below | border | top
        self.top = 'name'          # name | slots | none
        self.worked = 'A'
        self.m = 1                 # left/right margin in cells
        self.code = 'nums'         # nums | gutter
        self.head = 'bright'       # bright | accent
        self.bullet = '•'
        self.prompt = '❯'
        self.logo = False
        self.hints = False         # key hints row under everything
        self.gap_after_run = True
        self.menu_ctx = 2
        self.menu_w = 62
        self.menu_title = True
        self.agent = '#c9ccd2'
        self.codec = None          # inline code colour
        self.recent_rule = False
        self.top_rule = False
        self.open_batch = False    # Worked line clicked open: all three rows visible
        self.leaders = True        # dot leaders in the recent list
        self.live = 'tree'         # tree | rail   (running tool output)
        self.menu_sel = 'tint'     # tint | bar
        self.src = 'plain'         # plain | bracket
        self.airy = False          # blank row between heading and bullets
        for k, v in kw.items():
            assert hasattr(self, k), k
            setattr(self, k, v)
        self.a = S(self.A)
        self.aB = S(self.A, b=True)
        self.u_ = S(self.U)
        self.ag = S(self.agent)
        self.cc = S(self.codec or self.A)


def border_row(s, r, c0, c1, kind, style, st, left=None, right=None):
    """Draw a horizontal box edge from c0 to c1 inclusive with optional labels."""
    if style == 'round':
        lch, rch = ('╭', '╮') if kind == 'top' else ('╰', '╯')
    elif style == 'square':
        lch, rch = ('┌', '┐') if kind == 'top' else ('└', '┘')
    else:
        lch, rch = '─', '─'
    s.put(r, c0, lch + '─' * (c1 - c0 - 1) + rch, st)
    if left:
        c = s.put(r, c0 + 2, ' ', st)
        c = s.segs(r, c, left)
        s.put(r, c, ' ', st)
    if right:
        c = s.rsegs(r, c1 - 2, right)
        s.put(r, c - 1, ' ', st)
        s.put(r, c1 - 2, ' ', st)


def status_segs(v, ctx, cost, sep='   '):
    return [('opus 5.5', G2), (sep, G4), (f'{ctx} context', G2), (sep, G4), (cost, G2)]


def mode_segs(v):
    return [('default', v.aB)]


def bottom_stack(s, v, chat):
    """Draw input, status rule and status line. Return (rule_row_or_None, top_of_stack)."""
    m = v.m
    bx0, bx1 = m - 1, W - m
    if v.box == 'open':
        bx0, bx1 = m, W - 1 - m
    r = H - 1
    if v.hints:
        hints = [('enter', G2), (' send', G3), ('   shift+enter', G2), (' newline', G3), ('   tab', G2),
                 (' complete', G3), ('   esc', G2), (' close', G3)]
        if chat:
            hints = [('enter', G2), (' select', G3), ('   tab', G2), (' complete', G3), ('   ↑↓', G2),
                     (' move', G3), ('   esc', G2), (' close menu', G3)]
        s.segs(r, m + 1, hints)
        s.rsegs(r, W - 1 - m, [('ctrl+o', G2), (' tools', G3)])
        r -= 1
    ctx, cost = ('12%', '$0.04') if chat else ('0%', '$0.00')
    right = status_segs(v, ctx, cost)
    left = mode_segs(v) + [('   ', G4), (FOLDER, G2)]
    if v.status == 'below':
        s.segs(r, m + 1, left)
        s.rsegs(r, W - 1 - m, right)
        r -= 1
    # input box rows r-2..r
    b0, b1 = r - 2, r
    rule_left = rule_right = None
    if chat:
        rule_left = [('⠹', v.a), (' running ', G1), ('cargo test', G0), (' · ', G4), ('12s', G2)]
        rule_right = [('esc', G2), (' to interrupt', G3)]
    if v.rule == 'border':
        border_row(s, b0, bx0, bx1, 'top', v.box, G4, rule_left, rule_right)
    else:
        border_row(s, b0, bx0, bx1, 'top', v.box, G4)
    if v.status == 'border':
        border_row(s, b1, bx0, bx1, 'bottom', v.box, G4, left, right)
    else:
        border_row(s, b1, bx0, bx1, 'bottom', v.box, G4)
    if v.box in ('square', 'round'):
        s.put(b0 + 1, bx0, '│', G4)
        s.put(b0 + 1, bx1, '│', G4)
    pc = bx0 + 2 if v.box in ('square', 'round') else m + 1
    s.put(b0 + 1, pc, v.prompt, v.a)
    if chat:
        c = s.put(b0 + 1, pc + 2, '/mo', G0)
        s.put(b0 + 1, c, '█', CUR)
    else:
        s.put(b0 + 1, pc + 2, '█', CUR)
        s.put(b0 + 1, pc + 4, 'ask h7 to change, explain or run something', G3)
    r = b0 - 1
    rule_row = None
    if v.rule in ('rule', 'plain'):
        rule_row = r
        if chat:
            c = s.segs(r, m, rule_left)
            rc = s.rsegs(r, W - 1 - m, rule_right)
            if v.rule == 'rule':
                s.hl(r, c + 2, rc - 2, '─', G4)
        elif v.rule == 'rule':
            s.hl(r, m, W - m, '─', S('#1f1f1f'))
        r -= 1
    return r


def top_line(s, v, chat):
    """Return first transcript/content row."""
    m = v.m
    if v.top == 'none':
        if v.status == 'top':
            pass
        return 1
    s.put(0, m, 'h7', v.aB)
    if v.status == 'top':
        ctx, cost = ('12%', '$0.04') if chat else ('0%', '$0.00')
        c = s.segs(0, m + 4, mode_segs(v) + [('   ', G4), (FOLDER, G2)])
        s.rsegs(0, W - 1 - m, status_segs(v, ctx, cost))
    elif v.top == 'name':
        s.put(0, m + 4, CHAT if chat else 'new chat', G2 if chat else G3)
        s.rsegs(0, W - 1 - m, [('main', G2), (' ·', G4), (' 1 changed', G3)] if chat else
                [('main', G2), (' ·', G4), (' clean', G3)])
    elif v.top == 'crumb':
        s.segs(0, m + 2, [(' › ', G4), ('h7-test', G2), (' › ', G4), (CHAT if chat else 'new chat', G1 if chat else G3)])
        s.rsegs(0, W - 1 - m, [('main', G2)] + ([(' +2 -1', G3)] if chat else []))
    elif v.top == 'slots':
        s.csegs(0, [(CHAT if chat else 'new chat', G1 if chat else G3)])
        s.rsegs(0, W - 1 - m, [('main', G2), ('  ', G4), ('14:02', G3)])
    if v.top_rule:
        s.hl(1, 0, W, '─', S('#1c1c1c'))
        return 2
    return 2


# ---------- start screen ----------

def start_screen(v):
    s = Scr(f'{v.id} start')
    t0 = top_line(s, v, False)
    bottom = bottom_stack(s, v, False)
    cw = 58
    c0 = (W - cw) // 2
    rows = []
    if v.logo:
        for ln in LOGO:
            rows.append(lambda r, ln=ln: s.csegs(r, [(ln, v.a)]))
        rows.append(None)
    rows.append(lambda r: s.csegs(r, [('h7', v.aB), ('  v0.1.0', G3)]))
    rows.append(None)
    rows.append(lambda r: s.csegs(r, [(FOLDER, G2), ('   ', G4), ('opus 5.5', G2)]))
    rows += [None, None]
    keys = [(('enter', 'type a message'), ('ctrl+r', 'recent chats')),
            (('/', 'commands'), ('?', 'shortcuts'))]
    for (k1, d1), (k2, d2) in keys:
        rows.append(lambda r, k1=k1, d1=d1, k2=k2, d2=d2: (
            s.segs(r, c0, [(k1.rjust(6), v.a), P(3), (d1, G1)]),
            s.segs(r, c0 + cw - 12 - 9, [(k2.rjust(6), v.a), P(3), (d2, G1)])))
    rows += [None, None]
    if v.recent_rule:
        rows.append(lambda r: (s.segs(r, c0 + 9, [('recent', G3)]),
                               s.hl(r, c0 + 17, c0 + cw - 12, '─', S('#262626')),
                               s.rsegs(r, c0 + cw, [('1-4', G2), (' open', G3)])))
    else:
        rows.append(lambda r: (s.put(r, c0 + 9, 'recent', G3), s.rsegs(r, c0 + cw, [('1-4', G2), (' to open', G3)])))
    for i, (n, t) in enumerate(RECENT):
        def f(r, i=i, n=n, t=t):
            s.segs(r, c0, [(str(i + 1).rjust(6), v.a), P(3), (n, G0 if i == 0 else G1)])
            lead = c0 + 9 + len(n) + 2
            end = c0 + cw - len(t) - 2
            if v.leaders:
                s.put(r, lead, '·' * max(0, end - lead + 1), S('#2a2a2a'))
            s.rsegs(r, c0 + cw, [(t, G3)])
        rows.append(f)
    n = len(rows)
    r0 = t0 + (bottom - t0 + 1 - n) // 2
    for i, f in enumerate(rows):
        if f:
            f(r0 + i)
    return s


# ---------- chat screen ----------

def chat_screen(v):
    s = Scr(f'{v.id} chat')
    m = v.m
    R = W - 1 - m              # right edge (exclusive end for rsegs)
    t0 = top_line(s, v, True)
    rule_bottom = bottom_stack(s, v, True)

    # menu popup sits right above the stack
    n_items = len(MENU) + v.menu_ctx
    mb = rule_bottom
    mt = mb - n_items - 1
    mx0 = m - 1 if v.box in ('square', 'round') else m
    mx1 = mx0 + v.menu_w
    border_row(s, mt, mx0, mx1, 'top', 'round' if v.box == 'round' else 'square', G4,
               [('commands', G3)] if v.menu_title else None, [('2 of 31', G3)] if v.menu_title else None)
    border_row(s, mb, mx0, mx1, 'bottom', 'round' if v.box == 'round' else 'square', G4,
               None, [('tab', G2), (' complete', G3)])
    for i, (nm, d, src) in enumerate(MENU + MENU_CTX[:v.menu_ctx]):
        r = mt + 1 + i
        s.put(r, mx0, '│', G4)
        s.put(r, mx1, '│', G4)
        if v.src == 'bracket':
            src = f'[{src}]'
        if i == 0:
            s.tint(r, mx0 + 1, mx1, v.sel)
            s.put(r, mx0 + 2, '▸' if v.menu_sel == 'tint' else '▌', v.a)
            s.segs(r, mx0 + 4, mname(nm, v.aB, S(v.A, b=True, u=True)))
            s.put(r, mx0 + 15, d, G0)
            s.rsegs(r, mx1 - 2, [(src, G2)])
        elif i == 1:
            s.segs(r, mx0 + 4, mname(nm, G1, S(FG, u=True)))
            s.put(r, mx0 + 15, d, G2)
            s.rsegs(r, mx1 - 2, [(src, G3)])
        else:
            s.put(r, mx0 + 4, nm, G4)
            s.put(r, mx0 + 15, d, G4)
            s.rsegs(r, mx1 - 2, [(src, G4)])
    t1 = mt  # transcript rows t0..t1-1

    lines = []

    def blank():
        lines.append(None)

    def user(t):
        def f(r):
            s.tint(r, 0, W, v.band)
            s.put(r, m, '▌', S(v.U, bg=v.band))
            s.put(r, m + 2, t, S('#f4f4f4', b=True, bg=v.band))
        lines.append(f)

    def row(segs, right=None, c=None):
        def f(r):
            s.segs(r, m if c is None else c, segs)
            if right:
                s.rsegs(r, R, right)
        lines.append(f)

    ds = [('+2', GRN), (' ', G1), ('-1', RED)]

    def tool_row(dot, dst, verb, arg, right, c):
        return row([(dot, dst), (' ', G1), (verb, G0), (' ', G1), (arg, G1)], right, c)

    def edit_open(c):
        tool_row('●', v.a, 'Edit', 'hello.py', ds + [('  ↓', G3)], c)
        for num, sg, txt in DIFF:
            bg = v.del_bg if sg == '-' else v.add_bg

            def f(r, num=num, sg=sg, txt=txt, bg=bg):
                s.tint(r, c + 2, R + 1, bg)
                s.segs(r, c + 2, [(num.rjust(3), S('#4a4a4a', bg=bg)), P(1),
                                  (sg, S(RED.fg if sg == '-' else GRN.fg, bg=bg)), P(2),
                                  (txt, S('#d4d4d4', bg=bg))])
            lines.append(f)

    # ---- turn 1
    user(CHAT)
    blank()
    worked(v, row, ds)
    if v.open_batch:
        def conn(ch):
            f0 = lines[-1]

            def f(r):
                s.put(r, m + 2, ch, G4)
                f0(r)
            lines[-1] = f
        tool_row('●', v.u_, 'Read', 'hello.py', [('6 lines', G3), ('  ▸', G3)], m + 4)
        conn('├')
        edit_open(m + 4)
        for k in (-4, -3, -2, -1):
            f0 = lines[k]
            lines[k] = (lambda f0, ch: (lambda r: (s.put(r, m + 2, ch, G4), f0(r))))(f0, '├' if k == -4 else '│')
        tool_row('●', GRN, 'Run', 'python hello.py Ada', [('hello, Ada', G2), ('  ▸', G3)], m + 4)
        conn('└')
    else:
        def tree(r):
            s.put(r, m + 2, '└', G4)
        edit_open(m + 4)
        first = lines[-4]

        def first2(r, first=first):
            tree(r)
            first(r)
        lines[-4] = first2
    blank()
    # agent text
    row([('•', v.a), P(1)] + md(T_INTRO, v.ag, G0B, v.cc))
    blank()
    if v.head == 'rule':
        def hd(r):
            c = s.put(r, m + 2, T_HEAD, G0B)
            s.hl(r, c + 1, m + 2 + 58, '─', S('#2a2a2a'))
        lines.append(hd)
    else:
        row([(T_HEAD, G0B if v.head == 'bright' else v.aB)], None, m + 2)
    if v.airy:
        blank()
    for b in T_B:
        row([(v.bullet, G3), P(1)] + md(b, v.ag, G0B, v.cc), None, m + 2)
    blank()
    kw = S(v.A)
    sst = S('#a8c99a')
    for i, cl in enumerate(CODE):
        if v.code == 'nums':
            row([(str(i + 1).rjust(2), G4), P(2)] + code_segs(cl, v.ag, kw, sst), None, m + 2)
        else:
            row([('│', G4), P(2)] + code_segs(cl, v.ag, kw, sst), None, m + 2)
    blank()
    # ---- turn 2
    user('now run the tests')
    blank()
    row([('⠹', GRN), (' ', G1), ('Run', G0), (' ', G1), ('cargo test', G1)], [('12s', G2)])
    for i, (txt, ok) in enumerate(LIVE):
        lead = ('│', S('#3d5a3b')) if v.live == 'rail' else (('└', G4) if i == 0 else P(1))
        segs = [lead, P(1), (txt, G3)] + ([(ok, S('#6f9f6c'))] if ok else [])
        row(segs, None, m + 2)

    avail = t1 - t0
    if len(lines) > avail:
        WARN.append(f'{s.name}: transcript {len(lines)} rows > {avail}')
    for i, f in enumerate(lines[:avail]):
        if f:
            f(t0 + i)
    return s


def worked(v, row, ds):
    """The folded batch line, in one of several formats."""
    m = v.m
    tail = [('  ↓' if v.open_batch else '  ▸', G3)]
    f = v.worked
    if f == 'A':   # iteration 01, verbatim shape
        row([('●', G2), (' ', G1), ('Worked', G0), P(2), ('read hello.py', G2), (' · ', G4),
             ('edited hello.py', G2), (' · ', G4), ('ran 1×', G2)],
            ds + [P(3), ('✓', GRN), (' hello, Ada', G2)] + tail)
    elif f == 'B':  # kind dots as counters on the right
        row([('●', G2), (' ', G1), ('Worked', G0), (' for 4s', G3)],
            [('●', v.u_), (' read 1', G2), P(3), ('●', v.a), (' edit 1', G2), P(3), ('●', GRN), (' run 1', G2),
             P(4)] + ds + tail)
    elif f == 'C':  # verbs as a sentence, files named
        row([('✓', GRN), (' ', G1), ('Worked', G0), (' 4s', G3), P(3), ('read', G3), (' hello.py', G2), ('  ', G1),
             ('edited', G3), (' hello.py', G2), ('  ', G1), ('ran', G3), (' python hello.py Ada', G2)],
            ds + tail)
    elif f == 'D':  # coloured dot per action, inline
        row([('Worked', G0), P(3), ('●', v.u_), (' read hello.py', G2), P(3), ('●', v.a), (' edit hello.py', G2),
             P(3), ('●', GRN), (' run python hello.py Ada', G2)],
            ds + tail)
    elif f == 'E':  # outcome-first
        row([('●', G2), (' ', G1), ('Worked', G0), (' · 3 steps', G3), P(3), ('hello.py', G1), P(1)] + ds +
            [P(3), ('python hello.py Ada', G2), (' → ', G4), ('hello, Ada', G1)],
            [('4.1s', G3)] + tail)


# ======================================================================
# The ten variants
# ======================================================================

CONFIGS = [
    V(id='r2-01', title='Helix, grown up',
      A='#b392f0', U='#82aaff', band='#1e2029', sel='#221e2c', box='square', rule='rule', status='below',
      top='name', worked='A', m=1, codec='#cdb8f5',
      notes='min-04 minus the bufferline: lilac accent, square input, a ruled status rule above it and the '
            'statusline below. The chat is iteration 01 tightened: user band, accent bullet, a Worked line '
            'with the edit kept open under a tree branch. Paint: only the faint user band, diff tints and the '
            'selected menu row.'),
    V(id='r2-02', title='Tide',
      A='#4fd6be', U='#82aaff', band='#1a2124', sel='#16241f', add_bg='#11201a', box='round', rule='border',
      status='below', top='slots', worked='B', m=2, codec='#9be6d6', logo=True, recent_rule=True, head='rule',
      live='rail', src='bracket',
      notes='Teal and rounded. The status rule lives in the input box\'s top border, so the spinner sits on what '
            'you type into. Worked shows kind-coloured counters on the right, and live output hangs off a green '
            'rail. The chat name is centred in the top slot. Paint: faint user band, diff tints and the selected '
            'menu row only.'),
    V(id='r2-03', title='Slate',
      A='#7aa2f7', U='#e0af68', band='#1d1e22', sel='#1a1f2e', box='half', rule='plain', status='below',
      top='crumb', worked='C', m=2, head='accent', codec='#a9c1fa', prompt='›', code='gutter', leaders=False,
      menu_sel='bar',
      notes='A soft blue accent with a warm amber user colour, the reverse of the usual roles. The input is a '
            'half-frame (two rules, no sides) and the top line is a breadcrumb. Worked names the files as a '
            'sentence. Paint: faint user band, diff tints and the selected menu row only.'),
    V(id='r2-04', title='Amber band',
      A='#ffb86c', U='#7dcfff', band='#2a2d35', sel='#2a2620', box='square', rule='rule', status='border',
      top='name', worked='E', m=1, codec='#ffd2a1', hints=True, airy=True,
      notes='Iteration 01\'s full-strength #2a2d35 user band with an amber accent. The statusline is threaded into '
            'the input\'s bottom border, which frees a row for context-aware key hints. Worked leads with the '
            'outcome. Paint: the strongest user band of the set, diff tints and the selected menu row.'),
    V(id='r2-05', title='Rose',
      A='#f38ba8', U='#89b4fa', band='#1f1d26', sel='#2a1c22', box='round', rule='rule', status='below',
      top='none', worked='D', m=2, codec='#f5b5c7', logo=True, open_batch=True, bullet='·', head='rule',
      src='bracket',
      notes='No top line (the slot is empty, so it takes zero rows). The space goes to the batch, shown clicked '
            'open as a full tree with the edit expanded. Worked gives each action its own kind-coloured dot. '
            'Paint: faint user band, diff tints and the selected menu row.'),
    V(id='r2-06', title='Ice',
      A='#7dcfff', U='#c3a6ff', band='#1b1f27', sel='#172430', box='open', rule='plain', status='below',
      top='slots', worked='A', m=3, codec='#b4e3ff', code='gutter', top_rule=True, recent_rule=True,
      live='rail', menu_sel='bar', leaders=False,
      notes='Wide 3-cell margins and an open input (rules only, inset like the text) for a roomy, document-like '
            'feel. A cyan accent with a lilac user colour; code gets a hairline gutter, and a hairline sits under '
            'the top slot. Paint: faint user band, diff tints and the selected menu row.'),
    V(id='r2-07', title='Graphite',
      A='#e6e6e6', U='#7aa2f7', band='#1c1c1c', sel='#202020', add_bg='#121c14', del_bg='#201213',
      box='square', rule='rule', status='below', top='none', worked='E', m=2, codec='#bdbdbd',
      prompt='>', menu_ctx=3,
      notes='Monochrome: the accent is plain bright grey, so the only colours are blue for you and green/red for '
            'diffs and runs. No top line; the quietest variant. Paint: a barely-there grey user band, diff tints '
            'and the selected menu row.'),
    V(id='r2-08', title='Periwinkle',
      A='#9aa5ff', U='#4fd6be', band='#1b1e26', sel='#1e2033', box='round', rule='border', status='border',
      top='crumb', worked='C', m=1, codec='#c2c8ff', hints=True, logo=True, head='rule', live='rail',
      notes='Everything about input lives in one rounded box: the status rule in its top border, the statusline '
            'in its bottom border, and key hints under it. A periwinkle accent with a teal user colour. Paint: '
            'faint user band, diff tints and the selected menu row.'),
    V(id='r2-09', title='Sand',
      A='#d7ba7d', U='#82aaff', band='#221f1a', sel='#25221b', box='half', rule='rule', status='below',
      top='slots', worked='B', m=2, codec='#e6d3a8', bullet='·', recent_rule=True, src='bracket', airy=True,
      notes='A muted sand accent with a warm-tinted band. The input is a half-frame between two rules, with a ruled '
            'status rule above it and a counters-style Worked line. Paint: faint user band, diff tints and the '
            'selected menu row.'),
    V(id='r2-10', title='Ember 2',
      A='#ff8f40', U='#82aaff', band='#23262e', sel='#2a2119', box='square', rule='rule', status='below',
      top='name', worked='A', m=1, codec='#ffb27a', logo=True, recent_rule=True, head='accent',
      notes='Iteration 01\'s own palette (ember orange, #82aaff user), refined: a logo on the start screen, a '
            'dot-leader recent list, iteration 01\'s Worked line and a ruled status rule. Paint: user band, diff '
            'tints and the selected menu row.'),
]


def main():
    dump = '--dump' in sys.argv
    for v in CONFIGS:
        start, chat = start_screen(v), chat_screen(v)
        for scr in (start, chat):
            check(scr)
            if dump:
                print(f'===== {scr.name}')
                print(text_dump(scr))
        d = OUT / v.id
        d.mkdir(parents=True, exist_ok=True)
        (d / 'index.html').write_text(PAGE.format(id=v.id, a=render(start), b=render(chat)), encoding='utf-8')
        (d / 'meta.json').write_text(json.dumps({'title': v.title, 'direction': 'Round 2: iteration 01 chat, made better',
                                                 'notes': v.notes}, ensure_ascii=False, indent=2) + '\n',
                                     encoding='utf-8')
    for w in WARN:
        print('WARN', w)
    print(f'wrote {len(CONFIGS)} variants, {len(WARN)} warnings')
    return 1 if WARN else 0


if __name__ == '__main__':
    sys.exit(main())
