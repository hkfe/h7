"""Component lab, set A: tool lines, subagents, todo status, thinking.

Every page is one animated 120x40 screen (the Forge chat, Ember palette from
r4's PAL) with the r3/r4 replay controls under it and a caption that names
what the replay is showing. The owner's decisions apply everywhere:

- tools collapse to one line the moment they finish;
- a batch folds into one summary line only with 3 or more tools;
- a running command shows a spinner, the elapsed time and its last 3 lines;
- a failure collapses to one red line (openable);
- diffs up to ~8 lines show inline, bigger edits only `+N −M`;
- thinking is one dim line; the todo list lives only in the status line.

Pages: tools-1..3, subagent-1..3, todo-1..3, thinking-1..2.

Run:  python gen/comp_a.py            (writes variants/<page>/)
      python gen/comp_a.py --dump     (also prints sample frames)
"""
import json
import pathlib
import sys

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import r3  # noqa: E402
import r4  # noqa: E402
from r2 import W, H, DEF, SKIP, Scr, FOLDER  # noqa: E402
from r3 import hsh, slen, Book, text_of  # noqa: E402
from r4 import (PAL, K, T0, T0B, T1, T2, T3, T4, FAINT, ACC, ACCB, ACCD, OK, ERR, ERRD, TH, THI,  # noqa: E402
                spin, clock, diff_rows, reveal, word_stops, cells_segs, top_line, meter, SEL, kst, mdl, rich)

ROOT = pathlib.Path(__file__).resolve().parent.parent
OUT = ROOT / 'variants'
ALLOWED = set(r3.ALLOWED) | {'∴'}
PROBLEMS = []
LEAD = K('t4')
dur = r4.dur


# ======================================================================
# Lines and the transcript view
# ======================================================================

class Ln:
    def __init__(self, c, segs, right=None, bg=None, bg0=None, key=None, lead=False):
        self.c, self.segs, self.right, self.bg, self.bg0 = c, segs, right, bg, bg0
        self.key, self.lead, self.sel = key, lead, False


def draw(s, r, ln, x0, x1):
    if ln is None:
        return
    if ln.sel:
        s.tint(r, x0, x1, SEL)
    if ln.bg:
        s.tint(r, max(x0, ln.bg0 if ln.bg0 is not None else x0), x1, ln.bg)
    rc = x1 - 1
    if ln.right:
        rc = x1 - 1 - slen(ln.right)
        s.segs(r, rc, ln.right)
    room = (rc - 1 if ln.right else x1 - 1) - ln.c
    c = s.segs(r, ln.c, r4.seg_clip(ln.segs, max(0, room)))
    if ln.lead and ln.right and rc - 1 > c + 1:
        s.put(r, c + 1, '…' * (rc - 2 - c), LEAD)
    if ln.sel:
        s.put(r, x0, '›', ACCB)


