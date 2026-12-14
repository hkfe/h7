"""Generator for round 3 (`r3`) of the H7 UI lab.

Round 3 takes r2-10 "Ember 2" and makes it *play*: every mockup is a replay
of a whole exchange, rendered as a timeline of 120x40 frames, plus six new
home screens built around the `h7.dev` wordmark.

How it works: Python draws every frame as a styled 120x40 grid (the same cell
model as r2), validates it, and interns the rows. The page gets a row table
and a frame list (duration + 40 row ids) and a tiny inline JS player redraws
the <pre> from it. Nothing is drawn in JS, so what Python validated is exactly
what plays.

Run:  python gen/r3.py            (writes variants/r3-01 .. r3-06)
      python gen/r3.py --dump     (also prints a few frames per variant)
"""
import html
import json
import math
import pathlib
import sys
from dataclasses import replace

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import r2  # noqa: E402  (shared cell model and exact content)
from r2 import (W, H, S, DEF, SKIP, P, G0, G0B, G1, G2, G3, G4, RED, GRN, CUR,  # noqa: E402
                Scr, md, code_segs, border_row, css, FOLDER, CHAT, RECENT, T_INTRO, T_HEAD, T_B, CODE, DIFF)

ROOT = pathlib.Path(__file__).resolve().parent.parent
OUT = ROOT / 'variants'
ALLOWED = set(r2.ALLOWED) | {chr(c) for c in range(0x2800, 0x2900)} | {'−'}
WARN = r2.WARN

# ---------- Ember palette (r2-10) ----------
A = '#ff8f40'
AS, AB = S(A), S(A, b=True)
U = '#82aaff'
US = S(U)
BAND, SEL = '#23262e', '#2a2119'
ADD_BG, DEL_BG = '#132017', '#251416'
AG = S('#c9ccd2')
CC = S('#ffb27a')
DEV = S('#a8602e')
HAIR = S('#262626')
FAINT = S('#1f1f1f')
SPIN = '⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏'
LOOP = 6000            # ambient home loop, ms

KEYS = [('enter', 'type a message'), ('ctrl+r', 'recent chats'), ('/', 'commands'), ('?', 'shortcuts')]
TIP = [('ctrl+o', G2), (' opens a folded tool batch', G3)]


