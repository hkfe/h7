"""Component mockups, batch B (`comp_b`) for the H7 UI lab.

One small page per component idea so each piece can be voted on alone:

  approval-1..3   where the permission prompt sits (box / inline card / one line)
  question-1..3   Claude's AskUserQuestion (picker / inline card / tabbed panel)
  msg-1..3        your message vs the agent's text (band, marker, agent marker)
  menu-1..3       the / command menu above the input
  status-1..3     working indicator and status line (placement, spinner)

The owner's fixed decisions apply to every page: Claude Code / Codex-like but
simple, the Ember palette (r4 PAL), your message is a faint warm band with an
orange ▌ and bright bold text, tools collapse to one line when they finish,
thinking is one dim line, todos are only `3/5 tasks` in the status line, and
approvals use Claude Code's three options (number keys 1-3 work).

Same machinery as r3/r4: Python draws and validates every 120x40 frame,
rows are interned, and a tiny inline player redraws one <pre>. Key presses are
shown under the screen (outside the grid), never inside it.

Run:  python gen/comp_b.py                 (writes variants/<id> for all 15)
      python gen/comp_b.py --dump ID --at 3,9,15   (prints frames as text)
"""
import json
import pathlib
import sys

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import r4  # noqa: E402,F401  (palette)
from r2 import W, H, S, SKIP, Scr, md, FOLDER  # noqa: E402
from r3 import Book, check, hsh, mix, text_of, WARN, slen  # noqa: E402
from r4 import PAL, K, T0, T0B, T1, T2, T3, T4, HAIR, FAINT, ACC, ACCB, ACCD, OK, ERR, AST, STRONG, CODE  # noqa: E402
from r4 import diff_rows, seg_clip, put_clip, meter, dur, clock  # noqa: E402

ROOT = pathlib.Path(__file__).resolve().parent.parent
OUT = ROOT / 'variants'

SPIN = '⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏'
TH = K('think')
SELBG = PAL['sel_bg']
DEEP = PAL['accent_deep']
UBG = PAL['user_bg']