def view(s, lines, top, bot, x0=0, x1=W, anchor=None, sel=None):
    for ln in lines:
        if ln is not None:
            ln.sel = sel is not None and ln.key == sel and ln is next(
                (l for l in lines if l is not None and l.key == sel), None)
    n = bot - top
    idx = None
    if anchor is not None:
        idx = next((i for i, l in enumerate(lines) if l is not None and l.key == anchor), None)
    start = max(0, len(lines) - n) if idx is None else max(0, min(idx - n // 3, len(lines) - n))
    for i, ln in enumerate(lines[start:start + n]):
        draw(s, top + i, ln, x0, x1)


def user_line(text):
    return Ln(1, [('▌', K('user_mark', bg='user_bg')), (' ', K('user_fg', bg='user_bg')),
                  (text, K('user_fg', b=True, bg='user_bg'))], bg=PAL['user_bg'], bg0=0)


def say_lines(lines):
    out = [rich(0, [('•', ACC), (' ', DEF)] + mdl(lines[0]))]
    for ln in lines[1:]:
        out.append(rich(2, mdl(ln)))
    return out


def text_lns(lines):
    return [None if ln is None else Ln(1 + ln[0], cells_segs(ln[1])) for ln in lines]


def clear(s, r, c0, c1):
    for c in range(max(0, c0), min(W, c1)):
        s.c[r][c] = (' ', DEF)


# ======================================================================
# Shared content
# ======================================================================

DIFF_HELLO = diff_rows([(5, '-', "    print('hello')"),
                        (5, '+', "    name = sys.argv[1] if len(sys.argv) > 1 else 'world'"),
                        (6, '+', "    print(f'hello, {name}')")])
DIFF_FIX = diff_rows([(5, '-', "    name = sys.argv[1] if len(sys.argv) > 1 else 'world'"),
                      (5, '+', "    name = (sys.argv[1:] or [''])[0].strip() or 'world'")])
DIFF_README = diff_rows([(12, '+', '## Usage'), (13, '+', ''), (14, '+', '    python hello.py Ada   # hello, Ada'),
                         (15, '+', '    python hello.py       # hello, world')])
BIG_HEAD = diff_rows([(1, '+', 'import subprocess, sys'), (2, '+', ''),
                      (3, '+', 'def run(*args):'),
                      (4, '+', "    return subprocess.run([sys.executable, 'hello.py', *args],")])
HITS = [([('hello.py', T2), (':', T4), ('5   ', T3), ('    print(', T2), ("'hello'", K('look', b=True)), (')', T2)], None),
        ([('tests/test_hello.py', T2), (':', T4), ('8   ', T3), ('    assert out == ', T2), ("'hello'", K('look', b=True)),
          ('', T2)], None),
        ([('tests/test_hello.py', T2), (':', T4), ('14  ', T3), ("    assert run('Ada') == ", T2),
          ("'hello, Ada'", K('look', b=True))], None)]
READ6 = [([(f'{i + 1:>2}  ', K('lnum')), (txt, T2)], None) for i, txt in enumerate(
    ['import sys', '', '', 'def main():', "    print('hello')", 'main()'])]
RUN_FAIL = [('   Compiling hello v0.1.0 (~\\h7-test)', T3), ('    Finished `test` profile in 1.82s', T3),
            ('     Running tests/cli.rs', T3), ('running 14 tests', T3),
            ('test greet::default_name ... ok', T3), ('test greet::reads_first_arg ... ok', T3),
            ('test greet::trims_whitespace ... ok', T3), ('test cli::no_args ... ok', T3),
            ('test cli::unicode_name ... ok', T3), ('test cli::empty_name ... FAILED', ERR),
            ('test cli::two_args ... ok', T3), ('failures:', T3),
            ("    cli::empty_name: expected 'hello, world', got 'hello, '", ERR),
            ('test result: FAILED. 13 passed; 1 failed', ERR)]
RUN_PASS = [('   Compiling hello v0.1.0 (~\\h7-test)', T3), ('    Finished `test` profile in 0.94s', T3),
            ('running 14 tests', T3), ('test greet::default_name ... ok', T3),
            ('test greet::trims_whitespace ... ok', T3), ('test cli::empty_name ... ok', T3),
            ('test cli::two_args ... ok', T3), ('test result: ok. 14 passed; 0 failed', OK)]
FAIL_OUT = [([(txt, st)], None) for txt, st in RUN_FAIL[-3:]]
PASS_OUT = [([(txt, st)], None) for txt, st in RUN_PASS[-3:]]


def stat(a, d):
    return [(f'+{a}', K('add_fg')), (' ', T1), (f'−{d}', K('del_fg'))]


# ======================================================================
# Timeline and chrome
# ======================================================================

def state():
    return dict(mode='chat', title='new chat', git='clean', input='', log=[], work=None, turn_t0=0, ctx=4, cost=0.0,
                open=set(), sel=None, anchor=None, solid_until=0, todo=None, todo_flash=-9999, panel=False,
                key_flash=(None, -9999), note=None)


class TL:
    def __init__(self, p):
        self.p, self.st, self.t = p, state(), 0
        self.frames, self.caps = [], []

    def snap(self, d):
        scr = Scr(f"{self.p['id']} t={self.t}")
        frame(scr, self.p, self.st, self.t)
        validate(scr)
        if self.frames and self.frames[-1][0] == scr.c:
            self.frames[-1][1] += d
        else:
            self.frames.append([scr.c, d])
        self.t += d

    def hold(self, ms, step=100):
        while ms > 0:
            d = min(step, ms)
            self.snap(d)
            ms -= d

    def type(self, text, seed=1):
        for i, ch in enumerate(text):
            self.st['input'] += ch
            d = 45 + int(hsh(seed, i) * 55) + (50 if ch == ' ' else 0)
            self.st['solid_until'] = self.t + d + 500
            self.snap(d)

    def cap(self, text):
        self.caps.append([self.t, text])

    # ---- conversation helpers ----
    def send(self, text, title):
        self.type(text)
        self.hold(250)
        st = self.st
        st['input'] = ''
        st['log'].append(dict(k='user', text=text))
        st['title'] = title
        st['work'] = 'Working'
        st['turn_t0'] = self.t
        self.hold(600)

    def say(self, lines, seed=3):
        e = dict(k='say', lines=say_lines(lines), n=0)
        self.st['log'].append(e)
        stops = word_stops(e['lines'])
        i = 0
        while i < len(stops):
            i += 1 + int(hsh(seed, i) * 2.2)
            e['n'] = stops[min(i, len(stops)) - 1]
            self.snap(55 + int(hsh(seed, i, 7) * 45))
        e['n'] = None
        self.hold(400)

    def tool(self, id_, kind, verb, arg, ms, res, sum_=None, diff=None, out=None, live=None, fail=None,
             cost=0.01):
        it = dict(k='tool', id=id_, kind=kind, verb=verb, arg=arg, state='run', t0=self.t, t1=None, res=res,
                  sum=sum_ or res, diff=diff, out=out, live=[], fail=fail)
        self.st['log'].append(it)
        if live:
            step = ms // (len(live) + 1)
            self.hold(step)
            for ln in live:
                it['live'].append(ln)
                self.hold(step)
        else:
            self.hold(ms)
        it['state'] = 'fail' if fail else 'done'
        it['t1'] = self.t
        self.st['ctx'] += 2
        self.st['cost'] += cost
        return it

    def click(self, key, cap, hold=2200, toggle=True):
        st = self.st
        st['anchor'] = key
        st['sel'] = key
        self.cap(cap)
        self.hold(550)
        if toggle:
            st['open'] ^= {key}
        self.hold(hold)
        st['sel'] = None

    def press(self, key, cap=None):
        if cap:
            self.cap(cap)
        self.st['key_flash'] = (key, self.t)

    def end_turn(self):
        self.st['work'] = None


def validate(scr):
    if len(scr.c) != H or any(len(row) != W for row in scr.c):
        PROBLEMS.append(f'{scr.name}: grid is not {W}x{H}')
    bad = {ch for row in scr.c for ch, _ in row if len(ch) != 1 or ch not in ALLOWED}
    if bad:
        PROBLEMS.append(f'{scr.name}: glyphs not allowed: {sorted(bad)!r}')


def key_st(st, t, key, base=T3):
    k, t0 = st['key_flash']
    return ACCB if k == key and t - t0 < 700 else base


def status(s, p, st, t):
    s.segs(H - 1, 2, [('default', ACCB), ('   ', T4), (FOLDER, T2)])
    extra = p['status'](st, t) if p.get('status') else []
    if extra:
        extra = extra + [('   ', T4)]
    ctx = st['ctx']
    s.rsegs(H - 1, W - 2, extra + [('opus 5.5', T2), ('   ', T4)] + meter(ctx) +
            [(f' {ctx}% context', T2), ('   ', T4), (f"${st['cost']:.2f}", T2)])


def bottom(s, p, st, t):
    status(s, p, st, t)
    below = p['below'](st, t) if p.get('below') else []
    for i, segs in enumerate(below):
        s.segs(H - 1 - len(below) + i, 2, segs)
    ib = H - 2 - len(below)
    r4.border_row(s, ib - 2, 0, W - 1, 'top', 'square', T4)
    r4.border_row(s, ib, 0, W - 1, 'bottom', 'square', T4)
    s.put(ib - 1, 0, '│', T4)
    s.put(ib - 1, W - 1, '│', T4)
    s.put(ib - 1, 2, '❯', ACC)
    c = s.put(ib - 1, 4, st['input'], T0)
    if t < st['solid_until'] or (t // 530) % 2 == 0:
        s.put(ib - 1, c, '█', K('cursor'))
    r = ib - 3
    if st['work']:
        left = [(spin(t), ACC), (' ', T1), (st['work'], T1), (' · ', T4), (clock((t - st['turn_t0']) * st.get('cscale', 1)), T2)]
        c = s.segs(r, 1, left)
        rc = s.rsegs(r, W - 2, [('esc', T2), (' to interrupt', T3)])
        s.hl(r, c + 2, rc - 2, '─', T4)
    elif st['note']:
        c = s.segs(r, 1, st['note'])
        s.hl(r, c + 2, W - 1, '─', FAINT)
    else:
        s.hl(r, 1, W - 1, '─', FAINT)
    return r


def frame(s, p, st, t):
    top_line(s, st)
    rb = bottom(s, p, st, t)
    x1 = p['side'](s, st, t, rb) if p.get('side') else W
    view(s, transcript(p, st, t), 2, rb, 0, x1, anchor=st['anchor'], sel=st['sel'])
    if p.get('overlay'):
        p['overlay'](s, st, t, rb)


# ======================================================================
# Transcript: blocks, batches, and the per-style line makers
# ======================================================================

def blocks(log):
    out, cur = [], None
    for e in log:
        if e['k'] == 'tool':
            if cur is None:
                cur = dict(k='batch', items=[], id='b_' + e['id'])
                out.append(cur)
            cur['items'].append(e)
        else:
            cur = None
            out.append(e)
    for i, b in enumerate(out):
        if b['k'] == 'batch':
            b['closed'] = i < len(out) - 1
    return out


def folded(b):
    return b['closed'] and len(b['items']) >= 3 and all(it['state'] != 'run' for it in b['items'])


def transcript(p, st, t):
    L = []
    for b in blocks(st['log']):
        k = b['k']
        if k == 'user':
            L += [user_line(b['text']), None]
        elif k == 'say':
            L += text_lns(reveal(b['lines'], b['n'])) + [None]
        elif k == 'batch':
            if folded(b):
                L += p['sum'](b, st, t)
                if b['id'] in st['open']:
                    for it in b['items']:
                        L += p['tool'](it, st, t, 4)
            else:
                for it in b['items']:
                    L += p['tool'](it, st, t, 1)
            L.append(None)
        elif k == 'think':
            L += p['think'](b, st, t) + [None]
        elif k == 'task':
            L += p['task'](b, st, t)
        elif k == 'gap':
            L.append(None)
    return L


def elapsed(it, t):
    return dur((t if it['state'] == 'run' else it['t1']) - it['t0'])


def mark(it, t, done='▸', open_=False):
    if it['state'] == 'run':
        return (spin(t), kst(it['kind']))
    if it['state'] == 'fail':
        return ('×', ERR)
    return ('−' if open_ else done, kst(it['kind']))


def openable(it):
    return bool(it.get('out')) or it['state'] == 'fail'


def detail(it):
    return FAIL_OUT if it['state'] == 'fail' else (it.get('out') or [])


def summary_words(items):
    n = {}
    for it in items:
        n[it['kind']] = n.get(it['kind'], 0) + 1
    w = []
    for kind, one, many in (('read', 'read 1 file', 'read {} files'), ('search', 'searched 1 pattern', 'searched {}'),
                            ('edit', 'edited 1 file', 'edited {} files'), ('run', 'ran 1 command', 'ran {} commands')):
        if kind in n:
            w.append(one if n[kind] == 1 else many.format(n[kind]))
    return w


def batch_res(b):
    last = b['items'][-1]
    return last['res'] if last['kind'] == 'run' else []


def batch_dur(b):
    return dur(b['items'][-1]['t1'] - b['items'][0]['t0'])


# ---- style 1: Codex-short --------------------------------------------

def s1_tool(it, st, t, c):
    op = it['id'] in st['open']
    k = it['id']
    m = mark(it, t, '▸', op)
    if it['state'] == 'fail':
        head = [m, (' ', T1), (it['verb'], K('err', b=True)), (' ', T1), (it['arg'], ERR), (' · ', ERRD)] + \
            [(it['fail'], ERR), (' · ', ERRD), (elapsed(it, t), ERRD)]
    else:
        head = [m, (' ', T1), (it['verb'], T0B), (' ', T1), (it['arg'], T1), (' · ', T4)]
        head += [(elapsed(it, t), T2)] if it['state'] == 'run' else list(it['res'])
    L = [Ln(c, head, key=k)]
    g = [('│ ', T4)]
    if it['state'] == 'run':
        for txt, sty in it['live'][-3:]:
            L.append(Ln(c + 2, g + [(txt, sty)], key=k))
        return L
    if it.get('diff'):
        L += [Ln(c + 2, g + segs, bg=bg, bg0=c + 4, key=k) for segs, bg in it['diff']]
    if op:
        L += [Ln(c + 2, g + segs, bg=bg, bg0=c + 4, key=k) for segs, bg in detail(it)]
    return L


def s1_sum(b, st, t):
    op = b['id'] in st['open']
    segs = [('−' if op else '▸', T2), (' ', T1), (f"{len(b['items'])} tools", T0B), (' · ', T4),
            (', '.join(summary_words(b['items'])), T2), (' · ', T4)]
    r = batch_res(b)
    if r:
        segs += [r[0], (' · ', T4)]
    segs += [(batch_dur(b), T3)]
    return [Ln(1, segs, key=b['id'])]


# ---- style 2: Claude-style -------------------------------------------

def s2_tool(it, st, t, c):
    k = it['id']
    op = k in st['open']
    run, fail = it['state'] == 'run', it['state'] == 'fail'
    m = (spin(t), kst(it['kind'])) if run else ('●', ERR if fail else kst(it['kind']))
    head = [m, (' ', T1), (it['verb'], K('err', b=True) if fail else T0B), ('(', T3), (it['arg'], T1), (')', T3)]
    if run:
        head += [('  ', T1), (elapsed(it, t), T3)]
    L = [Ln(c, head, key=k)]
    el = [('└ ', T4)]
    sp = [('  ', T1)]
    if run:
        live = it['live'][-3:]
        if not live:
            L.append(Ln(c + 2, el + [('Running…', T3)], key=k))
        for i, (txt, sty) in enumerate(live):
            L.append(Ln(c + 2, (el if i == 0 else sp) + [(txt, sty)], key=k))
        return L
    if fail:
        L.append(Ln(c + 2, el + [('Error: ', K('err', b=True)), (it['fail'], ERR)], key=k))
    else:
        L.append(Ln(c + 2, el + list(it['sum']), key=k))
    rows = list(it.get('diff') or [])
    if op:
        rows += detail(it)
    L += [Ln(c + 4, segs, bg=bg, bg0=c + 4, key=k) for segs, bg in rows]
    return L


def s2_sum(b, st, t):
    op = b['id'] in st['open']
    w = summary_words(b['items'])
    w[0] = w[0][0].upper() + w[0][1:]
    L = [Ln(1, [('●', T2), (' ', T1), (', '.join(w), T0B)], key=b['id'])]
    r = batch_res(b)
    tail = ([r[0], (' · ', T4)] if r else []) + [(batch_dur(b), T3)]
    if not op:
        tail += [(' · ', T4), ('ctrl+o to expand', T3)]
    L.append(Ln(3, [('└ ', T4)] + tail, key=b['id']))
    return L


# ---- style 3: result right-aligned -----------------------------------

def s3_tool(it, st, t, c):
    k = it['id']
    op = k in st['open']
    m = mark(it, t, '●')
    fail = it['state'] == 'fail'
    head = [m, (' ', T1), (it['verb'], K('err', b=True) if fail else T0B), (' ', T1), (it['arg'], ERR if fail else T1)]
    if it['state'] == 'run':
        right = [(elapsed(it, t), T2), ('  ', T1)]
    else:
        right = [(it['fail'], ERR)] if fail else list(it['res'])
        right += [('  ', T1), (('−' if op else '▸') if openable(it) else ' ', T3)]
    L = [Ln(c, head, right=right, key=k, lead=it['state'] != 'run')]
    g = [('│ ', T4)]
    if it['state'] == 'run':
        for txt, sty in it['live'][-3:]:
            L.append(Ln(c + 2, g + [(txt, sty)], key=k))
        return L
    rows = list(it.get('diff') or [])
    if op:
        rows += detail(it)
    L += [Ln(c + 2, g + segs, bg=bg, bg0=c + 4, key=k) for segs, bg in rows]
    return L


def s3_sum(b, st, t):
    op = b['id'] in st['open']
    segs = [('●', T2), (' ', T1), (f"{len(b['items'])} tools", T0B), ('  ', T1), (' · '.join(summary_words(b['items'])), T2)]
    r = batch_res(b)
    right = ([r[0], (' · ', T4)] if r else []) + [(batch_dur(b), T3), ('  ', T1), ('−' if op else '▸', T3)]
    return [Ln(1, segs, right=right, key=b['id'], lead=True)]


# ======================================================================
# Session 1: tool lines (the same replay for all three styles)
# ======================================================================

def session_tools(tl):
    st = tl.st
    tl.cap('Same turn in each style: read, search, edits, a running command, a failure, batches')
    tl.hold(700)
    tl.send('make hello.py take a name, then run the tests', 'make hello.py take a name')
    tl.cap('A batch of 2 tools stays as two lines; each collapses the moment it finishes')
    tl.tool('rd1', 'read', 'Read', 'hello.py', 700, [('6 lines', T2)], sum_=[('Read ', T2), ('6', T1), (' lines', T2)],
            out=READ6)
    tl.hold(200)
    tl.tool('sr1', 'search', 'Search', "'hello'", 800, [('3 hits in 2 files', T2)],
            sum_=[('Found ', T2), ('3', T1), (' hits in ', T2), ('2', T1), (' files', T2)], out=HITS)
    tl.hold(900)
    tl.say(["I'll read the name from **sys.argv** and fall back to `world`."])
    tl.cap('A small edit shows its diff inline')
    tl.tool('ed1', 'edit', 'Edit', 'hello.py', 600, stat(2, 1), diff=DIFF_HELLO,
            sum_=[('Added ', T2), ('2', T1), (' lines, removed ', T2), ('1', T1)])
    tl.hold(1600)
    tl.cap('A big edit shows only +41 −6 (open it to see the diff)')
    tl.tool('ed2', 'edit', 'Edit', 'tests/test_hello.py', 900, stat(41, 6), out=BIG_HEAD,
            sum_=[('Added ', T2), ('41', T1), (' lines, removed ', T2), ('6', T1)])
    tl.hold(1600)
    tl.say(['Now the tests.'])
    tl.cap('A running command: spinner, elapsed time and its last 3 lines, scrolling')
    tl.tool('run1', 'run', 'Run', 'cargo test', 6200, [], live=RUN_FAIL, fail='exit 101 · 1 failed, 13 passed')
    tl.cap('The failure collapses to one red line, like everything else')
    tl.hold(2200)
    tl.say(["One test fails: an empty name prints `hello, `. I'll strip it and fall back to `world`."])
    tl.cap('A batch of 3 tools: each line collapses as it finishes...')
    tl.tool('rd2', 'read', 'Read', 'tests/test_hello.py', 700, [('47 lines', T2)],
            sum_=[('Read ', T2), ('47', T1), (' lines', T2)])
    tl.hold(200)
    tl.tool('ed3', 'edit', 'Edit', 'hello.py', 600, stat(1, 1), diff=DIFF_FIX,
            sum_=[('Added ', T2), ('1', T1), (' line, removed ', T2), ('1', T1)])
    tl.hold(400)
    tl.tool('run2', 'run', 'Run', 'cargo test', 4000, [('14 passed', OK), (' · ', T4), ('4.0s', T3)],
            sum_=[('14 passed', OK)], live=RUN_PASS, out=PASS_OUT)
    tl.hold(900)
    tl.cap('...and folds into one summary line when the model moves on')
    tl.say(['Done. **hello.py** reads a name, trims it and falls back to `world`; all **14 tests** pass.'])
    tl.end_turn()
    tl.hold(1800)
    tl.click('b_rd2', 'A click opens the folded batch')
    tl.click('run1', 'A click opens the red failure line', hold=2400)
    tl.click('ed2', 'A click opens the big edit', hold=2200)
    st['anchor'] = None
    tl.hold(1200)


# ======================================================================
# Session 2: subagents
# ======================================================================

TSCALE = 3.4     # agent clocks run faster than the replay so the numbers look real

AGENTS = [
    dict(id='ta', name='find flaky tests', delay=0, end=9400, res=[('2 flaky tests', K('agent'))], kids=[
        (0, 1300, 'search', 'Search', '"sleep|Instant" tests/', '9 hits'),
        (1300, 2300, 'read', 'Read', 'tests/net.rs', '120 lines'),
        (2300, 6300, 'run', 'Run', 'cargo test x10', '2 flaky'),
        (6300, 7600, 'read', 'Read', 'tests/time.rs', '64 lines'),
        (7600, 8900, 'search', 'Search', '"timeout" src/', '3 hits')]),
    dict(id='tb', name='check README examples', delay=500, end=7400, res=[('1 stale example', K('agent'))], kids=[
        (0, 900, 'read', 'Read', 'README.md', '88 lines'),
        (900, 2700, 'run', 'Run', 'python hello.py Ada', 'hello, Ada'),
        (2700, 4100, 'run', 'Run', 'python hello.py', 'hello, world'),
        (4100, 5600, 'run', 'Run', 'python hello.py --shout Ada', 'exit 2'),
        (5600, 6800, 'search', 'Search', '"--shout" hello.py', '0 hits')]),
]


def ag_now(a, t):
    rt = t - a['t0']
    kids = []
    for s0, s1, kind, verb, arg, res in a['kids']:
        if rt >= s0:
            kids.append(dict(kind=kind, verb=verb, arg=arg, res=res, state='run' if rt < s1 else 'done',
                             t0=a['t0'] + s0, t1=a['t0'] + s1))
    return dict(run=rt < a['end'], kids=kids, secs=dur(int(min(rt, a['end']) * TSCALE)), tools=len(kids))


def ag_kid_line(kd, t, c, pre):
    if kd['state'] == 'run':
        tail = [(dur(int((t - kd['t0']) * TSCALE)), T2)]
        m = (spin(t + 200), kst(kd['kind']))
    else:
        tail = [(kd['res'], T2)]
        m = ('▸', kst(kd['kind']))
    return Ln(c, pre + [m, (' ', T1), (kd['verb'], T1), (' ', T1), (kd['arg'], T2), (' · ', T4)] + tail)


def ag_head(a, t, op):
    n = ag_now(a, t)
    m = (spin(t), kst('task')) if n['run'] else ('−' if op else '▸', kst('task'))
    segs = [m, (' ', T1), ('Task: ', T0B), (a['name'], kst('task', b=True)), (' · ', T4), (f"{n['tools']} tools", T2),
            (' · ', T4), (n['secs'], T2)]
    if not n['run']:
        segs += [(' · ', T4)] + a['res']
    return segs, n


def sub1_task(b, st, t):
    L = []
    for a in b['agents']:
        op = a['id'] in st['open']
        segs, n = ag_head(a, t, op)
        L.append(Ln(1, segs, key=a['id']))
        if op:
            for kd in n['kids']:
                L.append(ag_kid_line(kd, t, 3, [('│ ', T4)]))
    return L + [None]


def sub2_task(b, st, t):
    L = []
    for a in b['agents']:
        op = a['id'] in st['open']
        segs, n = ag_head(a, t, op)
        L.append(Ln(1, segs, key=a['id']))
        if n['run'] or op:
            kids = n['kids']
            for i, kd in enumerate(kids):
                last = i == len(kids) - 1
                L.append(ag_kid_line(kd, t, 3, [('└ ' if last else '├ ', T4)]))
    return L + [None]


def sub3_task(b, st, t):
    return []


def sub3_status(st, t):
    if 'agents' not in st:
        return []
    ns = [ag_now(a, t) for a in st['agents']]
    running = sum(1 for n in ns if n['run'])
    if running:
        segs = [(spin(t), kst('task')), (' ', T1), (f'{running} agent' + ('s' if running > 1 else ''), T1)]
        if running < len(ns):
            segs += [(' · ', T4), (f'{len(ns) - running} done', T2)]
    elif t - st['agents_done'] < 3500:
        segs = [('✓', OK), (' ', T1), (f'{len(ns)} agents done', T2)]
    else:
        return []
    return segs + [('  ', T1), ('ctrl+b', key_st(st, t, 'ctrl+b'))]


def sub3_overlay(s, st, t, rb):
    if not st['panel'] or 'agents' not in st:
        return
    w, c0 = 78, W - 79
    rows = []
    nw = max(len(a['name']) for a in st['agents']) + 3
    for a in st['agents']:
        n = ag_now(a, t)
        cur = next((k for k in reversed(n['kids']) if k['state'] == 'run'), None)
        if n['run']:
            left = [(spin(t), kst('task')), (' ', T1), (a['name'].ljust(nw), T0B)]
            mid = [(cur['verb'] + ' ' + cur['arg'] if cur else 'thinking', T3)]
        else:
            left = [('✓', OK), (' ', T1), (a['name'].ljust(nw), T1)]
            mid = a['res']
        right = [(f"{n['tools']} tools", T3), (' · ', T4), (n['secs'], T2)]
        rows.append((left + mid, right))
    top = rb - len(rows) - 1
    for r in range(top, rb + 1):
        clear(s, r, c0, c0 + w)
    r4.border_row(s, top, c0, c0 + w - 1, 'top', 'square', ACCD, [('agents', ACCB)], None)
    r4.border_row(s, rb, c0, c0 + w - 1, 'bottom', 'square', ACCD, None, [('enter', T2), (' open  ', T3),
                                                                          ('ctrl+b', T2), (' close', T3)])
    for i, (left, right) in enumerate(rows):
        r = top + 1 + i
        s.put(r, c0, '│', ACCD)
        s.put(r, c0 + w - 1, '│', ACCD)
        s.segs(r, c0 + 2, left)
        s.rsegs(r, c0 + w - 3, right)


def session_sub(tl):
    st = tl.st
    p = tl.p
    st['cscale'] = TSCALE
    tl.cap('Two background agents running at once')
    tl.hold(700)
    tl.send('find the flaky tests and check the README examples still run', 'flaky tests and README')
    tl.say(["I'll send two helper agents, one for each, and wait for both."])
    agents = [dict(a, t0=tl.t + a['delay']) for a in AGENTS]
    st['agents'] = agents
    st['agents_done'] = max(a['t0'] + a['end'] for a in agents)
    st['log'].append(dict(k='task', agents=agents))
    st['work'] = 'Waiting for 2 agents'
    tl.cap(p['cap_run'])
    if p['id'] == 'subagent-3':
        tl.hold(2600)
        tl.press('ctrl+b', 'ctrl+b opens a small panel listing them')
        st['panel'] = True
        tl.hold(4200)
        tl.press('ctrl+b', 'ctrl+b closes it; the count keeps ticking in the status line')
        st['panel'] = False
    while tl.t < st['agents_done'] + 200:
        tl.hold(100)
    tl.cap(p['cap_done'])
    st['work'] = 'Working'
    tl.hold(900)
    st['ctx'], st['cost'] = 18, 0.21
    tl.say(['Both agents are back:',
            '**2 flaky tests**, `net::timeout` and `time::now`, both race a 50 ms sleep;',
            'one stale README example: `--shout` was removed in v0.3.'])
    tl.end_turn()
    tl.hold(1500)
    if p['id'] == 'subagent-3':
        tl.press('ctrl+b', 'ctrl+b still lists the finished agents and their results')
        st['panel'] = True
        tl.hold(2600)
        tl.press('ctrl+b')
        st['panel'] = False
        tl.hold(800)
    else:
        tl.click('ta', 'A click opens an agent to see its steps', hold=2600)
        tl.click('ta', 'A click folds it again', hold=900)
        st['anchor'] = None
    tl.hold(1000)


# ======================================================================
# Session 3: todo count in the status line
# ======================================================================

TODO = ['read hello.py', 'add the name argument', 'update the tests', 'run the tests', 'document it in the README']


def todo_glyph(stt):
    return {'done': ('✓', OK), 'doing': ('◆', ACCB), 'todo': ('○', T3)}[stt]


def todo_txt(stt):
    return {'done': T3, 'doing': T0, 'todo': T2}[stt]


def todo_status(st, t):
    td = st['todo']
    if td is None:
        return []
    n = sum(1 for _, s_ in td if s_ == 'done')
    hot = t - st['todo_flash'] < 1300
    return [(f'{n}/{len(td)}', ACCB if hot else T1), (' tasks', T2), ('  ', T1),
            ('ctrl+t', key_st(st, t, 'ctrl+t'))]


def todo_popup(s, st, t, rb):
    if not st['panel'] or st['todo'] is None:
        return
    td = st['todo']
    w = 44
    c0 = W - 2 - w
    top = rb - len(td) - 2
    for r in range(top, rb + 1):
        clear(s, r, c0, c0 + w)
    n = sum(1 for _, s_ in td if s_ == 'done')
    r4.border_row(s, top, c0, c0 + w - 1, 'top', 'square', ACCD, [('tasks', ACCB)], [(f'{n}/{len(td)}', T1)])
    r4.border_row(s, rb, c0, c0 + w - 1, 'bottom', 'square', ACCD, None, [('ctrl+t', T2), (' close', T3)])
    for i, (txt, stt) in enumerate(td):
        r = top + 1 + i
        s.put(r, c0, '│', ACCD)
        s.put(r, c0 + w - 1, '│', ACCD)
        s.segs(r, c0 + 2, [todo_glyph(stt), (' ', T1), (txt, todo_txt(stt))])


def todo_below(st, t):
    if not st['panel'] or st['todo'] is None:
        return []
    out = []
    for txt, stt in st['todo']:
        out.append([('  ', T1), todo_glyph(stt), (' ', T1), (txt, todo_txt(stt))])
    return out + [[]]


SIDE_W = 34


def todo_side(s, st, t, rb):
    if not st['panel'] or st['todo'] is None:
        return W
    x = W - SIDE_W
    for r in range(2, rb):
        s.put(r, x, '│', K('hair'))
    td = st['todo']
    n = sum(1 for _, s_ in td if s_ == 'done')
    s.put(2, x + 2, 'Tasks', T0B)
    s.rsegs(2, W - 2, [(f'{n}/{len(td)}', ACCB if t - st['todo_flash'] < 1300 else T1)])
    bar = SIDE_W - 4
    on = round(bar * n / len(td))
    s.segs(3, x + 2, [('─' * on, K('meter_on')), ('─' * (bar - on), K('meter_off'))])
    for i, (txt, stt) in enumerate(td):
        s.segs(5 + i, x + 2, [todo_glyph(stt), (' ', T1), (txt, todo_txt(stt))])
    s.segs(rb - 1, x + 2, [('ctrl+t', T2), (' close', T3)])
    return x - 1


def session_todo(tl):
    st = tl.st
    tl.cap('The todo list shows only as a count in the status line')
    tl.hold(700)
    tl.send('make hello.py take a name, with tests and docs', 'make hello.py take a name')

    def plan():
        st['todo'] = [[x, 'todo'] for x in TODO]
        st['todo'][0][1] = 'doing'
        st['todo_flash'] = tl.t

    def tick(i):
        st['todo'][i][1] = 'done'
        if i + 1 < len(TODO):
            st['todo'][i + 1][1] = 'doing'
        st['todo_flash'] = tl.t

    plan()
    tl.cap('The model writes a 5-item plan: the status line shows 0/5 tasks')
    tl.hold(1600)
    tl.tool('rd1', 'read', 'Read', 'hello.py', 700, [('6 lines', T2)], out=READ6)
    tick(0)
    tl.cap('The count ticks up as the model completes items')
    tl.hold(900)
    tl.tool('ed1', 'edit', 'Edit', 'hello.py', 700, stat(2, 1), diff=DIFF_HELLO)
    tick(1)
    tl.hold(900)
    tl.say(['The argument works. Now the tests.'])
    tl.tool('ed2', 'edit', 'Edit', 'tests/test_hello.py', 900, stat(41, 6), out=BIG_HEAD)
    tick(2)
    tl.hold(1000)
    tl.press('ctrl+t', tl.p['cap_open'])
    st['panel'] = True
    tl.hold(1500)
    tl.cap('It keeps ticking while open')
    tl.tool('run1', 'run', 'Run', 'cargo test', 3600, [('14 passed', OK), (' · ', T4), ('3.6s', T3)], live=RUN_PASS,
            out=PASS_OUT)
    tick(3)
    tl.hold(1800)
    tl.press('ctrl+t', 'ctrl+t closes it')
    st['panel'] = False
    tl.hold(900)
    tl.say(['Tests pass. Last, a usage note in the README.'])
    tl.tool('ed3', 'edit', 'Edit', 'README.md', 800, stat(4, 0), diff=DIFF_README)
    tick(4)
    tl.cap('5/5: done')
    tl.hold(900)
    tl.say(['Done: **hello.py** takes a name, **14 tests** pass, and the README shows how.'])
    tl.end_turn()
    tl.hold(1500)
    tl.press('ctrl+t', 'Opening it after the turn shows the finished list')
    st['panel'] = True
    tl.hold(2600)
    tl.press('ctrl+t')
    st['panel'] = False
    tl.hold(1000)


# ======================================================================
# Session 4: thinking
# ======================================================================

THINK1 = ['Printing twice usually means main() runs on import as well as from the',
          "__main__ guard. hello.py calls main() at module level and setup.py's",
          'entry point calls it again. Check the file, then the entry point.']


def tdur(ms):
    return f'{max(1, round(ms / 1000))}s'


def think_text(e):
    return [cells_segs(cs) for _, cs in reveal(e['lines'], e['n'])]


def th1(e, st, t):
    k = e['id']
    if e['state'] == 'run':
        L = [Ln(1, [('∴', TH), (' ', T1), ('Thinking…', T2), ('  ', T1), (dur(t - e['t0']), T3)], key=k)]
        if not e['redacted']:
            rows = [r for r in think_text(e) if r][-2:]
            L += [Ln(3, segs, key=k) for segs in rows]
        return L
    if e['redacted']:
        return [Ln(1, [('∴', T4), (' ', T1), ('Thought for ' + tdur(e['t1'] - e['t0']), T4)], key=k)]
    L = [Ln(1, [('∴', TH), (' ', T1), ('Thought for ' + tdur(e['t1'] - e['t0']), T3)], key=k)]
    if k in st['open']:
        L += [Ln(3, segs, key=k) for segs in think_text(e)]
    return L


def th2(e, st, t):
    k = e['id']
    op = k in st['open']
    if e['state'] == 'run':
        return [Ln(1, [(spin(t), TH), (' ', T1), ('thinking', T2), (' · ', T4), (dur(t - e['t0']), T3)], key=k)]
    d = tdur(e['t1'] - e['t0'])
    if e['redacted']:
        return [Ln(1, [('·', T4), (' ', T1), ('thinking', T3), (' · ', T4), (d, T3)], key=k)]
    L = [Ln(1, [('−' if op else '▸', TH), (' ', T1), ('thinking', T3), (' · ', T4), (d, T3)], key=k)]
    if op:
        L += [Ln(3, [('│ ', T4)] + segs, key=k) for segs in think_text(e)]
    return L


def session_think(tl):
    st = tl.st
    p = tl.p
    tl.cap('Thinking is one dim line')
    tl.hold(700)
    tl.send('why does hello.py print the greeting twice?', 'greeting prints twice')
    e = dict(k='think', id='th1', state='run', t0=tl.t, t1=None, redacted=False,
             lines=[rich(0, [(ln, THI)]) for ln in THINK1], n=0)
    st['log'].append(e)
    tl.cap(p['cap_live'])
    stops = word_stops(e['lines'])
    i = 0
    while i < len(stops):
        i += 1 + int(hsh(5, i) * 1.6)
        e['n'] = stops[min(i, len(stops)) - 1]
        tl.snap(120 + int(hsh(5, i, 3) * 70))
    e['n'] = None
    tl.hold(500)
    e['state'], e['t1'] = 'done', tl.t
    tl.cap('When it finishes it folds to one dim line with the duration')
    tl.hold(1400)
    tl.tool('rd1', 'read', 'Read', 'hello.py', 700, [('6 lines', T2)], out=READ6)
    tl.hold(200)
    tl.tool('rd2', 'read', 'Read', 'setup.py', 700, [('18 lines', T2)])
    tl.hold(600)
    e2 = dict(k='think', id='th2', state='run', t0=tl.t, t1=None, redacted=True, lines=[], n=None)
    st['log'].append(e2)
    tl.cap('Redacted thinking: only the duration, no text')
    tl.hold(5200)
    e2['state'], e2['t1'] = 'done', tl.t
    tl.hold(1200)
    st['ctx'], st['cost'] = 9, 0.06
    tl.say(['**main()** runs twice: once at import time (line 6 of `hello.py`) and once from the',
            "`console_scripts` entry point. I'll move the call under `if __name__ == '__main__':`."])
    tl.end_turn()
    tl.hold(1400)
    tl.click('th1', 'A click opens the thinking', hold=3000)
    tl.click('th1', 'A click folds it again', hold=900)
    st['note'] = None
    st['anchor'] = 'th2'
    st['sel'] = 'th2'
    tl.cap('Redacted thinking cannot be opened: a click only notes why')
    tl.hold(500)
    st['note'] = [('redacted', T2), (' · ', T4), ('the model hid this thinking; only its length is known', T3)]
    tl.hold(2400)
    st['sel'], st['note'], st['anchor'] = None, None, None
    tl.hold(1200)


# ======================================================================
# Pages
# ======================================================================

PAGE = '''<!DOCTYPE html>
<html><head><meta charset="utf-8"><title>{id}</title>
<style>
html,body{{margin:0;background:#0c0c0c}}
pre{{margin:0;font-family:"Cascadia Mono",Consolas,monospace;font-size:calc(100vw / 120 / 0.6);line-height:1.25;color:#cccccc;background:#0c0c0c;white-space:pre;overflow:hidden}}
.ctl{{display:flex;align-items:center;gap:10px;padding:6px 8px 4px;font:13px "Cascadia Mono",Consolas,monospace;color:#8c8c8c}}
.ctl button{{background:#141414;color:#cccccc;border:1px solid #2e2e2e;font:inherit;padding:3px 10px;cursor:pointer;border-radius:3px}}
.ctl button:hover{{border-color:#5f5f5f}}
.ctl button.on{{color:#ff8f40;border-color:#ff8f40}}
.ctl input{{flex:1;accent-color:#ff8f40}}
.ctl .tm{{min-width:13ch;text-align:right}}
.cap{{padding:2px 8px 12px;font:13px "Cascadia Mono",Consolas,monospace;color:#ff8f40;min-height:1.3em}}
{css}
</style></head>
<body>
<pre id="scr"></pre>
<div class="ctl"><button id="pp">❚❚ pause</button><button id="rp">↻ replay</button>
<span>speed</span><button data-s="0.5">0.5×</button><button data-s="1" class="on">1×</button><button data-s="2">2×</button>
<input id="sb" type="range" min="0" max="1000" value="0" step="1"><span class="tm" id="tm"></span></div>
<div class="cap" id="cap"></div>
<script>
{js}
</script></body></html>
'''

JS = r'''(function(){
var R=__ROWS__,FR=__FR__,CAP=__CAP__;
var s=[],a=0;for(var i=0;i<FR.length;i++){s.push(a);a+=FR[i][0];}var total=a;
function at(t){var lo=0,hi=s.length-1;while(lo<hi){var m=(lo+hi+1)>>1;if(s[m]<=t)lo=m;else hi=m-1;}return lo;}
function capAt(t){var c='';for(var i=0;i<CAP.length;i++){if(CAP[i][0]<=t)c=CAP[i][1];else break;}return c;}
var pre=document.getElementById('scr'),pp=document.getElementById('pp'),rp=document.getElementById('rp');
var sb=document.getElementById('sb'),tm=document.getElementById('tm'),cp=document.getElementById('cap');
var ct=0,hold=0,playing=true,speed=1,fi=-1,lc=null,drag=false,last=performance.now(),PAUSE=1800;
sb.max=String(total);
function paint(f){var o=[];for(var i=1;i<f.length;i++)o.push(R[f[i]]);pre.innerHTML=o.join('\n');}
function show(){var i=at(ct);if(i!==fi){fi=i;paint(FR[i]);}var c=capAt(ct);if(c!==lc){lc=c;cp.textContent=c;}
 if(!drag)sb.value=String(Math.round(ct));tm.textContent=(ct/1000).toFixed(1)+'s / '+(total/1000).toFixed(1)+'s';}
function tick(now){var dt=Math.min(100,now-last);last=now;
 if(playing&&!drag){if(hold>0){hold-=dt;if(hold<=0)ct=0;}else{ct+=dt*speed;if(ct>=total){ct=total-1;hold=PAUSE;}}}
 show();requestAnimationFrame(tick);}
function setPlay(p){playing=p;pp.textContent=p?'❚❚ pause':'▶ play';}
pp.onclick=function(){setPlay(!playing);};
rp.onclick=function(){ct=0;hold=0;setPlay(true);};
var sp=document.querySelectorAll('[data-s]');
for(var k=0;k<sp.length;k++)sp[k].onclick=function(){speed=parseFloat(this.getAttribute('data-s'));
 for(var j=0;j<sp.length;j++)sp[j].className=sp[j]===this?'on':'';};
sb.oninput=function(){drag=true;hold=0;ct=Math.min(total-1,parseFloat(sb.value));show();};
sb.onchange=function(){drag=false;};
show();requestAnimationFrame(tick);
})();'''

PAGES = [
    dict(id='tools-1', title='Tool lines: Codex-short', direction='Tool lines', run=session_tools,
         tool=s1_tool, sum=s1_sum,
         notes='One line per tool: ▸ Verb arg · result (spinner while it runs, × and red when it fails). Small '
               'diffs and live output hang under it on a quiet │ rail; a folded batch reads "▸ 3 tools · read 1 '
               'file, edited 1 file, ran 1 command · 14 passed · 4.9s". Densest of the three.'),
    dict(id='tools-2', title='Tool lines: Claude-style', direction='Tool lines', run=session_tools,
         tool=s2_tool, sum=s2_sum,
         notes='Two lines per tool, as in Claude Code: ● Verb(arg) and a └ result line in words ("Added 2 lines, '
               'removed 1"); live output and errors sit on the └ line. A folded batch is "● Read 1 file, edited 1 '
               'file, ran 1 command" with "└ 14 passed · ctrl+o to expand". Familiar, but twice the height.'),
    dict(id='tools-3', title='Tool lines: result right-aligned', direction='Tool lines', run=session_tools,
         tool=s3_tool, sum=s3_sum,
         notes='Iteration 01\'s layout: ● Verb arg on the left, dim … leaders, the result and a ▸/− open marker '
               'flush right, so results line up in one column you can scan. Uses the full width; a failure turns '
               'the verb and result red.'),
    dict(id='subagent-1', title='Subagents: one live line each', direction='Subagents', run=session_sub,
         task=sub1_task, cap_run='One live line per agent: spinner, tool count, elapsed time',
         cap_done='Each folds to its result when it finishes',
         notes='Each background agent is a single live line, "⠋ Task: find flaky tests · 4 tools · 31s", that '
               'becomes "▸ Task: … · 5 tools · 32s · 2 flaky tests" when done. Its steps stay hidden until you '
               'open it. Calmest transcript.'),
    dict(id='subagent-2', title='Subagents: nested live steps', direction='Subagents', run=session_sub,
         task=sub2_task, cap_run='Each agent shows its steps live, nested under it',
         cap_done='When an agent finishes its steps fold away to one line',
         notes='Like option 1, but while an agent runs its steps stream nested under it in a ├/└ tree, each '
               'collapsing as it finishes; when the agent is done the tree folds to one result line (openable). '
               'Shows the most, and the transcript jumps as steps arrive.'),
    dict(id='subagent-3', title='Subagents: status-line count + panel', direction='Subagents', run=session_sub,
         task=sub3_task, status=sub3_status, overlay=sub3_overlay,
         cap_run='Only a count in the status line: ⠋ 2 agents',
         cap_done='Agents done: the status line says so briefly, the model reports the results',
         notes='Agents never touch the transcript: the status line shows "⠋ 2 agents" (then "1 agent · 1 done", '
               'then "✓ 2 agents done" for a few seconds), and ctrl+b opens a small boxed panel above the input '
               'with each agent\'s current step, tool count and time. The panel paints over the transcript.'),
    dict(id='todo-1', title='Todo status: popup checklist', direction='Todo status', run=session_todo,
         status=todo_status, overlay=todo_popup, cap_open='ctrl+t opens a checklist popup above the input',
         notes='"3/5 tasks  ctrl+t" in the status line (the count flashes ember when it ticks). ctrl+t opens a '
               'small boxed checklist above the input, right-aligned under the count, over the transcript: ✓ done, '
               '◆ current, ○ to do.'),
    dict(id='todo-2', title='Todo status: inline expand', direction='Todo status', run=session_todo,
         status=todo_status, below=todo_below, cap_open='ctrl+t expands the list in place, under the input',
         notes='Same count in the status line; ctrl+t grows the list in place between the input and the status '
               'line, pushing the input up instead of covering anything. No box, no overlay.'),
    dict(id='todo-3', title='Todo status: side panel', direction='Todo status', run=session_todo,
         status=todo_status, side=todo_side, cap_open='ctrl+t opens a side panel; the transcript narrows',
         notes='Same count; ctrl+t opens a 34-column panel on the right (hairline divider, progress rule, the '
               'list) and the transcript narrows beside it. Good for keeping the plan in view while it works.'),
    dict(id='thinking-1', title='Thinking: ∴ Thought for 4s', direction='Thinking', run=session_think,
         think=th1, cap_live='While thinking, the latest 2 lines stream dim under ∴ Thinking…',
         notes='"∴ Thinking… 2.1s" with the newest two lines of thought streaming under it in dim italics, then '
               'one dim "∴ Thought for 4s" (Claude Code\'s wording). Opened, the full text sits indented under it. '
               'Redacted thinking is the same line one shade darker and does nothing when clicked.'),
    dict(id='thinking-2', title='Thinking: ▸ thinking · 4s', direction='Thinking', run=session_think,
         think=th2, cap_live='While thinking, only a spinner and the time: no text',
         notes='Shaped like a tool line: "⠋ thinking · 2s" with no text while it runs, then "▸ thinking · 4s"; '
               'opened it is "− thinking" with the text on a │ rail. Redacted is "· thinking · 6s": a dot instead '
               'of ▸ says there is nothing to open.'),
]


def build(p):
    p = dict(p)
    p.setdefault('tool', s1_tool)
    p.setdefault('sum', s1_sum)
    tl = TL(p)
    p['run'](tl)
    book = Book()
    fd = book.frames(tl.frames)
    css_ = '\n'.join(f'.{c}{{{k}}}' for k, c in book.styles.items())
    js = (JS.replace('__ROWS__', json.dumps(book.rows, ensure_ascii=False))
          .replace('__FR__', json.dumps(fd, separators=(',', ':')))
          .replace('__CAP__', json.dumps(tl.caps, ensure_ascii=False)))
    page = PAGE.format(id=p['id'], css=css_, js=js)
    d = OUT / p['id']
    d.mkdir(parents=True, exist_ok=True)
    (d / 'index.html').write_text(page, encoding='utf-8')
    (d / 'meta.json').write_text(json.dumps({'title': p['title'], 'direction': p['direction'], 'notes': p['notes']},
                                            ensure_ascii=False, indent=2) + '\n', encoding='utf-8')
    return tl, page


def main():
    out = open(sys.stdout.fileno(), 'w', encoding='utf-8', closefd=False)
    dump = '--dump' in sys.argv
    only = [a for a in sys.argv[1:] if not a.startswith('-') and not a[0].isdigit()]
    for p in PAGES:
        if only and p['id'] not in only:
            continue
        tl, page = build(p)
        total = sum(d for _, d in tl.frames)
        print(f"{p['id']}: {len(tl.frames)} frames / {total / 1000:.1f}s, {len(page) // 1024} KiB", file=out)
        if dump:
            want = [float(x) for x in (sys.argv[sys.argv.index('--at') + 1].split(',') if '--at' in sys.argv
                                       else ['10', '25', '40'])]
            acc = 0
            for grid, d in tl.frames:
                if want and acc / 1000 >= want[0]:
                    print(f"===== {p['id']} t={acc / 1000:.1f}s", file=out)
                    print(text_of(grid), file=out)
                    want.pop(0)
                acc += d
    for w in PROBLEMS[:40]:
        print('PROBLEM', w, file=out)
    print(f'{len(PROBLEMS)} problems', file=out)
    return 1 if PROBLEMS else 0


if __name__ == '__main__':
    sys.exit(main())
