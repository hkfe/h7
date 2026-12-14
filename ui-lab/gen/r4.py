"""Generator for round 4 (`r4`) of the H7 UI lab.

Two questions, both built on r3-01 "Forge":

A. r4-a1 .. r4-a5: how to show what the model does. Every variant replays the
   same rich session (visible and redacted thinking, a todo plan ticked off,
   grep, multi-file read, edits with diffs, a new file, a failing run, a fix
   and a passing re-run, a background subagent, a web fetch, an MCP call behind
   a permission prompt, a long truncated output, the final Markdown answer)
   with a different activity display, then opens and closes a few things in
   browse mode.
B. r4-s1 .. r4-s4: four screensavers, each a looping 120x40 page.

The user band is now ember/orange. Every colour lives in PAL below, so a
theme plugin could swap them later.

Same machinery as r3: Python draws and validates every 120x40 frame, rows are
interned, and r3's inline player redraws the <pre>.

Run:  python gen/r4.py            (writes variants/r4-a1..a5, r4-s1..s4)
      python gen/r4.py --dump     (also prints sample frames)
"""
import json
import math
import pathlib
import sys

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import r3  # noqa: E402
from r2 import W, H, S, DEF, SKIP, P, Scr, border_row, FOLDER  # noqa: E402
from r3 import (bitmap, halfblock, braille, BR, F6, mix, grad, hsh, slen, Book, PAGE, JS, check,  # noqa: E402
                text_of, WARN)

ROOT = pathlib.Path(__file__).resolve().parent.parent
OUT = ROOT / 'variants'

# ======================================================================
# Palette: the one place colours live (a theme plugin would replace this)
# ======================================================================

PAL = dict(
    bg='#0c0c0c', fg='#cccccc',
    t0='#ececec', t0b='#f2f2f2', t1='#cccccc', t2='#8c8c8c', t3='#5f5f5f', t4='#363636',
    hair='#262626', faint='#1f1f1f', cursor='#d0d0d0',
    accent='#ff8f40', accent_dim='#a8602e', accent_deep='#5a3018',
    # your message: a faint warm band, an ember marker, bright bold text
    user_bg='#2a1d13', user_mark='#ff8f40', user_fg='#fff4ea',
    # the model's text
    assistant='#d2ccc6', strong='#f6f2ee', code='#ffb27a', heading='#ff9a52', code_kw='#ff8f40',
    code_str='#c9c48a', lnum='#4a4440',
    # activity kinds (warm family; no blue)
    look='#e2bf8a',          # read and search: sand
    edit='#ff8f40',          # edit: the accent
    create='#ffc48a',        # new file: pale ember
    run='#a3cf8a',           # run: sage
    fail='#ef7a68',          # failure: warm red
    web='#8fc1b6',           # web fetch: muted teal, the one cool note
    mcp='#d6a7d0',           # MCP tools: rose
    agent='#e7a87c',         # subagents: apricot
    think='#9d8f84',         # thinking: warm grey
    think_txt='#857a72',
    plan='#ff8f40',
    ok='#a3cf8a', err='#ef7a68', err_dim='#b0645a',
    add_fg='#a3cf8a', del_fg='#ef7a68', add_bg='#15200f', del_bg='#2a1512', diff_txt='#d6d0ca',
    sel_bg='#2e2016',
    meter_on='#ff8f40', meter_off='#2e2a27',
)


def K(key, b=False, i=False, u=False, bg=None):
    return S(PAL[key], b=b, i=i, u=u, bg=PAL[bg] if bg else None)


T0, T0B, T1, T2, T3, T4 = K('t0'), K('t0b', b=True), K('t1'), K('t2'), K('t3'), K('t4')
HAIR, FAINT = K('hair'), K('faint')
ACC, ACCB, ACCD = K('accent'), K('accent', b=True), K('accent_dim')
OK, ERR, ERRD = K('ok'), K('err'), K('err_dim')
TH, THI = K('think'), K('think_txt', i=True)
AST, STRONG, CODE, HEAD = K('assistant'), K('strong', b=True), K('code'), K('heading', b=True)
SPIN = '⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏'
SLOW = 1.45          # replay pacing for holds in the chat
KCOL = dict(read='look', search='look', edit='edit', create='create', run='run', web='web', mcp='mcp',
            task='agent', think='think', todo='plan')


def kst(kind, **kw):
    return K(KCOL[kind], **kw)