def spin(t):
    return SPIN[(t // 80) % 10]


def kc(kind):
    return K(dict(read='look', search='look', edit='edit', write='create', run='run', ask='accent')[kind])


# ======================================================================
# Lines, wrapping, transcript view
# ======================================================================

class L:
    """One transcript row: segs at column c, optional right-aligned segs, optional bg span."""
    __slots__ = ('c', 'segs', 'right', 'bg', 'bg0', 'bg1', 'rx')

    def __init__(self, segs, c=1, right=None, bg=None, bg0=0, bg1=W, rx=W - 2):
        self.c, self.segs, self.right, self.bg, self.bg0, self.bg1, self.rx = c, segs, right, bg, bg0, bg1, rx


def draw_l(s, r, ln):
    if ln is None:
        return
    if ln.bg:
        s.tint(r, ln.bg0, ln.bg1, ln.bg)
    rc = ln.rx
    if ln.right:
        rc = ln.rx - slen(ln.right)
        s.segs(r, rc, ln.right)
    room = (rc - 2 if ln.right else ln.rx) - ln.c
    put_clip(s, r, ln.c, seg_clip(ln.segs, max(0, room)), W)


def view(s, lines, top, bot):
    n = bot - top
    vis = lines[-n:] if len(lines) > n else lines
    for i, ln in enumerate(vis):
        draw_l(s, top + i, ln)


def merge(cells):
    out = []
    for ch, st in cells:
        if out and out[-1][1] is st:
            out[-1] = (out[-1][0] + ch, st)
        else:
            out.append((ch, st))
    return out


def wrap(segs, width):
    cells = [(ch, st) for t, st in segs for ch in t]
    lines = []
    while len(cells) > width:
        cut = next((i for i in range(width, 0, -1) if cells[i][0] == ' '), width)
        lines.append(merge(cells[:cut]))
        cells = cells[cut:]
        while cells and cells[0][0] == ' ':
            cells = cells[1:]
    lines.append(merge(cells))
    return lines


def reveal(lines, n):
    """Cut a list of seg-lines to the first n cells (None = everything)."""
    if n is None:
        return lines
    out = []
    for sg in lines:
        if n <= 0:
            break
        out.append(seg_take(sg, n))
        n -= slen(sg)
    return out


def seg_take(sg, n):
    out = []
    for t, st in sg:
        if n <= 0:
            break
        out.append((t[:n], st))
        n -= len(t)
    return out


def plain_len(text):
    return slen(md(text, T1, T1, T1))


# ======================================================================
# Message styles (msg-1..3 vary these; every other page uses STY1)
# ======================================================================

STY1 = dict(band=UBG, span='full', mark='▌', mark_all=True, pad=None, fg=PAL['user_fg'],
            amark='•', amark_st=ACCD, aind=2, chip='plain')


def user_lines(text, sty, paste=None):
    band, fg = sty['band'], sty['fg']
    ust = S(fg, b=True, bg=band)
    mst = S(PAL['user_mark'], bg=band)
    segs = []
    if paste:
        segs += chip_segs(paste, sty, band) + [(' ', ust)]
    segs += [(text, ust)]
    rows = wrap(segs, W - 10)
    out = []
    span_w = max(slen(r) for r in rows) + 5
    for i, sg in enumerate(rows):
        mk = sty['mark'] if (i == 0 or sty['mark_all']) else ' '
        bg1 = W if sty['span'] == 'full' else min(W, span_w)
        out.append(L([(mk, mst), (' ', ust)] + sg, c=1, bg=band, bg0=0, bg1=bg1))
    if sty['pad'] == 'half':
        bg1 = W if sty['span'] == 'full' else min(W, span_w)
        out = [L([('▄' * bg1, S(band))], c=0)] + out + [L([('▀' * bg1, S(band))], c=0)]
    elif sty['pad'] == 'full':
        pad = L([(sty['mark'], mst)], c=1, bg=band, bg0=0, bg1=W)
        out = [pad] + out + [pad]
    return out


def chip_segs(n, sty, band):
    label = f'[Pasted {n} lines]'
    if sty['chip'] == 'plain':
        return [(label, S(PAL['accent'], bg=band))]
    if sty['chip'] == 'solid':
        return [(f' Pasted {n} lines ', S('#ffe0c4', bg='#5a3420'))]
    return [(label, S(PAL['accent'], u=True, bg=band))]


def agent_lines(text, sty, n=None):
    ind = sty['aind']
    body = wrap(md(text, AST, STRONG, CODE), W - 4 - ind)
    body = reveal(body, n)
    out = []
    for i, sg in enumerate(body):
        if i == 0 and sty['amark']:
            out.append(L([(sty['amark'], sty['amark_st']), (' ' * (ind - 1), T1)] + sg, c=1))
        else:
            out.append(L(sg, c=1 + ind))
    return out


# ======================================================================
# Blocks -> lines
# ======================================================================

def tool_line(b, t):
    st_ = b['state']
    k = kc(b['kind'])
    if st_ == 'run':
        dot, right = (spin(t), k), [(dur(t - b['t0']), T2)]
    elif st_ == 'ask':
        dot, right = ('◆', ACCB), [('waiting for you', ACC)]
    elif st_ == 'no':
        dot, right = ('×', ERR), b['right']
    else:
        dot, right = ('●', k), b['right']
    out = [L([dot, (' ', T1), (b['verb'], T0), ('  ', T1), (b['arg'], T1)], right=right)]
    if st_ == 'run' and b.get('live'):
        for i, txt in enumerate(b['live'][-3:]):
            out.append(L([('└ ' if i == 0 else '  ', T4), (txt, T3)], c=3))
    return out


def lines_of(blocks, t, sty=STY1):
    out = []
    for b in blocks:
        k = b['k']
        if k == 'blank':
            out.append(None)
        elif k == 'user':
            out += user_lines(b['text'], sty, b.get('paste'))
        elif k == 'agent':
            out += agent_lines(b['text'], sty, b.get('n'))
        elif k == 'think':
            if b['state'] == 'run':
                out.append(L([('◇', TH), (' Thinking…', T3)]))
            else:
                out.append(L([('◇', TH), (f" Thought for {b['secs']}s", T3)]))
        elif k == 'tool':
            out += tool_line(b, t)
        elif k == 'fn':
            out += b['fn'](t)
    return out


PRE = [
    dict(k='user', text='make hello.py take a name'), dict(k='blank'),
    dict(k='think', state='done', secs=2),
    dict(k='tool', kind='read', verb='Read', arg='hello.py', state='done', right=[('6 lines', T3)]),
    dict(k='tool', kind='edit', verb='Edit', arg='hello.py', state='done',
         right=[('+2', K('add_fg')), (' ', T1), ('−1', K('del_fg'))]),
    dict(k='tool', kind='run', verb='Bash', arg='python hello.py Ada', state='done', right=[('hello, Ada', T2)]),
    dict(k='blank'),
    dict(k='agent', text='Done. **hello.py** reads the first argument with `sys.argv` and falls back to `world`.'),
    dict(k='blank'),
]


def pre():
    return [dict(b) for b in PRE]


# ======================================================================
# Chrome: top line, input, working row, status line
# ======================================================================

MODES = {'default': T2, 'accept edits': K('create'), 'plan': K('look')}


def top_line(s, st):
    s.put(0, 1, 'h7', ACCB)
    s.put(0, 3, '.dev', ACCD)
    s.put(0, 9, st['title'], T2)
    s.rsegs(0, W - 2, [('main', T2), (' ·', T4), (' ' + st['git'], T3)])


def status_segs(st):
    return [('opus 5.5', T2), ('   ', T4)] + meter(st['ctx']) + [(f" {st['ctx']}% context", T2), ('   ', T4),
                                                                 (f"${st['cost']:.2f}", T2), ('   ', T4),
                                                                 (st['tasks'], T2)]


def status_line(s, st, r=H - 1):
    s.segs(r, 2, [(st['mode'], ACCB if st['mode'] == 'default' else MODES[st['mode']]), ('   ', T4), (FOLDER, T2)])
    s.rsegs(r, W - 2, status_segs(st))


def input_segs(st, sty=STY1):
    sg = []
    if st.get('paste'):
        sg += chip_segs(st['paste'], sty, None) + [(' ', T0)]
    return sg + [(st['input'], T0)]


def cursor_on(st, t):
    return t < st.get('solid_until', 0) or (t // 530) % 2 == 0


def input_box(s, st, t, bot, locked=False, placeholder=None, sty=STY1, bd=T4):
    """Input box whose bottom border is row `bot`; returns its top border row."""
    rows = wrap(input_segs(st, sty), W - 7) if (st['input'] or st.get('paste')) else [[]]
    top = bot - len(rows) - 1
    s.put(top, 0, '┌' + '─' * (W - 2) + '┐', bd)
    s.put(bot, 0, '└' + '─' * (W - 2) + '┘', bd)
    for i, sg in enumerate(rows):
        r = top + 1 + i
        s.put(r, 0, '│', bd)
        s.put(r, W - 1, '│', bd)
        if i == 0:
            s.put(r, 2, '❯', T4 if locked else ACC)
        c = s.segs(r, 4, sg)
        if i == len(rows) - 1:
            if locked:
                if placeholder:
                    s.segs(r, 4, placeholder)
            elif cursor_on(st, t):
                s.put(r, c, '█', K('cursor'))
    return top


def work_row(s, st, t, r):
    w = st.get('work')
    if st.get('waiting'):
        c = s.segs(r, 1, [('◆', ACCB), (' waiting for you', T1), (' · ', T4), (clock(t - st['turn_t0']), T2)])
        s.hl(r, c + 2, W - 1, '─', T4)
    elif w:
        left = [(spin(t), ACC), (' ', T1), (w, T1), (' · ', T4), (clock(t - st['turn_t0']), T2)]
        c = s.segs(r, 1, left)
        rc = s.rsegs(r, W - 2, [('esc', T2), (' to interrupt', T3)])
        s.hl(r, c + 2, rc - 2, '─', T4)
    else:
        s.hl(r, 1, W - 1, '─', FAINT)


def std_bottom(s, st, t, sty=STY1):
    status_line(s, st)
    top = input_box(s, st, t, H - 2, sty=sty)
    work_row(s, st, t, top - 1)
    return top - 1


def state(**kw):
    st = dict(title='make hello.py take a name', git='1 changed', input='', paste=None, blocks=pre(), work=None,
              waiting=False, turn_t0=0, ctx=8, cost=0.02, tasks='2/5 tasks', mode='default', solid_until=0)
    st.update(kw)
    return st


# ======================================================================
# Timeline
# ======================================================================

class TL:
    def __init__(self, name, draw, st):
        self.name, self.draw, self.st = name, draw, st
        self.t = 0
        self.frames = []
        self.keys = []

    def snap(self, d):
        scr = Scr(f'{self.name} t={self.t}')
        self.draw(scr, self.st, self.t)
        check(scr)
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

    def key(self, label):
        self.keys.append([self.t, label])

    def type(self, text, seed, field='input', st=None, speed=1.0):
        st = st if st is not None else self.st
        for i, ch in enumerate(text):
            st[field] += ch
            d = int((45 + int(hsh(seed, i) * 55) + (50 if ch == ' ' else 0)) * speed)
            self.st['solid_until'] = self.t + d + 500
            self.snap(d)

    def submit(self, text=None, paste=None):
        st = self.st
        text = st['input'] if text is None else text
        self.key('enter')
        st['blocks'] += [dict(k='user', text=text, paste=paste or st.get('paste')), dict(k='blank')]
        st.update(input='', paste=None, turn_t0=self.t)

    def stream(self, text, seed, sty=STY1):
        b = dict(k='agent', text=text, n=0)
        self.st['blocks'].append(b)
        total = plain_len(text)
        plain = ''.join(t for t, _ in md(text, T1, T1, T1))
        stops = [i for i in range(1, len(plain)) if plain[i - 1] == ' '] + [total]
        i = 0
        while i < len(stops):
            i += 1 + int(hsh(seed, i) * 2.4)
            b['n'] = stops[min(i, len(stops)) - 1]
            self.snap(50 + int(hsh(seed, i, 7) * 45))
        b['n'] = None
        return b

    def think(self, ms, verb='Thinking'):
        b = dict(k='think', state='run', secs=max(1, round(ms / 1000)))
        self.st['blocks'].append(b)
        self.st['work'] = verb
        self.hold(ms)
        b['state'] = 'done'
        return b

    def tool(self, kind, verb, arg, right, work=None, **kw):
        b = dict(k='tool', kind=kind, verb=verb, arg=arg, state='run', t0=self.t, right=right, **kw)
        self.st['blocks'].append(b)
        if work:
            self.st['work'] = work
        return b


# ======================================================================
# Page output
# ======================================================================

PAGE = '''<!DOCTYPE html>
<html><head><meta charset="utf-8"><title>{id}</title>
<style>
html,body{{margin:0;background:#0c0c0c}}
pre{{margin:0;font-family:"Cascadia Mono",Consolas,monospace;font-size:calc(100vw / 120 / 0.6);line-height:1.25;color:#cccccc;background:#0c0c0c;white-space:pre;overflow:hidden}}
.ctl{{display:flex;align-items:center;gap:10px;padding:8px 8px 12px;font:13px "Cascadia Mono",Consolas,monospace;color:#8c8c8c}}
.ctl button{{background:#141414;color:#cccccc;border:1px solid #2e2e2e;font:inherit;padding:3px 10px;cursor:pointer;border-radius:3px}}
.ctl button:hover{{border-color:#5f5f5f}}
.ctl button.on{{color:#ff8f40;border-color:#ff8f40}}
.ctl input{{flex:1;accent-color:#ff8f40}}
.ctl .tm{{min-width:13ch;text-align:right}}
.ctl .key{{min-width:9ch;color:#ff8f40;border:1px solid #3a2a20;border-radius:3px;padding:2px 8px;text-align:center;opacity:0;transition:opacity .15s}}
.ctl .key.on{{opacity:1}}
{css}
</style></head>
<body>
<pre id="scr"></pre>
<div class="ctl"><button id="pp">❚❚ pause</button><button id="rp">↻ replay</button>
<span>speed</span><button data-s="0.5">0.5×</button><button data-s="1" class="on">1×</button><button data-s="2">2×</button>
<span class="key" id="ky">&nbsp;</span>
<input id="sb" type="range" min="0" max="1000" value="0" step="1"><span class="tm" id="tm"></span></div>
<script>
{js}
</script></body></html>
'''

JS = r'''(function(){
var R=__ROWS__,F=__FR__,KEYS=__KEYS__;
var st=[],a=0;for(var i=0;i<F.length;i++){st.push(a);a+=F[i][0];}var total=a;
function at(t){var lo=0,hi=st.length-1;while(lo<hi){var m=(lo+hi+1)>>1;if(st[m]<=t)lo=m;else hi=m-1;}return lo;}
var pre=document.getElementById('scr'),pp=document.getElementById('pp'),rp=document.getElementById('rp');
var sb=document.getElementById('sb'),tm=document.getElementById('tm'),ky=document.getElementById('ky');
var t=0,cur=-1,hold=0,playing=true,speed=1,drag=false,last=performance.now(),PAUSE=2200;
sb.max=String(total);
function paint(i){var f=F[i],o=[];for(var k=1;k<f.length;k++)o.push(R[f[k]]);pre.innerHTML=o.join('\n');}
function keyAt(t){var lab='';for(var k=0;k<KEYS.length;k++){if(KEYS[k][0]<=t&&t-KEYS[k][0]<900)lab=KEYS[k][1];}return lab;}
function show(){var i=at(t);if(i!==cur){cur=i;paint(i);}
 var lab=keyAt(t);if(lab){ky.textContent=lab;ky.className='key on';}else{ky.className='key';}
 if(!drag)sb.value=String(Math.round(t));tm.textContent=(t/1000).toFixed(1)+'s / '+(total/1000).toFixed(1)+'s';}
function tick(now){var dt=Math.min(100,now-last);last=now;
 if(playing&&!drag){if(hold>0){hold-=dt;if(hold<=0)t=0;}else{t+=dt*speed;if(t>=total){t=total-1;hold=PAUSE;}}}
 show();requestAnimationFrame(tick);}
function setPlay(p){playing=p;pp.textContent=p?'❚❚ pause':'▶ play';}
pp.onclick=function(){setPlay(!playing);};
rp.onclick=function(){t=0;hold=0;setPlay(true);};
var sp=document.querySelectorAll('[data-s]');
for(var k=0;k<sp.length;k++)sp[k].onclick=function(){speed=parseFloat(this.getAttribute('data-s'));
 for(var j=0;j<sp.length;j++)sp[j].className=sp[j]===this?'on':'';};
sb.oninput=function(){drag=true;hold=0;t=Math.min(total-1,parseFloat(sb.value));show();};
sb.onchange=function(){drag=false;};
show();requestAnimationFrame(tick);
})();'''


def write_page(v, tl):
    book = Book()
    fd = book.frames(tl.frames)
    style_css = '\n'.join(f'.{c}{{{k}}}' for k, c in book.styles.items())
    js = (JS.replace('__ROWS__', json.dumps(book.rows, ensure_ascii=False))
          .replace('__FR__', json.dumps(fd, separators=(',', ':')))
          .replace('__KEYS__', json.dumps(tl.keys, ensure_ascii=False, separators=(',', ':'))))
    page = PAGE.format(id=v['id'], css=style_css, js=js)
    d = OUT / v['id']
    d.mkdir(parents=True, exist_ok=True)
    (d / 'index.html').write_text(page, encoding='utf-8')
    (d / 'meta.json').write_text(json.dumps({'title': v['title'], 'direction': v['direction'], 'notes': v['notes']},
                                            ensure_ascii=False, indent=2) + '\n', encoding='utf-8')
    return page


# ======================================================================
# 1. Approvals
# ======================================================================

OPT3 = 'No, and tell it what to do differently (esc)'
ASK_BASH = dict(kind='bash', tool='Bash', title='Bash command', arg='rm -rf build', short='Run rm -rf build?',
                desc='Remove the old build output', q='Do you want to proceed?',
                opts=['Yes', "Yes, and don't ask again for rm -rf build this session", OPT3])
GREET_DIFF = diff_rows([(6, '-', 'def greet():'), (6, '+', "def greet(name='world'):"),
                        (7, '-', "    print('hello')"), (7, '+', "    print(f'hello, {name}')")])
ASK_EDIT = dict(kind='edit', tool='Edit', title='Edit file', arg='src/greet.py', short='Edit src/greet.py (+2 −1)?',
                desc='src/greet.py', q='Do you want to make this edit to greet.py?',
                opts=['Yes', "Yes, and don't ask again for Edit this session", OPT3])
SHORT = ['yes', 'always', 'no']


def opt_rows(a, num_fmt='{n}. ', mark='❯'):
    """Option rows: list of (segs, selected, flashing)."""
    out = []
    for i, o in enumerate(a['opts']):
        sel = i == a['sel']
        fl = sel and a.get('chosen') is not None
        st = ACCB if sel else T1
        out.append(([(mark if sel else ' ', ACCB), (' ', T1), (num_fmt.format(n=i + 1), ACC if sel else T3),
                     (o, st)], sel, fl))
    return out


def ask_body(a):
    """The content rows of the full prompt: list of (segs, bg)."""
    rows = []
    if a['kind'] == 'bash':
        rows += [([('  ' + a['arg'], T0B)], None), ([('  ' + a['desc'], T3)], None)]
    else:
        rows += [([('  ' + a['desc'], T0B), ('   ', T1), ('+2', K('add_fg')), (' ', T1), ('−1', K('del_fg'))], None),
                 ([], None)]
        rows += [([('  ', T1)] + sg, bg) for sg, bg in GREET_DIFF]
    return rows


def draw_ask_box(s, st, t):
    """approval-1: a rounded box replaces the input until answered."""
    a = st['ask']
    status_line(s, st)
    body = ask_body(a)
    opts = opt_rows(a)
    inner = [([], None)] + body + [([], None), ([(a['q'], T1)], None)] + \
        [(sg, ('o', sel, fl)) for sg, sel, fl in opts]
    bot = H - 2
    top = bot - len(inner) - 1
    bd = ACCD
    s.put(top, 0, '╭' + '─' * (W - 2) + '╮', bd)
    s.segs(top, 2, [(' ', bd), (a['title'], ACCB), (' ', bd)])
    s.rsegs(top, W - 3, [(' ', bd), (a['tool'], T3), (' ', bd)])
    s.put(bot, 0, '╰' + '─' * (W - 2) + '╯', bd)
    s.rsegs(bot, W - 3, [(' ', bd), ('1-3', T2), (' or ', T3), ('↑↓', T2), (' enter', T3), (' ', bd)])
    for i, (sg, bg) in enumerate(inner):
        r = top + 1 + i
        s.put(r, 0, '│', bd)
        s.put(r, W - 1, '│', bd)
        if isinstance(bg, tuple):
            _, sel, fl = bg
            if fl:
                s.tint(r, 2, 4 + slen(sg) + 1, DEEP)
            s.segs(r, 2, sg)
        else:
            if bg:
                s.tint(r, 4, W - 3, bg)
            s.segs(r, 2, sg)
    work_row(s, st, t, top - 1)
    return top - 1


def card_lines(a, t):
    """approval-2: an inline card in the chat."""
    x1 = 104
    bd = T4
    out = []

    def row(sg, bg=None, flash_w=0):
        ln = L([('│', bd), (' ', T1)] + sg, c=1, bg=bg, bg0=4, bg1=x1 - 1, rx=x1 + 1)
        ln.right = [('│', bd)]
        out.append(ln)
        if flash_w:
            ln.bg, ln.bg0, ln.bg1 = DEEP, 3, 3 + flash_w

    title = f"Allow {a['tool']}?"
    top = [('┌─ ', bd), ('◆', ACCB), (' ' + title, ACCB), (' ', bd)]
    top.append(('─' * (x1 - 1 - slen(top)) + '┐', bd))
    out.append(L(top, c=1, rx=W - 2))
    for sg, bg in ask_body(a):
        row(sg, bg)
    row([])
    for sg, sel, fl in opt_rows(a, num_fmt='{n}  ', mark='›'):
        row(sg, flash_w=slen(sg) + 1 if fl else 0)
    bot_r = [('1-3', T2), (' choose · ', T3), ('↑↓', T2), (' move · ', T3), ('enter', T2), (' confirm', T3)]
    bot = [('└', bd), ('─' * (x1 - 3 - slen(bot_r) - 1), bd), (' ', bd)] + bot_r + [(' ─┘', bd)]
    out.append(L(bot, c=1, rx=W - 2))
    return out


def draw_ask_card(s, st, t):
    status_line(s, st)
    locked = st.get('ask') is not None
    ph = [('answer the card above', T3), ('  ·  ', T4), ('1-3', T2), (' to choose', T3)] if locked else None
    top = input_box(s, st, t, H - 2, locked=locked, placeholder=ph)
    work_row(s, st, t, top - 1)
    return top - 1


def draw_ask_line(s, st, t):
    """approval-3: one compact line above the input; tab expands it."""
    a = st['ask']
    status_line(s, st)
    top = input_box(s, st, t, H - 2)
    r = top - 1
    left = [('◆', ACCB), (' ', T1), (a['short'], T0B), ('   ', T1)]
    for i, w in enumerate(SHORT):
        if i:
            left.append((' · ', T4))
        hot = a.get('chosen') == i
        st_ = S(PAL['accent'], b=True, bg=DEEP) if hot else T1
        left += [(str(i + 1), ACCB if not hot else st_), (' ' + w, st_)]
    c = s.segs(r, 1, left)
    right = [('tab', T2), (' hide' if a['open'] else ' details', T3)]
    rc = s.rsegs(r, W - 2, right)
    s.hl(r, c + 2, rc - 2, '─', T4)
    if not a['open']:
        return r
    rows = ask_body(a) + [([], None)]
    for i, o in enumerate(a['opts']):
        rows.append(([('  ', T1), (str(i + 1), ACC), ('  ' + o, T2)], None))
    rtop = r - len(rows) - 1
    s.hl(rtop, 1, W - 1, '─', HAIR)
    s.segs(rtop, 3, [(' ', T1), (a['title'], T2), (' ', T1)])
    for i, (sg, bg) in enumerate(rows):
        if bg:
            s.tint(rtop + 1 + i, 3, W - 2, bg)
        s.segs(rtop + 1 + i, 1, sg)
    return rtop


def approval_draw(style):
    def draw(s, st, t):
        top_line(s, st)
        if st.get('ask') and style == 'box':
            rb = draw_ask_box(s, st, t)
        elif st.get('ask') and style == 'line':
            rb = draw_ask_line(s, st, t)
        elif style == 'card':
            rb = draw_ask_card(s, st, t)
        else:
            rb = std_bottom(s, st, t)
        view(s, lines_of(st['blocks'], t), 2, rb)
    return draw


def approval_script(v):
    style = v['style']
    st = state(title='clean the build and make greet take a name')
    tl = TL(v['id'], approval_draw(style), st)
    B = st['blocks']
    tl.hold(900)
    tl.type('clean out build/ and make greet() take a name', 3)
    tl.hold(300)
    tl.submit()
    tl.think(1500)

    def ask(base, tool):
        a = dict(base, sel=0, chosen=None, open=False)
        st['ask'], st['waiting'], st['work'] = a, True, None
        if style == 'card':
            tool['state'] = 'hide'
            card = dict(k='fn', fn=lambda t, a=a: card_lines(a, t))
            B.insert(B.index(tool), card)
            B.remove(tool)
            return a, card
        tool['state'] = 'ask'
        return a, None

    def answer(a, card, tool, i):
        a['sel'] = i
        a['chosen'] = i
        tl.hold(380)
        st['ask'], st['waiting'] = None, False
        if card:
            B[B.index(card)] = tool
        tool['state'] = 'run'
        tool['t0'] = tl.t

    # ---- Bash
    bt = tl.tool('run', 'Bash', 'rm -rf build', [('✓', OK), (' build/ removed', T2)])
    a, card = ask(ASK_BASH, bt)
    tl.hold(2600)
    tl.key('1')
    answer(a, card, bt, 0)
    st['work'] = 'Running rm -rf build'
    bt['live'] = []
    tl.hold(1100)
    bt['state'] = 'done'
    st.update(git='clean', ctx=9)
    tl.think(900)
    # ---- Edit
    et = tl.tool('edit', 'Edit', 'src/greet.py', [('+2', K('add_fg')), (' ', T1), ('−1', K('del_fg'))])
    a, card = ask(ASK_EDIT, et)
    tl.hold(1500)
    if style == 'line':
        tl.key('tab')
        a['open'] = True
        tl.hold(2600)
        tl.key('2')
        answer(a, card, et, 1)
    else:
        tl.hold(900)
        tl.key('↓')
        a['sel'] = 1
        tl.hold(900)
        tl.key('enter')
        answer(a, card, et, 1)
    st['work'] = 'Editing src/greet.py'
    tl.hold(600)
    et['state'] = 'done'
    st.update(git='1 changed', ctx=11, cost=0.03)
    tl.think(700)
    B.append(dict(k='blank'))
    st['work'] = 'Writing'
    tl.stream('Done: **build/** is gone and `greet()` now takes a name, defaulting to `world`. '
              'Edits are allowed for the rest of this session.', 21)
    st['work'] = None
    tl.hold(2400)
    return tl


# ======================================================================
# 2. Questions (AskUserQuestion)
# ======================================================================

QS = [
    dict(head='Location', text='Where should greet look for its config?', multi=False,
         opts=[('./greet.toml', 'next to the project'), ('~/.config/greet/config.toml', 'per user, shared by projects'),
               ('Both', 'the project file overrides the user file')],
         preview=['[greet]', "name = 'world'"]),
    dict(head='Settings', text='Which settings should be configurable?', multi=True,
         opts=[('default name', 'used when no argument is given'), ('greeting word', 'hello, hi, hey …'),
               ('--shout by default', 'always print in capitals'), ('color output', 'the name in orange')],
         preview=[]),
]
OTHER_ANS = 'only $GREET_CONFIG, if set'
PICKS = [0, 1, 3]


def q_opts(q):
    return list(q['opts']) + [('Other', 'type your own answer')]


def q_answer_text(qs, i):
    a = qs['answers'][i]
    if a is None:
        return ''
    if isinstance(a, list):
        return ', '.join(QS[i]['opts'][j][0] for j in a)
    return a


def q_rows(qs, t, desc_inline=False, num=True, sel_bg=False):
    """Option rows for the current question: list of (segs, is_sel)."""
    q = QS[qs['cur']]
    out = []
    for j, (lab, desc) in enumerate(q_opts(q)):
        sel = j == qs['sel']
        other = j == len(q['opts'])
        mark = ('❯' if sel else ' ', ACCB)
        sg = [mark, (' ', T1)]
        if num:
            sg.append((f'{j + 1}. ', ACC if sel else T3))
        if q['multi'] and not other:
            on = j in qs['picked']
            sg += [('[', T3), ('✓' if on else ' ', ACCB), (']', T3), (' ', T1)]
        if other and (qs['typing'] or qs['other']):
            sg.append((qs['other'], T0))
            if qs['typing'] and cursor_on(qs, t):
                sg.append(('█', K('cursor')))
            out.append((sg, sel, None))
            continue
        sg.append((lab, ACCB if sel else T1))
        out.append((sg, sel, desc))
    return out


def q_hint(qs):
    q = QS[qs['cur']] if qs['cur'] < len(QS) else None
    if qs['typing']:
        return [('enter', T2), (' save · ', T3), ('esc', T2), (' back', T3)]
    if q is None:
        return [('enter', T2), (' submit · ', T3), ('↑↓', T2), (' move · ', T3), ('shift+tab', T2), (' back · ', T3),
                ('esc', T2), (' cancel', T3)]
    if q and q['multi']:
        return [('space', T2), (' toggle · ', T3), ('↑↓', T2), (' move · ', T3), ('enter', T2), (' next · ', T3),
                ('esc', T2), (' cancel', T3)]
    return [('1-4', T2), (' or ', T3), ('enter', T2), (' select · ', T3), ('↑↓', T2), (' move · ', T3),
            ('tab', T2), (' next · ', T3), ('esc', T2), (' cancel', T3)]


def q_tabs_segs(qs):
    sg = [('← ', T3)]
    for i, q in enumerate(QS):
        done = qs['answers'][i] is not None
        cur = qs['cur'] == i
        sg += [('✓' if done else '○', OK if done else T3), (' ', T1),
               (q['head'], S(PAL['accent'], b=True, u=True) if cur else (T1 if done else T2)), ('   ', T1)]
    cur = qs['cur'] == len(QS)
    sg += [('►', ACCB if cur else T3), (' ', T1), ('Submit', S(PAL['accent'], b=True, u=True) if cur else T2),
           (' →', T3)]
    return sg


def draw_q_picker(s, st, t):
    """question-1: a picker replaces the input."""
    qs = st['q']
    status_line(s, st)
    rows = []
    rows.append((q_tabs_segs(qs), None))
    rows.append(([], None))
    if qs['cur'] < len(QS):
        q = QS[qs['cur']]
        rows.append(([(q['text'], T0B)] + ([('   select all that apply', T3)] if q['multi'] else []), None))
        rows.append(([], None))
        for sg, sel, desc in q_rows(qs, t):
            rows.append((sg, 'sel' if sel and qs.get('flash') else None))
            if desc:
                rows.append(([('       ' + ('    ' if q['multi'] and desc != 'type your own answer' else '') + desc,
                               T3)], None))
    else:
        rows.append(([('Review your answers', T0B)], None))
        rows.append(([], None))
        for i, q in enumerate(QS):
            rows.append(([('  ● ', ACCD), (q['head'].ljust(10), T2), (q_answer_text(qs, i), T0)], None))
        rows.append(([], None))
        rows.append(([('Ready to submit your answers?', T1)], None))
        for j, o in enumerate(['Submit answers', 'Cancel']):
            sel = j == qs['sel']
            rows.append(([('❯' if sel else ' ', ACCB), (' ', T1), (f'{j + 1}. ', ACC if sel else T3),
                          (o, ACCB if sel else T1)], 'sel' if sel and qs.get('flash') else None))
    rows.append(([], None))
    rows.append((q_hint(qs), None))
    bot = H - 2
    top = bot - len(rows)
    s.hl(top, 0, W, '─', ACCD)
    s.segs(top, 2, [(' ', T1), ('h7 has questions', ACCB), (' ', T1)])
    for i, (sg, fl) in enumerate(rows):
        r = top + 1 + i
        if fl:
            s.tint(r, 2, 2 + slen(sg) + 1, DEEP)
        s.segs(r, 2, sg)
    work_row(s, st, t, top - 1)
    return top - 1


def q_card_lines(qs, t):
    """question-2: an inline card in the chat; answered questions fold to one line inside it."""
    x1 = 104
    bd = T4
    out = []

    def row(sg, bg=None, bw=0):
        ln = L([('│', bd), (' ', T1)] + sg, c=1, rx=x1 + 1)
        ln.right = [('│', bd)]
        if bg:
            ln.bg, ln.bg0, ln.bg1 = bg, 3, 3 + bw
        out.append(ln)

    n = len(QS)
    top = [('┌─ ', bd), ('?', ACCB), (' h7 asks', ACCB), (' ', bd)]
    lab = [(' ', bd), (f"question {min(qs['cur'] + 1, n)} of {n}", T3), (' ─┐', bd)]
    top.append(('─' * (x1 - 1 - slen(top) - slen(lab) + 1), bd))
    out.append(L(top + lab, c=1, rx=W - 2))
    for i, q in enumerate(QS):
        if qs['answers'][i] is not None:
            row([('✓', OK), (' ', T1), (q['head'].ljust(10), T2), (q_answer_text(qs, i), T0)])
    if qs['cur'] < n:
        q = QS[qs['cur']]
        if any(a is not None for a in qs['answers']):
            row([])
        row([(q['text'], T0B)] + ([('   select all that apply', T3)] if q['multi'] else []))
        for sg, sel, desc in q_rows(qs, t, num=True):
            sg = list(sg)
            if desc:
                pad = 44 - slen(sg)
                sg += [(' ' * max(2, pad), T1), (desc, T2 if sel else T3)]
            fl = sel and qs.get('flash')
            row(sg, DEEP if fl else None, slen(sg) + 1)
    hint = q_hint(qs)
    bot = [('└', bd), ('─' * (x1 - 3 - slen(hint) - 1), bd), (' ', bd)] + hint + [(' ─┘', bd)]
    out.append(L(bot, c=1, rx=W - 2))
    return out


def draw_q_card(s, st, t):
    status_line(s, st)
    locked = st.get('q') is not None
    ph = [('answer the questions above', T3)] if locked else None
    top = input_box(s, st, t, H - 2, locked=locked, placeholder=ph)
    work_row(s, st, t, top - 1)
    return top - 1


def draw_q_panel(s, st, t):
    """question-3: a full-width panel with a tab per question (input hidden while open)."""
    qs = st['q']
    status_line(s, st)
    bot = H - 2
    top = 18
    # tab bar
    c = 2
    tabs = [q['head'] for q in QS] + ['Review']
    s.hl(top, 0, W, '─', ACCD)
    s.segs(top, 2, [(' ', T1), ('?', ACCB), (' h7 asks 2 questions', ACCB), (' ', T1)])
    s.rsegs(top, W - 2, [(' ', T1), ('esc', T2), (' cancel', T3), (' ', T1)])
    r = top + 2
    s.hl(r + 1, 2, W - 2, '─', HAIR)
    for i, name in enumerate(tabs):
        cur = i == qs['cur']
        done = i < len(QS) and qs['answers'][i] is not None
        lab = f' {i + 1} {name} ' if i < len(QS) else f' {name} '
        if cur:
            s.put(r, c, lab, S(PAL['user_fg'], b=True, bg=SELBG))
            s.put(r + 1, c, '▀' * len(lab), ACC)
        else:
            s.put(r, c, lab, T1 if done else T2)
        c += len(lab)
        if done:
            s.put(r, c, '✓', OK)
        c += 2
    s.rsegs(r, W - 2, [('tab', T2), (' / ', T3), ('←→', T2), (' switch', T3)])
    body = r + 3
    LX, RX = 2, 64
    if qs['cur'] < len(QS):
        q = QS[qs['cur']]
        s.segs(body, LX, [(q['text'], T0B)])
        if q['multi']:
            s.segs(body + 1, LX, [('select all that apply', T3)])
        rr = body + 3
        rows = q_rows(qs, t)
        for sg, sel, desc in rows:
            if sel:
                s.tint(rr, LX - 1, RX - 3, DEEP if qs.get('flash') else SELBG)
            s.segs(rr, LX, sg)
            rr += 2
        # detail pane: description of the highlighted option + a preview
        for y in range(body, bot - 1):
            s.put(y, RX - 2, '│', HAIR)
        lab, desc = q_opts(q)[qs['sel']]
        s.segs(body, RX, [(lab if qs['sel'] < len(q['opts']) else 'Other', ACCB)])
        s.segs(body + 1, RX, [(desc, T2)])
        prev = preview(qs)
        if prev:
            s.segs(body + 3, RX, [('preview', T3)])
            for i, line in enumerate(prev):
                s.segs(body + 4 + i, RX, line)
    else:
        s.segs(body, LX, [('Review your answers', T0B)])
        for i, q in enumerate(QS):
            s.segs(body + 2 + i * 2, LX, [(f'{i + 1} ', ACC), (q['head'].ljust(10), T2), (q_answer_text(qs, i), T0)])
        rr = body + 7
        for j, o in enumerate(['Submit answers', 'Go back']):
            sel = j == qs['sel']
            if sel:
                s.tint(rr, LX - 1, RX - 3, DEEP if qs.get('flash') else SELBG)
            s.segs(rr, LX, [('❯' if sel else ' ', ACCB), (' ', T1), (o, ACCB if sel else T1)])
            rr += 2
    s.hl(bot, 0, W, '─', HAIR)
    s.segs(bot, 2, [(' ', T1)] + q_hint(qs) + [(' ', T1)])
    work_row(s, st, t, top - 1)
    return top - 1


def preview(qs):
    q = QS[qs['cur']]
    if qs['cur'] == 0:
        paths = {0: ['./greet.toml'], 1: ['~/.config/greet/config.toml'],
                 2: ['~/.config/greet/config.toml', './greet.toml   (wins)'], 3: [qs['other'] or '…']}
        return [[('  ', T1), (p, CODE)] for p in paths[qs['sel']]]
    keys = {0: "name = 'world'", 1: "greeting = 'hello'", 2: 'shout = false', 3: 'color = true'}
    rows = [[('  ', T1), ('[greet]', K('heading'))]]
    for j in sorted(qs['picked'] | ({qs['sel']} if qs['sel'] < len(q['opts']) else set())):
        on = j in qs['picked']
        rows.append([('  ', T1), (keys[j], AST if on else T3)])
    return rows


def question_draw(style):
    def draw(s, st, t):
        top_line(s, st)
        if st.get('q') and style == 'picker':
            rb = draw_q_picker(s, st, t)
        elif st.get('q') and style == 'panel':
            rb = draw_q_panel(s, st, t)
        elif style == 'card':
            rb = draw_q_card(s, st, t)
        else:
            rb = std_bottom(s, st, t)
        view(s, lines_of(st['blocks'], t), 2, rb)
    return draw


def question_script(v):
    style = v['style']
    review = style != 'card'
    st = state(title='add a config file for greet')
    tl = TL(v['id'], question_draw(style), st)
    B = st['blocks']
    tl.hold(900)
    tl.type('add a config file for greet', 4)
    tl.hold(300)
    tl.submit()
    tl.think(1400)
    qs = dict(cur=0, sel=0, typing=False, other='', picked=set(), answers=[None, None], flash=False, solid_until=0)
    st['q'], st['waiting'], st['work'] = qs, True, None
    card = None
    if style == 'card':
        card = dict(k='fn', fn=lambda t: q_card_lines(qs, t))
        B.append(card)
    tl.hold(2200)
    for i in (1, 2, 3):
        tl.key('↓')
        qs['sel'] = i
        tl.hold(520)
    tl.key('enter')
    qs['typing'] = True
    tl.hold(500)
    for i, ch in enumerate(OTHER_ANS):
        qs['other'] += ch
        d = 45 + int(hsh(9, i) * 55) + (50 if ch == ' ' else 0)
        qs['solid_until'] = tl.t + d + 500
        tl.snap(d)
    tl.hold(700)
    tl.key('enter')
    qs['flash'] = True
    tl.hold(300)
    qs.update(answers=[OTHER_ANS, None], cur=1, sel=0, typing=False, flash=False, other='')
    tl.hold(1600)
    for j in range(4):
        if j:
            tl.key('↓')
            qs['sel'] = j
            tl.hold(500)
        if j in PICKS:
            tl.key('space')
            qs['picked'].add(j)
            tl.hold(600)
    tl.hold(800)
    tl.key('enter')
    qs['answers'][1] = list(PICKS)
    if review:
        qs.update(cur=2, sel=0)
        tl.hold(2400)
        tl.key('enter')
        qs['flash'] = True
        tl.hold(350)
    else:
        qs.update(cur=2, sel=0)
        tl.hold(900)
    summary = dict(k='tool', kind='ask', verb='Asked', arg=f'Location: {OTHER_ANS} · Settings: '
                   f'{q_answer_text(qs, 1)}', state='done', right=[('2 answers', T3)])
    if card:
        B[B.index(card)] = summary
    else:
        B.append(summary)
    st['q'], st['waiting'] = None, False
    st['work'] = 'Writing src/config.py'
    w = tl.tool('write', 'Write', 'src/config.py', [('34 lines', T3)])
    tl.hold(1400)
    w['state'] = 'done'
    st.update(ctx=10, cost=0.03, git='2 changed')
    B.append(dict(k='blank'))
    st['work'] = 'Writing'
    tl.stream('greet now reads **$GREET_CONFIG** when it is set, with `name`, `greeting` and `color` keys. '
              'Nothing else is read.', 31)
    st['work'] = None
    tl.hold(2400)
    return tl


# ======================================================================
# 3. Messages
# ======================================================================

LONG = ("make hello.py take a name from the command line and fall back to world when none is given, and while "
        "you're there add a --shout flag that prints the greeting in capitals; keep it all in one file and "
        "please don't add any new dependencies")
PASTE_TXT = 'the tests fail with this, can you look?'


def msg_draw(sty):
    def draw(s, st, t):
        top_line(s, st)
        rb = std_bottom(s, st, t, sty)
        view(s, lines_of(st['blocks'], t, sty), 2, rb)
    return draw


def msg_script(v):
    sty = v['sty']
    st = state(title='make hello.py take a name', blocks=[], git='clean', ctx=1, cost=0.0, tasks='0/3 tasks')
    tl = TL(v['id'], msg_draw(sty), st)
    B = st['blocks']
    tl.hold(800)
    tl.type(LONG, 5, speed=0.35)
    tl.hold(500)
    tl.submit()
    st['ctx'] = 4
    tl.think(1300)
    r = tl.tool('read', 'Read', 'hello.py', [('6 lines', T3)], work='Reading hello.py')
    tl.hold(500)
    r['state'] = 'done'
    e = tl.tool('edit', 'Edit', 'hello.py', [('+9', K('add_fg')), (' ', T1), ('−2', K('del_fg'))],
                work='Editing hello.py')
    tl.hold(800)
    e['state'] = 'done'
    st.update(git='1 changed', ctx=7, cost=0.02)
    B.append(dict(k='blank'))
    st['work'] = 'Writing'
    tl.stream("Done. **hello.py** takes a name from `sys.argv`, falls back to `world`, and `--shout` prints the "
              "greeting in capitals. It is still one file and uses only the standard library.", 41, sty)
    B.append(dict(k='blank'))
    st['work'] = None
    tl.hold(1500)
    tl.key('ctrl+v')
    st['paste'] = 40
    tl.hold(900)
    tl.type(PASTE_TXT, 6)
    tl.hold(500)
    tl.submit()
    tl.think(1200)
    b = tl.tool('run', 'Bash', 'python -m pytest -q', [('2 failed', K('err')), (', 10 passed', T2)],
                work='Running python -m pytest -q', live=[])
    for line in ['collected 12 items', 'tests/test_hello.py ..F.F.......', 'FAILED test_shout - AssertionError']:
        tl.hold(450)
        b['live'].append(line)
    tl.hold(500)
    b['state'] = 'done'
    st.update(ctx=11, cost=0.03)
    B.append(dict(k='blank'))
    st['work'] = 'Writing'
    tl.stream("Both failures come from the test, not the code: it expects `HELLO, ADA!` but `--shout` "
              "never adds an exclamation mark. Should I change the test or the flag?", 42, sty)
    st['work'] = None
    tl.hold(2600)
    return tl


# ======================================================================
# 4. / menu
# ======================================================================

CMDS = [
    ('/model', 'switch the model', 'h7'), ('/mode', 'switch the permission mode', 'h7'),
    ('/clear', 'start a new chat', 'h7'), ('/resume', 'open a recent chat', 'h7'),
    ('/theme', 'pick a colour theme', 'h7'), ('/doctor', 'check the install', 'h7'),
    ('/compact', 'summarise the chat so far', 'claude'), ('/context', 'show what fills the context', 'claude'),
    ('/cost', 'show the session cost', 'claude'), ('/config', 'open the settings', 'claude'),
    ('/memory', 'edit memory files', 'claude'), ('/review', 'review the current diff', 'claude'),
    ('/standup', 'draft my standup notes', 'user'), ('/todo', 'list my open todos', 'user'),
    ('/release', 'cut a release from staging', 'project'), ('/bench', 'run the benchmarks', 'project'),
    ('/commit', 'write a commit message', 'skill'), ('/investigate', 'debug a failure step by step', 'skill'),
    ('/design-review', 'audit the UI for polish', 'skill'),
    ('/git-log', 'browse the git log', 'plugin'), ('/ci', 'show CI status for this branch', 'plugin'),
]
LONGDESC = {'/commit': 'Reads the staged diff and writes a conventional commit message. From the commit skill.',
            '/compact': 'Replaces the chat so far with a summary to free up context. Built into Claude.',
            '/context': 'Shows what fills the context window, by message and file. Built into Claude.',
            '/config': 'Opens the Claude settings for this project.',
            '/cost': 'Shows tokens and cost for this session.'}
SRC_ORDER = ['h7', 'claude', 'user', 'project', 'skill', 'plugin']
SRC_COL = dict(h7=PAL['accent'], claude='#e2bf8a', user='#ffc48a', project='#a3cf8a', skill='#d6a7d0',
               plugin='#8fc1b6')
MROWS = 8


def fuzzy(name, q):
    pos, i = [], 1
    for ch in q:
        j = name.find(ch, i)
        if j < 0:
            return None
        pos.append(j)
        i = j + 1
    return pos


def menu_items(q, grouped):
    items = []
    for n, d, src in CMDS:
        pos = fuzzy(n, q) if q else []
        if pos is not None:
            items.append((n, d, src, pos))
    if q:
        items.sort(key=lambda x: (not x[0].startswith('/' + q), SRC_ORDER.index(x[2]) if grouped else 0,
                                  x[3][-1] if x[3] else 0))
    elif grouped:
        items.sort(key=lambda x: SRC_ORDER.index(x[2]))
    return items


def name_segs(n, pos, base, hi):
    return [(ch, hi if j in pos else base) for j, ch in enumerate(n)]


def scroll_win(n, sel, top, k=MROWS):
    if sel < top:
        top = sel
    if sel >= top + k:
        top = sel - k + 1
    return max(0, min(top, max(0, n - k)))


def draw_menu1(s, m, rb):
    """Square box, flat list, sel-bg highlight with ❯, scrollbar on the right border."""
    items = menu_items(m['q'], False)
    k = min(MROWS, len(items))
    mx0, mx1 = 0, 78
    mb = rb - 1
    mt = mb - k - 1
    bd = T4
    s.put(mt, mx0, '┌' + '─' * (mx1 - mx0 - 1) + '┐', bd)
    s.segs(mt, 2, [(' ', bd), ('commands', T2), (' ', bd)])
    s.rsegs(mt, mx1 - 2, [(' ', bd), (f"{len(items)} of {len(CMDS)}", T3), (' ', bd)])
    s.put(mb, mx0, '└' + '─' * (mx1 - mx0 - 1) + '┘', bd)
    s.rsegs(mb, mx1 - 2, [(' ', bd), ('↑↓', T2), (' move · ', T3), ('tab', T2), (' complete · ', T3),
                          ('enter', T2), (' run', T3), (' ', bd)])
    top = m['top']
    n = len(items)
    th0 = th1 = -1
    if n > k:
        th = max(1, round(k * k / n))
        th0 = round(top * (k - th) / max(1, n - k))
        th1 = th0 + th
    for i in range(k):
        r = mt + 1 + i
        s.put(r, mx0, '│', bd)
        s.put(r, mx1, '█' if th0 <= i < th1 else '│', ACCD if th0 <= i < th1 else bd)
        if top + i >= n:
            continue
        nm, d, src, pos = items[top + i]
        sel = top + i == m['sel']
        if sel:
            s.tint(r, mx0 + 1, mx1, SELBG)
            s.put(r, mx0 + 2, '❯', ACCB)
        base = ACCB if sel else T1
        s.segs(r, mx0 + 4, name_segs(nm, pos, base, S(PAL['accent'], b=True, u=True) if sel else S('#f0f0f0', u=True)))
        s.put(r, mx0 + 21, d, T0 if sel else T2)
        s.rsegs(r, mx1 - 2, [(src, T2 if sel else T3)])
    return mt


def draw_menu2(s, m, rb):
    """No box: a hairline on top, rows grouped under source headers, ▌ marks the selection."""
    items = menu_items(m['q'], True)
    # display rows with group headers
    disp = []
    last = None
    for idx, it in enumerate(items):
        if it[2] != last:
            disp.append(('head', it[2]))
            last = it[2]
        disp.append(('item', idx))
    sel_row = next(i for i, (kd, x) in enumerate(disp) if kd == 'item' and x == m['sel'])
    k = min(MROWS + 2, len(disp))
    top = scroll_win(len(disp), sel_row, m.get('dtop', 0), k)
    if top > 0 and disp[top][0] == 'item' and sel_row > top and disp[top - 1][0] == 'head' and top - 1 >= 0:
        pass
    m['dtop'] = top
    mb = rb - 1
    more_dn = len(disp) - (top + k)
    mt = mb - k - 1
    s.hl(mt, 1, W - 1, '─', HAIR)
    s.segs(mt, 3, [(' ', T1), ('/' + m['q'], ACC), (' ', T1)])
    s.rsegs(mt, W - 3, [(' ', T1), (f"{len(items)} commands", T3), (' ', T1)])
    if top > 0:
        s.rsegs(mt, W - 20, [(' ', T1), (f'↑ {top} more', T3), (' ', T1)])
    for i in range(k):
        r = mt + 1 + i
        kd, x = disp[top + i]
        if kd == 'head':
            s.segs(r, 3, [(x, S(SRC_COL[x], b=True)), (' ', T1)])
            s.hl(r, 4 + len(x), 30, '─', HAIR)
            continue
        nm, d, src, pos = items[x]
        sel = x == m['sel']
        if sel:
            s.put(r, 1, '▌', ACC)
        s.segs(r, 5, name_segs(nm, pos, ACCB if sel else T1, S(PAL['accent'], u=True, b=sel)))
        s.put(r, 23, d, T0 if sel else T3)
        s.rsegs(r, W - 3, [(src, S(SRC_COL[src]) if sel else T4)])
    s.hl(mb, 1, W - 1, ' ', T1)
    left = [('↓ ' + str(more_dn) + ' more', T3)] if more_dn > 0 else [('', T3)]
    s.segs(mb, 5, left)
    s.rsegs(mb, W - 3, [('tab', T2), (' complete   ', T3), ('enter', T2), (' run   ', T3), ('esc', T2),
                        (' close', T3)])
    return mt


def draw_menu3(s, m, rb):
    """Rounded accent box, flat list with coloured source tags, full-row band highlight, a detail footer."""
    items = menu_items(m['q'], False)
    k = min(MROWS, len(items))
    mx0, mx1 = 2, 92
    mb = rb - 1
    foot = mb - 2
    mt = foot - k - 1
    bd = ACCD
    s.put(mt, mx0, '╭' + '─' * (mx1 - mx0 - 1) + '╮', bd)
    s.rsegs(mt, mx1 - 2, [(' ', bd), (f"{m['sel'] + 1}/{len(items)}", T2), (' ', bd)])
    s.put(foot, mx0, '├' + '─' * (mx1 - mx0 - 1) + '┤', HAIR)
    s.put(foot, mx0, '├', bd)
    s.put(foot, mx1, '┤', bd)
    s.put(mb, mx0, '╰' + '─' * (mx1 - mx0 - 1) + '╯', bd)
    s.rsegs(mb, mx1 - 2, [(' ', bd), ('enter', T2), (' run · ', T3), ('tab', T2), (' complete · ', T3), ('esc', T2),
                          (' close', T3), (' ', bd)])
    top = m['top']
    n = len(items)
    for i in range(k):
        r = mt + 1 + i
        s.put(r, mx0, '│', bd)
        s.put(r, mx1, '│', bd)
        if top + i >= n:
            continue
        nm, d, src, pos = items[top + i]
        sel = top + i == m['sel']
        if sel:
            s.tint(r, mx0 + 1, mx1, '#3a2618')
        s.segs(r, mx0 + 3, name_segs(nm, pos, T0B if sel else T1, S(PAL['accent'], b=True, u=True)))
        s.put(r, mx0 + 21, d, T0 if sel else T2)
        tag = f' {src} '
        s.rsegs(r, mx1 - 2, [(tag, S(SRC_COL[src], b=sel))])
    if n > k:
        if top > 0:
            s.put(mt + 1, mx1, '↑', ACC)
        if top + k < n:
            s.put(mt + k, mx1, '↓', ACC)
    nm, d, src, _ = items[m['sel']]
    s.put(foot + 1, mx0, '│', bd)
    s.put(foot + 1, mx1, '│', bd)
    s.segs(foot + 1, mx0 + 3, [(LONGDESC.get(nm, d[0].upper() + d[1:] + '.'), T2)])
    return mt


MENU_DRAW = {'box': draw_menu1, 'grouped': draw_menu2, 'tags': draw_menu3}


def menu_draw(style):
    def draw(s, st, t):
        top_line(s, st)
        rb = std_bottom(s, st, t)
        view(s, lines_of(st['blocks'], t), 2, rb)
        if st.get('menu'):
            MENU_DRAW[style](s, st['menu'], rb)
    return draw


def menu_script(v):
    style = v['style']
    st = state()
    tl = TL(v['id'], menu_draw(style), st)
    tl.hold(1200)
    tl.key('/')
    st['input'] = '/'
    m = dict(q='', sel=0, top=0)
    st['menu'] = m
    st['solid_until'] = tl.t + 900
    tl.hold(1600)

    def move(n, ms=330):
        for _ in range(n):
            tl.key('↓')
            items = menu_items(m['q'], style == 'grouped')
            m['sel'] = min(len(items) - 1, m['sel'] + 1)
            m['top'] = scroll_win(len(items), m['sel'], m['top'])
            tl.hold(ms)
    move(11, 300)
    tl.hold(1000)
    for ch in 'co':
        tl.key(ch)
        st['input'] += ch
        m.update(q=m['q'] + ch, sel=0, top=0, dtop=0)
        st['solid_until'] = tl.t + 900
        tl.hold(700)
    tl.hold(1200)
    move(2, 500)
    tl.hold(700)
    tl.key('m')
    st['input'] += 'm'
    m.update(q='com', sel=0, top=0, dtop=0)
    st['solid_until'] = tl.t + 900
    tl.hold(1000)
    move(1, 500)
    tl.hold(900)
    tl.key('tab')
    st['input'] = '/commit '
    st['menu'] = None
    st['solid_until'] = tl.t + 900
    tl.hold(2400)
    return tl


# ======================================================================
# 5. Status & spinner
# ======================================================================

def toks(n):
    return f'{n / 1000:.1f}k' if n >= 1000 else str(n)


PLUG = lambda st: [('git', T3), (' main', T2), (' +3', K('add_fg')), ('   ', T4), ('ci', T3), (' ', T1)] + \
    ([(spin(st['_t']), K('look')), (' running', T2)] if st['ci'] == 'run' else [('✓', OK), (' passing', T2)])


def mode_segs(st):
    md_ = st['mode']
    return [(md_, ACCB if md_ == 'default' else S(MODES[md_].fg, b=True))]


def status1_draw(s, st, t):
    """status-1: Claude-Code-like. Working line above the input, status line below it."""
    st['_t'] = t
    top_line(s, st)
    r = H - 1
    left = mode_segs(st) + ([('  shift+tab to cycle', T3)] if st.get('hint') else [])
    c = s.segs(r, 2, left)
    sg = []
    for i, part in enumerate([[('opus 5.5', T2)], meter(st['ctx']) + [(f" {st['ctx']}%", T2)],
                              [(f"${st['cost']:.2f}", T2)], [(st['tasks'], T1)]]):
        sg += ([(' · ', T4)] if i else []) + part
    sg += [('   │   ', T4)] + PLUG(st)
    s.rsegs(r, W - 2, sg)
    _ = c
    top = input_box(s, st, t, H - 2)
    w = top - 1
    if st['work']:
        el = t - st['turn_t0']
        col = mix(PAL['accent'], '#ffd08a', 0.5 + 0.5 * ((t // 120) % 6 in (0, 1)))
        s.segs(w, 1, [(spin(t), S(col)), (' ', T1), (st['work'] + '…', S(PAL['accent'])),
                      ('  (', T3), (clock(el), T2), (' · ', T4), ('↓ ' + toks(st['tok']) + ' tokens', T2), (' · ', T4),
                      ('esc', T2), (' to interrupt', T3), (')', T3)])
    elif st.get('done'):
        s.segs(w, 1, [('✓', OK), (' ', T1), (st['done'], T3)])
    view(s, lines_of(st['blocks'], t), 2, w - (1 if st['work'] or st.get('done') else 0))


def status2_draw(s, st, t):
    """status-2: both drawn into the input border; a light bead runs along the top border while working."""
    st['_t'] = t
    top_line(s, st)
    rows = wrap(input_segs(st), W - 7) if st['input'] else [[]]
    bot = H - 1
    top = bot - len(rows) - 1
    work = st['work']
    bd = T4
    # top border with a moving bead
    s.put(top, 0, '┌' + '─' * (W - 2) + '┐', bd)
    if work:
        pos = (t // 40) % (W + 30) - 15
        for c in range(1, W - 1):
            d = abs(c - pos)
            if d < 12:
                s.put(top, c, '─', S(mix(PAL['t4'], PAL['accent'], (1 - d / 12) ** 1.6)))
        el = t - st['turn_t0']
        lab = [(' ', bd), ('●', S(mix(PAL['accent_dim'], PAL['accent'], 0.5 + 0.5 * ((t // 400) % 2)))), (' ', T1),
               (work, T0), (' · ', T4), (clock(el), T2), (' · ', T4), (toks(st['tok']) + ' tok', T2), (' ', bd)]
        s.segs(top, 2, lab)
        s.rsegs(top, W - 3, [(' ', bd), ('esc', T2), (' interrupt', T3), (' ', bd)])
    else:
        s.segs(top, 2, [(' ', bd)] + mode_segs(st) + [(' ', bd)])
        if st.get('done'):
            s.rsegs(top, W - 3, [(' ', bd), ('✓', OK), (' ' + st['done'], T3), (' ', bd)])
    s.put(bot, 0, '└' + '─' * (W - 2) + '┘', bd)
    left = [(' ', bd)] + (mode_segs(st) if work else [(FOLDER, T3)]) + [(' ', bd)]
    s.segs(bot, 2, left)
    right = [(' ', bd), ('opus 5.5', T2), (' ─ ', bd), (f"{st['ctx']}%", T2), (' ─ ', bd), (f"${st['cost']:.2f}", T2),
             (' ─ ', bd), (st['tasks'], T1), (' ─ ', bd)] + PLUG(st) + [(' ', bd)]
    s.rsegs(bot, W - 3, right)
    for i, sg in enumerate(rows):
        r = top + 1 + i
        s.put(r, 0, '│', bd)
        s.put(r, W - 1, '│', bd)
        s.put(r, 2, '❯', ACC)
        c = s.segs(r, 4, sg)
        if cursor_on(st, t):
            s.put(r, c, '█', K('cursor'))
    view(s, lines_of(st['blocks'], t), 2, top - 1)


SCAN = 10


def scanner(t):
    """A block-shade scanner bouncing in a 10-cell track."""
    p = (t // 70) % (2 * (SCAN - 1))
    p = p if p < SCAN else 2 * (SCAN - 1) - p
    out = []
    for i in range(SCAN):
        d = abs(i - p)
        ch, f = [('█', 1.0), ('▓', 0.75), ('▒', 0.5), ('░', 0.3)][min(d, 3)] if d < 4 else ('░', 0.12)
        out.append((ch, S(mix('#3a2418', PAL['accent'], f))))
    return out


def status3_draw(s, st, t):
    """status-3: a top bar holds the status; the working line sits under the input with a block scanner."""
    st['_t'] = t
    # top bar
    s.put(0, 1, 'h7', ACCB)
    s.put(0, 3, '.dev', ACCD)
    left = [('  ', T1)] + mode_segs(st) + [('  │  ', T4), ('opus 5.5', T2), ('  │  ', T4)] + meter(st['ctx'], 8) + \
        [(f" {st['ctx']}%", T2), ('  │  ', T4), (f"${st['cost']:.2f}", T2), ('  │  ', T4), (st['tasks'], T1)]
    s.segs(0, 7, left)
    s.rsegs(0, W - 2, PLUG(st))
    s.hl(1, 0, W, '─', HAIR)
    r = H - 1
    if st['work']:
        el = t - st['turn_t0']
        c = s.segs(r, 1, scanner(t))
        s.segs(r, c + 2, [(st['work'], T0), ('   ', T1), (clock(el), T2), ('   ', T1), (toks(st['tok']), T2),
                          (' tokens', T3)])
        s.rsegs(r, W - 2, [('esc', T2), (' to interrupt', T3)])
    elif st.get('done'):
        s.segs(r, 1, [('✓', OK), (' ', T1), (st['done'], T3)])
        s.rsegs(r, W - 2, [(st['title'], T3)])
    else:
        s.segs(r, 1, [(FOLDER, T3)])
        s.rsegs(r, W - 2, [('shift+tab', T2), (' mode', T3), ('   ', T1), ('/', T2), (' commands', T3)])
    top = input_box(s, st, t, H - 2)
    view(s, lines_of(st['blocks'], t), 2, top - 1)


STATUS_DRAW = {'claude': status1_draw, 'border': status2_draw, 'topbar': status3_draw}


def status_script(v):
    st = state(title='run the tests and fix what fails', tok=0, ci='ok', tasks='2/5 tasks')
    tl = TL(v['id'], STATUS_DRAW[v['style']], st)
    B = st['blocks']

    def go(ms, rate):
        n = ms // 100
        for _ in range(n):
            st['tok'] += int(rate * (0.6 + hsh(st['tok'], 3) * 0.8))
            tl.snap(100)

    tl.hold(900)
    tl.type('now run the tests and fix what fails', 7)
    tl.hold(300)
    tl.submit()
    st['tok'] = 0
    th = dict(k='think', state='run', secs=2)
    B.append(th)
    st['work'] = 'Thinking'
    go(1800, 30)
    th['state'] = 'done'
    b = tl.tool('run', 'Bash', 'python -m pytest -q', [('1 failed', K('err')), (', 11 passed', T2)],
                work='Running pytest', live=[])
    st['ci'] = 'run'
    for line in ['collected 12 items', 'tests/test_hello.py ......F.....', 'FAILED test_shout - AssertionError']:
        go(700, 12)
        b['live'].append(line)
    go(600, 10)
    b['state'] = 'done'
    st.update(tasks='3/5 tasks', ctx=10, cost=0.03)
    e = tl.tool('edit', 'Edit', 'hello.py', [('+1', K('add_fg')), (' ', T1), ('−1', K('del_fg'))],
                work='Editing hello.py')
    go(1300, 40)
    e['state'] = 'done'
    b2 = tl.tool('run', 'Bash', 'python -m pytest -q', [('✓', OK), (' 12 passed', T2)], work='Running pytest', live=[])
    for line in ['collected 12 items', 'tests/test_hello.py ............', '12 passed in 0.41s']:
        go(600, 12)
        b2['live'].append(line)
    go(400, 10)
    b2['state'] = 'done'
    st.update(tasks='4/5 tasks', ctx=12, cost=0.04, ci='ok')
    B.append(dict(k='blank'))
    st['work'] = 'Writing'
    ans = tl.stream('Fixed: `--shout` upper-cased before adding the name. All **12 tests** pass now.', 51)
    _ = ans
    st['tok'] += 180
    el = tl.t - st['turn_t0']
    st.update(work=None, tasks='5/5 tasks', done=f'Worked for {clock(el)} · {toks(st["tok"])} tokens')
    tl.hold(1800)
    st['hint'] = True
    for md_ in ['accept edits', 'plan', 'default']:
        tl.key('shift+tab')
        st['mode'] = md_
        tl.hold(1100)
    st['hint'] = False
    tl.hold(1600)
    return tl


# ======================================================================
# Pages
# ======================================================================

STY_M1 = dict(STY1)
STY_M2 = dict(band='#3a2618', span='text', mark='▌', mark_all=False, pad='half', fg='#fff4ea',
              amark='●', amark_st=ACC, aind=2, chip='solid')
STY_M3 = dict(band='#1f1610', span='full', mark='▌', mark_all=True, pad='full', fg='#ffe6cf',
              amark=None, amark_st=None, aind=2, chip='under')

PAGES = [
    dict(id='approval-1', direction='Approvals', title='Approvals: replace input', make=approval_script, style='box',
         notes='Claude Code style: a rounded ember box takes the input\'s place until you answer, with the command '
               'or the diff on top and the three Claude Code options under "Do you want to proceed?". 1-3 answer at '
               'once, ↑↓ + enter also works. The tool line above says "waiting for you"; once answered the tool runs '
               'and folds to one line.'),
    dict(id='approval-2', direction='Approvals', title='Approvals: inline card', make=approval_script, style='card',
         notes='The prompt is a hairline card in the chat, right where the tool call happens, so the command or diff '
               'reads in context. The input stays on screen but locked (dim ❯, "answer the card above"). When '
               'answered the card turns back into the tool line, which runs and collapses.'),
    dict(id='approval-3', direction='Approvals', title='Approvals: one-line prompt', make=approval_script,
         style='line',
         notes='Lightest touch: one line above the input, "Run rm -rf build?  1 yes · 2 always · 3 no". tab '
               'expands it upward to show the full command or the diff and the three full Claude Code options; the '
               'diff rows paint a faint red/green background. The input stays live.'),
    dict(id='question-1', direction='Questions', title='Questions: picker replaces input',
         make=question_script, style='picker',
         notes='AskUserQuestion as a picker in the input\'s place, like Claude Code: a progress row of questions '
               '(○ open, ✓ answered, ► Submit), numbered options with dim descriptions, [✓] boxes for multi-select, '
               'and "Other" turning into a text field in place. A review step lists the answers before submitting.'),
    dict(id='question-2', direction='Questions', title='Questions: inline card', make=question_script,
         style='card',
         notes='The questions live in a card in the chat, options on one row each with the description beside '
               'them. Each answered question folds into a ✓ line at the top of the card; the next one opens below. '
               'Input locked meanwhile. No review step: the last answer submits.'),
    dict(id='question-3', direction='Questions', title='Questions: tabbed panel', make=question_script,
         style='panel',
         notes='For several questions: a full-width panel with a numbered tab per question plus Review (the active '
               'tab has a faint ember fill and an orange underline). Options on the left, the highlighted option\'s '
               'description and a live preview of the resulting config on the right. Paints only the selected row '
               'and tab.'),
    dict(id='msg-1', direction='Messages', title='Messages: full band, • agent', make=msg_script, sty=STY_M1,
         notes='The current default: a faint full-width warm band, ▌ on every wrapped row, bright bold text; the '
               'paste shows as an orange [Pasted 40 lines] token. Agent text has a dim ember • and wraps under '
               'itself.'),
    dict(id='msg-2', direction='Messages', title='Messages: bubble band, ● agent', make=msg_script, sty=STY_M2,
         notes='A stronger band that stops at the end of the text, with half-block ▄/▀ caps above and below so it '
               'reads as a soft-edged slab; ▌ only on the first row. The paste is a solid chip. The agent gets a '
               'bright orange ●.'),
    dict(id='msg-3', direction='Messages', title='Messages: faint padded band, no agent marker', make=msg_script,
         sty=STY_M3,
         notes='A barely-there band padded by one band row above and below, ▌ down the whole block, ember-tinted '
               'bold text; the paste is an underlined token. The agent has no marker at all: plain text indented to '
               'line up with yours.'),
    dict(id='menu-1', direction='/ menu', title='/ menu: box, flat list', make=menu_script, style='box',
         notes='A square hairline box over the left of the input: flat list, ❯ and a warm fill on the selection, '
               'fuzzy matches underlined, source in a dim right column and a scrollbar thumb on the right border. '
               'Header shows "6 of 21", footer the keys.'),
    dict(id='menu-2', direction='/ menu', title='/ menu: grouped, no box', make=menu_script, style='grouped',
         notes='No box: a hairline with the typed query on it, then commands grouped under coloured source headers '
               '(h7, claude, user, project, skill, plugin). The selection is only an orange ▌ and bold name, the '
               'source lights up in its colour; ↑/↓ more counts show the scroll.'),
    dict(id='menu-3', direction='/ menu', title='/ menu: rounded, tags + detail', make=menu_script, style='tags',
         notes='A rounded ember box: a flat list where each source is a coloured tag, a full-row warm band on the '
               'selection, ↑↓ arrows on the border when it scrolls, a 4/21 position, and a footer row with the long '
               'description of the selected command.'),
    dict(id='status-1', direction='Status & spinner', title='Status: above / below the input', make=status_script,
         style='claude',
         notes='Claude Code\'s layout: a braille spinner that flickers ember-to-gold and "Running pytest… (0:12 · ↓ '
               '1.2k tokens · esc to interrupt)" above the input; under it one status line, mode on the left, '
               'model · context meter · cost · 3/5 tasks │ plugin segments (git, ci) on the right.'),
    dict(id='status-2', direction='Status & spinner', title='Status: in the input border', make=status_script,
         style='border',
         notes='Everything lives in the input box\'s border: the working label sits in the top edge while a soft '
               'ember light runs along it, and the bottom edge carries model ─ context ─ cost ─ tasks ─ plugins. No '
               'extra rows at all: the transcript gets two more lines.'),
    dict(id='status-3', direction='Status & spinner', title='Status: top bar + scanner', make=status_script,
         style='topbar',
         notes='Status moves to a top bar (mode │ model │ meter │ cost │ tasks, plugins on the right, a hairline '
               'under it). The working line sits under the input, led by a ░▒▓█ scanner that bounces in a 10-cell '
               'track, then the verb, timer and tokens.'),
]


def main():
    dump = '--dump' in sys.argv
    out = open(sys.stdout.fileno(), 'w', encoding='utf-8', closefd=False)
    only = sys.argv[sys.argv.index('--dump') + 1] if dump else None
    want = [float(x) for x in sys.argv[sys.argv.index('--at') + 1].split(',')] if '--at' in sys.argv else []
    for v in PAGES:
        if only and v['id'] != only:
            continue
        tl = v['make'](v)
        page = write_page(v, tl)
        print(f"{v['id']}: {len(tl.frames)} frames / {tl.t / 1000:.1f}s, {len(page) // 1024} KiB", file=out)
        if dump:
            acc = 0
            for grid, d_ in tl.frames:
                while want and acc / 1000 >= want[0]:
                    print(f"===== {v['id']} t={acc / 1000:.1f}s", file=out)
                    print(text_of(grid), file=out)
                    want.pop(0)
                acc += d_
    for w in WARN[:40]:
        print('WARN', w, file=out)
    print(f'{len(WARN)} warnings', file=out)
    return 1 if WARN else 0


if __name__ == '__main__':
    sys.exit(main())