def spin(t):
    return SPIN[(t // 80) % 10]


def rgb(h):
    return tuple(int(h[i:i + 2], 16) for i in (1, 3, 5))


def mix(a, b, f):
    f = max(0.0, min(1.0, f))
    x, y = rgb(a), rgb(b)
    return '#%02x%02x%02x' % tuple(round(x[i] + (y[i] - x[i]) * f) for i in range(3))


def grad(stops, f):
    f = max(0.0, min(1.0, f)) * (len(stops) - 1)
    i = min(int(f), len(stops) - 2)
    return mix(stops[i], stops[i + 1], f - i)


def hsh(*a):
    x = 2166136261
    for v in a:
        x = ((x ^ (v & 0xffffffff)) * 16777619) & 0xffffffff
    x ^= x >> 13
    x = (x * 0x5bd1e995) & 0xffffffff
    return (x ^ (x >> 15)) / 0xffffffff


def slen(sg):
    return sum(len(t) for t, _ in sg)


def csegs(s, r, sg, c0=0, c1=W):
    return s.csegs(r, sg, c0, c1)


# ======================================================================
# Pixel fonts and the three ways to draw them (half blocks, braille, shadow)
# ======================================================================

F6 = {   # 6x8, two-pixel strokes; drawn with half blocks it is 4 rows tall
    'h': ['XX....', 'XX....', 'XXXXX.', 'XX..XX', 'XX..XX', 'XX..XX', 'XX..XX', 'XX..XX'],
    '7': ['XXXXXX', 'XXXXXX', '....XX', '...XX.', '..XX..', '..XX..', '..XX..', '..XX..'],
    '.': ['..', '..', '..', '..', '..', '..', 'XX', 'XX'],
    'd': ['....XX', '....XX', '.XXXXX', 'XX..XX', 'XX..XX', 'XX..XX', 'XX..XX', '.XXXXX'],
    'e': ['......', '......', '.XXXX.', 'XX..XX', 'XXXXXX', 'XX....', 'XX....', '.XXXXX'],
    'v': ['......', '......', 'XX..XX', 'XX..XX', 'XX..XX', '.XXXX.', '.XXXX.', '..XX..'],
}
F4 = {   # 4x7, one-pixel strokes; drawn two cells per pixel (shadow / glow fonts)
    'h': ['X...', 'X...', 'XXXX', 'X..X', 'X..X', 'X..X', 'X..X'],
    '7': ['XXXX', '...X', '...X', '..X.', '..X.', '..X.', '..X.'],
    '.': ['.', '.', '.', '.', '.', '.', 'X'],
    'd': ['...X', '...X', 'XXXX', 'X..X', 'X..X', 'X..X', 'XXXX'],
    'e': ['....', '....', 'XXXX', 'X..X', 'XXXX', 'X...', 'XXXX'],
    'v': ['....', '....', 'X..X', 'X..X', 'X..X', 'X..X', '.XX.'],
}


def bitmap(font, text, gap=1, sx=1, sy=1):
    rows = len(font['h'])
    out = [''] * rows
    for i, ch in enumerate(text):
        for r in range(rows):
            out[r] += ('.' * gap if i else '') + font[ch][r]
    bm = []
    for row in out:
        line = [c == 'X' for c in row for _ in range(sx)]
        bm += [line[:] for _ in range(sy)]
    return bm


def halfblock(bm):
    rows = []
    for y in range(0, len(bm), 2):
        top, bot = bm[y], bm[y + 1] if y + 1 < len(bm) else [False] * len(bm[y])
        rows.append(''.join('█' if a and b else '▀' if a else '▄' if b else ' ' for a, b in zip(top, bot)))
    return rows


BR = ((0, 0, 0x01), (1, 0, 0x02), (2, 0, 0x04), (0, 1, 0x08), (1, 1, 0x10), (2, 1, 0x20), (3, 0, 0x40), (3, 1, 0x80))


def braille(on, w, h):
    """on(x, y) -> bool over a dot field w x h; returns rows of braille chars (' ' when empty)."""
    rows = []
    for cy in range(0, h, 4):
        line = ''
        for cx in range(0, w, 2):
            bits = 0
            for dy, dx, bit in BR:
                if on(cx + dx, cy + dy):
                    bits |= bit
            line += chr(0x2800 + bits) if bits else ' '
        rows.append(line)
    return rows


SHADOW_CH = {(1, 1, 0, 0): '║', (0, 1, 1, 0): '╗', (0, 1, 0, 1): '╔', (0, 0, 1, 1): '═', (1, 0, 0, 1): '╚',
             (1, 0, 1, 0): '╝'}


def shadow(bm):
    """ANSI-Shadow style: each pixel is '██', with a box-drawing shadow to the right and below.
    Returns rows of (char, kind) with kind in 'f' (face), 's' (shadow), None."""
    cells = [[v for v in row for _ in range(2)] for row in bm]
    h, w = len(cells) + 1, len(cells[0]) + 1

    def F(r, c):
        return 0 <= r < len(cells) and 0 <= c < len(cells[0]) and cells[r][c]
    out = []
    for r in range(h):
        line = []
        for c in range(w):
            if F(r, c):
                line.append(('█', 'f'))
                continue
            v, hz, corner = F(r, c - 1), F(r - 1, c), F(r - 1, c - 1)
            key = None
            if v and hz:
                key = (0, 1, 0, 1)
            elif v:
                key = (1, 1, 0, 0) if F(r - 1, c - 1) else (0, 1, 1, 0)
            elif hz:
                key = (0, 0, 1, 1) if (F(r - 1, c - 1) or F(r, c - 1)) else (1, 0, 0, 1)
            elif corner:
                key = (1, 0, 1, 0)
            line.append((SHADOW_CH[key], 's') if key else (' ', None))
        out.append(line)
    return out


# ======================================================================
# Shared chrome: top line, status rule, input, status line
# ======================================================================

def top_line(s, title, git, title_st=G2):
    s.put(0, 1, 'h7', AB)
    s.put(0, 3, '.dev', DEV)
    s.put(0, 9, title, title_st)
    s.rsegs(0, W - 2, [('main', G2), (' ·', G4), (' ' + git, G3)])


def bottom(s, st, t, home):
    m = 1
    s.segs(H - 1, m + 1, [('default', AB), ('   ', G4), (FOLDER, G2)])
    s.rsegs(H - 1, W - 1 - m, [('opus 5.5', G2), ('   ', G4), (st['ctx'] + ' context', G2), ('   ', G4),
                               (st['cost'], G2)])
    b0 = H - 4
    border_row(s, b0, 0, W - 1, 'top', 'square', G4)
    border_row(s, b0 + 2, 0, W - 1, 'bottom', 'square', G4)
    s.put(b0 + 1, 0, '│', G4)
    s.put(b0 + 1, W - 1, '│', G4)
    s.put(b0 + 1, 2, '❯', AS)
    c = s.put(b0 + 1, 4, st['input'], G0)
    cur = t < st.get('solid_until', 0) or (t // 530) % 2 == 0
    if cur:
        s.put(b0 + 1, c, '█', CUR)
    if home and not st['input']:
        s.put(b0 + 1, 6, 'ask h7 to change, explain or run something', G3)
    r = b0 - 1
    if st.get('rule'):
        label, t0 = st['rule']
        left = [(spin(t), AS), (' ', G1)] + label + [(' · ', G4), (f'{(t - t0) // 1000}s', G2)]
        c = s.segs(r, m, left)
        rc = s.rsegs(r, W - 1 - m, [('esc', G2), (' to interrupt', G3)])
        s.hl(r, c + 2, rc - 2, '─', G4)
    else:
        s.hl(r, m, W - m, '─', FAINT)
    return r


def recent_rows(s, r, c, w, nums=True, leaders=True, num_st=AS, gap=3, lead_st=S('#2a2a2a'), sel=False):
    for i, (n, ago) in enumerate(RECENT):
        x = c
        if sel and i == 0:
            s.put(r + i, c - 2, '›', AS)
        if nums:
            x = s.segs(r + i, x, [(str(i + 1), num_st), P(gap)])
        x = s.put(r + i, x, n, G0 if i == 0 else G1)
        end = c + w - len(ago) - 2
        if leaders and end > x + 1:
            s.put(r + i, x + 1, '·' * (end - x), lead_st)
        s.rsegs(r + i, c + w, [(ago, G3)])


def key_rows(s, r, c, kw=8, key_st=AS):
    for i, (k, d) in enumerate(KEYS):
        s.segs(r + i, c, [(k.rjust(kw - 2), key_st), P(2), (d, G1)])


def key_line(s, r, sep='     ', c0=0, c1=W):
    sg = []
    for i, (k, d) in enumerate(KEYS):
        if i:
            sg.append((sep, G4))
        sg += [(k, AS), (' ' + d, G3)]
    csegs(s, r, sg, c0, c1)


def spaced(t):
    return ' '.join(t.upper())


# ======================================================================
# The six home screens. Each draws the hero area (rows 0..34) at time t.
# ======================================================================

def home_forge(s, t):
    """r3-01: half-block wordmark, vertical ember gradient, a slow diagonal shimmer."""
    hb = halfblock(bitmap(F6, 'h7.dev'))
    w = len(hb[0])
    c0, r0 = (W - w) // 2, 8
    cols = ['#ffd08a', '#ffa552', '#f47d30', '#c9561d']
    ph = t % LOOP
    pos = -10 + (w + 20) * ph / 2200 if ph < 2200 else None
    for r, row in enumerate(hb):
        for c, ch in enumerate(row):
            if ch == ' ':
                continue
            col = cols[r]
            if pos is not None:
                d = abs(c + r * 2 - pos)
                if d < 4:
                    col = mix(col, '#fff3dc', (1 - d / 4) * 0.9)
            s.put(r0 + r, c0 + c, ch, S(col))
    csegs(s, r0 + 7, [('v0.1.0', G3), ('   ·   ', G4), ('opus 5.5', G2), ('   ·   ', G4), (FOLDER, G2)])
    lw, rw, gap = 46, 26, 10
    cl = (W - lw - rw - gap) // 2
    cr = cl + lw + gap
    r = r0 + 11
    s.put(r, cl, 'recent', G3)
    s.rsegs(r, cl + lw, [('1-4', G2), (' to open', G3)])
    s.put(r, cr, 'start', G3)
    s.hl(r + 1, cl, cl + lw, '─', HAIR)
    s.hl(r + 1, cr, cr + rw, '─', HAIR)
    recent_rows(s, r + 2, cl, lw, gap=3)
    key_rows(s, r + 2, cr - 2, kw=10)
    csegs(s, r + 9, [('tip', S('#a8602e')), ('   ', G4)] + TIP)


SPARKS = [(hsh(i, 1), 0.12 + 0.76 * hsh(i, 2), hsh(i, 3), hsh(i, 4)) for i in range(16)]


def home_sparks(s, t):
    """r3-02: braille wordmark with braille embers drifting up off it."""
    bm = bitmap(F6, 'h7.dev', gap=1, sx=2, sy=2)
    bw, bh = len(bm[0]), len(bm)
    rows = braille(lambda x, y: 0 <= y < bh and 0 <= x < bw and bm[y][x], bw + (bw % 2), bh)
    w = len(rows[0])
    c0, r0 = (W - w) // 2, 10
    cols = ['#ffd08a', '#ffa552', '#f47d30', '#c9561d']
    for r, row in enumerate(rows):
        for c, ch in enumerate(row):
            if ch != ' ':
                s.put(r0 + r, c0 + c, ch, S(cols[r]))
    # sparks: a dot field 5 rows tall just above the wordmark, periodic in LOOP
    fh, fw = 20, (w + 16) * 2
    fx0 = c0 - 8
    ph = (t % LOOP) / LOOP
    dots = {}
    for a, b, cph, amp in SPARKS:
        y = (a * fh - fh * ph * (1 + (b > 0.6))) % fh
        x = b * fw + round(math.sin(2 * math.pi * (ph * (1 + (b > 0.6)) + cph)) * amp * 2)
        xi, yi = int(x), int(y)
        if 0 <= xi < fw:
            heat = yi / fh          # 1 near the logo, 0 at the top
            dots[(xi, yi)] = heat
    for cy in range(0, fh, 4):
        for cx in range(0, fw, 2):
            bits, heat = 0, -1
            for dy, dx, bit in BR:
                if (cx + dx, cy + dy) in dots:
                    bits |= bit
                    heat = max(heat, dots[(cx + dx, cy + dy)])
            if bits:
                col = grad(['#3a1a0c', '#7a3516', '#d0621f', '#ffb35c'], heat)
                s.put(r0 - 5 + cy // 4, fx0 + cx // 2, chr(0x2800 + bits), S(col))
    r = r0 + 6
    csegs(s, r, [('opus 5.5', G2), ('  ·  ', G4), ('0% context', G3), ('  ·  ', G4), ('default', AS),
                 ('  ·  ', G4), ('v0.1.0', G3)])
    csegs(s, r + 1, [(FOLDER, G3)])
    cw = 56
    cl = (W - cw) // 2
    s.hl(r + 4, cl, cl + 20, '─', HAIR)
    csegs(s, r + 4, [(' recent ', G3)], cl, cl + cw)
    s.hl(r + 4, cl + cw - 20, cl + cw, '─', HAIR)
    recent_rows(s, r + 6, cl + 2, cw - 4, nums=True, num_st=G3, gap=3, sel=True)
    key_line(s, r + 12)


def home_editorial(s, t):
    """r3-03: an app-icon badge (h7 knocked out of an ember tile) and a left-aligned editorial layout."""
    g = bitmap(F6, 'h7', gap=2)
    bw, bh = len(g[0]) + 6, len(g) + 4
    badge = [[True] * bw for _ in range(bh)]
    for y in range(len(g)):
        for x in range(len(g[0])):
            if g[y][x]:
                badge[y + 2][x + 3] = False
    for y, x in ((0, 0), (0, bw - 1), (bh - 1, 0), (bh - 1, bw - 1)):
        badge[y][x] = False
    hb = halfblock(badge)
    c0, r0 = 10, 5
    for r, row in enumerate(hb):
        col = grad(['#ffb066', '#ff8f40', '#e2662a'], r / (len(hb) - 1))
        s.put(r0 + r, c0, row, S(col))
    tx = c0 + bw + 4
    c = s.segs(r0 + 1, tx, [('h7', G0B), ('.dev', AB)])
    if (t // 530) % 2 == 0:
        s.put(r0 + 1, c + 1, '█', AS)
    s.put(r0 + 2, tx, 'v0.1.0', G3)
    s.put(r0 + 4, tx, FOLDER, G2)
    s.segs(r0 + 5, tx, [('opus 5.5', G2), ('   ', G4), ('0% context', G3), ('   ', G4), ('default', AS)])
    r = r0 + 10
    lw, cr, rw = 50, 72, 38
    for x, label, end in ((c0, 'recent', c0 + lw), (cr, 'start', cr + rw)):
        e = s.put(r, x, spaced(label), G3)
        s.hl(r, e + 2, end, '─', HAIR)
    recent_rows(s, r + 2, c0, lw, gap=3, lead_st=S('#262626'))
    key_rows(s, r + 2, cr - 2, kw=10)
    r += 8
    e = s.put(r, c0, spaced('tip'), G3)
    s.hl(r, e + 2, cr + rw, '─', HAIR)
    s.segs(r + 2, c0, [('Press ', G2), ('ctrl+o', AS), (' on a ', G2), ('● Worked', G1),
                       (' line to open the tools it folded.', G2)])


def home_glow(s, t):
    """r3-04: big pixel wordmark with a breathing ░ glow around it, list in a rounded card."""
    bm = bitmap(F4, 'h7.dev', gap=2)
    cells = [[v for v in row for _ in range(2)] for row in bm]
    h, w = len(cells), len(cells[0])
    c0, r0 = (W - w) // 2, 5
    br = 0.5 - 0.5 * math.cos(2 * math.pi * (t % LOOP) / LOOP)
    halo = mix('#26120a', '#6e3014', br)
    for r in range(-2, h + 2):
        for c in range(-3, w + 3):
            on = 0 <= r < h and 0 <= c < w and cells[r][c]
            if on:
                col = grad(['#ffcf8a', '#ff9a48', '#e86a28'], r / (h - 1))
                s.put(r0 + r, c0 + c, '█', S(col))
                continue
            near = any(0 <= rr < h and 0 <= cc < w and cells[rr][cc]
                       for rr in range(r - 1, r + 2) for cc in range(c - 1, c + 2))
            if near:
                s.put(r0 + r, c0 + c, '░', S(halo))
    r = r0 + h + 3
    csegs(s, r, [('v0.1.0', G3), ('   ·   ', G4), ('opus 5.5', G2), ('   ·   ', G4), (FOLDER, G2)])
    cw = 66
    cl = (W - cw) // 2
    r += 3
    border_row(s, r, cl, cl + cw, 'top', 'round', G4, [('recent chats', G2)], [('1-4', G2), (' open', G3)])
    for i in range(6):
        s.put(r + 1 + i, cl, '│', G4)
        s.put(r + 1 + i, cl + cw, '│', G4)
    recent_rows(s, r + 2, cl + 4, cw - 8, gap=3)
    border_row(s, r + 7, cl, cl + cw, 'bottom', 'round', G4)
    key_line(s, r + 9)
    csegs(s, r + 12, [('tip', DEV), ('   ', G4)] + TIP)


def home_horizon(s, t):
    """r3-05: a striped ember sun setting on a horizon, the wordmark beside it."""
    R = 14
    cx, Y = 34, 2 * R        # Y: horizon in half-row pixels
    r_top = 4
    off = (t % LOOP) // (LOOP // 3)       # stripes drift down one pixel every 2s
    bm = []
    for y in range(Y):
        line = []
        for x in range(cx - R - 1, cx + R + 2):
            dx, dy = (x - cx + 0.5), (Y - y - 0.5)
            inside = dx * dx + dy * dy * 1.0 <= R * R and dy <= R
            d = Y - 1 - y          # pixel rows above the horizon
            if inside and d < 10 and (d + off) % 3 == 0:
                inside = False
            line.append(inside)
        bm.append(line)
    hb = halfblock(bm[Y - R:])
    x0 = cx - R - 1
    sun = ['#ffe08a', '#ffc066', '#ffa04a', '#ff8f40', '#f0702c', '#d9541f', '#c0441a']
    for r, row in enumerate(hb):
        for c, ch in enumerate(row):
            if ch != ' ':
                s.put(r_top + r, x0 + c, ch, S(sun[min(len(sun) - 1, r * len(sun) // len(hb))]))
    hr = r_top + len(hb)
    s.hl(hr, 8, 62, '─', S('#5a2a14'))
    for i, half in enumerate((20, 13, 7)):
        k = 1 + i
        seg = ''.join('─' if (j + i * 3) % 7 not in (0, ) else ' ' for j in range(half * 2))
        s.put(hr + k, cx - half, seg, S(mix('#4a2210', '#1c0e07', i / 3)))
    tx = 70
    wm = halfblock(bitmap(F6, 'h7.dev'))
    split = len(halfblock(bitmap(F6, 'h7'))[0])
    for r, row in enumerate(wm):
        for c, ch in enumerate(row):
            if ch != ' ':
                s.put(r_top + 1 + r, tx + c, ch, S('#ff9a4a') if c < split else S('#b8602c'))
    s.put(r_top + 6, tx, 'v0.1.0', G3)
    s.segs(r_top + 8, tx, [('opus 5.5', G2), ('   ', G4), ('0% context', G3)])
    s.put(r_top + 9, tx, FOLDER, G3)
    r = hr + 6
    lw = 48
    s.put(r, 12, 'recent', G3)
    s.rsegs(r, 12 + lw, [('1-4', G2), (' open', G3)])
    recent_rows(s, r + 2, 12, lw, gap=3)
    s.put(r, tx, 'start', G3)
    key_rows(s, r + 2, tx - 2, kw=10)
    s.segs(r + 8, 12, [('tip', DEV), ('   ', G4)] + TIP)


def home_shadow(s, t):
    """r3-06: ANSI-shadow wordmark with a slow ember flicker, a context meter and a tip of the day."""
    sh = shadow(bitmap(F4, 'h7.dev', gap=1))
    w = len(sh[0])
    c0, r0 = (W - w) // 2, 5
    step = (t % LOOP) // 300
    for r, row in enumerate(sh):
        for c, (ch, kind) in enumerate(row):
            if kind == 'f':
                base = grad(['#ffc070', '#ff9444', '#e96a28'], r / (len(sh) - 2))
                n = hsh(r, c, step)
                if n > 0.93:
                    base = mix(base, '#ffe2a8', 0.55)
                elif n < 0.05:
                    base = mix(base, '#a8461c', 0.35)
                s.put(r0 + r, c0 + c, ch, S(base))
            elif kind == 's':
                s.put(r0 + r, c0 + c, ch, S('#6a3418'))
    r = r0 + len(sh) + 2
    csegs(s, r, [('v0.1.0', G3), ('     ', G4), ('opus 5.5', G2), ('     ', G4), ('context ', G3),
                 ('░' * 12, S('#3a2a20')), (' 0%', G3)])
    cw = 60
    cl = (W - cw) // 2
    r += 4
    s.put(r, cl, 'recent chats', G2)
    s.rsegs(r, cl + cw, [('1-4', AS), (' open', G3)])
    s.hl(r + 1, cl, cl + cw, '─', HAIR)
    recent_rows(s, r + 2, cl, cw, gap=3, leaders=False)
    s.hl(r + 6, cl, cl + cw, '─', HAIR)
    key_line(s, r + 8, sep='    ')
    csegs(s, r + 11, [('★', AS), (' tip of the day  ', G2)] + TIP)


# ======================================================================
# Chat transcript
# ======================================================================

def cells(segs):
    out = []
    for t, st in segs:
        for ch in t:
            out.append((ch, None if st is SKIP else st))
    return out


def answer1():
    m = 1
    L = [(m, cells([('•', AS), (' ', DEF)] + md(T_INTRO, AG, G0B, CC))), None,
         (m + 2, cells([(T_HEAD, AB)]))]
    for b in T_B:
        L.append((m + 2, cells([('•', G3), (' ', DEF)] + md(b, AG, G0B, CC))))
    L.append(None)
    for i, cl in enumerate(CODE):
        L.append((m + 2, cells([(str(i + 1).rjust(2), G4), P(2)] + code_segs(cl, AG, AS, S('#a8c99a')))))
    return L


def answer2():
    return [(1, cells([('•', AS), (' ', DEF)] +
                      md('All **12 tests** pass, including the two new ones for `name`.', AG, G0B, CC)))]


def stream_len(lines):
    return sum(len(l[1]) if l else 1 for l in lines)


def word_stops(lines):
    stops, off = [], 0
    for l in lines:
        if not l:
            off += 1
            stops.append(off)
            continue
        cs = l[1]
        for i in range(1, len(cs)):
            if cs[i - 1][0] == ' ' and cs[i][0] != ' ':
                stops.append(off + i)
        off += len(cs)
        stops.append(off)
    return sorted(set(stops))


KIND = {'Read': U, 'Edit': A, 'Run': '#8fcf8a'}


def transcript(s, blocks, t, t0, t1):
    m, R = 1, W - 2
    rows = []

    def add(f):
        rows.append(f)
    for b in blocks:
        k = b['k']
        if k == 'blank':
            add(None)
        elif k == 'user':
            def f(r, txt=b['text']):
                s.tint(r, 0, W, BAND)
                s.put(r, m, '▌', S(U, bg=BAND))
                s.put(r, m + 2, txt, S('#f4f4f4', b=True, bg=BAND))
            add(f)
        elif k == 'tool':
            kc = S(KIND[b['verb']])
            running = b['state'] == 'run'
            dot = spin(t) if running else '●'
            if running:
                el = (t - b['t0']) / 1000
                right = [(f'{el:.1f}s', G2)]
            else:
                right = b['right']

            def f(r, dot=dot, kc=kc, b=b, right=right):
                s.segs(r, m, [(dot, kc), (' ', G1), (b['verb'], G0), (' ', G1), (b['arg'], G1)])
                s.rsegs(r, R, right)
            add(f)
            if b.get('diff') and not running:
                for num, sg, txt in DIFF:
                    bg = DEL_BG if sg == '-' else ADD_BG

                    def f(r, num=num, sg=sg, txt=txt, bg=bg):
                        s.tint(r, m + 2, R + 1, bg)
                        s.segs(r, m + 2, [(num.rjust(3), S('#4a4a4a', bg=bg)), P(1),
                                          (sg, S(RED.fg if sg == '-' else GRN.fg, bg=bg)), P(2),
                                          (txt, S('#d4d4d4', bg=bg))])
                    add(f)
            if running and b.get('out'):
                vis = b['out'][-b.get('keep', 3):]
                for i, (txt, ok) in enumerate(vis):
                    def f(r, i=i, txt=txt, ok=ok):
                        sg = [('└', G4) if i == 0 else P(1), P(1), (txt, G3)]
                        if ok:
                            sg.append((ok, S('#6f9f6c')))
                        s.segs(r, m + 2, sg)
                    add(f)
        elif k == 'worked':
            def f(r):
                s.segs(r, m, [('●', G2), (' ', G1), ('Worked', G0), P(2), ('read 1 file', G2), (' · ', G4),
                              ('edited hello.py', G2), (' · ', G4), ('ran 1×', G2)])
                s.rsegs(r, R, [('+2', GRN), (' ', G1), ('−1', RED), P(2), ('✓', GRN), P(2), ('▸', G3)])
            add(f)
        elif k == 'text':
            left = b['n'] if b['n'] is not None else 10 ** 9
            for l in b['lines']:
                if left <= 0:
                    break
                if l is None:
                    add(None)
                    left -= 1
                    continue
                col, cs = l
                show = cs[:left]
                left -= len(cs)

                def f(r, col=col, show=show):
                    for i, (ch, st) in enumerate(show):
                        if st is not None:
                            s.put(r, col + i, ch, st)
                add(f)
    avail = t1 - t0
    rows = rows[-avail:] if len(rows) > avail else rows
    for i, f in enumerate(rows):
        if f:
            f(t0 + i)


MENU_ALL = [('/model', 'switch the model', 'h7'), ('/mode', 'switch the permission mode', 'h7'),
            ('/memory', 'edit memory files', 'claude'), ('/compact', 'summarise the chat so far', 'claude'),
            ('/commit', 'write a commit message', 'skill'), ('/clear', 'start a new chat', 'h7'),
            ('/todo', 'list open todos', 'user')]


def menu_view(q):
    """Return (rows, label): rows are (name, desc, src, match_positions or None for dim context)."""
    def match(name):
        pos, i = [], 1
        for ch in q:
            j = name.find(ch, i)
            if j < 0:
                return None
            pos.append(j)
            i = j + 1
        return pos
    if q == '':
        return [(n, d, sc, []) for n, d, sc in MENU_ALL[:5]], '31 commands'
    if q == 'm':
        hits = [(n, d, sc, match(n)) for n, d, sc in MENU_ALL if match(n) is not None]
        return hits[:5], f'{len(hits) + 2} of 31'
    hits = [(n, d, sc, match(n)) for n, d, sc in MENU_ALL if n.startswith('/' + q)]
    ctx = [(n, d, sc, None) for n, d, sc in MENU_ALL if not n.startswith('/' + q)][:2]
    return hits + ctx, f'{len(hits)} of 31'


def draw_menu(s, q, rb):
    rows, label = menu_view(q)
    mx0, mx1 = 0, 62
    mb = rb - 1
    mt = mb - len(rows) - 1
    border_row(s, mt, mx0, mx1, 'top', 'square', G4, [('commands', G3)], [(label, G3)])
    border_row(s, mb, mx0, mx1, 'bottom', 'square', G4, None, [('tab', G2), (' complete', G3)])
    for i, (nm, d, src, pos) in enumerate(rows):
        r = mt + 1 + i
        for c in range(mx0 + 1, mx1):
            s.c[r][c] = (' ', DEF)
        s.put(r, mx0, '│', G4)
        s.put(r, mx1, '│', G4)
        if pos is None:
            s.put(r, mx0 + 4, nm, G4)
            s.put(r, mx0 + 15, d, G4)
            s.rsegs(r, mx1 - 2, [(src, G4)])
            continue
        sel = i == 0
        base = AB if sel else G1
        hi = S(A, b=True, u=True) if sel else S('#cccccc', u=True)
        if sel:
            s.tint(r, mx0 + 1, mx1, SEL)
            s.put(r, mx0 + 2, '▸', AS)
        for j, ch in enumerate(nm):
            s.put(r, mx0 + 4 + j, ch, hi if j in pos else base)
        s.put(r, mx0 + 15, d, G0 if sel else G2)
        s.rsegs(r, mx1 - 2, [(src, G2 if sel else G3)])


# ======================================================================
# Frames: one function draws the whole screen from the state at time t
# ======================================================================

def frame(v, st, t, name):
    s = Scr(name)
    if st['mode'] == 'home':
        v['home'](s, t % LOOP)
        if v.get('home_top'):
            top_line(s, 'new chat', 'clean', G3)
        bottom(s, st, t, True)
    else:
        top_line(s, st['title'], st['git'])
        rb = bottom(s, st, t, False)
        transcript(s, st['blocks'], t, 2, rb)
        if st.get('menu') is not None:
            draw_menu(s, st['menu'], rb)
    return s


def check(scr):
    if len(scr.c) != H or any(len(row) != W for row in scr.c):
        WARN.append(f'{scr.name}: grid is not {W}x{H}')
    bad = {ch for row in scr.c for ch, _ in row if len(ch) != 1 or ch not in ALLOWED}
    if bad:
        WARN.append(f'{scr.name}: glyphs not allowed: {sorted(bad)!r}')


class Timeline:
    def __init__(self, v, st, name):
        self.v, self.st, self.name = v, st, name
        self.t = 0
        self.frames = []     # [grid, dur]

    def snap(self, dur):
        scr = frame(self.v, self.st, self.t, f'{self.name} t={self.t}')
        check(scr)
        grid = scr.c
        if self.frames and self.frames[-1][0] == grid:
            self.frames[-1][1] += dur
        else:
            self.frames.append([grid, dur])
        self.t += dur

    def hold(self, ms, step=80):
        while ms > 0:
            d = min(step, ms)
            self.snap(d)
            ms -= d

    def type(self, text, seed):
        for i, ch in enumerate(text):
            self.st['input'] += ch
            d = 55 + int(hsh(seed, i) * 75) + (70 if ch == ' ' else 0)
            self.st['solid_until'] = self.t + d + 500
            self.snap(d)


def state():
    return dict(mode='home', input='', blocks=[], rule=None, ctx='0%', cost='$0.00', title='new chat',
                git='clean', menu=None, solid_until=0)


def ambient(v):
    tl = Timeline(v, state(), v['id'] + ' home')
    for _ in range(LOOP // 100):
        tl.snap(100)
    return tl.frames


def replay(v):
    st = state()
    tl = Timeline(v, st, v['id'] + ' chat')
    B = st['blocks']

    def stream(lines, seed, base=55):
        blk = {'k': 'text', 'lines': lines, 'n': 0}
        B.append(blk)
        stops = word_stops(lines)
        i = 0
        while i < len(stops):
            i += 1 + int(hsh(seed, i) * 2.4)
            blk['n'] = stops[min(i, len(stops)) - 1]
            tl.snap(base + int(hsh(seed, i, 7) * 50))
        blk['n'] = None

    def tool(verb, arg, label, t_run, right, **kw):
        b = dict(k='tool', verb=verb, arg=arg, state='run', t0=tl.t, right=right, **kw)
        B.append(b)
        st['rule'] = ([(label, G1), (' ' + arg, G0)], st['rule'][1])
        return b

    def thinking(ms):
        st['rule'] = ([('thinking', G1)], st['rule'][1])
        tl.hold(ms)

    # ---- home, then the first message
    tl.hold(1800, 100)
    tl.type(CHAT, 1)
    tl.hold(420, 70)
    st.update(mode='chat', input='', title=CHAT, rule=([('thinking', G1)], tl.t))
    B += [{'k': 'user', 'text': CHAT}, {'k': 'blank'}]
    tl.hold(1900)
    rd = tool('Read', 'hello.py', 'reading', 0, [('6 lines', G3)])
    tl.hold(640)
    rd['state'] = 'done'
    thinking(560)
    ed = tool('Edit', 'hello.py', 'editing', 0, [('+2', GRN), (' ', G1), ('−1', RED)], diff=True)
    tl.hold(1120)
    ed['state'] = 'done'
    st.update(git='1 changed', ctx='6%', cost='$0.02')
    thinking(720)
    rn = tool('Run', 'python hello.py Ada', 'running', 0, [('hello, Ada', G2)], out=[], keep=3)
    tl.hold(800)
    rn['out'].append(('hello, Ada', None))
    tl.hold(480)
    rn['state'] = 'done'
    thinking(900)
    # the answer starts: the batch folds into one Worked line
    st['rule'] = ([('writing', G1)], st['rule'][1])
    idx = B.index(rd)
    B[idx:] = [{'k': 'worked'}, {'k': 'blank'}]
    stream(answer1(), 11)
    st.update(rule=None, ctx='9%', cost='$0.03')
    tl.hold(1800, 106)
    # ---- second turn
    tl.type('now run the tests', 2)
    tl.hold(380, 76)
    B += [{'k': 'blank'}, {'k': 'user', 'text': 'now run the tests'}, {'k': 'blank'}]
    st.update(input='', rule=([('thinking', G1)], tl.t))
    tl.hold(1300)
    ct = tool('Run', 'cargo test', 'running', 0, [('✓', GRN), (' 12 passed', G2)], out=[], keep=3)
    tl.hold(500)
    out = [('   Compiling greet v0.1.0', None), ('    Finished `test` profile in 1.84s', None),
           ('     Running unittests src\\lib.rs', None), ('running 12 tests', None)]
    for name in ['default_name', 'reads_first_arg', 'greet_ada', 'greet_world', 'empty_arg', 'unicode_name',
                 'trims_spaces', 'many_args', 'parse_flags', 'help_text', 'exit_code', 'stdout_only']:
        out.append((f'test greet::tests::{name} ... ', 'ok'))
    out.append(('test result: ok. 12 passed; 0 failed', None))
    for i, line in enumerate(out):
        ct['out'].append(line)
        tl.hold(900 if i == 0 else 700 if i == 1 else 110 + int(hsh(5, i) * 260))
    tl.hold(400)
    ct['state'] = 'done'
    st.update(ctx='12%', cost='$0.04')
    thinking(700)
    st['rule'] = ([('writing', G1)], st['rule'][1])
    B.append({'k': 'blank'})
    stream(answer2(), 12)
    st['rule'] = None
    tl.hold(1600, 106)
    # ---- the / menu
    st['input'] = '/'
    st['menu'] = ''
    st['solid_until'] = tl.t + 900
    tl.snap(700)
    for ch in 'mo':
        st['input'] += ch
        st['menu'] += ch
        st['solid_until'] = tl.t + 900
        tl.snap(520)
    tl.hold(1400, 106)
    st.update(menu=None, input='')
    tl.hold(1600, 106)
    return tl.frames


# ======================================================================
# Page output: style classes, interned rows, inline player
# ======================================================================

class Book:
    def __init__(self):
        self.styles, self.rows, self.row_ids = {}, [], {}

    def cls(self, st):
        k = css(st)
        if k not in self.styles:
            self.styles[k] = f's{len(self.styles)}'
        return self.styles[k]

    def row(self, cells_):
        parts, cur, buf = [], None, ''
        for ch, st in cells_:
            k = self.cls(st) if (ch != ' ' or st.bg or st.u or st.s) and css(st) else ''
            if k != cur and buf:
                parts.append(f'<span class={cur}>{html.escape(buf)}</span>' if cur else html.escape(buf))
                buf = ''
            cur = k
            buf += ch
        if buf:
            parts.append(f'<span class={cur}>{html.escape(buf)}</span>' if cur else html.escape(buf))
        h = ''.join(parts)
        if h not in self.row_ids:
            self.row_ids[h] = len(self.rows)
            self.rows.append(h)
        return self.row_ids[h]

    def frames(self, frames):
        return [[d] + [self.row(r) for r in grid] for grid, d in frames]


PAGE = '''<!DOCTYPE html>
<html><head><meta charset="utf-8"><title>{id}</title>
<style>
html,body{{margin:0;background:#0c0c0c}}
.wrap{{display:flex;flex-direction:column;gap:8px}}
pre{{margin:0;font-family:"Cascadia Mono",Consolas,monospace;font-size:calc(100vw / 120 / 0.6);line-height:1.25;color:#cccccc;background:#0c0c0c;white-space:pre;overflow:hidden}}
.ctl{{display:flex;align-items:center;gap:10px;padding:2px 8px 12px;font:13px "Cascadia Mono",Consolas,monospace;color:#8c8c8c}}
.ctl button{{background:#141414;color:#cccccc;border:1px solid #2e2e2e;font:inherit;padding:3px 10px;cursor:pointer;border-radius:3px}}
.ctl button:hover{{border-color:#5f5f5f}}
.ctl button.on{{color:#ff8f40;border-color:#ff8f40}}
.ctl input{{flex:1;accent-color:#ff8f40}}
.ctl .tm{{min-width:13ch;text-align:right}}
{css}
</style></head>
<body><div class="wrap">
<pre id="home"></pre>
<pre id="chat"></pre>
<div class="ctl"><button id="pp">❚❚ pause</button><button id="rp">↻ replay</button>
<span>speed</span><button data-s="0.5">0.5×</button><button data-s="1" class="on">1×</button><button data-s="2">2×</button>
<input id="sb" type="range" min="0" max="1000" value="0" step="1"><span class="tm" id="tm"></span></div>
</div>
<script>
{js}
</script></body></html>
'''

JS = r'''(function(){
var R=__ROWS__,HF=__HOME__,CF=__CHAT__;
function mk(f){var s=[],a=0;for(var i=0;i<f.length;i++){s.push(a);a+=f[i][0];}return{f:f,s:s,total:a};}
function at(tl,t){var lo=0,hi=tl.s.length-1;while(lo<hi){var m=(lo+hi+1)>>1;if(tl.s[m]<=t)lo=m;else hi=m-1;}return lo;}
function paint(pre,fr){var o=[];for(var i=1;i<fr.length;i++)o.push(R[fr[i]]);pre.innerHTML=o.join('\n');}
var home=mk(HF),chat=mk(CF),hp=document.getElementById('home'),cp=document.getElementById('chat');
var pp=document.getElementById('pp'),rp=document.getElementById('rp'),sb=document.getElementById('sb'),tm=document.getElementById('tm');
var ht=0,ct=0,hold=0,playing=true,speed=1,hi=-1,ci=-1,drag=false,last=performance.now(),PAUSE=1800;
sb.max=String(chat.total);
function show(){var i=at(chat,ct);if(i!==ci){ci=i;paint(cp,chat.f[i]);}
 if(!drag)sb.value=String(Math.round(ct));tm.textContent=(ct/1000).toFixed(1)+'s / '+(chat.total/1000).toFixed(1)+'s';}
function tick(now){var dt=Math.min(100,now-last);last=now;
 ht=(ht+dt)%home.total;var i=at(home,ht);if(i!==hi){hi=i;paint(hp,home.f[i]);}
 if(playing&&!drag){if(hold>0){hold-=dt;if(hold<=0)ct=0;}else{ct+=dt*speed;if(ct>=chat.total){ct=chat.total-1;hold=PAUSE;}}}
 show();requestAnimationFrame(tick);}
function setPlay(p){playing=p;pp.textContent=p?'❚❚ pause':'▶ play';}
pp.onclick=function(){setPlay(!playing);};
rp.onclick=function(){ct=0;hold=0;setPlay(true);};
var sp=document.querySelectorAll('[data-s]');
for(var k=0;k<sp.length;k++)sp[k].onclick=function(){speed=parseFloat(this.getAttribute('data-s'));
 for(var j=0;j<sp.length;j++)sp[j].className=sp[j]===this?'on':'';};
sb.oninput=function(){drag=true;hold=0;ct=Math.min(chat.total-1,parseFloat(sb.value));show();};
sb.onchange=function(){drag=false;};
paint(hp,home.f[0]);show();requestAnimationFrame(tick);
})();'''


def text_of(grid):
    return '\n'.join(''.join(ch for ch, _ in row) for row in grid)


# ======================================================================
# The six variants
# ======================================================================

VARIANTS = [
    dict(id='r3-01', title='Forge', home=home_forge,
         notes='The h7.dev wordmark in a 4-row half-block font with a top-to-bottom ember gradient; every few '
               'seconds a soft light sweeps across it diagonally. Below it one meta line and two quiet columns, '
               'recent chats with dot leaders and the start keys, plus a tip. Chat: Ember 2, replayed live.'),
    dict(id='r3-02', title='Sparks', home=home_sparks,
         notes='The wordmark drawn in braille dots, with braille embers slowly drifting up off it and cooling as '
               'they rise. A centred meta line, a hairline-titled recent list and one row of key hints. '
               'Chat: Ember 2, replayed live.'),
    dict(id='r3-03', title='Badge', home=home_editorial, home_top=True,
         notes='An app-icon lockup: h7 knocked out of a rounded ember tile, with the h7.dev name, a blinking ember '
               'cursor and the meta set beside it. Left-aligned editorial layout with letter-spaced section '
               'labels and a full-sentence tip. Chat: Ember 2, replayed live.'),
    dict(id='r3-04', title='Glow', home=home_glow,
         notes='A big pixel wordmark wrapped in a ░ halo that slowly breathes brighter and dimmer, like a coal. '
               'Recent chats sit in a rounded card, keys in one hint row, a tip under it. Chat: Ember 2, '
               'replayed live.'),
    dict(id='r3-05', title='Horizon', home=home_horizon,
         notes='A striped ember sun setting on a horizon line with a broken reflection; its stripes drift down '
               'one pixel every 2s. The half-block wordmark (h7 bright, .dev darker) and meta sit beside it, '
               'recents and keys in two columns below. Chat: Ember 2, replayed live.'),
    dict(id='r3-06', title='Shadow', home=home_shadow,
         notes='A lowercase ANSI-Shadow wordmark generated from a pixel font, its face flickering faintly like '
               'embers. A meta line with a ░ context meter, a ruled recent-chats table, one hint row and a starred '
               'tip of the day. Chat: Ember 2, replayed live.'),
]


def main():
    dump = '--dump' in sys.argv
    out = sys.stdout
    if dump:
        out = open(sys.stdout.fileno(), 'w', encoding='utf-8', closefd=False)
    for v in VARIANTS:
        hf, cf = ambient(v), replay(v)
        book = Book()
        hd, cd = book.frames(hf), book.frames(cf)
        style_css = '\n'.join(f'.{c}{{{k}}}' for k, c in book.styles.items())
        js = (JS.replace('__ROWS__', json.dumps(book.rows, ensure_ascii=False))
              .replace('__HOME__', json.dumps(hd, separators=(',', ':')))
              .replace('__CHAT__', json.dumps(cd, separators=(',', ':'))))
        d = OUT / v['id']
        d.mkdir(parents=True, exist_ok=True)
        page = PAGE.format(id=v['id'], css=style_css, js=js)
        (d / 'index.html').write_text(page, encoding='utf-8')
        (d / 'meta.json').write_text(json.dumps({'title': v['title'], 'direction': 'Round 3: Ember 2, replayed live, '
                                                 'with a new h7.dev home screen', 'notes': v['notes']},
                                                ensure_ascii=False, indent=2) + '\n', encoding='utf-8')
        total = sum(d_ for _, d_ in cf)
        print(f"{v['id']}: home {len(hf)} frames, chat {len(cf)} frames / {total / 1000:.1f}s, "
              f"{len(book.rows)} rows, {len(page) // 1024} KiB", file=out)
        if dump:
            print(f"===== {v['id']} home t=0", file=out)
            print(text_of(hf[0][0]), file=out)
            if v is VARIANTS[0] or '--all' in sys.argv:
                acc = 0
                want = [float(x) for x in (sys.argv[sys.argv.index('--at') + 1].split(',') if '--at' in sys.argv else ['6.5', '13', '19', '24.5', '31'])]
                for grid, d_ in cf:
                    if want and acc / 1000 >= want[0]:
                        print(f"===== {v['id']} chat t={acc / 1000:.1f}s", file=out)
                        print(text_of(grid), file=out)
                        want.pop(0)
                    acc += d_
    for w in WARN:
        print('WARN', w, file=out)
    print(f'wrote {len(VARIANTS)} variants, {len(WARN)} warnings', file=out)
    return 1 if WARN else 0


if __name__ == '__main__':
    sys.exit(main())