def spin(t):
    return SPIN[(t // 80) % 10]


def dur(ms):
    s = ms / 1000
    if s < 10:
        return f'{s:.1f}s'
    if s < 60:
        return f'{int(s)}s'
    return f'{int(s) // 60}:{int(s) % 60:02d}'


def clock(ms):
    s = int(ms // 1000)
    return f'{s // 60}:{s % 60:02d}'


# ======================================================================
# Session content
# ======================================================================

PROMPT = 'add a --shout flag to greet, with tests and docs'
TITLE = 'add a --shout flag'
THINK1 = ['The user wants a --shout flag on greet. First find where argv is',
          'parsed, then add the flag, a test file and a README note. Four',
          'steps; the docs can go to a helper agent while I wrap up.']
THINK3 = ["The test wants 'STRASSE'. shout_text() upper-cases with an ASCII",
          'table, so the sharp s survives. str.upper() should map it to SS.']
TODO = ['find where args are parsed', 'add --shout to cli and greet', 'test it', 'document it']
TODO_SHORT = ['find', 'add', 'test', 'docs']
SAY1 = "I'll find where the arguments are parsed first."
SAY2 = 'One test fails on the German sharp s. Checking str.upper.'
SAY3 = 'Tests pass. A helper agent takes the docs while I file a follow-up.'


def diff_rows(rows):
    out = []
    for num, sg, txt in rows:
        bg = 'del_bg' if sg == '-' else 'add_bg'
        out.append(([(str(num).rjust(3), K('lnum', bg=bg)), (' ', K('t1', bg=bg)),
                     (sg, K('del_fg' if sg == '-' else 'add_fg', bg=bg)), ('  ', K('t1', bg=bg)),
                     (txt, K('diff_txt', bg=bg))], PAL[bg]))
    return out


DIFF_CLI = diff_rows([(14, '+', "    parser.add_argument('--shout', action='store_true',"),
                      (15, '+', "                        help='greet in capitals')"),
                      (22, '-', '    print(greet(args.name))'),
                      (24, '+', '    print(greet(args.name, shout=args.shout))')])
DIFF_GREET = diff_rows([(6, '-', 'def greet(name):'),
                        (6, '+', 'def greet(name, shout=False):'),
                        (7, '+', "    text = f'hello, {name}'"),
                        (8, '+', '    return shout_text(text) if shout else text')])
DIFF_FIX = diff_rows([(15, '-', '    return text.translate(ASCII_UPPER)'),
                      (15, '+', '    return text.upper()')])


def hit(path, ln, pre, word, post):
    return ([(path, T2), (':', T4), (str(ln).ljust(22 - len(path)), T3), ('  ', T1), (pre, T2), (word, K('look', b=True)), (post, T2)], None)


SEARCH_HITS = [hit('src/cli.py', 9, '    args = parser.parse_args(sys.', 'argv', '[1:])'),
               hit('src/cli.py', 31, '    sys.exit(main(sys.', 'argv', '))'),
               hit('src/greet.py', 4, '# name comes from ', 'argv', ' via cli.py'),
               hit('tests/test_greet.py', 12, "    monkeypatch.setattr(sys, '", 'argv', "', ['greet'])"),
               ([('+3 more hits', T3)], None)]
READ_FILES = [('src/cli.py', 48), ('src/greet.py', 31), ('tests/test_greet.py', 62)]
CREATE_HEAD = [([('  1  ', K('lnum')), ('from greet import greet', T2)], None),
               ([('  2  ', K('lnum'))], None),
               ([('  3  ', K('lnum')), ('def test_shout():', T2)], None),
               ([('  4  ', K('lnum')), ("    assert greet('Ada', shout=True) == 'HELLO, ADA'", T2)], None),
               ([('+20 lines', T3)], None)]
RUN1 = [('collected 14 items', T3), ('tests/test_greet.py ...........', T3), ('tests/test_shout.py ..F', T3),
        ('FAILED tests/test_shout.py::test_shout_unicode', ERR),
        ("  AssertionError: 'HELLO, STRA\\xdfE' != 'HELLO, STRASSE'", ERR),
        ('1 failed, 13 passed in 0.41s', ERR)]
RUN1_ERR = RUN1[3:5]
RUN2 = [('collected 14 items', T3), ('tests/test_greet.py ...........', T3), ('tests/test_shout.py ...', T3),
        ('14 passed in 0.38s', OK)]
GITDIFF = [('diff --git a/src/cli.py b/src/cli.py', T2), ('@@ -11,7 +11,9 @@ def build_parser():', ACCD),
           ("+    parser.add_argument('--shout', action='store_true',", K('add_fg')),
           ("+                        help='greet in capitals')", K('add_fg')),
           ('-    print(greet(args.name))', K('del_fg')),
           ('+    print(greet(args.name, shout=args.shout))', K('add_fg')),
           ('diff --git a/src/greet.py b/src/greet.py', T2), ('@@ -3,9 +3,13 @@', ACCD),
           ('-def greet(name):', K('del_fg')), ('+def greet(name, shout=False):', K('add_fg')),
           ("+    text = f'hello, {name}'", K('add_fg')), ('diff --git a/tests/test_shout.py b/tests/test_shout.py', T2),
           ('new file mode 100644', T3), ('@@ -0,0 +1,24 @@', ACCD), ('+from greet import greet', K('add_fg'))]
GITDIFF_TOTAL = 48
WEB_DETAIL = [([('GET ', T3), ('https://docs.python.org/3/library/stdtypes.html', T2), ('  200 · 212 KB', T3)], None),
              ([('"str.upper(): Return a copy of the string with all the cased', THI)], None),
              ([(' characters converted to uppercase." ', THI), ("'\\xdf'.upper() == 'SS'", CODE)], None)]
MCP_DETAIL = [([('repo   ', T3), ('acme/greet', T1)], None),
              ([('title  ', T3), ('--shout: handle non-latin scripts', T1)], None),
              ([('→ ', ACCD), ('issue #142 created', T2)], None)]


def rich(col, segs):
    return (col, [(ch, st) for t, st in segs for ch in t])


def mdl(text, base=AST):
    return r3.md(text, base, STRONG, CODE)


def answer_lines():
    L = [rich(0, [('•', ACC), (' ', DEF)] + mdl('Added a **--shout** flag to greet. It upper-cases the whole')),
         rich(2, mdl('greeting, and now handles the German sharp s.')), None,
         rich(2, [('What changed', HEAD)])]
    for b in ['`src/cli.py`: a new `--shout` option (store_true)',
              '`src/greet.py`: `shout_text()` now uses `str.upper()`',
              '`tests/test_shout.py`: 3 new tests, **14 passing**',
              'README and CHANGELOG, written by the docs agent']:
        L.append(rich(2, [('•', T3), (' ', DEF)] + mdl(b)))
    L.append(None)
    for i, (txt, st) in enumerate([('$ python -m greet Ada --shout', T2), ('HELLO, ADA', K('code_str'))]):
        L.append(rich(2, [(str(i + 1).rjust(2), K('lnum')), ('  ', DEF), (txt, st)]))
    L.append(None)
    L.append(rich(2, mdl('Filed **#142** to follow up on non-latin scripts.')))
    return L


def say_lines(text):
    return [rich(0, [('•', ACC), (' ', DEF)] + mdl(text))]


def think_lines(lines):
    return [rich(0, [(ln, THI)]) for ln in lines]


def reveal(lines, n):
    """Lines of (col, cells) cut to n characters; a blank line counts 1."""
    out = []
    left = 10 ** 9 if n is None else n
    for ln in lines:
        if left <= 0:
            break
        if ln is None:
            out.append(None)
            left -= 1
            continue
        col, cs = ln
        out.append((col, cs[:left]))
        left -= len(cs)
    return out


def word_stops(lines):
    return r3.word_stops([l if l is None else l for l in lines])


def cells_segs(cs):
    return [(ch, st) for ch, st in cs]


# ======================================================================
# Lines and views
# ======================================================================

SEL = PAL['sel_bg']


class Ln:
    __slots__ = ('c', 'segs', 'right', 'bg', 'bg0', 'key', 'sel', 'band')

    def __init__(self, c, segs, right=None, bg=None, bg0=None, key=None, sel=False, band=False):
        self.c, self.segs, self.right, self.bg, self.bg0 = c, segs, right, bg, bg0
        self.key, self.sel, self.band = key, sel, band


def put_clip(s, r, c, segs, cmax):
    for t, st in segs:
        for ch in t:
            if c >= cmax:
                return c
            if c == cmax - 1 and st is not SKIP and ch != ' ':
                # last cell: only draw if nothing else follows
                rest = sum(len(tt) for tt, _ in segs)
                _ = rest
            if st is not SKIP and 0 <= c < W:
                s.put(r, c, ch, st)
            c += 1
    return c


def seg_clip(segs, n):
    """Cut segs to n cells, ending with … when cut."""
    if slen(segs) <= n:
        return segs
    out, left = [], n - 1
    for t, st in segs:
        if left <= 0:
            break
        out.append((t[:left], st))
        left -= len(t[:left])
    last = out[-1][1] if out else T3
    out.append(('…', last if last is not SKIP else T3))
    return out


def draw_ln(s, r, ln, x0, x1):
    if ln is None:
        return
    if ln.sel:
        s.tint(r, x0, x1, SEL)
    if ln.bg:
        s.tint(r, max(x0, ln.bg0 if ln.bg0 is not None else x0), x1, ln.bg)
    rc = x1
    if ln.right:
        rc = x1 - 1 - slen(ln.right)
        s.segs(r, rc, ln.right)
    room = (rc - 2 if ln.right else x1 - 1) - ln.c
    put_clip(s, r, ln.c, seg_clip(ln.segs, max(0, room)), x1)
    if ln.sel:
        s.put(r, x0, '›', ACCB)


def view(s, lines, top, bot, x0=0, x1=W, anchor=None):
    n = bot - top
    if anchor is not None:
        idx = next((i for i, l in enumerate(lines) if l is not None and l.key == anchor), None)
    else:
        idx = None
    if idx is None:
        start = max(0, len(lines) - n)
    else:
        start = max(0, min(idx - n // 3, len(lines) - n))
    for i, ln in enumerate(lines[start:start + n]):
        draw_ln(s, top + i, ln, x0, x1)
    return start


def user_ln(text, x1=W):
    return Ln(1, [('▌', K('user_mark', bg='user_bg')), (' ', K('user_fg', bg='user_bg')),
                  (text, K('user_fg', b=True, bg='user_bg'))], bg=PAL['user_bg'], bg0=0, band=True)


def user_lines(text, x0=0, x1=W):
    ln = user_ln(text)
    return [ln]


def draw_user(s, r, ln, x0, x1):
    pass


def text_lns(lines, base, key=None):
    out = []
    for ln in lines:
        if ln is None:
            out.append(None)
        else:
            col, cs = ln
            out.append(Ln(base + col, cells_segs(cs), key=key))
    return out


def detail_lns(rows, col, key=None, bg_from=None):
    out = []
    for segs, bg in rows:
        out.append(Ln(col, segs, bg=bg, bg0=col if bg_from is None else bg_from, key=key))
    return out


def live_rows(it, n=3):
    return [([(txt, st)], None) for txt, st in it['live'][-n:]]


def dot(it, t):
    if it['state'] == 'run':
        return (spin(t), kst(it['kind']))
    if it['state'] == 'ask':
        return ('◆', ACCB)
    if it['state'] == 'fail':
        return ('×', ERR)
    return ('●', kst(it['kind']))


def unfixed(it):
    return it['state'] == 'fail' and not it.get('fixed')


def res_segs(it, t):
    if it['state'] == 'run':
        return [(dur(t - it['t0']), T2)]
    if it['state'] == 'ask':
        return [('waiting for you', ACC)]
    return list(it['res'])


def item_detail(it, t):
    """The rows shown when an item is open."""
    k = it['kind']
    if k == 'think':
        return [(cells_segs(cs), None) for _, cs in reveal(it['lines'], it['n'])] if not it.get('redacted') else []
    if k == 'todo':
        return plan_rows(it['todo'])
    if it['state'] == 'run' and it['live']:
        return live_rows(it)
    if it['state'] in ('run', 'ask'):
        return []
    if k == 'run' and it['state'] == 'fail':
        return [([(txt, st)], None) for txt, st in (RUN1_ERR if not it.get('fixed') else RUN1[-3:])]
    return list(it.get('detail', []))


def plan_rows(todo, short=False):
    out = []
    for i, (txt, stt) in enumerate(todo):
        g = {'done': ('✓', OK), 'doing': ('◆', ACCB), 'todo': ('○', T3)}[stt]
        tst = {'done': T2, 'doing': T0, 'todo': T3}[stt]
        out.append(([g, (' ', T1), (txt, tst)], None))
    return out


def plan_count(todo):
    return sum(1 for _, s_ in todo if s_ == 'done')


# ======================================================================
# Chrome: top line, permission card, rule, input, status line
# ======================================================================

def top_line(s, st):
    s.put(0, 1, 'h7', ACCB)
    s.put(0, 3, '.dev', ACCD)
    s.put(0, 9, st['title'], T2 if st['mode'] == 'chat' else T3)
    s.rsegs(0, W - 2, [('main', T2), (' ·', T4), (' ' + st['git'], T3)])


def meter(pct, n=10):
    on = round(pct / 100 * n * 3)    # thirds of a cell, drawn as full cells below 1/3
    full = min(n, max(1 if pct else 0, round(pct / 100 * n)))
    _ = on
    return [('─' * full, K('meter_on')), ('─' * (n - full), K('meter_off'))]


def perm_card(s, st, t, bb):
    p = st['perm']
    top = bb - 6
    bd = ACCD
    border_row(s, top, 0, W - 1, 'top', 'square', bd, [('allow this tool?', ACCB)], [('mcp', T3), (' · ', T4),
                                                                                    ('github', T2)])
    border_row(s, bb, 0, W - 1, 'bottom', 'square', bd, None,
               [('←→', T2), (' choose   ', T3), ('enter', T2), (' confirm', T3)])
    for r in range(top + 1, bb):
        s.put(r, 0, '│', bd)
        s.put(r, W - 1, '│', bd)
    s.segs(top + 1, 2, [('●', kst('mcp')), (' ', T1), ('github · create_issue', T0B),
                        ('   open an issue on GitHub', T3)])
    s.segs(top + 2, 4, [('repo   ', T3), ('acme/greet', T1)])
    s.segs(top + 3, 4, [('title  ', T3), ('--shout: handle non-latin scripts', T1)])
    s.segs(top + 4, 4, [('body   ', T3), ('Follow-up from the --shout change: test Greek, Turkish dotless i …', T2)])
    c = 4
    for i, opt in enumerate(['yes', 'yes, always allow github · create_issue', 'no, tell h7 what to do']):
        sel = i == p['sel']
        if sel:
            w = len(opt) + 4
            s.tint(top + 5, c - 1, c - 1 + w, SEL if not p.get('chosen') else PAL['accent_deep'])
            s.segs(top + 5, c, [('›', ACCB), (' ', T1), (opt, ACCB)])
        else:
            s.segs(top + 5, c, [(' ', T1), (' ', T1), (opt, T2)])
        c += len(opt) + 7
    return top


def bottom(s, st, t, home=False):
    s.segs(H - 1, 2, [('default', ACCB), ('   ', T4), (FOLDER, T2)])
    ctx = st['ctx']
    s.rsegs(H - 1, W - 2, [('opus 5.5', T2), ('   ', T4)] + meter(ctx) + [(f' {ctx}% context', T2), ('   ', T4),
                                                                         (f"${st['cost']:.2f}", T2)])
    if st.get('perm'):
        r = perm_card(s, st, t, H - 2) - 1
    else:
        b0 = H - 4
        border_row(s, b0, 0, W - 1, 'top', 'square', T4)
        border_row(s, b0 + 2, 0, W - 1, 'bottom', 'square', T4)
        s.put(b0 + 1, 0, '│', T4)
        s.put(b0 + 1, W - 1, '│', T4)
        s.put(b0 + 1, 2, '❯', ACC)
        c = s.put(b0 + 1, 4, st['input'], T0)
        if t < st.get('solid_until', 0) or (t // 530) % 2 == 0:
            s.put(b0 + 1, c, '█', K('cursor'))
        if home and not st['input']:
            s.put(b0 + 1, 6, 'ask h7 to change, explain or run something', T3)
        r = b0 - 1
    rule(s, st, t, r)
    return r


def rule(s, st, t, r):
    m = 1
    right = []
    if st['todo']:
        right += [('plan ', T3), (f"{plan_count(st['todo'])}/{len(st['todo'])}", T2)]
    ag = st.get('agent')
    if ag and ag['state'] == 'run':
        right += [('   ', T4), ('◆', kst('task')), (' 1 agent in background', T2)]
    if st.get('browse'):
        left = [('browse', ACCB), ('   ', T4), ('↑↓', T2), (' move   ', T3), ('enter', T2), (' open/close   ', T3),
                ('esc', T2), (' back', T3)]
        c = s.segs(r, m, left)
        rc = s.rsegs(r, W - 1 - m, right) if right else W - 1 - m
        s.hl(r, c + 2, rc - 2, '─', T4)
    elif st.get('perm'):
        left = [('◆', ACCB), (' waiting for you', T1), (' · ', T4), (clock(t - st['turn_t0']), T2)]
        c = s.segs(r, m, left)
        rc = s.rsegs(r, W - 1 - m, right) if right else W - 1 - m
        s.hl(r, c + 2, rc - 2, '─', T4)
    elif st.get('rule'):
        label = st['rule']
        left = [(spin(t), ACC), (' ', T1), (label[0], T1)] + ([(' ' + label[1], T0)] if len(label) > 1 else []) + \
            [(' · ', T4), (clock(t - st['turn_t0']), T2)]
        c = s.segs(r, m, left)
        rc = s.rsegs(r, W - 1 - m, right + [('   ', T4), ('esc', T2), (' to interrupt', T3)])
        s.hl(r, c + 2, rc - 2, '─', T4)
    elif st.get('flash'):
        c = s.segs(r, m, st['flash'])
        s.hl(r, c + 2, W - m, '─', FAINT)
    else:
        s.hl(r, m, W - m, '─', FAINT)


# ======================================================================
# The session script (shared by all five activity variants)
# ======================================================================

def state():
    return dict(mode='home', input='', log=[], rule=None, ctx=0, cost=0.0, title='new chat', git='clean',
                solid_until=0, todo=[], perm=None, agent=None, browse=False, focus=None, open=set(), step=0,
                sched=[], turn_t0=0, flash=None, lane_focus=None)


class TL:
    def __init__(self, v, st, name):
        self.v, self.st, self.name = v, st, name
        self.t = 0
        self.frames = []

    def snap(self, dur_):
        st = self.st
        while st['sched'] and st['sched'][0][0] <= self.t:
            st['sched'].pop(0)[1]()
        scr = Scr(f'{self.name} t={self.t}')
        if st['mode'] == 'home':
            r3.home_forge(scr, self.t % r3.LOOP)
            bottom(scr, st, self.t, True)
        else:
            top_line(scr, st)
            rb = bottom(scr, st, self.t)
            self.v['render'](scr, st, self.t, 2, rb)
        check(scr)
        if self.frames and self.frames[-1][0] == scr.c:
            self.frames[-1][1] += dur_
        else:
            self.frames.append([scr.c, dur_])
        self.t += dur_

    def hold(self, ms, step=100):
        if self.st['mode'] == 'chat':
            ms = int(ms * SLOW)
        while ms > 0:
            d = min(step, ms)
            self.snap(d)
            ms -= d

    def type(self, text, seed):
        for i, ch in enumerate(text):
            self.st['input'] += ch
            d = 50 + int(hsh(seed, i) * 60) + (60 if ch == ' ' else 0)
            self.st['solid_until'] = self.t + d + 500
            self.snap(d)


def session(v):
    st = state()
    tl = TL(v, st, v['id'])
    log = st['log']

    def stream(e, seed, base=60):
        stops = word_stops(e['lines'])
        i = 0
        while i < len(stops):
            i += 1 + int(hsh(seed, i) * 2.2)
            e['n'] = stops[min(i, len(stops)) - 1]
            tl.snap(base + int(hsh(seed, i, 7) * 50))
        e['n'] = None

    def item(id_, kind, verb, arg, **kw):
        it = dict(k='item', id=id_, kind=kind, verb=verb, arg=arg, state='run', t0=tl.t, t1=None, res=[],
                  live=[], detail=[], step=st['step'])
        it.update(kw)
        log.append(it)
        return it

    def done(it, state_='done'):
        it['state'] = state_
        it['t1'] = tl.t

    def tick(i):
        st['todo'][i][1] = 'done'
        if i + 1 < len(st['todo']):
            st['todo'][i + 1][1] = 'doing'
        st['step'] = i + 2
        log.append(dict(k='tick', i=i, t0=tl.t, id=f'tick{i}'))

    def cost(ctx, c):
        st['ctx'], st['cost'] = ctx, c

    # ---- home, then the message
    tl.hold(1800)
    tl.type(PROMPT, 3)
    tl.hold(420, 70)
    st.update(mode='chat', input='', title=TITLE, turn_t0=tl.t)
    log.append(dict(k='user', text=PROMPT))
    st['rule'] = ('thinking',)
    tl.hold(700)
    # visible thinking
    th1 = item('th1', 'think', 'Thinking', '', lines=think_lines(THINK1), n=0,
               narr=[('thought for ', THI)], short='thought')
    stream(th1, 21, 70)
    tl.hold(300)
    done(th1)
    th1['res'] = [(dur(th1['t1'] - th1['t0']), T3)]
    cost(2, 0.02)
    # the plan
    st['rule'] = ('planning',)
    st['todo'] = [[x, 'todo'] for x in TODO]
    pl = item('plan', 'todo', 'Plan', '4 steps', todo=st['todo'])
    tl.hold(700)
    st['todo'][0][1] = 'doing'
    st['step'] = 1
    done(pl)
    pl['res'] = [('4 steps', T3)]
    say1 = dict(k='say', lines=say_lines(SAY1), n=0)
    log.append(say1)
    st['rule'] = ('writing',)
    stream(say1, 22)
    # search
    st['rule'] = ('searching', '"argv"')
    sr = item('search', 'search', 'Search', '"argv"', detail=SEARCH_HITS)
    tl.hold(900)
    done(sr)
    sr['res'] = [('7 hits', T2), (' in ', T3), ('3 files', T2)]
    cost(4, 0.04)
    # read three files
    rd = item('read', 'read', 'Read', 'src/cli.py')
    for i, (f, n) in enumerate(READ_FILES):
        st['rule'] = ('reading', f)
        rd['arg'] = ', '.join(x for x, _ in READ_FILES[:i + 1])
        rd['live'].append((f'{f}  {n} lines', T3))
        tl.hold(520)
    rd['detail'] = [([(f.ljust(22), T2), (f'{n} lines', T3)], None) for f, n in READ_FILES]
    done(rd)
    rd['res'] = [('3 files', T2), (' · ', T4), ('141 lines', T3)]
    cost(7, 0.07)
    tick(0)
    tl.hold(300)
    # redacted thinking
    st['rule'] = ('thinking',)
    th2 = item('th2', 'think', 'Thinking', '', lines=[], n=0, redacted=True)
    tl.hold(1700)
    done(th2)
    th2['res'] = [(dur(th2['t1'] - th2['t0']), T3)]
    # edits
    st['rule'] = ('editing', 'src/cli.py')
    e1 = item('ed1', 'edit', 'Edit', 'src/cli.py', detail=DIFF_CLI)
    tl.hold(900)
    done(e1)
    e1['res'] = [('+3', OK), (' ', T1), ('−1', ERR)]
    st['git'] = '1 changed'
    tl.hold(500)
    st['rule'] = ('editing', 'src/greet.py')
    e2 = item('ed2', 'edit', 'Edit', 'src/greet.py', detail=DIFF_GREET)
    tl.hold(900)
    done(e2)
    e2['res'] = [('+5', OK), (' ', T1), ('−1', ERR)]
    st['git'] = '2 changed'
    cost(11, 0.12)
    tick(1)
    tl.hold(400)
    # new file
    st['rule'] = ('writing', 'tests/test_shout.py')
    cr = item('create', 'create', 'Create', 'tests/test_shout.py', detail=CREATE_HEAD)
    tl.hold(1000)
    done(cr)
    cr['res'] = [('new', K('create')), (' · ', T4), ('+24', OK)]
    st['git'] = '3 changed'
    cost(13, 0.15)
    tl.hold(300)
    # failing run
    st['rule'] = ('running', 'pytest -q')
    r1 = item('run1', 'run', 'Run', 'pytest -q')
    for i, ln in enumerate(RUN1):
        r1['live'].append(ln)
        tl.hold([500, 400, 600, 250, 250, 300][i])
    done(r1, 'fail')
    r1['res'] = [('1 failed', ERR), (', 13 passed', T3)]
    r1['detail'] = [([(a, b)], None) for a, b in RUN1]
    st['live_fail'] = True
    tl.hold(600)
    say2 = dict(k='say', lines=say_lines(SAY2), n=0)
    log.append(say2)
    st['rule'] = ('writing',)
    stream(say2, 23)
    # visible thinking about the failure
    st['rule'] = ('thinking',)
    th3 = item('th3', 'think', 'Thinking', '', lines=think_lines(THINK3), n=0)
    stream(th3, 24, 70)
    tl.hold(200)
    done(th3)
    th3['res'] = [(dur(th3['t1'] - th3['t0']), T3)]
    cost(16, 0.19)
    # web fetch
    st['rule'] = ('fetching', 'docs.python.org')
    wf = item('web', 'web', 'Fetch', 'docs.python.org/3/library/stdtypes.html', detail=WEB_DETAIL)
    tl.hold(1400)
    done(wf)
    wf['res'] = [('212 KB', T2), (' · ', T4), ('str.upper', T3)]
    cost(19, 0.22)
    # the fix
    st['rule'] = ('editing', 'src/greet.py')
    e3 = item('ed3', 'edit', 'Edit', 'src/greet.py', detail=DIFF_FIX)
    tl.hold(800)
    done(e3)
    e3['res'] = [('+1', OK), (' ', T1), ('−1', ERR)]
    tl.hold(300)
    st['rule'] = ('running', 'pytest -q')
    r2_ = item('run2', 'run', 'Run', 'pytest -q')
    for i, ln in enumerate(RUN2):
        r2_['live'].append(ln)
        tl.hold([500, 400, 500, 300][i])
    done(r2_)
    r2_['res'] = [('✓', OK), (' 14 passed', T2)]
    r2_['detail'] = [([(a, b)], None) for a, b in RUN2]
    r1['fixed'] = True
    cost(21, 0.25)
    tick(2)
    tl.hold(300)
    say3 = dict(k='say', lines=say_lines(SAY3), n=0)
    log.append(say3)
    st['rule'] = ('writing',)
    stream(say3, 25)
    # background subagent
    ag = item('agent', 'task', 'Task', 'docs-writer', desc='update README and CHANGELOG', kids=[])
    st['agent'] = ag
    T = tl.t
    kids = [('k1', 'read', 'Read', 'README.md', [('88 lines', T3)], 1800),
            ('k2', 'edit', 'Edit', 'README.md', [('+9', OK)], 2600),
            ('k3', 'edit', 'Edit', 'CHANGELOG.md', [('+3', OK)], 1600)]
    at = T + 400
    for kid, kind, verb, arg, res, d in kids:
        def start(kid=kid, kind=kind, verb=verb, arg=arg, at=at):
            ag['kids'].append(dict(k='item', id=kid, kind=kind, verb=verb, arg=arg, state='run', t0=at, t1=None,
                                   res=[], live=[], detail=[], step=st['step']))

        def fin(res=res, at=at + d):
            kd = ag['kids'][-1]
            kd['state'], kd['t1'], kd['res'] = 'done', at, res
        st['sched'] += [(at, start), (at + d, fin)]
        at += d + 150
    ag_end = at
    st['sched'].sort(key=lambda x: x[0])
    tl.hold(800)
    # MCP call behind a permission prompt
    st['rule'] = ('calling', 'github · create_issue')
    mc = item('mcp', 'mcp', 'github', 'create_issue', detail=MCP_DETAIL)
    tl.hold(500)
    mc['state'] = 'ask'
    st['perm'] = dict(sel=0)
    tl.hold(1100)
    st['perm']['sel'] = 1
    tl.hold(500)
    st['perm']['sel'] = 0
    tl.hold(700)
    st['perm']['chosen'] = True
    tl.hold(300)
    st['perm'] = None
    mc['state'] = 'run'
    st['rule'] = ('calling', 'github · create_issue')
    tl.hold(900)
    done(mc)
    mc['res'] = [('#142', T1), (' created', T3)]
    cost(24, 0.30)
    # long output, truncated
    st['rule'] = ('running', 'git diff')
    gd = item('gitdiff', 'run', 'Run', 'git diff')
    for i, ln in enumerate(GITDIFF):
        gd['live'].append(ln)
        tl.hold(140 + int(hsh(9, i) * 120))
    done(gd)
    gd['res'] = [(f'{GITDIFF_TOTAL} lines', T2)]
    gd['detail'] = [([(a, b)], None) for a, b in GITDIFF[:6]] + \
        [([(f'+{GITDIFF_TOTAL - 6} lines', T3), ('  enter to see all', T4)], None)]
    gd['trunc'] = GITDIFF_TOTAL - 6
    cost(27, 0.34)
    # wait for the agent
    st['rule'] = ('waiting for', 'docs-writer')
    while tl.t < ag_end + 200:
        tl.snap(100)
    done(ag)
    ag['res'] = [('3 actions', T2), (' · ', T4), ('+12', OK)]
    ag['detail'] = []
    st['git'] = '5 changed'
    tick(3)
    cost(29, 0.38)
    tl.hold(500)
    # the answer
    st['rule'] = ('writing',)
    ans = dict(k='text', lines=answer_lines(), n=0)
    log.append(ans)
    stream(ans, 26, 55)
    st['rule'] = None
    st['end'] = tl.t
    cost(31, 0.41)
    st['flash'] = [('✓', OK), (' done in ', T3), (clock(tl.t - st['turn_t0']), T2)]
    tl.hold(2200)
    # browse mode: open and close things
    st['browse'] = True
    for op, arg, ms in v['demo']:
        if op == 'focus':
            st['focus'] = arg
        elif op == 'open':
            st['open'].add(arg)
        elif op == 'close':
            st['open'].discard(arg)
        tl.hold(ms)
    st.update(browse=False, focus=None, open=set())
    tl.hold(1800)
    st['end'] = None
    return tl.frames


# ======================================================================
# Helpers shared by renderers
# ======================================================================

def batches(log):
    """Split the log into ('user', e), ('text', e) and ('batch', [entries], folded, key) groups."""
    out, i = [], 0
    while i < len(log):
        e = log[i]
        if e['k'] in ('user', 'say', 'text'):
            out.append((e['k'], e))
            i += 1
            continue
        j = i
        while j < len(log) and log[j]['k'] in ('item', 'tick'):
            j += 1
        folded = j < len(log)
        out.append(('batch', log[i:j], folded, f'w{i}'))
        i = j
    return out


def items_of(entries):
    return [e for e in entries if e['k'] == 'item']


def counts(items):
    c = {}
    for it in items:
        c[it['kind']] = c.get(it['kind'], 0) + 1
    return c


def summary_words(items):
    c = counts(items)
    words = []
    if c.get('think'):
        words.append(f"thought {c['think']}×" if c['think'] > 1 else 'thought')
    if c.get('todo'):
        words.append('planned 4 steps')
    if c.get('search'):
        words.append('searched')
    if c.get('read'):
        words.append('read 3 files')
    if c.get('edit'):
        words.append(f"edited {c['edit']}×" if c['edit'] > 1 else 'edited 1 file')
    if c.get('create'):
        words.append('created 1')
    if c.get('run'):
        words.append(f"ran {c['run']}×")
    if c.get('web'):
        words.append('fetched 1')
    if c.get('task'):
        words.append('1 agent')
    if c.get('mcp'):
        words.append('github 1')
    return words


def summary_right(items, compact=False):
    add = rem = 0
    for it in items:
        if it['kind'] in ('edit', 'create') and it['res']:
            for t, _ in it['res']:
                if t.startswith('+') and t[1:].isdigit():
                    add += int(t[1:])
                if t.startswith('−'):
                    rem += int(t[1:])
    out = []
    if add or rem:
        out += [(f'+{add}', OK), (' ', T1), (f'−{rem}', ERR), ('  ', T1)]
    fails = [it for it in items if it['state'] == 'fail']
    runs = [it for it in items if it['kind'] == 'run' and it['state'] == 'done' and it['id'] == 'run2']
    if fails:
        out += [('× 1 fixed' if compact else '× 1 failed, fixed below', T3), ('  ', T1)]
    if runs:
        out += [('✓', OK), (' 14 passed', T2), ('  ', T1)]
    return out


def is_latest(it, log):
    its = [e for e in log if e['k'] == 'item']
    return its and its[-1] is it


# ======================================================================
# A1 Tree: iteration 01's self-folding tree, refined
# ======================================================================

def tree_item(it, st, t, latest, c0=1, browse_keys=True):
    L = []
    open_ = it['id'] in st['open']
    k = it['kind']
    auto = it['state'] in ('run', 'ask') or unfixed(it) or (latest and not it.get('redacted'))
    is_open = open_ or auto
    if k == 'think':
        if it['state'] == 'run':
            head = [('◇', TH), (' ', T1), ('Thinking', T1)]
            right = [(dur(t - it['t0']), T3)]
        elif it.get('redacted'):
            head = [('◇', TH), (' ', T1), ('Thought for ' + dur(it['t1'] - it['t0']), T3)]
            right = [('redacted', T4)]
            is_open = False
        else:
            head = [('◇', TH), (' ', T1), ('Thought for ' + dur(it['t1'] - it['t0']), T3)]
            right = [('−' if is_open else '▸', T3)]
    elif k == 'task':
        head = [dot(it, t), (' ', T1), ('Task', T0), (' ', T1), (it['arg'], kst('task')), ('  ' + it['desc'], T2)]
        if it['state'] == 'run':
            right = [('background', T3), (' · ', T4), (dur(t - it['t0']), T2)]
        else:
            right = it['res'] + [('  ▸', T3)]
            is_open = open_
    else:
        verb = it['verb']
        head = [dot(it, t), (' ', T1), (verb, T0), (' ', T1), (it['arg'], T1)]
        if k == 'mcp':
            head = [dot(it, t), (' ', T1), ('github', kst('mcp')), (' · ', T3), ('create_issue', T0),
                    ('  --shout: handle non-latin scripts', T3)]
        right = res_segs(it, t)
        if it['state'] not in ('run', 'ask'):
            right = right + [('  −' if is_open else '  ▸', T3)]
    sel = st['browse'] and st['focus'] == it['id']
    L.append(Ln(c0, head, right, key=it['id'], sel=sel))
    if not is_open:
        return L
    if k == 'task':
        for i, kd in enumerate(it['kids']):
            g = '├' if i < len(it['kids']) - 1 or it['state'] == 'run' else '└'
            kh = [(g, T4), (' ', T1), dot(kd, t), (' ', T1), (kd['verb'], T1), (' ', T1), (kd['arg'], T2)]
            L.append(Ln(c0 + 2, kh, res_segs(kd, t) + [('   ', T1)], key=it['id']))
        if it['state'] == 'run':
            L.append(Ln(c0 + 2, [('└', T4), (' ', T1), (spin(t + 300), T3), (' working', T3)], key=it['id']))
        return L
    rows = item_detail(it, t)
    for i, (segs, bg) in enumerate(rows):
        pre = [('└', T4), ('  ', T1)] if i == 0 else [('   ', T1)]
        if k == 'think':
            pre = [('  ', T1)]
        L.append(Ln(c0 + 2, pre + segs, bg=bg, bg0=c0 + 5, key=it['id']))
    return L


def worked_ln(items, key, st, t):
    words = summary_words(items)
    segs = [('●', T2), (' ', T1), ('Worked', T0), ('  ', T1)]
    for i, w in enumerate(words):
        if i:
            segs.append((' · ', T4))
        segs.append((w, T2))
    is_open = key in st['open']
    right = summary_right(items) + [('−' if is_open else '▸', T3)]
    return Ln(1, segs, right, key=key, sel=st['browse'] and st['focus'] == key)


def render_tree(s, st, t, top, bot):
    L = []
    gs = batches(st['log'])
    answered = any(e['k'] == 'text' for e in st['log'])
    for gi, g in enumerate(gs):
        if g[0] == 'user':
            L += [user_ln(g[1]['text']), None]
        elif g[0] in ('say', 'text'):
            L += text_lns(reveal(g[1]['lines'], g[1]['n']), 1) + [None]
        else:
            _, ents, folded, key = g
            its = items_of(ents)
            # refined: a finished batch stays open until the next batch starts (or the answer arrives)
            later = any(x[0] == 'batch' for x in gs[gi + 1:])
            if folded and (later or answered):
                L.append(worked_ln(its, key, st, t))
                if key in st['open']:
                    for it in its:
                        L += tree_item(it, st, t, False, c0=3)
            else:
                for i, it in enumerate(its):
                    L += tree_item(it, st, t, i == len(its) - 1)
            L.append(None)
    view(s, L, top, bot, anchor=st['focus'] if st['browse'] else None)


# ======================================================================
# A2 Gutter: a compact timeline with clock times and durations in gutters
# ======================================================================

G_TIME, G_RAIL, G_LBL, G_ARG = 1, 7, 9, 17
G_DUR = 7        # width of the duration gutter on the right


def g_line(st, t, when, node, label, arg, res, dur_s, key=None, rail='│', dur_st=T3):
    segs = [(node[0], node[1]), (' ', T1), (label.ljust(7), label_st(label)), (' ', T1)] + arg
    right = res + [('  ', T1), (dur_s.rjust(G_DUR - 2), dur_st)]
    ln = Ln(G_RAIL, segs, right, key=key, sel=st['browse'] and st['focus'] == key)
    ln_time = clock(when) if when is not None else ''
    return ln, ln_time


LBL_KIND = dict(think='think', plan='todo', search='search', read='read', edit='edit', create='create', run='run',
                fetch='web', mcp='mcp', agent='task')


def label_st(label):
    k = LBL_KIND.get(label.strip())
    return kst(k) if k else T3


class GLn(Ln):
    __slots__ = ('time', 'rail')


def gl(ln, time='', rail='│'):
    g = GLn(ln.c, ln.segs, ln.right, ln.bg, ln.bg0, ln.key, ln.sel, ln.band)
    g.time, g.rail = time, rail
    return g


def render_gutter(s, st, t, top, bot):
    L = []
    t0 = st['turn_t0']
    log = st['log']
    # which items are open: explicit, running, unfixed failure, latest edit
    its = [e for e in log if e['k'] == 'item']
    latest = its[-1] if its else None
    for e in log:
        k = e['k']
        if k == 'user':
            L += [user_ln(e['text']), None]
            continue
        if k in ('say', 'text'):
            for ln in text_lns(reveal(e['lines'], e['n']), G_LBL):
                L.append(gl(ln, '', '│') if ln else gl(Ln(0, []), '', '│'))
            L.append(gl(Ln(0, []), '', '│'))
            continue
        if k == 'tick':
            i = e['i']
            ln, _ = g_line(st, t, None, ('✓', OK), 'plan', [(f'{i + 1}/4 ', T2), (TODO[i], T3)], [], '',
                           key=e['id'])
            L.append(gl(ln, clock(e['t0'] - t0), '│'))
            continue
        it = e
        kind = it['kind']
        el = (t if it['state'] in ('run', 'ask') else it['t1']) - it['t0']
        ds = dur(el)
        node = dot(it, t)
        if it['state'] == 'done':
            node = ('●', kst(kind))
        is_open = it['id'] in st['open'] or (it is latest and kind in ('edit', 'search', 'create')) or \
            it['state'] in ('run',) and kind in ('run',)
        dst = ERR if it['state'] == 'fail' else (T2 if it['state'] == 'run' else T3)
        if kind == 'think':
            node = ('◇', TH)
            if it.get('redacted'):
                arg = [('redacted', T4)]
            elif it['state'] == 'run' or it['id'] in st['open']:
                arg = []
            else:
                first = ''.join(ch for ch, _ in it['lines'][0][1])
                arg = [(first, THI)]
            ln, tm = g_line(st, t, it['t0'] - t0, node, 'think', arg, [], ds, key=it['id'], dur_st=dst)
            L.append(gl(ln, tm))
            if it['state'] == 'run' or (it['id'] in st['open']):
                for _, cs in reveal(it['lines'], it['n']):
                    L.append(gl(Ln(G_ARG, cells_segs(cs), key=it['id'])))
            continue
        if kind == 'todo':
            arg = [(' '.join(('✓' if s_ == 'done' else '◆' if s_ == 'doing' else '○') for _, s_ in it['todo']), ACC),
                   ('  ', T1), ('4 steps', T2)]
            ln, tm = g_line(st, t, it['t0'] - t0, node, 'plan', arg, [], ds, key=it['id'], dur_st=dst)
            L.append(gl(ln, tm))
            if it['id'] in st['open'] or it is latest:
                for segs, _ in plan_rows(it['todo']):
                    L.append(gl(Ln(G_ARG, segs, key=it['id'])))
            continue
        label = dict(search='search', read='read', edit='edit', create='create', run='run', web='fetch',
                     mcp='mcp', task='agent')[kind]
        if kind == 'mcp':
            arg = [('github · create_issue', T1)]
        elif kind == 'task':
            arg = [(it['arg'], kst('task')), ('  ' + it['desc'], T2)]
        else:
            arg = [(it['arg'], T1)]
        res = res_segs(it, t) if it['state'] != 'run' else []
        if kind == 'task' and it['state'] == 'run':
            res = [('background', T3)]
        ln, tm = g_line(st, t, it['t0'] - t0, node, label, arg, res, ds, key=it['id'], dur_st=dst)
        L.append(gl(ln, tm))
        if kind == 'task':
            for i, kd in enumerate(it['kids']):
                last = i == len(it['kids']) - 1 and it['state'] != 'run'
                kel = dur(((t if kd['state'] == 'run' else kd['t1']) - kd['t0']))
                kl = Ln(G_LBL, [('└─' if last else '├─', kst('task')), dot(kd, t), (' ', T1),
                                (kd['verb'].lower().ljust(6), kst(kd['kind'])), (' ', T1), (kd['arg'], T2)],
                        res_segs(kd, t) if kd['state'] != 'run' else [] + [('  ', T1)] +
                        [(kel.rjust(G_DUR - 2), T3)], key=it['id'])
                if kd['state'] != 'run':
                    kl.right = kd['res'] + [('  ', T1), (kel.rjust(G_DUR - 2), T3)]
                else:
                    kl.right = [(kel.rjust(G_DUR - 2), T2)]
                L.append(gl(kl, clock(kd['t0'] - t0)))
            if it['state'] == 'run':
                L.append(gl(Ln(G_LBL, [('·', kst('task'))], key=it['id'])))
            continue
        if it['state'] == 'run' and it['live']:
            for segs, _ in live_rows(it, 3):
                L.append(gl(Ln(G_ARG, segs, key=it['id'])))
        elif unfixed(it):
            for segs, _ in item_detail(it, t):
                L.append(gl(Ln(G_ARG, segs, key=it['id']), '', '║'))
        elif is_open and it['state'] != 'run':
            for segs, bg in it['detail']:
                L.append(gl(Ln(G_ARG, segs, bg=bg, bg0=G_ARG, key=it['id'])))
    if st.get('end'):
        L.append(gl(Ln(G_LBL, [('done in ', T3), (clock(st['end'] - t0), T2), (' · ', T4), (f"{len(its)} actions", T3),
                               (' · ', T4), ('1 agent', T3)]), clock(st['end'] - t0), '└'))
    # draw: lines, then the gutters
    n = bot - top
    anchor = st['focus'] if st['browse'] else None
    start = view(s, L, top, bot, anchor=anchor)
    for i, ln in enumerate(L[start:start + n]):
        r = top + i
        if ln is None or getattr(ln, 'band', False):
            continue
        rail = getattr(ln, 'rail', '│')
        tm = getattr(ln, 'time', '')
        if s.c[r][G_RAIL][0] == ' ':
            s.put(r, G_RAIL, rail, ERRD if rail == '║' else HAIR)
        if tm:
            s.put(r, G_TIME, tm.rjust(5), T4 if not ln.sel else T3)
    # duration gutter header (a quiet rule at the top of the transcript area)


# ======================================================================
# A3 Steps: activity grouped under the model's own plan
# ======================================================================

def render_steps(s, st, t, top, bot):
    todo = st['todo']
    log = st['log']
    # pinned plan header
    hr = top
    if todo:
        nd = plan_count(todo)
        bw = 24
        fill = round(bw * nd / len(todo))
        cur = next((i for i, (_, s_) in enumerate(todo) if s_ == 'doing'), None)
        segs = [('plan', ACCB), ('   ', T1), ('─' * fill, ACC), ('─' * (bw - fill), K('meter_off')),
                (f'  {nd}/{len(todo)}', T1)]
        if cur is not None:
            segs += [('   ', T1), ('now', T3), ('  ', T1), (f'{cur + 1} ', ACC), (todo[cur][0], T0)]
        elif nd == len(todo):
            segs += [('   ', T1), ('all steps done', OK)]
        s.segs(hr, 1, segs)
        chips = []
        for i, (txt, s_) in enumerate(todo):
            g = {'done': ('✓', OK), 'doing': ('◆', ACC), 'todo': ('○', T4)}[s_]
            chips += [g, (' ' + TODO_SHORT[i], T2 if s_ != 'todo' else T4), ('   ', T1)]
        s.rsegs(hr, W - 2, chips[:-1])
    else:
        s.segs(hr, 1, [('plan', T3), ('   ', T1), ('no plan yet', T4)])
    s.hl(hr + 1, 1, W - 1, '─', HAIR)
    top = hr + 2
    L = []
    for e in log:
        if e['k'] == 'user':
            L += [None, user_ln(e['text']), None]
            break
    steps = {}
    order = []
    for e in log:
        if e['k'] in ('item', 'say'):
            sid = e.get('step', None)
            if e['k'] == 'say':
                sid = e.setdefault('step', st['step'])
            steps.setdefault(sid, []).append(e)
            if sid not in order:
                order.append(sid)
    names = ['planning'] + TODO
    nsteps = 1 + len(TODO) if todo else 1
    for sid in range(nsteps):
        ents = steps.get(sid, [])
        its = [e for e in ents if e['k'] == 'item']
        if sid == 0:
            stt = 'done' if todo and st['step'] > 0 else 'doing'
        else:
            stt = todo[sid - 1][1]
        key = f'step{sid}'
        running = any(i_['state'] in ('run', 'ask') for i_ in its)
        failing = any(unfixed(i_) for i_ in its)
        auto = stt == 'doing' or (sid == 0 and stt == 'doing')
        is_open = key in st['open'] or auto
        if stt == 'done':
            g = ('✓', OK)
        elif stt == 'doing':
            g = (spin(t), ACC) if (running or st.get('rule')) else ('◆', ACC)
        else:
            g = ('○', T4)
        if failing:
            g = ('×', ERR)
        num = '·' if sid == 0 else str(sid)
        tst = {'done': T1, 'doing': T0B, 'todo': T3}[stt]
        head = [g, ('  ', T1), (num, ACC if stt == 'doing' else T3), ('  ', T1), (names[sid], tst)]
        right = []
        if its:
            words = summary_words(its)
            if stt == 'done' and not is_open:
                head += [('    ', T1), (' · '.join(w for w in words if not w.startswith('thought')), T3)]
            span = (max((i_['t1'] or t) for i_ in its) - min(i_['t0'] for i_ in its))
            right = summary_right(its, True) + [(dur(span).rjust(5), T3 if stt == 'done' else T2), ('  ', T1),
                                          ('−' if is_open else '▸', T3)]
        sel = st['browse'] and st['focus'] == key
        L.append(Ln(1, head, right, key=key, sel=sel))
        if is_open and ents:
            body = []
            for e in ents:
                if e['k'] == 'say':
                    body += text_lns(reveal(e['lines'], e['n']), 6, key=key)
                    continue
                it = e
                latest = is_latest(it, log)
                if it['kind'] == 'think':
                    if it.get('redacted'):
                        body.append(Ln(6, [('◇', TH), (' thought for ' +
                                                      dur((it['t1'] or t) - it['t0']), T3)], key=key))
                    elif it['state'] == 'run' or latest:
                        body.append(Ln(6, [('◇', TH), (' thinking', T3)], key=key))
                        body += [Ln(8, cells_segs(cs), key=key) for _, cs in reveal(it['lines'], it['n'])]
                    else:
                        first = ''.join(ch for ch, _ in it['lines'][0][1])
                        body.append(Ln(6, [('◇', TH), (' ', T1), (first, THI)],
                                       [(dur(it['t1'] - it['t0']), T4)], key=key))
                    continue
                if it['kind'] == 'todo':
                    body.append(Ln(6, [dot(it, t), (' ', T1), ('Plan', T0), (' ', T1), ('4 steps, shown above', T3)],
                                   key=key))
                    continue
                arg = [(it['arg'], T1)]
                verb = it['verb']
                if it['kind'] == 'mcp':
                    verb, arg = 'github', [('· create_issue', T1)]
                if it['kind'] == 'task':
                    arg = [(it['arg'], kst('task')), ('  ' + it['desc'], T2)]
                rs = res_segs(it, t)
                if it['kind'] == 'task' and it['state'] == 'run':
                    rs = [('background · ' + dur(t - it['t0']), T3)]
                body.append(Ln(6, [dot(it, t), (' ', T1), (verb, kst(it['kind']) if it['kind'] == 'mcp' else T0),
                                   (' ', T1)] + arg, rs, key=key))
                if it['kind'] == 'task':
                    for kd in it['kids']:
                        body.append(Ln(8, [('│', T4), (' ', T1), dot(kd, t), (' ', T1), (kd['verb'], T1), (' ', T1),
                                           (kd['arg'], T2)], res_segs(kd, t), key=key))
                    continue
                show = it['state'] == 'run' or unfixed(it) or (latest and it['kind'] in ('edit', 'create', 'search')) \
                    or (key in st['open'] and it['kind'] in ('run', 'edit'))
                if show:
                    rows = item_detail(it, t)
                    if key in st['open'] and it['kind'] == 'run' and it['state'] == 'fail':
                        rows = [([(a, b)], None) for a, b in RUN1[3:]]
                    for segs, bg in rows:
                        body.append(Ln(8, [('│', T4), (' ', T1)] + segs, bg=bg, bg0=10, key=key))
            L += body
            L.append(None)
    for e in log:
        if e['k'] == 'text':
            L += [None] + text_lns(reveal(e['lines'], e['n']), 1)
    view(s, L, top, bot, anchor=st['focus'] if st['browse'] else None)


# ======================================================================
# A4 Lane: text stays left, tools run in a lane on the right
# ======================================================================

LX = 72            # divider column
LX0, LX1 = 74, W - 1


def lane_item(it, st, t, latest, focus):
    L = []
    k = it['kind']
    if k == 'think':
        return L
    sel = st['browse'] and focus == it['id']
    if k == 'todo':
        return L
    verb, arg = it['verb'].lower(), [(it['arg'], T1)]
    if k == 'mcp':
        verb, arg = 'github', [('create_issue', T1)]
    if k == 'task':
        arg = [(it['arg'], kst('task'))]
    if k == 'web':
        arg = [('docs.python.org/…/stdtypes', T1)]
    head = [dot(it, t), (' ', T1), (verb.ljust(6), kst(k)), (' ', T1)] + arg
    rs = res_segs(it, t)
    if k == 'read' and it['state'] == 'done':
        head = [dot(it, t), (' ', T1), ('read'.ljust(6), kst(k)), (' ', T1), ('cli.py', T1), (' +2', T3)]
    if k == 'task' and it['state'] == 'run':
        return L
    L.append(Ln(LX0, head, rs, key=it['id'], sel=sel))
    is_open = it['id'] in st['open'] or it['state'] == 'run' or unfixed(it) or \
        (latest and k in ('edit', 'create', 'search'))
    if not is_open:
        return L
    rows = item_detail(it, t)
    if it['id'] in st['open'] and k == 'run' and it['state'] == 'fail':
        rows = [([(a, b)], None) for a, b in RUN1[3:]]
    if it['state'] == 'run':
        rows = live_rows(it, 2)
    for segs, bg in rows[:6]:
        L.append(Ln(LX0 + 2, [('│', T4), (' ', T1)] + segs, bg=bg, bg0=LX0 + 4, key=it['id']))
    return L


def render_lane(s, st, t, top, bot):
    log = st['log']
    # ---------- left: the conversation, thinking, and a chip per tool batch
    L = []
    for g in batches(log):
        if g[0] == 'user':
            L += [user_ln(g[1]['text']), None]
        elif g[0] in ('say', 'text'):
            L += text_lns(reveal(g[1]['lines'], g[1]['n']), 1) + [None]
        else:
            _, ents, folded, key = g
            its = items_of(ents)
            tools = []
            for it in its:
                if it['kind'] == 'think':
                    if tools:
                        L.append(chip(tools, t))
                        tools = []
                    if it.get('redacted'):
                        L.append(Ln(1, [('◇', TH), (' thought for ' + dur((it['t1'] or t) - it['t0']), T3)]))
                    elif it['state'] == 'run':
                        L.append(Ln(1, [('◇', TH), (' thinking', T3)]))
                        L += [Ln(3, cells_segs(cs)) for _, cs in reveal(it['lines'], it['n'])]
                    else:
                        L.append(Ln(1, [('◇', TH), (' thought for ' + dur(it['t1'] - it['t0']), T3),
                                        ('  ▸', T4)]))
                    continue
                tools.append(it)
            if tools:
                L.append(chip(tools, t))
            L.append(None)
    view(s, L, top, bot, 0, LX - 1)
    # ---------- the divider
    for r in range(top - 1, bot):
        s.put(r, LX, '│', HAIR)
    # ---------- right: the lane
    s.segs(top, LX0, [('activity', T3)])
    its = [e for e in log if e['k'] == 'item']
    nrun = sum(1 for i_ in its if i_['state'] in ('run', 'ask'))
    s.rsegs(top, LX1, [(f'{len(its)} actions', T3)] + ([(' · ', T4), (f'{nrun} live', ACC)] if nrun else []))
    r = top + 1
    if st['todo']:
        s.hl(r, LX0, LX1, '─', HAIR)
        r += 1
        for segs, _ in plan_rows(st['todo']):
            s.segs(r, LX0, segs)
            r += 1
    s.hl(r, LX0, LX1, '─', HAIR)
    r += 1
    lane_top = r
    lane_bot = bot
    ag = st.get('agent')
    if ag and ag['state'] == 'run':
        nb = 3 + len(ag['kids'])
        lane_bot = bot - nb
        br = lane_bot
        s.hl(br, LX0, LX1, '─', HAIR)
        s.segs(br + 1, LX0, [(spin(t), kst('task')), (' ', T1), ('docs-writer', kst('task', b=True)),
                             ('  background', T3)])
        s.rsegs(br + 1, LX1, [(dur(t - ag['t0']), T2)])
        s.segs(br + 2, LX0 + 2, [(ag['desc'], T3)])
        for i, kd in enumerate(ag['kids']):
            draw_ln(s, br + 3 + i, Ln(LX0 + 2, [('│', T4), (' ', T1), dot(kd, t), (' ', T1),
                                               (kd['verb'].lower().ljust(5), kst(kd['kind'])), (' ', T1),
                                               (kd['arg'], T2)], res_segs(kd, t)), LX0, LX1 + 1)
    R = []
    for it in its:
        R += lane_item(it, st, t, is_latest(it, log), st['focus'])
    view(s, R, lane_top, lane_bot, LX0 - 1, LX1 + 1, anchor=st['focus'] if st['browse'] else None)


def chip(tools, t):
    running = [i_ for i_ in tools if i_['state'] in ('run', 'ask')]
    if running:
        it = running[-1]
        lead = (spin(t), ACC) if it['state'] == 'run' else ('◆', ACCB)
        segs = [lead, (' ', T1), (it['verb'].lower(), kst(it['kind'])), (' ', T1), (it['arg'], T2),
                ('  →', ACCD)]
        if it['kind'] == 'mcp':
            segs[2:5] = [('github', kst('mcp')), (' · ', T3), ('waiting for you' if it['state'] == 'ask'
                                                              else 'create_issue', T2)]
        return Ln(3, segs)
    words, seen = [], {}
    for it in tools:
        if it['kind'] == 'task':
            w = 'agent docs-writer'
        elif it['kind'] == 'mcp':
            w = 'github issue'
        else:
            v = it['verb'].lower()
            w = {'read': 'read 3 files', 'plan': 'plan 4 steps', 'fetch': 'fetch'}.get(v, v)
        if w in seen:
            seen[w] += 1
        else:
            seen[w] = 1
            words.append(w)
    words = [w + (f' {seen[w]}×' if seen[w] > 1 else '') for w in words]
    segs = [('→', ACCD), (' ', T1)]
    for i, w in enumerate(words):
        if i:
            segs.append((' · ', T4))
        segs.append((w, T3 if not any(unfixed(x) for x in tools) else T3))
    if any(unfixed(x) for x in tools):
        segs += [('  ', T1), ('× 1 failed', ERR)]
    return Ln(3, segs)


# ======================================================================
# A5 Narrator: one quiet sentence per action, details on demand
# ======================================================================

def narr(it, t):
    k, s_ = it['kind'], it['state']
    run = s_ in ('run', 'ask')
    if k == 'think':
        if run:
            return [('thinking', THI)]
        return [('thought for ' + dur(it['t1'] - it['t0']), THI)]
    if k == 'todo':
        return [('Planned ', T2), ('4 steps', T1), (': find the parsing, add the flag, test it, document it', T2)]
    if k == 'search':
        return [('Searching for ', T2), ('"argv"', T1), ('…', T3)] if run else \
            [('Searched for ', T2), ('"argv"', T1), (' · ', T4), ('7 hits in 3 files', T3)]
    if k == 'read':
        if run:
            return [('Reading ', T2), (it['arg'].split(', ')[-1], T1), ('…', T3)]
        return [('Read ', T2), ('cli.py', T1), (', ', T2), ('greet.py', T1), (' and ', T2), ('test_greet.py', T1),
                (' · ', T4), ('141 lines', T3)]
    if k == 'edit':
        f = it['arg'].split('/')[-1]
        if run:
            return [('Editing ', T2), (f, T1), ('…', T3)]
        return [('Edited ', T2), (f, T1), ('  ', T1)] + it['res']
    if k == 'create':
        return [('Writing ', T2), ('tests/test_shout.py', T1), ('…', T3)] if run else \
            [('Created ', T2), ('tests/test_shout.py', T1), ('  ', T1), ('+24', OK)]
    if k == 'run':
        cmd = it['arg']
        if run:
            return [('Running ', T2), (cmd, T1), ('…', T3)]
        if s_ == 'fail':
            return [('Ran ', T2), (cmd, T1), (' · ', T4), ('1 failed', ERR), (', 13 passed', T3)]
        if it['id'] == 'gitdiff':
            return [('Ran ', T2), (cmd, T1), (' · ', T4), (f'{GITDIFF_TOTAL} lines', T3)]
        return [('Ran ', T2), (cmd, T1), (' · ', T4), ('14 passed', OK)]
    if k == 'web':
        return [('Fetching ', T2), ('docs.python.org', T1), ('…', T3)] if run else \
            [('Read the ', T2), ('str.upper', T1), (' docs on ', T2), ('docs.python.org', T1), (' · ', T4),
             ('212 KB', T3)]
    if k == 'mcp':
        if s_ == 'ask':
            return [('Wants to open a GitHub issue', T1), (' · ', T4), ('waiting for you', ACC)]
        return [('Opening a GitHub issue…', T2)] if run else \
            [('Opened GitHub issue ', T2), ('#142', T1), (' · ', T4), ('github · create_issue', T3)]
    if k == 'task':
        return [('Sent ', T2), ('docs-writer', kst('task')), (' to update the README and changelog', T2)] if run else \
            [('docs-writer', kst('task')), (' updated the README and changelog', T2), (' · ', T4), ('+12', OK)]
    return [(it['verb'], T2)]


def render_narr(s, st, t, top, bot):
    L = []
    log = st['log']
    for e in log:
        k = e['k']
        if k == 'user':
            L += [user_ln(e['text']), None]
            continue
        if k in ('say', 'text'):
            if L and L[-1] is not None:
                L.append(None)
            L += text_lns(reveal(e['lines'], e['n']), 1) + [None]
            continue
        if k == 'tick':
            i = e['i']
            L.append(Ln(3, [('✓', OK), (' ', T1), (f'step {i + 1} of 4', T3), (' · ', T4), (TODO[i], T3)],
                        key=e['id'], sel=st['browse'] and st['focus'] == e['id']))
            continue
        it = e
        kind = it['kind']
        if it['state'] in ('run',):
            g = (spin(t), kst(kind))
        elif it['state'] == 'ask':
            g = ('◆', ACCB)
        elif it['state'] == 'fail':
            g = ('×', ERR)
        else:
            g = ('·', kst(kind) if kind != 'think' else T4)
        is_open = it['id'] in st['open']
        right = None
        if st['browse'] and st['focus'] == it['id']:
            right = [('enter', T2), (' close' if is_open else ' details', T3)]
        elif it['state'] == 'run':
            right = [(dur(t - it['t0']), T3)]
        if kind == 'task' and it['state'] == 'run':
            right = [('background', T3), (' · ', T4), (dur(t - it['t0']), T3)]
        L.append(Ln(1, [g, (' ', T1)] + narr(it, t), right, key=it['id'], sel=st['browse'] and st['focus'] == it['id']))
        sub = []
        if kind == 'think' and it['state'] == 'run' and not it.get('redacted'):
            sub = [(cells_segs(cs), None) for _, cs in reveal(it['lines'], it['n'])]
        elif kind == 'task' and it['state'] == 'run' and it['kids']:
            kd = it['kids'][-1]
            sub = [([dot(kd, t), (' ', T1), (kd['verb'].lower() + ('ing ' if kd['state'] == 'run' else ' '), T3),
                     (kd['arg'], T2)] + ([('  ' + str(nd_) + ' done', T4)] if (nd_ := len(
                         [x for x in it['kids'] if x['state'] == 'done'])) else []), None)]
        elif it['state'] == 'run' and it['live']:
            sub = [([(it['live'][-1][0], T3)], None)]
        elif unfixed(it):
            sub = [([(RUN1_ERR[1][0].strip(), ERRD)], None)]
        for segs, bg in sub:
            L.append(Ln(5, segs, bg=bg, key=it['id']))
        if is_open:
            rows = list(it.get('detail') or item_detail(it, t))
            if kind == 'think' and not it.get('redacted'):
                rows = [(cells_segs(cs), None) for _, cs in reveal(it['lines'], None)]
            L.append(Ln(3, [('╭', T4)], key=it['id']))
            for segs, bg in rows:
                L.append(Ln(3, [('│', T4), ('  ', T1)] + segs, bg=bg, bg0=6, key=it['id']))
            L.append(Ln(3, [('╰', T4)], key=it['id']))
    view(s, L, top, bot, anchor=st['focus'] if st['browse'] else None)


# ======================================================================
# Screensavers
# ======================================================================

CAPTION = [('h7', ACCB), (' · ', T4), ('3 sessions', T2), (' · ', T4), ('1 running', K('run')), (' · ', T4),
           ('1 waiting', ACC), (' · ', T4), ('any key', T3)]


def caption(s, r, boxed=True, c0=0, c1=W):
    n = slen(CAPTION)
    c = c0 + (c1 - c0 - n) // 2
    if boxed:
        for rr in (r - 1, r, r + 1):
            for cc in range(c - 3, c + n + 3):
                s.c[rr][cc] = (' ', DEF)
    s.segs(r, c, CAPTION)


def ss_life():
    fw, fh = W * 2, H * 4
    cells = set()
    for y in range(fh):
        for x in range(fw):
            blob = 0.5 + 0.5 * math.sin(x / 17.0) * math.cos(y / 11.0)
            if hsh(x, y, 77) < 0.34 * blob:
                cells.add((x, y))
    # warm it up so the first frame is already organic, not noise
    def step(cs):
        n = {}
        for (x, y) in cs:
            for dx in (-1, 0, 1):
                for dy in (-1, 0, 1):
                    if dx or dy:
                        p = ((x + dx) % fw, (y + dy) % fh)
                        n[p] = n.get(p, 0) + 1
        return {p for p, k in n.items() if k == 3 or (k == 2 and p in cs)}
    for _ in range(40):
        cells = step(cells)
    frames = []
    NG = 120
    for g in range(NG):
        s = Scr(f'r4-s1 g={g}')
        rows = braille(lambda x, y: (x, y) in cells, fw, fh)
        # reseed fade: the last and first few generations dim in and out
        fade = min(1.0, (g + 1) / 6, (NG - g) / 6)
        for r, row in enumerate(rows):
            v = 1 - abs(r - H / 2) / (H / 2)          # brighter towards the middle
            col = mix(PAL['bg'], grad(['#4a2412', '#7a3a18', '#a04c1c'], v), 0.25 + 0.75 * fade)
            st_ = S(col)
            for c, ch in enumerate(row):
                if ch != ' ':
                    s.c[r][c] = (ch, st_)
        caption(s, H // 2)
        check(s)
        frames.append([s.c, 330])
        cells = step(cells)
    return frames


EMB = [(hsh(i, 11), hsh(i, 12), hsh(i, 13), 1 + int(hsh(i, 14) * 2.99)) for i in range(46)]


def forge_logo(s, r0, f, cols=('#ffd08a', '#ffa552', '#f47d30', '#c9561d')):
    hb = halfblock(bitmap(F6, 'h7.dev'))
    w = len(hb[0])
    c0 = (W - w) // 2
    for r, row in enumerate(hb):
        for c, ch in enumerate(row):
            if ch != ' ':
                s.c[r0 + r][c0 + c] = (ch, S(mix(PAL['bg'], cols[r], f)))
    return c0, w


def ss_embers():
    N = 96
    fw, fh = W * 2, H * 4
    frames = []
    for k in range(N):
        s = Scr(f'r4-s2 k={k}')
        ph = k / N
        dots = {}
        for a, b, c, sp in EMB:
            y = (a * fh - fh * ph * sp) % fh
            x = b * fw + math.sin(2 * math.pi * (ph * sp + c)) * 3
            xi, yi = int(x) % fw, int(y)
            heat = yi / fh
            dots[(xi, yi)] = max(dots.get((xi, yi), 0), heat)
            if heat > 0.55:      # a short trail under hot sparks
                dots[(xi, min(fh - 1, yi + 1))] = heat * 0.8
        for cy in range(0, fh, 4):
            for cx in range(0, fw, 2):
                bits, heat = 0, 0
                for dy, dx, bit in BR:
                    h_ = dots.get((cx + dx, cy + dy))
                    if h_ is not None:
                        bits |= bit
                        heat = max(heat, h_)
                if bits:
                    col = grad(['#1c120c', '#3e1e0e', '#7a3516', '#c25a1c'], heat ** 1.4)
                    s.c[cy // 4][cx // 2] = (chr(0x2800 + bits), S(col))
        br = 0.5 - 0.5 * math.cos(2 * math.pi * ph * 2)
        lev = round(br * 6) / 6
        r0 = 15
        c0, w = forge_logo(s, r0, 0.28 + 0.18 * lev)
        for r in range(r0 - 1, r0 + 5):          # keep sparks off the logo
            for c in range(c0 - 2, c0 + w + 2):
                if s.c[r][c][0] != ' ' and 0x2800 <= ord(s.c[r][c][0]) < 0x2900:
                    s.c[r][c] = (' ', DEF)
        caption(s, r0 + 7)
        check(s)
        frames.append([s.c, 125])
    return frames


DIG = {
    '0': ['.XXXX.', 'XX..XX', 'XX..XX', 'XX..XX', 'XX..XX', 'XX..XX', 'XX..XX', '.XXXX.'],
    '1': ['..XX..', 'XXXX..', '..XX..', '..XX..', '..XX..', '..XX..', '..XX..', 'XXXXXX'],
    '2': ['.XXXX.', 'XX..XX', '....XX', '...XX.', '..XX..', '.XX...', 'XX....', 'XXXXXX'],
    '3': ['.XXXX.', 'XX..XX', '....XX', '..XXX.', '....XX', '....XX', 'XX..XX', '.XXXX.'],
    '4': ['XX..XX', 'XX..XX', 'XX..XX', 'XX..XX', 'XXXXXX', '....XX', '....XX', '....XX'],
    '5': ['XXXXXX', 'XX....', 'XXXXX.', '....XX', '....XX', '....XX', 'XX..XX', '.XXXX.'],
    '6': ['.XXXX.', 'XX....', 'XX....', 'XXXXX.', 'XX..XX', 'XX..XX', 'XX..XX', '.XXXX.'],
    '7': ['XXXXXX', '....XX', '...XX.', '..XX..', '..XX..', '.XX...', '.XX...', '.XX...'],
    '8': ['.XXXX.', 'XX..XX', 'XX..XX', '.XXXX.', 'XX..XX', 'XX..XX', 'XX..XX', '.XXXX.'],
    '9': ['.XXXX.', 'XX..XX', 'XX..XX', '.XXXXX', '....XX', '....XX', '....XX', '.XXXX.'],
    ':': ['..', '..', 'XX', 'XX', '..', 'XX', 'XX', '..'],
    ' ': ['..', '..', '..', '..', '..', '..', '..', '..'],
}


def big(text, gap=2):
    rows = [''] * 8
    for i, ch in enumerate(text):
        for r in range(8):
            rows[r] += ('.' * gap if i else '') + DIG[ch][r]
    return halfblock([[c == 'X' for c in row] for row in rows])


SESS = [
    ('h7-test', 'run'),
    ('api-server', 'wait'),
    ('notes', 'idle'),
]
H7_ACTS = [('Run', 'cargo test -p greet', 'run'), ('Read', 'src/lib.rs', 'read'), ('Edit', 'src/lib.rs  +4 −2', 'edit')]


def ss_clock():
    N = 120
    frames = []
    for k in range(N):
        ms = k * 500
        s = Scr(f'r4-s3 k={k}')
        # burn-in guard: the whole block drifts one step every 20 s
        dx, dy = [(0, 0), (3, 1), (-2, 1)][(ms // 20000) % 3]
        txt = '14:32' if (ms // 1000) % 2 == 0 else '14 32'
        hb = big(txt)
        w = len(hb[0])
        c0, r0 = (W - w) // 2 + dx, 9 + dy
        cols = ['#d98a52', '#c0703c', '#a85a2c', '#8a4822']
        for r, row in enumerate(hb):
            for c, ch in enumerate(row):
                if ch != ' ':
                    s.c[r0 + r][c0 + c] = (ch, S(mix(PAL['bg'], cols[r], 0.75)))
        s.csegs(r0 + 6, [('monday', T3), ('  ·  ', T4), ('14 december', T3)], dx * 2, W + dx * 2)
        tw = 74
        tx = (W - tw) // 2 + dx
        r = r0 + 10
        s.hl(r, tx, tx + tw, '─', HAIR)
        r += 1
        ai = (ms // 20000) % 3
        verb, arg, kind = H7_ACTS[ai]
        el = (ms % 20000) // 1000
        rows = [
            ((spin(ms), K('run')), 'h7-test', ('running', K('run')), [(verb, T1), (' ', T1), (arg, T2)],
             f'0:{el:02d}'),
            (('◆', ACC), 'api-server', ('waiting', ACC), [('approve ', T2), ('github · create_issue', T1)], '2m'),
            (('○', T4), 'notes', ('idle', T3), [('wrote the release notes', T3)], '1h'),
        ]
        for g, name, (sw, sst), act, ago in rows:
            s.segs(r, tx + 1, [g, ('  ', T1), (name.ljust(13), T1), (sw.ljust(10), sst)] + act)
            s.rsegs(r, tx + tw - 1, [(ago, T3)])
            r += 2
        s.hl(r - 1, tx, tx + tw, '─', HAIR)
        caption(s, r + 3, boxed=False, c0=dx * 2, c1=W + dx * 2)
        check(s)
        frames.append([s.c, 500])
    return frames


DRIFT_SRC = [   # real lines from the sessions, each at most 18 cells
    'Read src/cli.py', 'Search "argv"', '7 hits in 3 files', 'parser.add_arg(', "  '--shout',",
    " action=store_true", 'def greet(name,', '    shout=False):', "  text = f'hello'", '  return t.upper()',
    'Run pytest -q', 'collected 14 items', '14 passed  0.38s', 'Edit src/greet.py', '+3 −1', 'Create test_shout',
    'def test_shout():', "  assert greet(", "    'Ada', True)", 'Fetch python docs', "'\\xdf'.upper()", "  == 'SS'",
    'github · issue', '#142 created', 'Task docs-writer', 'Edit README.md', '+9', 'Edit CHANGELOG.md', 'git diff',
    '48 lines', 'thought for 4s', 'plan 4/4', 'cargo test', 'running 12 tests', 'test result: ok.', 'fn main() {',
    '  let a = args();', 'Read Cargo.toml', '[dependencies]', 'clap = "4"', '1 failed', 'FAILED test_shout',
]


def drift_streams():
    cols = []
    xs = [2, 22, 42, 61, 80, 99]
    for ci, x in enumerate(xs):
        period = 80
        stream = [None] * period
        p = int(hsh(ci, 1) * 12)
        si = int(hsh(ci, 2) * len(DRIFT_SRC))
        while p < period - 8:
            n = 5 + int(hsh(ci, p, 3) * 6)
            for j in range(n):
                if p + j < period:
                    stream[p + j] = (DRIFT_SRC[si % len(DRIFT_SRC)], j, n)
                    si += 1
            p += n + 8 + int(hsh(ci, p, 4) * 14)
        speed = 1 if ci % 2 == 0 else 2      # steps per row
        cols.append((x, stream, speed))
    return cols


def ss_drift():
    N = 160
    cols = drift_streams()
    frames = []
    for k in range(N):
        s = Scr(f'r4-s4 k={k}')
        for x, stream, speed in cols:
            off = k // speed
            per = len(stream)
            for r in range(H):
                e = stream[(r - off) % per]
                if not e:
                    continue
                txt, j, n = e
                head = j == n - 1           # the lowest line of a burst leads
                f = (j + 1) / n
                col = '#8a5232' if head else mix('#1c1a18', '#4a4440', f ** 1.5)
                s.put(r, x, txt[:18], S(col))
        caption(s, H // 2)
        check(s)
        frames.append([s.c, 220])
    return frames


# ======================================================================
# Pages
# ======================================================================

SS_PAGE = '''<!DOCTYPE html>
<html><head><meta charset="utf-8"><title>{id}</title>
<style>
html,body{{margin:0;background:#0c0c0c}}
pre{{margin:0;font-family:"Cascadia Mono",Consolas,monospace;font-size:calc(100vw / 120 / 0.6);line-height:1.25;color:#cccccc;background:#0c0c0c;white-space:pre;overflow:hidden}}
.ctl{{display:flex;align-items:center;gap:10px;padding:8px 8px 12px;font:13px "Cascadia Mono",Consolas,monospace;color:#8c8c8c}}
.ctl button{{background:#141414;color:#cccccc;border:1px solid #2e2e2e;font:inherit;padding:3px 10px;cursor:pointer;border-radius:3px}}
.ctl button:hover{{border-color:#5f5f5f}}
{css}
</style></head>
<body>
<pre id="scr"></pre>
<div class="ctl"><button id="pp">❚❚ pause</button><span id="tm"></span><span style="margin-left:auto">{hint}</span></div>
<script>
{js}
</script></body></html>
'''

SS_JS = r'''(function(){
var R=__ROWS__,F=__FR__;
var st=[],a=0;for(var i=0;i<F.length;i++){st.push(a);a+=F[i][0];}var total=a;
function at(t){var lo=0,hi=st.length-1;while(lo<hi){var m=(lo+hi+1)>>1;if(st[m]<=t)lo=m;else hi=m-1;}return lo;}
var pre=document.getElementById('scr'),pp=document.getElementById('pp'),tm=document.getElementById('tm');
var t=0,cur=-1,playing=true,last=performance.now();
function paint(i){var f=F[i],o=[];for(var k=1;k<f.length;k++)o.push(R[f[k]]);pre.innerHTML=o.join('\n');}
function tick(now){var dt=Math.min(100,now-last);last=now;if(playing)t=(t+dt)%total;
 var i=at(t);if(i!==cur){cur=i;paint(i);}tm.textContent='loop '+(t/1000).toFixed(1)+'s / '+(total/1000).toFixed(1)+'s';
 requestAnimationFrame(tick);}
pp.onclick=function(){playing=!playing;pp.textContent=playing?'❚❚ pause':'▶ play';};
paint(0);requestAnimationFrame(tick);
})();'''


def write_activity(v):
    hf = r3.ambient(dict(id=v['id'], home=r3.home_forge))
    cf = session(v)
    book = Book()
    hd, cd = book.frames(hf), book.frames(cf)
    style_css = '\n'.join(f'.{c}{{{k}}}' for k, c in book.styles.items())
    js = (JS.replace('__ROWS__', json.dumps(book.rows, ensure_ascii=False))
          .replace('__HOME__', json.dumps(hd, separators=(',', ':')))
          .replace('__CHAT__', json.dumps(cd, separators=(',', ':'))))
    page = PAGE.format(id=v['id'], css=style_css, js=js)
    save(v, page, 'Activity display')
    return cf, page


def write_saver(v):
    fr = v['make']()
    book = Book()
    fd = book.frames(fr)
    style_css = '\n'.join(f'.{c}{{{k}}}' for k, c in book.styles.items())
    js = SS_JS.replace('__ROWS__', json.dumps(book.rows, ensure_ascii=False)) \
        .replace('__FR__', json.dumps(fd, separators=(',', ':')))
    page = SS_PAGE.format(id=v['id'], css=style_css, js=js, hint='shown after 300 s idle · loops forever')
    save(v, page, 'Screensaver')
    return fr, page


def save(v, page, direction):
    d = OUT / v['id']
    d.mkdir(parents=True, exist_ok=True)
    (d / 'index.html').write_text(page, encoding='utf-8')
    (d / 'meta.json').write_text(json.dumps({'title': v['title'], 'direction': direction, 'notes': v['notes']},
                                            ensure_ascii=False, indent=2) + '\n', encoding='utf-8')


ORANGE = ' Your message is now an ember band: faint warm background, orange ▌, bright bold text.'

ACTIVITY = [
    dict(id='r4-a1', title='Tree', render=render_tree,
         demo=[('focus', 'w4', 900), ('open', 'w4', 1500), ('focus', 'run1', 900), ('open', 'run1', 1800),
               ('close', 'w4', 600), ('focus', 'w20', 700), ('open', 'w20', 1400), ('focus', 'agent', 700),
               ('open', 'agent', 1800)],
         notes='Iteration 01\'s self-folding tree, refined. One row per action (● Verb arg, result on the right, '
               '▸/−); the running action is open with live output, the latest one shows its diff or hits, a failure '
               'stays open until a re-run passes, and when the model writes text the batch folds into one Worked '
               'line. Thinking is ◇ (visible text while it streams, redacted shows only its duration); the plan '
               'and the background agent nest under their row.' + ORANGE),
    dict(id='r4-a2', title='Gutter', render=render_gutter,
         demo=[('focus', 'ed1', 900), ('open', 'ed1', 1700), ('focus', 'gitdiff', 900), ('open', 'gitdiff', 1900),
               ('focus', 'th1', 800), ('open', 'th1', 1700)],
         notes='A compact timeline: a left gutter with the clock time each action started, a rail of kind-coloured '
               'nodes, a fixed label column (think, plan, search, read, edit, run, fetch, mcp, agent) and a right '
               'gutter of durations, so slow steps stand out. Failures turn the rail and duration red; the agent '
               'branches off the rail with its own nodes; plan ticks are rows of their own.' + ORANGE),
    dict(id='r4-a3', title='Steps', render=render_steps,
         demo=[('focus', 'step3', 900), ('open', 'step3', 2200), ('focus', 'step1', 900), ('open', 'step1', 1800),
               ('close', 'step3', 1200)],
         notes='The model\'s own todo list drives the display: a pinned plan header (progress bar, current step, '
               'chips for all four) and the transcript grouped into steps. The current step is open with its '
               'thinking, tools and output; finished steps fold to one line with a summary, diff total and time; '
               'later steps wait in dim. Enter reopens a finished step.' + ORANGE),
    dict(id='r4-a4', title='Lane', render=render_lane,
         demo=[('focus', 'run1', 900), ('open', 'run1', 1900), ('focus', 'web', 900), ('open', 'web', 1800),
               ('focus', 'ed1', 800), ('open', 'ed1', 1800)],
         notes='Two columns: the conversation and thinking stay on the left with one quiet → chip per tool batch, '
               'while the tools run in a lane on the right (plan pinned on top, live output under the running '
               'action, a background section for the subagent at the bottom). Browse mode selects lane items to '
               'open them in place.' + ORANGE),
    dict(id='r4-a5', title='Narrator', render=render_narr,
         demo=[('focus', 'run1', 1000), ('open', 'run1', 2000), ('close', 'run1', 500), ('focus', 'ed3', 700),
               ('open', 'ed3', 1800), ('focus', 'th1', 800), ('open', 'th1', 1800)],
         notes='Minimal: every action becomes one quiet sentence in the past tense ("Searched for "argv" · 7 hits '
               'in 3 files"), present tense with a spinner while it runs, a single red line for an unfixed failure. '
               'Plan ticks are their own quiet lines. Nothing else is shown until you select a line and press enter: '
               'the detail opens in a hairline bracket under it.' + ORANGE),
]

SAVERS = [
    dict(id='r4-s1', title='Life', make=ss_life,
         notes='Iteration 01\'s screensaver: Conway\'s Game of Life over the whole screen in braille (2x4 dots per '
               'cell), ember tint brighter towards the middle, 3 generations a second, reseeding with a fade every '
               '120 generations. The caption sits centred in a cleared box.'),
    dict(id='r4-s2', title='Embers', make=ss_embers,
         notes='Braille sparks rise slowly from the bottom and cool from orange to near-black as they climb; the '
               'Forge h7.dev wordmark glows faintly in the middle, breathing over 6 s, caption under it. Only a few '
               'dozen cells change per frame.'),
    dict(id='r4-s3', title='Clock', make=ss_clock,
         notes='A useful screensaver: a big dim half-block clock with a blinking colon, the date, and one row per '
               'session (running with its live last action and timer, waiting with what it needs, idle with the last '
               'thing it did). The block shifts a few cells every 20 s against burn-in.'),
    dict(id='r4-s4', title='Drift', make=ss_drift,
         notes='Lines from the actual sessions (tool calls, code, test output) fall slowly in six columns, each '
               'burst led by one ember line and fading to near-black behind it; two speeds for depth. Very dim, '
               'text-only, cheap to draw.'),
]


def main():
    dump = '--dump' in sys.argv
    out = open(sys.stdout.fileno(), 'w', encoding='utf-8', closefd=False)
    only = [a for a in sys.argv[1:] if a.startswith('r4-')]
    for v in ACTIVITY:
        if only and v['id'] not in only:
            continue
        cf, page = write_activity(v)
        total = sum(d for _, d in cf)
        print(f"{v['id']}: chat {len(cf)} frames / {total / 1000:.1f}s, {len(page) // 1024} KiB", file=out)
        if dump:
            want = [float(x) for x in (sys.argv[sys.argv.index('--at') + 1].split(',') if '--at' in sys.argv
                                       else ['20', '40', '55', '68', '82'])]
            acc = 0
            for grid, d in cf:
                if want and acc / 1000 >= want[0]:
                    print(f"===== {v['id']} t={acc / 1000:.1f}s", file=out)
                    print(text_of(grid), file=out)
                    want.pop(0)
                acc += d
    for v in SAVERS:
        if only and v['id'] not in only:
            continue
        fr, page = write_saver(v)
        print(f"{v['id']}: {len(fr)} frames, {len(page) // 1024} KiB", file=out)
        if dump:
            print(f"===== {v['id']} frame 0", file=out)
            print(text_of(fr[len(fr) // 3][0]), file=out)
    for w in WARN[:40]:
        print('WARN', w, file=out)
    print(f'{len(WARN)} warnings', file=out)
    return 1 if WARN else 0


if __name__ == '__main__':
    sys.exit(main())
