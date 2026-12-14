"""Component lab: subagents at scale (`agents`) for the H7 UI lab.

About 15 subagents run at once. Five questions, a few answers each:

  agents-1..3   what you see by default (status count / count + chat lines / live strip)
  apanel-1..3   the agents panel (popup list / live side panel / full-screen dashboard)
  aswitch-1..3  switching into a subagent (read-only / steerable / peek split)
  aneed-1..3    when a subagent needs you (box in your chat / badge + panel / inbox)
  tasks-1..2    the todo list at scale (inline tree / plan + agents tabs)

Every page uses the owner's chosen components as its baseline: approval-1 (a
box replaces the input), question-1 restyled into the same box, msg-1,
menu-2, status-1 plus status-2's ember fade on the composer, tools-3
(results right-aligned), thinking-2 ("thought for Ns about ..."), todo-1 (the
popup), and the Ember palette with the orange user band.

Same machinery as comp_a/comp_b: Python draws and validates every 120x40
frame, rows are interned, a tiny inline player redraws one <pre>. The caption
under the controls says what each moment shows; the key badge shows presses.

Run:  python gen/agents.py                        (writes variants/<id>/)
      python gen/agents.py --dump ID --at 3,9,15  (prints frames as text)
"""
import json
import pathlib
import sys

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import r3  # noqa: E402
import r4  # noqa: E402,F401
import comp_b as cb  # noqa: E402
from r2 import W, H, S, DEF, Scr, md, WARN  # noqa: E402
from r3 import Book, hsh, mix, text_of, slen  # noqa: E402
from r4 import PAL, K, T0, T0B, T1, T2, T3, T4, HAIR, ACC, ACCB, ACCD, OK, ERR, AST, STRONG, CODE, TH  # noqa: E402
from r4 import seg_clip, put_clip, meter, clock  # noqa: E402

ROOT = pathlib.Path(__file__).resolve().parent.parent
OUT = ROOT / 'variants'
ALLOWED = set(r3.ALLOWED) | {'∴'}
PROBLEMS = []

# The few colours this round adds live in the same palette.
for _k, _v in dict(agent_band='#1b1511', agent_rail='#4a3526', head_bg='#3a2214', badge_bg='#ff8f40',
                   badge_fg='#1a0e06').items():
    PAL.setdefault(_k, _v)

SPIN = '⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏'
SELBG = PAL['sel_bg']
DEEP = PAL['accent_deep']
RUNC, RUNB = K('agent'), K('agent', b=True)
RAIL = K('agent_rail')
LEAD = T4
HEADBG = PAL['head_bg']


def spin(t, ph=0):
    return SPIN[((t + ph) // 80) % 10]


def kcol(kind):
    return K(dict(read='look', search='look', edit='edit', write='create', run='run', task='agent', todo='plan',
                  ask='accent')[kind])


def sglyph(stt, t, n=0):
    if stt == 'run':
        return (spin(t, n * 37), RUNC)
    if stt == 'wait':
        return ('◆', ACCB)
    if stt == 'done':
        return ('✓', OK)
    return ('×', ERR)


SWORD = dict(run='running', wait='waiting', done='done', fail='failed')
SCOL = dict(run=RUNC, wait=ACCB, done=OK, fail=ERR)


def clear(s, r0, r1, c0, c1):
    for r in range(max(0, r0), min(H, r1)):
        for c in range(max(0, c0), min(W, c1)):
            s.c[r][c] = (' ', DEF)


def validate(scr):
    if len(scr.c) != H or any(len(row) != W for row in scr.c):
        PROBLEMS.append(f'{scr.name}: grid is not {W}x{H}')
    bad = {ch for row in scr.c for ch, _ in row if len(ch) != 1 or ch not in ALLOWED}
    if bad:
        PROBLEMS.append(f'{scr.name}: glyphs not allowed: {sorted(bad)!r}')


# ======================================================================
# Lines and views
# ======================================================================

class Ln:
    __slots__ = ('c', 'segs', 'right', 'bg', 'bg0', 'bg1', 'lead')

    def __init__(self, c, segs, right=None, bg=None, bg0=0, bg1=W, lead=False):
        self.c, self.segs, self.right, self.bg, self.bg0, self.bg1, self.lead = c, segs, right, bg, bg0, bg1, lead


def draw_ln(s, r, ln, x0, x1):
    if ln is None:
        return
    if ln.bg:
        s.tint(r, max(x0, ln.bg0), min(x1, ln.bg1), ln.bg)
    rx = x1 - 2
    rc = rx
    if ln.right:
        rc = rx - slen(ln.right)
        s.segs(r, rc, ln.right)
    room = (rc - 2 if ln.right else rx) - (x0 + ln.c)
    c = put_clip(s, r, x0 + ln.c, seg_clip(ln.segs, max(0, room)), x1)
    if ln.lead and ln.right and rc - 1 > c + 1:
        s.put(r, c + 1, '…' * (rc - 2 - c), LEAD)


def view(s, lines, top, bot, x0=0, x1=W, start=None):
    n = bot - top
    if n <= 0:
        return
    vis = lines[-n:] if start is None else lines[start:start + n]
    for i, ln in enumerate(vis):
        draw_ln(s, top + i, ln, x0, x1)


def user_lns(text, width=W):
    band = PAL['user_bg']
    ust = S(PAL['user_fg'], b=True, bg=band)
    mst = S(PAL['user_mark'], bg=band)
    return [Ln(1, [('▌', mst), (' ', ust)] + sg, bg=band, bg0=0, bg1=width) for sg in cb.wrap([(text, ust)], width - 10)]


def agent_lns(text, width=W, n=None):
    body = cb.reveal(cb.wrap(md(text, AST, STRONG, CODE), width - 6), n)
    return [Ln(1, [('•', ACCD), (' ', T1)] + sg) if i == 0 else Ln(3, sg) for i, sg in enumerate(body)]


def think_ln(secs, topic, running=False, t=0, t0=0):
    if running:
        return Ln(1, [(spin(t), TH), (' ', T1), ('thinking', T2), (' · ', T4), (f'{max(1, (t - t0) // 1000)}s', T3)])
    return Ln(1, [('▸', TH), (' ', T1), (f'thought for {secs}s about {topic}', T3)])


def res_segs(res):
    if res.startswith('ok:'):
        return [('✓', OK), (' ' + res[3:], T2)]
    if res.startswith('err:'):
        return [(res[4:], ERR)]
    if res.startswith('+') and ' −' in res:
        a, d = res.split(' ')
        return [(a, K('add_fg')), (' ', T1), (d, K('del_fg'))]
    return [(res, T2)]


def tool_ln(kind, verb, arg, right, state='done', t=0, t0=0, open_mark=True):
    """tools-3: ● Verb arg ……… result, flush right."""
    if state == 'run':
        return Ln(1, [(spin(t), kcol(kind)), (' ', T1), (verb, T0B), (' ', T1), (arg, T1)],
                  right=[(f'{max(0, t - t0) / 1000:.1f}s' if t - t0 < 10000 else f'{(t - t0) // 1000}s', T2),
                         ('   ', T1)])
    if state == 'fail':
        return Ln(1, [('×', ERR), (' ', T1), (verb, K('err', b=True)), (' ', T1), (arg, ERR)],
                  right=right + [('  ', T1), ('▸', T3)], lead=True)
    if state == 'ask':
        return Ln(1, [('◆', ACCB), (' ', T1), (verb, T0B), (' ', T1), (arg, T1)],
                  right=[('waiting for you', ACC), ('   ', T1)], lead=True)
    return Ln(1, [('●', kcol(kind)), (' ', T1), (verb, T0B), (' ', T1), (arg, T1)],
              right=right + [('  ', T1), ('▸' if open_mark else ' ', T3)], lead=True)


# ======================================================================
# The fifteen agents
# ======================================================================

OPT3 = 'No, and tell it what to do differently (esc)'
ASK_PSQL = dict(kind='approval', tool='Bash', title='Bash command',
                cmd='psql $DEV_DB -f migrations/0042_users_email.sql', desc='Apply the new migration to the dev database',
                q='Do you want to proceed?', opts=['Yes', "Yes, and don't ask again for psql this session", OPT3],
                short='psql $DEV_DB -f migrations/0042_users_email.sql', what='needs approval', res='ALTER TABLE')
ASK_RATE = dict(kind='question', title='Question', text='Rate-limit /login per IP or per account?',
                opts=[('per IP', 'simplest; stops floods from one host'),
                      ('per account', 'stops password guessing spread over many IPs'),
                      ('both', 'per IP for floods, per account for guessing')],
                short='per IP or per account?', what='asks')
ASK_STRIPE = dict(kind='approval', tool='Bash', title='Bash command', cmd='cargo test billing -- --ignored',
                  desc='Run the slow billing tests (they call the Stripe test API)', q='Do you want to proceed?',
                  opts=['Yes', "Yes, and don't ask again for cargo test this session", OPT3],
                  short='cargo test billing -- --ignored', what='needs approval', res='4 passed')

X50 = [f'run {k:>2}/50 · nested_arrays ... ok' for k in range(1, 51)]
X20 = [f'run {k:>2}/20 · nested_arrays ... ' + ('FAILED' if k == 13 else 'ok') for k in range(1, 21)]
HEAP = ['heaptrack: 1.2 GB after 2000 jobs', 'heaptrack: 3.9 GB after 5000 jobs', 'heaptrack: 7.4 GB after 8000 jobs',
        'heaptrack: 9.8 GB after 9600 jobs']
BENCH = ['search/term     p95  412 ms', 'search/prefix   p95  388 ms', 'search/fuzzy    p95  611 ms']


def A(kind, verb, arg, res, ms=None, live=None):
    return (kind, verb, arg, res, ms, live)


AG = [
    dict(name='audit auth module', age=212, pre=3, topic='where auth state lives', think_s=5,
         brief='Audit src/auth for security issues: sessions, token expiry, password hashing. Report findings by '
               'severity; do not change code.',
         acts=[A('search', 'Search', '"session|token" src/auth', '23 hits'),
               A('read', 'Read', 'src/auth/session.rs', '212 lines'), A('read', 'Read', 'src/auth/token.rs', '148 lines'),
               A('read', 'Read', 'src/auth/password.rs', '96 lines'), A('search', 'Search', '"unwrap()" src/auth', '7 hits'),
               A('run', 'Bash', 'cargo audit', '1 advisory'), A('read', 'Read', 'src/auth/middleware.rs', '131 lines'),
               A('search', 'Search', '"expires_at" src', '11 hits'), A('read', 'Read', 'tests/auth_flow.rs', '240 lines')],
         todos=['map the auth entry points', 'check session expiry', 'check password hashing', 'run cargo audit',
                'write up the findings'],
         result='3 findings: 1 high (refresh tokens never expire), 2 low', tok=9),
    dict(name='write users migration', age=164, pre=2, topic='the users schema', think_s=3,
         brief='Add email_verified_at and a unique index on lower(email) to users. Write the migration and test it '
               'on the dev database.',
         acts=[A('read', 'Read', 'db/schema.sql', '410 lines'), A('search', 'Search', '"users" migrations/', '14 hits'),
               A('write', 'Write', 'migrations/0042_users_email.sql', '+18 −0'),
               A('run', 'Bash', 'sqlx migrate info', '41 applied'),
               A('edit', 'Edit', 'src/db/users.rs', '+6 −1'), A('run', 'Bash', 'cargo test -p db', 'ok:38 passed', 20000)],
         ask_at=4, ask_todo=2,
         todos=['read the schema', 'write the migration', 'apply it to the dev db', 'update the model',
                'run the db tests'],
         result='migration 0042 applied on dev, 38 db tests pass', tok=6, ask=ASK_PSQL),
    dict(name='review PR #212', age=141, pre=2, topic='what PR #212 changes', think_s=4,
         brief='Review PR #212 (switch the HTTP client to reqwest 0.12). Check correctness and error handling; post a '
               'summary, do not approve.',
         acts=[A('run', 'Bash', 'gh pr view 212', '+412 −380'), A('run', 'Bash', 'gh pr diff 212', '794 lines'),
               A('read', 'Read', 'src/http/client.rs', '188 lines'), A('read', 'Read', 'src/http/retry.rs', '74 lines'),
               A('search', 'Search', '"timeout(" src/http', '6 hits'), A('run', 'Bash', 'cargo build', 'ok:built'),
               A('read', 'Read', 'tests/http.rs', '156 lines'), A('search', 'Search', '"error_for_status" src', '2 hits'),
               A('run', 'Bash', 'gh pr review 212 --comment', 'posted')],
         todos=['read the diff', 'check retries and timeouts', 'build it', 'post the review'],
         result='review posted: 2 blocking, 5 nits', tok=8),
    dict(name='fix flaky test in parser', age=96, pre=2, topic='why nested_arrays flakes', think_s=6,
         brief='parser::tests::nested_arrays fails about 1 run in 20 on CI. Find the cause, fix it, and run it 50 '
               'times to prove it.',
         acts=[A('run', 'Bash', 'cargo test -p parser nested_arrays x20', 'err:1 failed of 20', 4000, X20),
               A('read', 'Read', 'crates/parser/src/lexer.rs', '330 lines'),
               A('read', 'Read', 'crates/parser/tests/nested.rs', '88 lines', 4200),
               A('search', 'Search', '"HashMap" crates/parser/src', '4 hits', 3200),
               A('edit', 'Edit', 'crates/parser/src/lexer.rs', '+3 −2', 3000),
               A('run', 'Bash', 'cargo test -p parser nested_arrays x50', 'ok:50 passed', 15000, X50),
               A('edit', 'Edit', 'crates/parser/tests/nested.rs', '+14 −0', 3500),
               A('run', 'Bash', 'cargo test -p parser', 'ok:212 passed', 30000,
                 ['test lexer::nested ... ok', 'test lexer::strings ... ok', 'test parse::arrays ... ok',
                  'test parse::objects ... ok', 'test parse::unicode ... ok', 'test parse::depth ... ok'])],
         todos=['reproduce it', 'find the nondeterminism', 'fix it', 'run it 50 times', 'run the parser suite'],
         result='fixed: lexer iterated a HashMap; now a BTreeMap. 50/50 runs pass', tok=7),
    dict(name='bump tokio to 1.40', age=88, pre=3, topic='the tokio upgrade', think_s=2,
         brief='Bump tokio to 1.40 across the workspace, fix any breakage, and run the full test suite.',
         acts=[A('read', 'Read', 'Cargo.toml', '64 lines'), A('edit', 'Edit', 'Cargo.toml', '+1 −1'),
               A('run', 'Bash', 'cargo update -p tokio', '12 packages'), A('run', 'Bash', 'cargo build', 'ok:built in 48s'),
               A('run', 'Bash', 'cargo test', 'ok:312 passed')],
         todos=['bump the version', 'update the lockfile', 'build', 'run all tests'],
         result='tokio 1.40, all 312 tests pass', tok=4),
    dict(name='add rate limit to /login', age=77, pre=3, topic='how /login is wired', think_s=4,
         brief='Add rate limiting to POST /login. Pick a sensible scheme, add tests, keep it configurable.',
         acts=[A('read', 'Read', 'src/routes/login.rs', '92 lines'),
               A('search', 'Search', '"governor|ratelimit" Cargo.toml', '0 hits'),
               A('read', 'Read', 'src/app.rs', '140 lines'), A('read', 'Read', 'docs/security.md', '77 lines'),
               A('edit', 'Edit', 'Cargo.toml', '+1 −0'),
               A('write', 'Write', 'src/middleware/rate_limit.rs', '+64 −0'), A('edit', 'Edit', 'src/app.rs', '+4 −1'),
               A('run', 'Bash', 'cargo test login', 'ok:9 passed', 20000)],
         ask_at=4, ask_todo=1,
         todos=['read the login route', 'choose a limiter', 'add the middleware', 'test it'],
         result='per-IP and per-account limits, 9 tests', tok=5, ask=ASK_RATE),
    dict(name='profile slow search', age=133, pre=2, topic='where search spends time', think_s=5,
         brief='Search p95 is over 400 ms. Profile it, fix the hot spot, and show before/after numbers.',
         acts=[A('run', 'Bash', 'cargo bench search', 'p95 412 ms', 5000, BENCH),
               A('read', 'Read', 'src/search/query.rs', '260 lines'),
               A('run', 'Bash', 'cargo flamegraph --bench search', 'flamegraph.svg'),
               A('search', 'Search', '"to_lowercase" src/search', '9 hits'),
               A('edit', 'Edit', 'src/search/query.rs', '+12 −7'),
               A('run', 'Bash', 'cargo bench search', 'ok:p95 96 ms', 16000, BENCH)],
         todos=['measure', 'profile', 'fix the hot spot', 'measure again'],
         result='p95 412 ms → 96 ms (lowercase once, not per row)', tok=6),
    dict(name='update API docs', age=190, pre=4, topic='the routes', think_s=2,
         brief='Bring docs/api.md up to date with the routes in src/routes; every endpoint, with an example.',
         acts=[A('read', 'Read', 'openapi.yaml', '512 lines'), A('search', 'Search', '"#[get|post" src/routes', '14 hits'),
               A('read', 'Read', 'docs/api.md', '301 lines'), A('edit', 'Edit', 'docs/api.md', '+120 −44')],
         todos=['list the endpoints', 'diff against the docs', 'write the missing ones'],
         result='14 endpoints documented, 3 were missing', tok=5),
    dict(name='port config to toml', age=120, pre=2, topic='the config loader', think_s=3,
         brief='Move the config file from YAML to TOML. Keep reading the old YAML file for one release, with a '
               'warning.',
         acts=[A('read', 'Read', 'src/config.rs', '180 lines'), A('read', 'Read', 'config.example.yaml', '41 lines'),
               A('edit', 'Edit', 'Cargo.toml', '+1 −1'), A('edit', 'Edit', 'src/config.rs', '+40 −38'),
               A('write', 'Write', 'config.example.toml', '+32 −0'),
               A('run', 'Bash', 'cargo test config', 'ok:17 passed', 9000)],
         todos=['read the loader', 'switch the parser', 'keep a YAML fallback', 'test it'],
         result='config.toml loads; config.yaml still read, with a warning', tok=5),
    dict(name='dedupe error types', age=150, pre=3, topic='the error enums', think_s=4,
         brief='There are several near-identical error enums. Merge them into one AppError without changing '
               'behaviour.',
         acts=[A('search', 'Search', '"enum .*Error" src', '11 hits'), A('read', 'Read', 'src/error.rs', '84 lines'),
               A('edit', 'Edit', 'src/error.rs', '+48 −12'), A('edit', 'Edit', '7 files', '+31 −96'),
               A('run', 'Bash', 'cargo build', 'ok:built')],
         todos=['find the enums', 'design AppError', 'migrate callers', 'build'],
         result='merged 7 error types into AppError', tok=6),
    dict(name='add billing tests', age=103, pre=2, topic='proration edge cases', think_s=5,
         brief='Billing has no tests for proration. Add them, including month boundaries and leap years.',
         acts=[A('read', 'Read', 'src/billing/invoice.rs', '310 lines'),
               A('read', 'Read', 'src/billing/proration.rs', '120 lines'),
               A('write', 'Write', 'tests/billing_proration.rs', '+140 −0'),
               A('run', 'Bash', 'cargo test billing', 'err:1 failed, 22 passed'),
               A('edit', 'Edit', 'src/billing/proration.rs', '+2 −2'),
               A('run', 'Bash', 'cargo test billing', 'ok:23 passed', 30000,
                 ['test proration::month_end ... ok', 'test proration::leap_day ... ok',
                  'test proration::upgrade_mid_cycle ... ok', 'test proration::refund ... ok']),
               A('edit', 'Edit', 'tests/README.md', '+6 −0')],
         ask_at=6, ask_todo=3,
         todos=['read invoice + proration', 'write the tests', 'fix what they find', 'run them'],
         result='23 new tests; found and fixed a rounding bug', tok=7, ask=ASK_STRIPE),
    dict(name='fix clippy warnings', age=70, pre=3, topic='the clippy output', think_s=2,
         brief='Make cargo clippy -- -D warnings pass on the whole workspace.',
         acts=[A('run', 'Bash', 'cargo clippy', '41 warnings'), A('edit', 'Edit', '12 files', '+58 −71'),
               A('run', 'Bash', 'cargo clippy', '3 warnings'), A('edit', 'Edit', 'src/worker/pool.rs', '+4 −4'),
               A('run', 'Bash', 'cargo clippy -- -D warnings', 'ok:clean')],
         todos=['run clippy', 'fix the warnings', 'run it with -D warnings'],
         result='0 warnings left (41 fixed)', tok=4),
    dict(name='trace worker memory leak', age=181, pre=1, topic='the worker pool', think_s=6,
         brief='The job worker grows to several GB over a day. Find the leak with heaptrack and fix it.',
         acts=[A('read', 'Read', 'src/worker/pool.rs', '204 lines'),
               A('run', 'Bash', 'cargo build --release', 'ok:built'),
               A('run', 'Bash', 'heaptrack ./target/release/worker --jobs 10000', 'err:killed (OOM)', 60000, HEAP)],
         todos=['read the pool', 'reproduce the growth', 'find the leak', 'fix it'],
         err='worker OOM-killed at 9.8 GB before heaptrack finished', tok=8),
    dict(name='check dep licenses', age=230, pre=2, topic='the license policy', think_s=2,
         brief='Check every dependency license against deny.toml and list anything not MIT/Apache-2.0.',
         acts=[A('read', 'Read', 'deny.toml', '38 lines'), A('run', 'Bash', 'cargo deny check licenses', 'ok:212 ok')],
         todos=['read the policy', 'run cargo deny'],
         result='all 212 deps are MIT or Apache-2.0', tok=2),
    dict(name='remove dead feature flags', age=126, pre=2, topic='which flags are dead', think_s=3,
         brief='Find feature flags that are always on or always off in every environment and remove them.',
         acts=[A('search', 'Search', '"flag!(" src', '38 hits'), A('read', 'Read', 'src/flags.rs', '96 lines'),
               A('read', 'Read', 'deploy/flags.prod.toml', '44 lines'), A('edit', 'Edit', '6 files', '+12 −140'),
               A('run', 'Bash', 'cargo test', 'ok:312 passed', 9000)],
         todos=['list the flags', 'check every env', 'remove the dead ones', 'run tests'],
         result='9 dead flags removed (−140 lines)', tok=5),
]
N = len(AG)

# The default scene (scene time in ms): what changes, and when.
EV0 = [(-40000, 8, 'done'), (-75000, 14, 'done'), (4000, 12, 'done'), (6500, 2, 'wait'), (9500, 5, 'done'),
       (15000, 6, 'wait'), (17500, 13, 'fail'), (21000, 10, 'done'), (28000, 15, 'done'), (34000, 1, 'done')]


def mk_agents(ev=EV0):
    out = []
    for i, d in enumerate(AG):
        a = dict(d)
        a['n'] = i + 1
        a['ev'] = [(-10 ** 9, 'run')] + sorted([(t, s_) for t, n, s_ in ev if n == i + 1], key=lambda e: e[0])
        a['notes'] = []
        a['durs'] = [x[4] or (3600 + int(hsh(i + 1, j, 5) * 4200)) for j, x in enumerate(a['acts'])]
        out.append(a)
    return out


def push(a, T, stt):
    a['ev'].append((T, stt))
    a['ev'].sort(key=lambda e: e[0])


def ev_at(a, T):
    cur = a['ev'][0]
    for e in a['ev']:
        if e[0] <= T:
            cur = e
    return cur


def run_ms(a, T):
    tot, evs = 0, a['ev']
    for i, (t0, stt) in enumerate(evs):
        if stt != 'run':
            continue
        t1 = evs[i + 1][0] if i + 1 < len(evs) else 10 ** 12
        lo, hi = max(t0, 0), min(t1, T)
        if hi > lo:
            tot += hi - lo
    return tot


def snap(a, T):
    e = ev_at(a, T)
    stt = e[1]
    r = run_ms(a, T)
    i, acc = a['pre'], 0
    while i < len(a['acts']) - 1 and acc + a['durs'][i] <= r:
        acc += a['durs'][i]
        i += 1
    into = r - acc
    ask_at = a.get('ask_at')
    if ask_at is not None and a.get('ask'):
        done_ask = next((x for x in a['notes'] if x[1] == 'ask'), None)
        if done_ask is None:
            if i >= ask_at:
                i, into = ask_at - 1, r - sum(a['durs'][a['pre']:ask_at - 1])
        elif i < ask_at:
            i, into = ask_at, max(0, T - done_ask[4])
    n = len(a['acts'])
    if stt == 'done':
        nd, cur = n, None
    elif stt == 'fail':
        nd, cur = i, a['acts'][i]
    elif stt == 'wait':
        nd, cur = (ask_at if ask_at is not None else i), None
    else:
        nd, cur = i, a['acts'][i]
    tend = e[0] if stt in ('done', 'fail') else T
    el = a['age'] * 1000 + tend
    asks = sum(1 for x in a['notes'] if x[1] == 'ask')
    return dict(st=stt, since=e[0], nd=nd, cur=cur, into=into, el=el, tools=nd + asks + (1 if cur else 0),
                tok=int(el / 1000 * a['tok'] * 31))


def counts(ags, T):
    c = dict(run=0, wait=0, done=0, fail=0)
    for a in ags:
        c[snap(a, T)['st']] += 1
    return c


def tk(n):
    return f'{n / 1000:.1f}k' if n >= 1000 else str(n)


def activity(a, sn, T, rich=True):
    """What the agent is doing now, as segs."""
    stt = sn['st']
    if stt == 'run':
        k, verb, arg = sn['cur'][:3]
        return [(verb, T2), (' ', T1), (arg, T3)]
    if stt == 'wait':
        ask = a['ask']
        return [(ask['what'] + ': ', ACC), (ask['short'], T1 if rich else T2)]
    if stt == 'done':
        return [(a['result'], T2)]
    return [(a['err'], ERR)]


def ag_todos(a, sn):
    td = a['todos']
    n = len(td)
    if sn['st'] == 'done':
        return [(x, 'done') for x in td]
    k = min(n - 1, (sn['nd'] * n) // len(a['acts']))
    if sn['st'] == 'wait' and 'ask_todo' in a:
        k = a['ask_todo']
    cur = {'wait': 'wait', 'fail': 'fail'}.get(sn['st'], 'doing')
    return [(x, 'done' if j < k else (cur if j == k else 'todo')) for j, x in enumerate(td)]


# ---- an agent's own transcript ----

def brief_lns(a, width=W):
    band = PAL['agent_band']
    mst = S(PAL['agent'], bg=band)
    tst = S(PAL['assistant'], bg=band)
    out = [Ln(1, [('▌', mst), (' ', tst), ('task from h7', S(PAL['agent'], b=True, bg=band)),
                  (f'  ·  agent {a["n"]} of {N}', S(PAL['t3'], bg=band))], bg=band, bg0=0, bg1=width)]
    for sg in cb.wrap([(a['brief'], tst)], width - 10):
        out.append(Ln(1, [('▌', mst), (' ', tst)] + sg, bg=band, bg0=0, bg1=width))
    return out


def ask_done_ln(ask, label):
    if ask['kind'] == 'approval':
        return Ln(1, [('●', kcol('run')), (' ', T1), ('Bash', T0B), (' ', T1), (ask['cmd'], T1)],
                  right=res_segs(ask['res']) + [(' · ', T4), (label + ' by you', T3), ('   ', T1)], lead=True)
    return Ln(1, [('●', ACC), (' ', T1), ('Question', T0B), (' ', T1), (ask['text'], T1)],
              right=[(label, ACC), (' · you', T3), ('   ', T1)], lead=True)


def ag_transcript(a, T, width=W):
    sn = snap(a, T)
    L = brief_lns(a, width) + [None, think_ln(a['think_s'], a['topic'])]

    def notes_at(i):
        out = []
        for pos, kind, x, y, _ in a['notes']:
            if pos != i:
                continue
            if kind == 'ask':
                out.append(ask_done_ln(x, y))
            elif kind == 'you':
                out += [None] + user_lns(x, width) + [None]
            elif kind == 'say':
                out += agent_lns(x, width) + [None]
        return out

    for i in range(sn['nd'] + 1):
        L += notes_at(i)
        if i < sn['nd'] and i < len(a['acts']):
            kind, verb, arg, res = a['acts'][i][:4]
            L.append(tool_ln(kind, verb, arg, res_segs(res)))
    stt = sn['st']
    if stt == 'run':
        kind, verb, arg, res, ms, live = sn['cur']
        L.append(tool_ln(kind, verb, arg, [], 'run', T, T - sn['into']))
        if live:
            d = a['durs'][a['acts'].index(sn['cur'])]
            k = max(1, min(len(live), int(len(live) * sn['into'] / d) + 1))
            for j, txt in enumerate(live[max(0, k - 3):k]):
                L.append(Ln(3, [('│ ', T4), (txt, ERR if 'FAILED' in txt else T3)]))
        L += notes_at(sn['nd'] + 1)
    elif stt == 'wait':
        ask = a['ask']
        if ask['kind'] == 'approval':
            L.append(tool_ln('run', 'Bash', ask['cmd'], [], 'ask'))
        else:
            L.append(tool_ln('ask', 'Question', ask['text'], [], 'ask'))
    elif stt == 'fail':
        kind, verb, arg, res = sn['cur'][:4]
        L.append(tool_ln(kind, verb, arg, res_segs(res), 'fail'))
        L += [None] + [Ln(1, [('×', ERR), (' ', T1), ('failed: ', K('err', b=True)), (a['err'], ERR)])]
        L.append(Ln(3, [(f'stopped after {clock(sn["el"])} · {sn["tools"]} tools', T3)]))
    else:
        L += [None] + agent_lns('Done: ' + a['result'] + '.', width)
        L.append(Ln(3, [('✓', OK), (f' finished in {clock(sn["el"])} · {sn["tools"]} tools · {tk(sn["tok"])} tokens',
                                    T3)]))
    return L


# ======================================================================
# Main chat content
# ======================================================================

PROMPT = 'get the repo ready for the 2.0 release: audit, fixes, tests, docs. split it up so it goes fast'
TITLE = 'get the repo ready for 2.0'
SPAWN = ("That's **15 independent pieces**, so they run as background agents. I'll check in as they report; "
         "keep chatting meanwhile.")


def pre_main():
    return [dict(k='user', text=PROMPT), dict(k='blank'), dict(k='think', secs=7, topic='splitting the release work'),
            dict(k='tool', kind='todo', verb='Todos', arg='14 items', right=[('plan written', T2)]),
            dict(k='tool', kind='task', verb='Task', arg='15 background agents', right=[('started', T2)]),
            dict(k='blank'), dict(k='agent', text=SPAWN), dict(k='blank')]


def main_lines(st, t, width=W):
    out = []
    for b in st['blocks']:
        k = b['k']
        if k == 'blank':
            out.append(None)
        elif k == 'user':
            out += user_lns(b['text'], width)
        elif k == 'agent':
            out += agent_lns(b['text'], width, b.get('n'))
        elif k == 'think':
            out.append(think_ln(b['secs'], b['topic'], b.get('run', False), t, b.get('t0', 0)))
        elif k == 'tool':
            out.append(tool_ln(b['kind'], b['verb'], b['arg'], b['right'], b.get('state', 'done'), t, b.get('t0', 0)))
        elif k == 'fn':
            out += b['fn'](st, t)
    return out


# ======================================================================
# Chrome: top line, composer (status-2 fade), work row and status line (status-1)
# ======================================================================

def top_line(s, st):
    s.put(0, 1, 'h7', ACCB)
    s.put(0, 3, '.dev', ACCD)
    s.put(0, 9, st['title'], T2)
    s.rsegs(0, W - 2, [('main', T2), (' ·', T4), (' ' + st['git'], T3)])


def cursor_on(st, t):
    return t < st.get('solid_until', 0) or (t // 530) % 2 == 0


def bead(s, r, t, c0, c1, speed, peak, base_hex):
    span = c1 - c0
    pos = c0 + (t // speed) % (span + 30) - 15
    for c in range(c0, c1):
        d = abs(c - pos)
        if d < 12:
            s.put(r, c, '─', S(mix(base_hex, PAL['accent'], peak * (1 - d / 12) ** 1.6)))


def composer(s, st, t, bot, bd=T4, prompt=('❯', ACC), placeholder=None, label=None, locked=False):
    """The input box (bottom border on row `bot`), with status-2's ember light along its top edge while busy."""
    rows = cb.wrap([(st['input'], T0)], W - 7) if st['input'] else [[]]
    top = bot - len(rows) - 1
    s.put(top, 0, '┌' + '─' * (W - 2) + '┐', bd)
    s.put(bot, 0, '└' + '─' * (W - 2) + '┘', bd)
    base_hex = bd.fg
    if st.get('work'):
        bead(s, top, t, 1, W - 1, 40, 1.0, base_hex)
    elif st.get('ags') and st.get('bg_bead', True) and counts(st['ags'], t + st['shift'])['run']:
        bead(s, top, t, 1, W - 1, 85, 0.42, base_hex)
    if label:
        s.segs(top, 2, [(' ', bd)] + label + [(' ', bd)])
    for i, sg in enumerate(rows):
        r = top + 1 + i
        s.put(r, 0, '│', bd)
        s.put(r, W - 1, '│', bd)
        if i == 0:
            s.put(r, 2, prompt[0], T4 if locked else prompt[1])
        c = s.segs(r, 4, sg)
        if i == len(rows) - 1:
            if not st['input'] and placeholder:
                s.segs(r, 4, placeholder)
                if not locked and cursor_on(st, t):
                    s.put(r, 4, placeholder[0][0][0], S(placeholder[0][1].fg, bg=PAL['cursor']))
            elif not locked and cursor_on(st, t):
                s.put(r, c, '█', K('cursor'))
    return top


def work_row(s, st, t, r):
    """status-1: spinner that flickers ember to gold, verb, (time · tokens · esc to interrupt)."""
    w = st.get('work')
    if not w:
        return False
    el = t - st['turn_t0']
    col = mix(PAL['accent'], '#ffd08a', 0.5 + 0.5 * ((t // 120) % 6 in (0, 1)))
    s.segs(r, 1, [(spin(t), S(col)), (' ', T1), (w + '…', S(PAL['accent'])), ('  (', T3), (clock(el), T2),
                  (' · ', T4), ('↓ ' + tk(st.get('tok', 0) + el // 9) + ' tokens', T2), (' · ', T4), ('esc', T2),
                  (' to interrupt', T3), (')', T3)])
    return True


def plan_count(st, T):
    items = plan_state(st['ags'], T)
    return sum(1 for _, s_, _ in items if s_ == 'done'), len(items)


def status_line(s, st, t, left=None):
    """status-1: mode on the left; model · context · cost · tasks │ agents on the right."""
    T = t + st['shift']
    r = H - 1
    left = left if left is not None else [(st['mode'], ACCB)]
    lc = s.segs(r, 2, left)
    n, tot = plan_count(st, T)
    hot = st.get('todo_hot') and t - st['todo_hot'] < 1300
    tasks = [(f'{n}/{tot}', ACCB if hot else T1), (' tasks', T2)]
    if st.get('todo_key'):
        tasks += [('  ', T1), ('ctrl+t', ACCB if st.get('kflash') == 'ctrl+t' else T3)]
    aseg = st['aseg'](st, t) if st.get('aseg') else []
    tail = ([('   │   ', T4)] + aseg) if aseg else []
    for parts in ([[('opus 5.5', T2)], meter(st['ctx'], 6) + [(f" {st['ctx']}%", T2)], [(f"${st['cost']:.2f}", T2)],
                   tasks],
                  [[('opus 5.5', T2)], [(f"${st['cost']:.2f}", T2)], tasks],
                  [tasks]):
        sg = []
        for i, p in enumerate(parts):
            sg += ([(' · ', T4)] if i else []) + p
        sg += tail
        if slen(sg) <= W - 4 - lc:
            break
    s.rsegs(r, W - 2, sg)


def aseg_count(st, t, hint=True, badge=False):
    """● 15 agents · 9 running · 2 waiting · 4 done · 1 failed  ctrl+b; a number flashes when it changes."""
    T = t + st['shift']
    c, c0 = counts(st['ags'], T), counts(st['ags'], T - 1300)
    sg = [(spin(t) if c['run'] else '●', RUNC), (' ', T1), (f'{N} agents', T1)]
    for k in ('run', 'wait', 'done', 'fail'):
        if not c[k] or (badge and k == 'wait'):
            continue
        hot = c[k] != c0[k]
        col = SCOL[k]
        num = S(mix(col.fg, '#ffffff', 0.45), b=True) if hot else S(col.fg, b=k == 'wait')
        sg += [(' · ', T4), (str(c[k]), num), (' ' + SWORD[k], ACC if k == 'wait' else T2)]
    if badge and c['wait']:
        hot = c['wait'] != c0['wait'] and (t // 250) % 2 == 0
        bst = S(PAL['badge_fg'], b=True, bg=PAL['badge_bg'] if not hot else '#ffc48a')
        sg += [('  ', T1), (f' {c["wait"]} waiting ', bst)]
    if hint:
        sg += [('  ', T1), ('ctrl+b', ACCB if st.get('kflash') == 'ctrl+b' else T3)]
    return sg


# ======================================================================
# Boxes that replace the input: approval-1 and question-1 in the same style
# ======================================================================

def draw_box(s, st, t, box, bot=H - 2):
    """A rounded ember box in the input's place. box: dict(a, ask, sel, chosen, tag)."""
    a, ask = box['a'], box['ask']
    rows = []
    if ask['kind'] == 'approval':
        rows += [([], None), ([('  ' + ask['cmd'], T0B)], None), ([('  ' + ask['desc'], T3)], None), ([], None),
                 ([(ask['q'], T1)], None)]
        for i, o in enumerate(ask['opts']):
            sel = i == box['sel']
            rows.append(([('❯' if sel else ' ', ACCB), (' ', T1), (f'{i + 1}. ', ACC if sel else T3),
                          (o, ACCB if sel else T1)], 'fl' if sel and box.get('chosen') is not None else None))
        hint = [('1-3', T2), (' or ', T3), ('↑↓', T2), (' enter', T3)]
    else:
        rows += [([], None), ([(ask['text'], T0B)], None), ([], None)]
        opts = ask['opts'] + [('Other', 'type your own answer')]
        lw = max(len(x[0]) for x in opts) + 3
        for i, (lab, desc) in enumerate(opts):
            sel = i == box['sel']
            rows.append(([('❯' if sel else ' ', ACCB), (' ', T1), (f'{i + 1}. ', ACC if sel else T3),
                          (lab.ljust(lw), ACCB if sel else T1), (desc, T3)],
                         'fl' if sel and box.get('chosen') is not None else None))
        hint = [('1-4', T2), (' or ', T3), ('↑↓', T2), (' enter · ', T3), ('esc', T2), (' cancel', T3)]
    for extra in box.get('extra', []):
        rows.append((extra, None))
    top = bot - len(rows) - 1
    bd = ACCD
    s.put(top, 0, '╭' + '─' * (W - 2) + '╮', bd)
    lab = [(' ', bd), (ask['title'], ACCB), (' ', bd)]
    if box.get('tag'):
        lab = [(' ', bd)] + box['tag'] + [(' · ', T4)] + lab[1:]
    s.segs(top, 2, lab)
    s.rsegs(top, W - 3, [(' ', bd), ('from ', T3), (f'agent {a["n"]}', RUNB), (' · ', T4), (a['name'], RUNC),
                         (' ', bd)])
    s.put(bot, 0, '╰' + '─' * (W - 2) + '╯', bd)
    s.rsegs(bot, W - 3, [(' ', bd)] + hint + [(' ', bd)])
    if box.get('left_hint'):
        s.segs(bot, 2, [(' ', bd)] + box['left_hint'] + [(' ', bd)])
    for i, (sg, fl) in enumerate(rows):
        r = top + 1 + i
        s.put(r, 0, '│', bd)
        s.put(r, W - 1, '│', bd)
        if fl:
            s.tint(r, 2, 2 + slen(sg) + 1, DEEP)
        s.segs(r, 2, sg)
    return top


# ======================================================================
# The agents list: rows, filters, sorting
# ======================================================================

FILTERS = [('all', None), ('running', 'run'), ('waiting', 'wait'), ('done', 'done'), ('failed', 'fail')]
SORTS = ['#', 'state', 'time']
RANK = dict(wait=0, fail=1, run=2, done=3)


def ordered(ags, T, filt=0, sort='#'):
    rows = [(a, snap(a, T)) for a in ags]
    want = FILTERS[filt][1]
    if want:
        rows = [x for x in rows if x[1]['st'] == want]
    if sort == 'state':
        rows.sort(key=lambda x: (RANK[x[1]['st']], x[0]['n']))
    elif sort == 'time':
        rows.sort(key=lambda x: -x[1]['el'])
    elif sort == 'tokens':
        rows.sort(key=lambda x: -x[1]['tok'])
    return rows


def filter_tabs(ags, T, filt, short=False):
    c = counts(ags, T)
    sg = []
    for i, (name, k) in enumerate(FILTERS):
        n = N if k is None else c[k]
        nm = name[:4] if short and name != 'all' else name
        on = i == filt
        sg += [('  ' if i else '', T1), (nm, S(PAL['accent'], b=True, u=True) if on else T2),
               (f' {n}', ACCB if on else (ACC if k == 'wait' and n else T3))]
    return sg


def sel_index(rows, sel_n):
    return next((i for i, (a, _) in enumerate(rows) if a['n'] == sel_n), 0)


def scroll(top, sel, k, n):
    if sel < top:
        top = sel
    if sel >= top + k:
        top = sel - k + 1
    return max(0, min(top, max(0, n - k)))


def draw_popup(s, st, t, rb):
    """apanel-1: a boxed list above the input, filter tabs on the top edge, scrolling."""
    P = st['popup']
    T = t + st['shift']
    rows = ordered(st['ags'], T, P['filt'], P['sort'])
    k = min(P.get('k', 8), max(1, len(rows)))
    si = sel_index(rows, P['sel'])
    if rows:
        P['sel'] = rows[si][0]['n']
    P['top'] = scroll(P.get('top', 0), si, k, len(rows))
    rb -= 1
    top = rb - k - 1
    c0, c1 = 0, W - 1
    clear(s, top, rb + 1, c0, c1 + 1)
    bd = ACCD
    s.put(top, c0, '┌' + '─' * (c1 - c0 - 1) + '┐', bd)
    c = s.segs(top, c0 + 2, [(' ', bd), ('agents', ACCB), ('   ', bd)])
    c = s.segs(top, c, filter_tabs(st['ags'], T, P['filt']) + [(' ', bd)])
    s.rsegs(top, c1 - 2, [(' ', bd), ('sort ', T3), (P['sort'], ACCB if t - P.get('sort_t', -9999) < 1200 else T1),
                          (' ↓', T3), (' ', bd)])
    s.put(rb, c0, '└' + '─' * (c1 - c0 - 1) + '┘', bd)
    more = []
    if P['top'] > 0:
        more += [(f'↑ {P["top"]} more', T3)]
    dn = len(rows) - P['top'] - k
    if dn > 0:
        more += [('  ' if more else '', T3), (f'↓ {dn} more', T3)]
    if more:
        s.segs(rb, c0 + 2, [(' ', bd)] + more + [(' ', bd)])
    s.rsegs(rb, c1 - 2, [(' ', bd), ('↑↓', T2), (' move · ', T3), ('tab', T2), (' filter · ', T3), ('s', T2),
                         (' sort · ', T3), ('enter', T2), (' ' + P.get('enter', 'open'), T3), (' · ', T3),
                         ('esc', T2), (' close', T3), (' ', bd)])
    for i in range(k):
        r = top + 1 + i
        s.put(r, c0, '│', bd)
        s.put(r, c1, '│', bd)
        if not rows:
            s.segs(r, c0 + 4, [('no agents ' + FILTERS[P['filt']][0] + ' right now', T3)])
            continue
        a, sn = rows[P['top'] + i]
        sel = a['n'] == P['sel']
        if sel:
            s.tint(r, c0 + 1, c1, SELBG)
            s.put(r, c0 + 1, '▌', ACC)
        s.segs(r, c0 + 3, [sglyph(sn['st'], t, a['n']), (' ', T1), (str(a['n']).rjust(2), T3), ('  ', T1),
                           (a['name'], T0B if sel else T1)])
        right = [(f'{sn["tools"]:>2} tools', T3), ('   ', T1), (clock(sn['el']).rjust(5), T2 if sn['st'] in ('run', 'wait')
                                                                                      else T3)]
        rc = s.rsegs(r, c1 - 2, right)
        put_clip(s, r, c0 + 37, seg_clip(activity(a, sn, T), rc - 3 - (c0 + 37)), rc - 1)
    return top


def popup_keys(tl, P, keys):
    """Drive the popup: list of key labels."""
    st = tl.st
    for kname in keys:
        T = tl.now()
        rows = ordered(st['ags'], T, P['filt'], P['sort'])
        si = sel_index(rows, P['sel'])
        tl.key(kname)
        if kname == '↓' and rows:
            P['sel'] = rows[min(len(rows) - 1, si + 1)][0]['n']
        elif kname == '↑' and rows:
            P['sel'] = rows[max(0, si - 1)][0]['n']
        elif kname == 'tab':
            P['filt'] = (P['filt'] + 1) % len(FILTERS)
            P['top'] = 0
            rows = ordered(st['ags'], T, P['filt'], P['sort'])
            if rows:
                P['sel'] = rows[0][0]['n']
        elif kname == 's':
            P['sort'] = SORTS[(SORTS.index(P['sort']) + 1) % len(SORTS)] if P['sort'] in SORTS else '#'
            P['sort_t'] = tl.t
            P['top'] = 0
            rows = ordered(st['ags'], T, P['filt'], P['sort'])
            if rows:
                P['sel'] = rows[0][0]['n']
        tl.hold(P.get('pace', 380))


# ======================================================================
# Frame: the main chat and its parts
# ======================================================================

def frame(s, st, t):
    v = st['view']
    if v == 'dash':
        return draw_dash(s, st, t)
    if v == 'agent':
        return draw_agent_view(s, st, t)
    top_line(s, st)
    status_line(s, st, t)
    if st.get('box'):
        rb = draw_box(s, st, t, st['box'])
    else:
        rb = composer(s, st, t, H - 2)
    if st.get('above'):
        rb = st['above'](s, st, t, rb)
    if work_row(s, st, t, rb - 1):
        rb -= 1
    x1 = W
    if st.get('side'):
        x1 = draw_side(s, st, t, rb)
    if st.get('split') is not None:
        mid = draw_split(s, st, t, rb)
        view(s, main_lines(st, t, x1), 2, mid, 0, x1)
    else:
        view(s, main_lines(st, t, x1), 2, rb, 0, x1)
    if st.get('menu'):
        cb.draw_menu2(s, st['menu'], rb)
    if st.get('popup'):
        draw_popup(s, st, t, rb)
    if st.get('todo'):
        st['todo_draw'](s, st, t, rb)


# ======================================================================
# Timeline
# ======================================================================

class TL:
    def __init__(self, page, st):
        self.p, self.st = page, st
        self.t = 0
        self.frames, self.keys, self.caps = [], [], []

    def now(self):
        return self.t + self.st['shift']

    def snap(self, d):
        scr = Scr(f"{self.p['id']} t={self.t}")
        frame(scr, self.st, self.t)
        validate(scr)
        if self.frames and self.frames[-1][0] == scr.c:
            self.frames[-1][1] += d
        else:
            self.frames.append([scr.c, d])
        self.t += d
        if self.st.get('kflash') and self.t - self.st.get('kflash_t', 0) > 700:
            self.st['kflash'] = None

    def hold(self, ms, step=100):
        while ms > 0:
            d = min(step, ms)
            self.snap(d)
            ms -= d

    def until(self, T):
        while self.now() < T:
            self.snap(100)

    def key(self, label):
        self.keys.append([self.t, label])
        self.st['kflash'] = label
        self.st['kflash_t'] = self.t

    def cap(self, text):
        self.caps.append([self.t, text])

    def type(self, text, seed=1, target=None, field='input'):
        tgt = self.st if target is None else target
        for i, ch in enumerate(text):
            tgt[field] += ch
            d = 45 + int(hsh(seed, i) * 55) + (50 if ch == ' ' else 0)
            self.st['solid_until'] = self.t + d + 500
            self.snap(d)

    def submit(self):
        st = self.st
        self.key('enter')
        st['blocks'] += [dict(k='user', text=st['input']), dict(k='blank')]
        st['input'] = ''
        st['turn_t0'] = self.t
        st['tok'] = 0

    def think(self, ms, topic):
        b = dict(k='think', run=True, t0=self.t, secs=max(1, round(ms / 1000)), topic=topic)
        self.st['blocks'].append(b)
        self.st['work'] = 'Thinking'
        self.hold(ms)
        b['run'] = False

    def stream(self, text, seed=3):
        b = dict(k='agent', text=text, n=0)
        self.st['blocks'].append(b)
        self.st['work'] = 'Writing'
        plain = ''.join(x for x, _ in md(text, T1, T1, T1))
        stops = [i for i in range(1, len(plain)) if plain[i - 1] == ' '] + [len(plain)]
        i = 0
        while i < len(stops):
            i += 1 + int(hsh(seed, i) * 2.4)
            b['n'] = stops[min(i, len(stops)) - 1]
            self.snap(50 + int(hsh(seed, i, 7) * 45))
        b['n'] = None
        self.st['blocks'].append(dict(k='blank'))
        self.st['work'] = None

    def ask_main(self, text, think_ms, topic, answer, seed=4):
        self.type(text, seed)
        self.hold(250)
        self.submit()
        self.think(think_ms, topic)
        self.stream(answer, seed + 3)


def answer(tl, a, label):
    T = tl.now()
    sn = snap(a, T)
    a['notes'].append((a.get('ask_at', sn['nd']), 'ask', a['ask'], label, T))
    push(a, T, 'run')


def state(**kw):
    st = dict(view='chat', title=TITLE, git='3 changed', mode='default', input='', solid_until=0, blocks=pre_main(),
              work=None, turn_t0=0, tok=0, ctx=21, cost=1.84, shift=0, ags=mk_agents(), aseg=aseg_count, box=None,
              popup=None, menu=None, todo=None, side=None, split=None, above=None, cur=3, kflash=None)
    st.update(kw)
    return st


# ======================================================================
# 1. Default view
# ======================================================================

HOWMANY = 'how are the agents doing?'


def howmany_answer(st, T):
    c = counts(st['ags'], T)
    return (f"**{c['run']}** still running, **{c['wait']}** waiting for you and **{c['done']}** done. "
            f"Agent 13 (worker memory leak) failed: the worker was OOM-killed before heaptrack finished. "
            "ctrl+b lists them.")


def default_script(tl, notices=False):
    st = tl.st
    tl.cap('No key pressed: 15 agents work in the background and the chat stays quiet')
    tl.until(3800)
    tl.cap('An agent finishes: the done count ticks up and flashes')
    tl.until(6300)
    tl.cap('One needs your approval: "1 waiting" appears in orange' +
           ('; a line in the chat says who and what' if notices else ''))
    tl.until(9300)
    tl.cap('Another finishes')
    tl.until(14800)
    tl.cap('A second one asks a question: 2 waiting' + ('; a second chat line' if notices else ''))
    tl.until(17300)
    tl.cap('A failure adds "1 failed" in red' + ('; failures get a chat line too' if notices else ''))
    tl.until(19500)
    tl.cap('You can keep chatting with the main agent meanwhile')
    tl.type(HOWMANY, 5)
    tl.hold(250)
    tl.submit()
    tl.think(1400, 'agent progress')
    tl.stream(howmany_answer(st, tl.now()), 8)
    tl.cap('Done agents never post in the chat; their results come back through the main agent')
    tl.until(36000)
    tl.hold(1500)


def notice_lns(st, t):
    """agents-2: one chat line per agent that waits or failed, in the order it happened."""
    T = t + st['shift']
    out = []
    for when, a in sorted(((ev_at(a, T)[0], a) for a in st['ags']), key=lambda x: x[0]):
        sn = snap(a, T)
        if sn['st'] not in ('wait', 'fail'):
            continue
        if sn['st'] == 'wait':
            ask = a['ask']
            segs = [('◆', ACCB), (' ', T1), (f'agent {a["n"]}', RUNB), (' · ', T4), (a['name'], T1), ('   ', T1),
                    (ask['what'] + ': ', ACC), (ask['short'], T2)]
            right = [('waiting ', T3), (clock(T - sn['since']), ACC), ('   ', T1), ('ctrl+b', T3), ('  ', T1)]
        else:
            segs = [('×', ERR), (' ', T1), (f'agent {a["n"]}', RUNB), (' · ', T4), (a['name'], T1), ('   ', T1),
                    ('failed: ', K('err', b=True)), (a['err'], ERR)]
            right = [(clock(sn['el']), T3), ('   ', T1), ('▸', T3)]
        out.append(Ln(1, segs, right=right, lead=True))
    return out


def agents1(tl):
    default_script(tl)


def agents2(tl):
    st = tl.st
    # the notice lines live in the transcript, in place, as they arrive
    holder = dict(k='fn', fn=notice_block)
    st['blocks'].append(holder)
    default_script(tl, notices=True)


def notice_block(st, t):
    ls = notice_lns(st, t)
    return ls + [None] if ls else []


def strip_above(s, st, t, rb):
    """agents-3: one glyph per agent above the input; the selected one shows its name."""
    T = t + st['shift']
    r = rb - 1
    sel = strip_sel(st, t)
    s.segs(r, 1, [('agents', T3)])
    c0 = 9
    for a in st['ags']:
        sn = snap(a, T)
        c = c0 + (a['n'] - 1) * 2
        g, sty = sglyph(sn['st'], t, a['n'])
        if sn['st'] == 'wait' and (t // 450) % 2:
            sty = ACCD
        fresh = T - sn['since'] < 1200 and sn['since'] > 0
        if fresh and sn['st'] != 'run':
            sty = S(mix(sty.fg, '#ffffff', 0.4), b=True)
        if a['n'] == sel:
            s.put(r, c - 1, ' ' + g + ' ', S(sty.fg, b=True, bg=SELBG))
        else:
            s.put(r, c, g, sty)
    a = st['ags'][sel - 1]
    sn = snap(a, T)
    c = c0 + N * 2 + 2
    info = [(f'{a["n"]} ', T3), (a['name'], T0B), ('  ', T1)] + activity(a, sn, T)
    c_end = W - 2
    right = [('ctrl+b', ACCB if st.get('kflash') == 'ctrl+b' else T3), (' list', T3)]
    rc = s.rsegs(r, c_end, right)
    clock_seg = [('  ', T1), (clock(T - sn['since']) if sn['st'] == 'wait' else clock(sn['el']),
                              ACC if sn['st'] == 'wait' else T3)]
    put_clip(s, r, c, seg_clip(info + clock_seg, rc - 3 - c), rc - 2)
    return r


def strip_sel(st, t):
    """Follow the latest change for 4 s; otherwise rest on a waiting agent, or slowly cycle the running ones."""
    T = t + st['shift']
    best = None
    for a in st['ags']:
        e = ev_at(a, T)
        if 0 < e[0] <= T and T - e[0] < 4000 and (best is None or e[0] > best[0]):
            best = (e[0], a['n'])
    if best:
        return best[1]
    waits = [a['n'] for a in st['ags'] if snap(a, T)['st'] == 'wait']
    if waits:
        return waits[(t // 3000) % len(waits)]
    runs = [a['n'] for a in st['ags'] if snap(a, T)['st'] == 'run']
    return runs[(t // 2500) % len(runs)] if runs else 1


def agents3(tl):
    st = tl.st
    st['above'] = strip_above
    st['aseg'] = lambda st_, t: aseg_count(st_, t, hint=False)
    tl.cap('A live strip above the input: one glyph per agent, the selected one shows its name and step')
    tl.until(1800)
    tl.cap('With nothing new it slowly cycles through the running agents')
    tl.until(3950)
    tl.cap('An agent finishes: its glyph turns into a green ✓ and the strip jumps to it')
    tl.until(6400)
    tl.cap('One needs approval: an orange ◆ blinks and the strip shows what it wants')
    tl.until(9400)
    tl.cap('Another finishes, then the strip goes back to the waiting one')
    tl.until(14900)
    tl.cap('A second one asks a question: two ◆ now; the strip alternates between them')
    tl.until(17400)
    tl.cap('A failure shows as a red ×')
    tl.until(19500)
    tl.cap('You keep chatting; the strip stays put above the input')
    tl.type(HOWMANY, 5)
    tl.hold(250)
    tl.submit()
    tl.think(1400, 'agent progress')
    tl.stream(howmany_answer(st, tl.now()), 8)
    tl.cap('Colours: running ember spinner · waiting orange ◆ · done green ✓ · failed red ×')
    tl.until(36000)
    tl.hold(1500)


# ======================================================================
# 2. The agents panel
# ======================================================================

def apanel1(tl):
    st = tl.st
    st['shift'] = 16000
    tl.cap('Mid-run: 15 agents in mixed states, only the count in the status line')
    tl.hold(1600)
    tl.cap('/agents (or ctrl+b) opens the list; the / menu finds it like any command')
    tl.key('/')
    st['input'] = '/'
    st['menu'] = dict(q='', sel=0)
    tl.hold(500)
    for q in ('a', 'ag'):
        st['input'] = '/' + q
        st['menu'] = dict(q=q, sel=0)
        st['solid_until'] = tl.t + 600
        tl.hold(220)
    tl.hold(700)
    tl.key('enter')
    st['menu'] = None
    st['input'] = ''
    P = dict(filt=0, sort='#', sel=1, top=0)
    st['popup'] = P
    tl.cap('A list above the input: state, name, current step, tools and time; it keeps updating')
    tl.hold(2200)
    tl.cap('↓ moves; past the eighth row the list scrolls (↑ more / ↓ more on the edges)')
    popup_keys(tl, P, ['↓'] * 10)
    tl.hold(1200)
    tl.cap('tab filters by state: running…')
    popup_keys(tl, P, ['tab'])
    tl.hold(1300)
    tl.cap('…waiting: the two agents that need you')
    popup_keys(tl, P, ['tab'])
    tl.hold(2600)
    tl.cap('tab on through done and failed, back to all')
    P['pace'] = 700
    popup_keys(tl, P, ['tab', 'tab', 'tab'])
    P['pace'] = 380
    tl.hold(600)
    tl.cap('s sorts: by state puts waiting and failed on top')
    popup_keys(tl, P, ['s'])
    tl.hold(2600)
    tl.cap('s again: by time, longest-running first')
    popup_keys(tl, P, ['s'])
    tl.hold(2400)
    tl.cap('esc closes; the chat underneath never moved')
    tl.key('esc')
    st['popup'] = None
    tl.hold(2200)


SIDE_W = 46


def draw_side(s, st, t, rb):
    """apanel-2: a live side panel; it stays open while you chat. Focus is shown by its ember edge."""
    P = st['side']
    T = t + st['shift']
    x = W - SIDE_W
    foc = P.get('focus')
    edge = ACCD if foc else HAIR
    clear(s, 2, rb, x, W)
    for r in range(2, rb):
        s.put(r, x, '│', edge)
    cx = x + 2
    s.segs(2, cx, [('Agents', T0B if foc else T1)])
    s.rsegs(2, W - 2, [('sort ', T3), (P['sort'], ACCB if t - P.get('sort_t', -9999) < 1200 else T2)])
    s.segs(3, cx, filter_tabs(st['ags'], T, P['filt'], short=True))
    s.hl(4, cx, W - 1, '─', HAIR)
    rows = ordered(st['ags'], T, P['filt'], P['sort'])
    if rows and not any(a['n'] == P['sel'] for a, _ in rows):
        P['sel'] = rows[0][0]['n']
    r = 5
    for a, sn in rows:
        if r >= rb - 2:
            break
        sel = foc and a['n'] == P['sel']
        if sel:
            s.tint(r, x + 1, W, SELBG)
            s.put(r, x + 1, '▌', ACC)
        s.segs(r, cx + 1, [sglyph(sn['st'], t, a['n']), (' ', T1), (str(a['n']).rjust(2), T3), (' ', T1)])
        tm = clock(sn['el'])
        rc = s.rsegs(r, W - 2, [(tm, ACC if sn['st'] == 'wait' else (T2 if sn['st'] == 'run' else T3))])
        put_clip(s, r, cx + 6, seg_clip([(a['name'], T0B if sel else (T1 if sn['st'] != 'done' else T2))],
                                        rc - 2 - (cx + 6)), rc - 1)
        r += 1
        if sel or (sn['st'] == 'wait' and not foc):
            put_clip(s, r, cx + 6, seg_clip(activity(a, sn, T, False), W - 3 - (cx + 6)), W - 2)
            if sel:
                s.tint(r, x + 1, W, SELBG)
            r += 1
    if not rows:
        s.segs(6, cx + 1, [('nothing ' + FILTERS[P['filt']][0], T3)])
    if foc and rb - 2 - (r + 2) >= 5:
        a = st['ags'][P['sel'] - 1]
        s.hl(r + 1, cx, W - 1, '─', HAIR)
        s.segs(r + 1, cx + 1, [(' ', T1), (f'agent {a["n"]}', RUNB), (' live ', T3)])
        view(s, ag_transcript(a, T, SIDE_W - 2), r + 2, rb - 2, x + 1, W)
    hint = ([('↑↓', T2), (' tab', T2), (' s', T2), (' enter', T2), ('  ·  ', T4), ('esc', T2), (' chat', T3)] if foc
            else [('ctrl+b', ACCB if st.get('kflash') == 'ctrl+b' else T2), (' focus the panel', T3)])
    s.segs(rb - 1, cx, hint)
    return x


def side_keys(tl, P, keys, pace=400):
    st = tl.st
    for kname in keys:
        T = tl.now()
        rows = ordered(st['ags'], T, P['filt'], P['sort'])
        si = sel_index(rows, P['sel'])
        tl.key(kname)
        if kname == '↓' and rows:
            P['sel'] = rows[min(len(rows) - 1, si + 1)][0]['n']
        elif kname == '↑' and rows:
            P['sel'] = rows[max(0, si - 1)][0]['n']
        elif kname == 'tab':
            P['filt'] = (P['filt'] + 1) % len(FILTERS)
            rows = ordered(st['ags'], T, P['filt'], P['sort'])
            if rows:
                P['sel'] = rows[0][0]['n']
        elif kname == 's':
            P['sort'] = SORTS[(SORTS.index(P['sort']) + 1) % len(SORTS)]
            P['sort_t'] = tl.t
        tl.hold(pace)


def apanel2(tl):
    st = tl.st
    st['shift'] = 13000
    st['aseg'] = lambda st_, t: aseg_count(st_, t, hint=False)
    tl.cap('Mid-run, chat only')
    tl.hold(1400)
    tl.key('ctrl+b')
    P = dict(filt=0, sort='#', sel=1, focus=True)
    st['side'] = P
    tl.cap('ctrl+b opens a side panel and focuses it; the chat narrows beside it')
    tl.hold(1800)
    tl.cap('↓ moves; the selected agent opens a second line with its current step')
    side_keys(tl, P, ['↓'] * 4, 520)
    tl.hold(1200)
    tl.cap('tab filters: running, then waiting')
    side_keys(tl, P, ['tab'], 900)
    side_keys(tl, P, ['tab'], 400)
    tl.hold(2200)
    tl.cap('tab back round to all; s sorts by state (waiting and failed first)')
    side_keys(tl, P, ['tab', 'tab', 'tab'], 450)
    side_keys(tl, P, ['s'], 400)
    tl.hold(2200)
    tl.cap('esc gives the keys back to the chat; the panel stays open and live')
    tl.key('esc')
    P['focus'] = False
    tl.hold(1200)
    tl.cap('Unfocused, waiting agents keep their second line so you see what they want')
    tl.hold(1400)
    tl.type('which of these touch the database?', 6)
    tl.hold(250)
    tl.submit()
    tl.cap('Chatting with the main agent while the panel ticks on')
    tl.think(1500, 'which agents touch the db')
    tl.stream("Two do: **agent 2** (users migration, waiting for your approval to run psql on dev) and "
              "**agent 11** (billing tests, read-only against the test db). The rest stay in the code.", 9)
    tl.hold(800)
    tl.cap('ctrl+b again focuses the panel; s once more sorts by time')
    tl.key('ctrl+b')
    P['focus'] = True
    tl.hold(900)
    side_keys(tl, P, ['s'], 400)
    tl.hold(2400)
    tl.key('esc')
    P['focus'] = False
    tl.hold(1600)


DCOLS = [('#', 1, 2, 'r'), ('AGENT', 5, 27, 'l'), ('STATE', 34, 10, 'l'), ('NOW', 46, 44, 'l'),
         ('TOOLS', 91, 5, 'r'), ('TOKENS', 98, 7, 'r'), ('TIME', 108, 6, 'r')]
DSORT = {'#': '#', 'state': 'STATE', 'time': 'TIME', 'tokens': 'TOKENS'}
DSORTS = ['#', 'state', 'time', 'tokens']


def draw_dash(s, st, t):
    """apanel-3: a full-screen table like htop."""
    D = st['dash']
    T = t + st['shift']
    c = counts(st['ags'], T)
    s.put(0, 1, 'h7', ACCB)
    s.put(0, 3, '.dev', ACCD)
    s.segs(0, 9, [('agents', T0B), ('   ', T1), (st['title'], T3)])
    s.rsegs(0, W - 2, [('esc', ACCB if st.get('kflash') == 'esc' else T2), (' back to chat', T3)])
    s.hl(1, 0, W, '─', HAIR)
    # meters
    order = [a for a, _ in sorted(((a, snap(a, T)) for a in st['ags']), key=lambda x: (RANK[x[1]['st']] - 0.5 * (
        x[1]['st'] == 'run'), x[0]['n']))]
    s.segs(2, 2, [('agents ', T3), ('[', T4)])
    cc = 10
    for a in order:
        sn = snap(a, T)
        col = SCOL[sn['st']]
        s.put(2, cc, '███', S(col.fg if sn['st'] != 'done' else PAL['ok']))
        cc += 3
    s.put(2, cc, ']', T4)
    leg = []
    for k in ('run', 'wait', 'done', 'fail'):
        leg += [('   ', T1), (str(c[k]), S(SCOL[k].fg, b=True)), (' ' + SWORD[k], T2)]
    s.segs(2, cc + 1, leg)
    tok = sum(snap(a, T)['tok'] for a in st['ags'])
    s.segs(3, 2, [('tokens ', T3), (tk(tok), T1), ('    cost ', T3), (f'${1.84 + tok / 1e6 * 4.1:.2f}', T1),
                  ('    wall ', T3), (clock(230000 + T), T1), ('    main chat ', T3), ('idle', T2)])
    # table
    rows = ordered(st['ags'], T, D['filt'], D['sort'])
    if rows and not any(a['n'] == D['sel'] for a, _ in rows):
        D['sel'] = rows[0][0]['n']
    hr = 5
    s.tint(hr, 0, W, HEADBG)
    for name, col, w, al in DCOLS:
        on = DSORT[D['sort']] == name
        lab = name + ('↓' if on else '')
        stl = S(PAL['accent'] if on else PAL['t1'], b=True, bg=HEADBG)
        s.put(hr, col + w - len(lab) if al == 'r' else col, lab, stl)
    for i, (a, sn) in enumerate(rows):
        r = hr + 1 + i
        sel = a['n'] == D['sel']
        if sel:
            s.tint(r, 0, W, SELBG)
        dim = sn['st'] == 'done'
        s.put(r, 1, str(a['n']).rjust(2), T3)
        put_clip(s, r, 5, seg_clip([(a['name'], T0B if sel else (T2 if dim else T1))], 27), 33)
        g = sglyph(sn['st'], t, a['n'])
        s.segs(r, 34, [g, (' ' + SWORD[sn['st']], S(SCOL[sn['st']].fg))])
        put_clip(s, r, 46, seg_clip(activity(a, sn, T, False), 43), 90)
        s.put(r, 91, str(sn['tools']).rjust(5), T2)
        s.put(r, 98, tk(sn['tok']).rjust(7), T2)
        tm = clock(sn['el'])
        s.put(r, 108, tm.rjust(6), T1 if sn['st'] in ('run', 'wait') else T3)
    if not rows:
        s.put(hr + 1, 5, 'no agents ' + FILTERS[D['filt']][0], T3)
    # preview of the selected agent
    pr = hr + 2 + max(len(rows), 1)
    pr = max(pr, 22)
    a = st['ags'][D['sel'] - 1]
    sn = snap(a, T)
    s.hl(pr, 0, W, '─', HAIR)
    s.segs(pr, 2, [(' ', T1), (f'agent {a["n"]}', RUNB), (' · ', T4), (a['name'], T1), (' · ', T4),
                   sglyph(sn['st'], t, a['n']), (' ' + SWORD[sn['st']], T2), (' ', T1)])
    s.rsegs(pr, W - 3, [(' ', T1), ('enter', T2), (' open its transcript', T3), (' ', T1)])
    lines = ag_transcript(a, T)
    view(s, lines, pr + 1, H - 2)
    # footer: filters and keys, htop-style
    s.segs(H - 2, 1, [('filter  ', T3)] + filter_tabs(st['ags'], T, D['filt']))
    keys = [('↑↓', 'move'), ('enter', 'open'), ('tab', 'filter'), ('s', 'sort'), ('x', 'stop agent'),
            ('esc', 'chat')]
    cc = 0
    for k_, lab in keys:
        hot = st.get('kflash') == k_
        cc = s.put(H - 1, cc, f' {k_} ', S(PAL['badge_fg'] if hot else PAL['t0'], b=True,
                                            bg=PAL['badge_bg'] if hot else HEADBG))
        cc = s.put(H - 1, cc, f' {lab}  ', T3)


def dash_keys(tl, D, keys, pace=420):
    st = tl.st
    for kname in keys:
        T = tl.now()
        rows = ordered(st['ags'], T, D['filt'], D['sort'])
        si = sel_index(rows, D['sel'])
        tl.key(kname)
        if kname == '↓' and rows:
            D['sel'] = rows[min(len(rows) - 1, si + 1)][0]['n']
        elif kname == '↑' and rows:
            D['sel'] = rows[max(0, si - 1)][0]['n']
        elif kname == 'tab':
            D['filt'] = (D['filt'] + 1) % len(FILTERS)
            rows = ordered(st['ags'], T, D['filt'], D['sort'])
            if rows:
                D['sel'] = rows[0][0]['n']
        elif kname == 's':
            D['sort'] = DSORTS[(DSORTS.index(D['sort']) + 1) % len(DSORTS)]
        tl.hold(pace)


def apanel3(tl):
    st = tl.st
    st['shift'] = 16000
    tl.cap('Mid-run, in the chat')
    tl.hold(1500)
    tl.key('ctrl+b')
    D = dict(filt=0, sort='#', sel=1)
    st['dash'] = D
    st['view'] = 'dash'
    tl.cap('ctrl+b opens a full-screen dashboard like htop: a meter, a table, a preview of the selected agent')
    tl.hold(2600)
    tl.cap('↓ moves; the preview under the table follows the selection, live')
    dash_keys(tl, D, ['↓'] * 3, 900)
    tl.hold(1500)
    tl.cap('s cycles the sort column: STATE puts waiting and failed on top…')
    dash_keys(tl, D, ['s', 's'], 300)
    tl.hold(2200)
    tl.cap('…TIME, longest first…')
    dash_keys(tl, D, ['s'])
    tl.hold(2000)
    tl.cap('…TOKENS, the heaviest first')
    dash_keys(tl, D, ['s'])
    tl.hold(2000)
    tl.cap('tab filters: running, then waiting')
    dash_keys(tl, D, ['tab'], 1000)
    dash_keys(tl, D, ['tab'])
    tl.hold(2600)
    dash_keys(tl, D, ['↓'], 1600)
    tl.cap('tab round to all again')
    dash_keys(tl, D, ['tab', 'tab', 'tab'], 350)
    tl.hold(1500)
    tl.cap('esc goes back to the chat, exactly where you left it')
    tl.key('esc')
    st['view'] = 'chat'
    tl.hold(2400)


# ======================================================================
# 3. Switching into a subagent
# ======================================================================

def draw_agent_view(s, st, t):
    """You are inside agent N: an ember header bar, an ember rail on the left, the status line says so."""
    T = t + st['shift']
    a = st['ags'][st['cur'] - 1]
    sn = snap(a, T)
    mode = st['inside']
    # header bar (one painted row)
    s.tint(0, 0, W, HEADBG)
    hb = lambda fg, b=False: S(fg, b=b, bg=HEADBG)  # noqa: E731
    g, gs = sglyph(sn['st'], t, a['n'])
    left = ([('← ', hb(PAL['accent'])), ('viewing ', hb(PAL['t1'])),
                      (f'agent {a["n"]}/{N}: ', hb(PAL['agent'], True)), (a['name'], hb(PAL['t0b'], True)),
                      (' · ', hb(PAL['t3'])), (g, S(gs.fg, bg=HEADBG)), (' ' + SWORD[sn['st']], hb(gs.fg)),
                      (' ' + clock(sn['el']), hb(PAL['t2']))])
    if mode == 'ro' and sn['st'] in ('run', 'wait'):
        left += [(' · ', hb(PAL['t3'])), ('read-only', hb(PAL['t2']))]
    c_ = counts(st['ags'], T)
    right = []
    if c_['wait']:
        right += [('◆ ', hb(PAL['accent'], True)), (f'{c_["wait"]} waiting', hb(PAL['accent'])), ('   ', hb(PAL['t3']))]
    right += [('[ ]', hb(PAL['accent'] if st.get('kflash') in ('[', ']') else PAL['t1'], True)),
              (' prev/next   ', hb(PAL['t3'])),
              ('esc', hb(PAL['accent'] if st.get('kflash') == 'esc' else PAL['t1'], True)),
              (' to return', hb(PAL['t3']))]
    rc = s.rsegs(0, W - 2, right)
    put_clip(s, 0, 1, seg_clip(left, rc - 3), rc - 2)
    # status line
    status_line(s, st, t, left=[(f'agent {a["n"]}/{N}', RUNB), ('   ', T4), ('main chat ', T3),
                                ('idle', T2)])
    # bottom
    if mode == 'ro':
        bot = H - 2
        top = bot - 2
        bd = T4
        s.put(top, 0, '┌' + '─' * (W - 2) + '┐', bd)
        s.put(bot, 0, '└' + '─' * (W - 2) + '┘', bd)
        s.put(top + 1, 0, '│', bd)
        s.put(top + 1, W - 1, '│', bd)
        s.segs(top, 2, [(' ', bd), ('read-only', T2), (' ', bd)])
        msg = {'run': 'it is working; you are watching', 'wait': 'it is waiting for you: answer it from the main chat',
               'done': 'it has finished', 'fail': 'it failed; the main agent has been told'}[sn['st']]
        s.segs(top + 1, 2, [(g, gs), (' ', T1), (msg, T2)])
        s.rsegs(top + 1, W - 3, [('[ ]', T2), (' other agents · ', T3), ('esc', T2), (' back to the main chat', T3)])
        rb = top
    else:
        if sn['st'] == 'wait' and st.get('abox'):
            rb = draw_box(s, st, t, st['abox'])
        else:
            ph = [(f'message agent {a["n"]}: steer it, or answer when it asks', T3)] if sn['st'] in ('run', 'wait') \
                else [(f'agent {a["n"]} ' + ('is done' if sn['st'] == 'done' else 'has failed') + '; esc to return', T3)]
            rb = composer(s, st, t, H - 2, bd=K('agent_rail'), prompt=('❯', RUNC), placeholder=ph,
                          label=[('to ', T3), (f'agent {a["n"]}', RUNB)], locked=sn['st'] not in ('run', 'wait'))
    lines = ag_transcript(a, T)
    view(s, lines, 2, rb)
    for r in range(1, rb):
        if s.c[r][0][0] == ' ':
            s.put(r, 0, '│', RAIL)


def switch_to(tl, n, key=None):
    if key:
        tl.key(key)
    tl.st['cur'] = n


def enter_agent(tl, n, mode, cap):
    """From the chat: ctrl+b, ↓ to agent n, enter."""
    st = tl.st
    tl.key('ctrl+b')
    P = dict(filt=0, sort='#', sel=1, top=0)
    st['popup'] = P
    tl.cap('ctrl+b opens the agents list')
    tl.hold(1100)
    popup_keys(tl, P, ['↓'] * (n - 1))
    tl.hold(500)
    tl.key('enter')
    st['popup'] = None
    st['view'] = 'agent'
    st['inside'] = mode
    st['cur'] = n
    tl.cap(cap)


def aswitch1(tl):
    st = tl.st
    st['shift'] = 14000
    tl.cap('Mid-run, in the main chat')
    tl.hold(1400)
    enter_agent(tl, 4, 'ro', 'enter opens agent 4\'s whole transcript full-screen; read-only while it runs')
    tl.hold(3000)
    tl.cap('Never confused with the main chat: ember header bar, ember rail on the left, "agent 4/15" in the '
           'status line')
    tl.hold(4200)
    tl.cap('It is live: steps arrive and the running command shows its last lines')
    tl.hold(3000)
    tl.cap('] goes to the next agent: 5 has finished, its transcript ends with the result')
    switch_to(tl, 5, ']')
    tl.hold(3200)
    tl.cap('] again: agent 6 is waiting on a question; read-only, so you answer it from the main chat')
    switch_to(tl, 6, ']')
    tl.hold(3200)
    tl.cap('[ goes back: 5, 4, 3 (reviewing PR #212)')
    for n in (5, 4, 3):
        switch_to(tl, n, '[')
        tl.hold(650)
    tl.hold(2600)
    tl.cap('esc returns to the main chat')
    tl.key('esc')
    st['view'] = 'chat'
    tl.hold(2400)


def aswitch2(tl):
    st = tl.st
    st['shift'] = 14000
    a4, a6 = st['ags'][3], st['ags'][5]
    tl.cap('Mid-run, in the main chat')
    tl.hold(1400)
    enter_agent(tl, 4, 'rw', 'enter opens agent 4 full-screen, and here you can talk to it')
    tl.hold(2600)
    tl.cap('The input is addressed to the agent: "to agent 4", an ember border, an ember ❯')
    tl.hold(1600)
    tl.type('when it passes, also add a regression test that fails on the old HashMap order', 9)
    tl.hold(300)
    tl.key('enter')
    T = tl.now()
    sn = snap(a4, T)
    a4['notes'].append((sn['nd'] + 1, 'you', st['input'], None, T))
    st['input'] = ''
    tl.cap('Your message lands in its transcript as your own orange band; it reacts at its next step')
    tl.hold(900)
    a4['notes'].append((sn['nd'] + 1, 'say', 'Will do: after the 50-run check I add `nested_arrays_stable_order`, '
                                             'which fails on the old order.', None, T))
    tl.hold(3600)
    tl.cap('] next: agent 5 finished; [ ] keep stepping through agents in number order')
    switch_to(tl, 5, ']')
    tl.hold(2200)
    tl.cap('] next: agent 6 is waiting; its question box replaces the input right here')
    switch_to(tl, 6, ']')
    st['abox'] = dict(a=a6, ask=a6['ask'], sel=0, chosen=None)
    tl.hold(2400)
    tl.key('↓')
    st['abox']['sel'] = 1
    tl.hold(500)
    tl.key('↓')
    st['abox']['sel'] = 2
    tl.hold(700)
    tl.key('enter')
    st['abox']['chosen'] = 2
    tl.hold(400)
    answer(tl, a6, 'both')
    st['abox'] = None
    tl.cap('Answered: agent 6 carries on and the box turns back into the input')
    tl.hold(3400)
    tl.cap('esc returns to the main chat')
    tl.key('esc')
    st['view'] = 'chat'
    tl.hold(2400)


SPLIT_H = 15


def draw_split(s, st, t, rb):
    """aswitch-3: the agent's transcript in a split under your chat; the input stays yours."""
    T = t + st['shift']
    a = st['ags'][st['split'] - 1]
    sn = snap(a, T)
    mid = rb - SPLIT_H
    clear(s, mid, rb, 0, W)
    g, gs = sglyph(sn['st'], t, a['n'])
    s.hl(mid, 0, W, '─', ACCD)
    s.segs(mid, 2, [(' ', T1), ('peek', ACCB), (' · ', T4), (f'agent {a["n"]}/{N}: ', RUNB), (a['name'], T0B),
                    (' · ', T4), (g, gs), (' ' + SWORD[sn['st']], T2), (' ' + clock(sn['el']), T3), (' ', T1)])
    s.rsegs(mid, W - 3, [(' ', T1), ('[ ]', ACCB if st.get('kflash') in ('[', ']') else T2), (' switch · ', T3),
                         ('enter', T2), (' full screen · ', T3), ('esc', T2), (' close', T3), (' ', T1)])
    lines = ag_transcript(a, T)
    view(s, lines, mid + 1, rb)
    for r in range(mid + 1, rb):
        if s.c[r][0][0] == ' ':
            s.put(r, 0, '│', RAIL)
    return mid


def aswitch3(tl):
    st = tl.st
    st['shift'] = 14000
    tl.cap('Mid-run, in the main chat')
    tl.hold(1400)
    tl.key('ctrl+b')
    P = dict(filt=0, sort='#', sel=1, top=0, enter='peek')
    st['popup'] = P
    tl.cap('ctrl+b opens the agents list; here enter peeks instead of switching')
    tl.hold(1000)
    popup_keys(tl, P, ['↓'] * 3)
    tl.hold(400)
    tl.key('enter')
    st['popup'] = None
    st['split'] = 4
    tl.cap('Agent 4\'s transcript opens in a split under your chat, live, with an ember edge and rail')
    tl.hold(3600)
    tl.cap('The input stays yours: you keep talking to the main agent above')
    tl.type('when agent 4 is done, open a PR with its fix', 11)
    tl.hold(250)
    tl.submit()
    tl.think(1300, 'the follow-up PR')
    tl.stream("Will do: once agent 4 reports 50/50 passes I'll open a PR from its branch and link the CI runs.", 12)
    tl.cap('] peeks at the next agent, [ at the previous one')
    for n, k_ in ((5, ']'), (6, ']'), (7, ']')):
        tl.key(k_)
        st['split'] = n
        tl.hold(1500)
    tl.hold(800)
    tl.key('[')
    st['split'] = 6
    tl.cap('Agent 6 waits on a question: the split shows it; enter would open it full-screen to answer')
    tl.hold(3000)
    tl.cap('esc closes the split')
    tl.key('esc')
    st['split'] = None
    tl.hold(2400)


# ======================================================================
# 4. When a subagent needs you
# ======================================================================

EV_NEED = [(-40000, 8, 'done'), (-75000, 14, 'done'), (2000, 12, 'done'), (4000, 2, 'wait'), (5200, 6, 'wait'),
           (11000, 5, 'done'), (19000, 10, 'done'), (25000, 13, 'fail'), (31000, 15, 'done')]


def aneed1(tl):
    st = tl.st
    a2, a6 = st['ags'][1], st['ags'][5]
    tl.cap('Agents run in the background; you start typing a message')
    tl.hold(1000)
    tl.type('also bump the', 13)
    tl.until(4000)
    box = dict(a=a2, ask=a2['ask'], sel=0, chosen=None, left_hint=[('your draft is kept', T3)])
    st['box'] = box
    tl.cap('Agent 2 needs approval: its box takes the input\'s place, labelled with the agent; your draft is kept')
    tl.until(5200)
    box['tag'] = [('1 of 2', T1)]
    box['extra'] = [[], [('◆', ACCB), (' next: ', T3), ('agent 6', RUNB), (' · ', T4), (a6['name'], T1),
                         (' asks: ', ACC), (a6['ask']['short'], T2)]]
    tl.cap('Agent 6 asks a question too: "1 of 2" on the box, and the next one is listed under the options')
    tl.hold(3800)
    tl.key('1')
    box['chosen'] = 0
    tl.hold(380)
    answer(tl, a2, 'approved')
    st['blocks'] += [dict(k='fn', fn=lambda st_, t: [Ln(1, [('◆', ACCD), (' ', T1), ('agent 2', RUNB), (' · ', T4),
                                                                (a2['name'], T2), ('   approved ', T2),
                                                                ('psql $DEV_DB -f migrations/0042_users_email.sql', T3)],
                                                             right=[('1 · by you', T3), ('   ', T1)], lead=True)])]
    box = dict(a=a6, ask=a6['ask'], sel=0, chosen=None, tag=[('2 of 2', T1)], left_hint=[('your draft is kept', T3)])
    st['box'] = box
    tl.cap('1 approves; the next box follows straight away, in the same style')
    tl.hold(2200)
    for i in (1, 2):
        tl.key('↓')
        box['sel'] = i
        tl.hold(450)
    tl.hold(300)
    tl.key('enter')
    box['chosen'] = 2
    tl.hold(380)
    answer(tl, a6, 'both')
    st['box'] = None
    st['blocks'] += [dict(k='fn', fn=lambda st_, t: [Ln(1, [('◆', ACCD), (' ', T1), ('agent 6', RUNB), (' · ', T4),
                                                                (a6['name'], T2), ('   answered ', T2),
                                                                ('per IP or per account?', T3)],
                                                             right=[('both', ACC), (' · by you', T3), ('   ', T1)],
                                                             lead=True), None])]
    tl.cap('Both answered: each leaves a one-line record in the chat, and your draft is back in the input')
    tl.hold(1600)
    tl.type(' tokio version in the lockfile', 14)
    tl.hold(2600)


def aneed2(tl):
    st = tl.st
    a2, a6 = st['ags'][1], st['ags'][5]
    st['aseg'] = lambda st_, t: aseg_count(st_, t, badge=True)
    tl.cap('Agents run in the background')
    tl.until(4000)
    tl.cap('Agent 2 needs approval: an orange "1 waiting" badge appears in the status line; nothing else moves')
    tl.until(5200)
    tl.cap('Agent 6 asks a question: the badge reads "2 waiting"')
    tl.hold(2600)
    tl.key('ctrl+b')
    P = dict(filt=0, sort='#', sel=1, top=0)
    st['popup'] = P
    tl.cap('ctrl+b opens the agents list')
    tl.hold(1200)
    tl.cap('tab tab filters it to the waiting ones')
    popup_keys(tl, P, ['tab', 'tab'], )
    tl.hold(1600)
    tl.key('enter')
    st['popup'] = None
    st['view'] = 'agent'
    st['inside'] = 'rw'
    st['cur'] = 2
    st['abox'] = dict(a=a2, ask=a2['ask'], sel=0, chosen=None)
    tl.cap('enter switches into agent 2: its approval box replaces the input, with its transcript above')
    tl.hold(3200)
    tl.key('1')
    st['abox']['chosen'] = 0
    tl.hold(380)
    answer(tl, a2, 'approved')
    st['abox'] = None
    tl.cap('1 approves; agent 2 runs psql and the header now says "1 waiting"')
    tl.hold(2400)
    tl.cap('] jumps to the next agent that is waiting: agent 6 and its question')
    tl.key(']')
    st['cur'] = 6
    st['abox'] = dict(a=a6, ask=a6['ask'], sel=0, chosen=None)
    tl.hold(2400)
    tl.key('3')
    st['abox']['sel'] = 2
    st['abox']['chosen'] = 2
    tl.hold(380)
    answer(tl, a6, 'both')
    st['abox'] = None
    tl.cap('3 answers "both": the badge is gone')
    tl.hold(2400)
    tl.cap('esc goes back to the main chat')
    tl.key('esc')
    st['view'] = 'chat'
    tl.hold(2600)


def inbox_items(st, T):
    return [a for a in sorted(st['ags'], key=lambda a: ev_at(a, T)[0]) if snap(a, T)['st'] == 'wait']


def inbox_above(s, st, t, rb):
    """aneed-3: a one-line inbox above the input, oldest first; ctrl+n answers the next one."""
    T = t + st['shift']
    items = inbox_items(st, T)
    r = rb - 1
    if not items:
        if st.get('inbox_clear') and t - st['inbox_clear'] < 2600:
            s.segs(r, 1, [('✓', OK), (' inbox clear', T2)])
            s.hl(r, 15, W - 1, '─', HAIR)
            return r
        return rb
    fresh = any(T - snap(a, T)['since'] < 1200 for a in items)
    c = s.segs(r, 1, [('◆', ACCB if not fresh or (t // 200) % 2 else ACCD), (' inbox ', T1),
                      (str(len(items)), S(PAL['accent'], b=True)), ('   ', T1)])
    right = [('ctrl+n', ACCB if st.get('kflash') == 'ctrl+n' else T2), (' answer next', T3)]
    rc = s.rsegs(r, W - 2, right)
    sg = []
    for i, a in enumerate(items):
        sg += ([('   ·   ', T4)] if i else []) + [(f'{i + 1} ', T3), (f'agent {a["n"]}', RUNB), (' ', T1),
                                                 (a['ask']['what'] + ': ', ACC)] + \
            seg_clip([(a['ask']['short'], T2)], 26 if len(items) > 1 else 60)
    put_clip(s, r, c, seg_clip(sg, rc - 3 - c), rc - 2)
    return r


EV_INBOX = EV_NEED + [(13500, 11, 'wait')]


def aneed3(tl):
    st = tl.st
    st['above'] = inbox_above
    a2, a6, a11 = st['ags'][1], st['ags'][5], st['ags'][10]
    tl.cap('Agents run in the background')
    tl.until(4000)
    tl.cap('Agent 2 needs approval: it goes into an inbox line above the input; nothing pops up')
    tl.until(5200)
    tl.cap('Agent 6 asks a question: inbox 2, oldest first. You finish your thought first')
    tl.type('check the CHANGELOG has a line for every merged PR', 15)
    tl.hold(250)
    tl.submit()
    tl.think(1200, 'the changelog check')
    tl.stream("I'll diff the merged PRs since v1.9 against CHANGELOG.md once agent 3 has finished its review.", 16)
    tl.hold(600)
    tl.key('ctrl+n')
    box = dict(a=a2, ask=a2['ask'], sel=0, chosen=None, tag=[('inbox 1 of 2', T1)],
               left_hint=[('ctrl+n', T2), (' skip to next', T3)])
    st['box'] = box
    tl.cap('ctrl+n opens the oldest: agent 2\'s approval, as the usual box, tagged "inbox 1 of 2"')
    tl.hold(2000)
    tl.until(13500)
    box['tag'] = [('inbox 1 of 3', T1)]
    tl.cap('A third arrives while you are on it (agent 11): the box now says 1 of 3')
    tl.hold(1800)
    tl.key('1')
    box['chosen'] = 0
    tl.hold(380)
    answer(tl, a2, 'approved')
    box = dict(a=a6, ask=a6['ask'], sel=0, chosen=None, tag=[('inbox 2 of 3', T1)],
               left_hint=[('ctrl+n', T2), (' skip to next', T3)])
    st['box'] = box
    tl.cap('1 approves and the next item opens at once: agent 6\'s question')
    tl.hold(2400)
    tl.key('3')
    box['sel'] = 2
    box['chosen'] = 2
    tl.hold(380)
    answer(tl, a6, 'both')
    box = dict(a=a11, ask=a11['ask'], sel=0, chosen=None, tag=[('inbox 3 of 3', T1)],
               left_hint=[('ctrl+n', T2), (' skip to next', T3)])
    st['box'] = box
    tl.cap('3 answers it; the last one is agent 11\'s')
    tl.hold(2200)
    tl.key('↓')
    box['sel'] = 1
    tl.hold(600)
    tl.key('enter')
    box['chosen'] = 1
    tl.hold(380)
    answer(tl, a11, 'always')
    st['box'] = None
    st['inbox_clear'] = tl.t
    tl.cap('Inbox clear: the line says so for a moment, then goes away')
    tl.hold(4200)


# ======================================================================
# 5. Todos at scale
# ======================================================================

PLAN = [('split the release work', [], 'done'), ('audit the auth module', [1], None),
        ('users table migration', [2], None), ('review open PRs', [3], None), ('fix flaky tests', [4], None),
        ('upgrade dependencies', [5, 14], None), ('rate-limit /login', [6], None), ('speed up search', [7], None),
        ('update the API docs', [8], None), ('move config to toml', [9], None),
        ('clean up errors and lint', [10, 12, 15], None), ('billing tests', [11], None),
        ('fix the worker memory leak', [13], None), ('write the release notes', [], 'todo')]


def plan_state(ags, T):
    out = []
    for text, ns, fixed in PLAN:
        if not ns:
            out.append((text, fixed, ns))
            continue
        sts = [snap(ags[n - 1], T)['st'] for n in ns]
        if 'wait' in sts:
            s_ = 'wait'
        elif 'fail' in sts:
            s_ = 'fail'
        elif all(x == 'done' for x in sts):
            s_ = 'done'
        else:
            s_ = 'run'
        out.append((text, s_, ns))
    return out


def tglyph(stt, t=0, n=0):
    return {'done': ('✓', OK), 'doing': ('◆', ACCB), 'todo': ('○', T3), 'run': (spin(t, n * 37), RUNC),
            'wait': ('◆', ACCB), 'fail': ('×', ERR)}[stt]


def ttxt(stt):
    return {'done': T3, 'doing': T0, 'todo': T2, 'run': T1, 'wait': T0, 'fail': ERR}[stt]


def mini_bar(done, tot, w=6):
    on = round(w * done / tot) if tot else 0
    return [('─' * on, K('meter_on')), ('─' * (w - on), K('meter_off'))]


def popup_frame(s, rb, rows_n, w, title, right, foot):
    c0 = W - 2 - w
    rb -= 1
    top = rb - rows_n - 1
    clear(s, top, rb + 1, c0, c0 + w)
    r4.border_row(s, top, c0, c0 + w - 1, 'top', 'square', ACCD, title, right)
    r4.border_row(s, rb, c0, c0 + w - 1, 'bottom', 'square', ACCD, None, foot)
    for r in range(top + 1, rb):
        s.put(r, c0, '│', ACCD)
        s.put(r, c0 + w - 1, '│', ACCD)
    return top, c0


def todo_tree(s, st, t, rb):
    """tasks-1: todo-1's popup, grouped: each delegated item shows its agents; → opens their own todos."""
    TD = st['todo']
    T = t + st['shift']
    items = plan_state(st['ags'], T)
    rows = []
    for i, (text, s_, ns) in enumerate(items):
        sel = i == TD['sel']
        g = tglyph(s_, t, ns[0] if ns else 0)
        right = []
        if ns:
            if len(ns) == 1:
                a = st['ags'][ns[0] - 1]
                sn = snap(a, T)
                td = ag_todos(a, sn)
                d = sum(1 for _, x in td if x == 'done')
                right = [(f'agent {ns[0]}', RUNC), ('  ', T1)] + mini_bar(d, len(td)) + [(f' {d}/{len(td)}', T3)]
            else:
                dn = sum(1 for n in ns if snap(st['ags'][n - 1], T)['st'] == 'done')
                right = [(f'{len(ns)} agents', RUNC), ('  ', T1)] + mini_bar(dn, len(ns)) + [(f' {dn}/{len(ns)}', T3)]
            if s_ == 'wait':
                right = [('waiting on you  ', ACC)] + right
        op = i in TD['open'] and ns
        mark = ('−' if op else '▸') if ns else ' '
        rows.append(([(mark, T3), (' ', T1), g, (' ', T1), (text, T0B if sel else ttxt(s_ if s_ != 'run' else 'run'))],
                     right, sel))
        if op:
            for j, n in enumerate(ns):
                a = st['ags'][n - 1]
                sn = snap(a, T)
                lastg = j == len(ns) - 1
                if len(ns) > 1:
                    rows.append(([('  ', T1), ('└ ' if lastg else '├ ', T4), sglyph(sn['st'], t, n), (' ', T1),
                                  (f'agent {n} · {a["name"]}', RUNC)], [(clock(sn['el']), T3)], False))
                ind = '  ' + ('' if len(ns) == 1 else ('    ' if lastg else '│   '))
                td = ag_todos(a, sn)
                for k_, (txt, x) in enumerate(td):
                    rows.append(([(ind, T4), ('└ ' if k_ == len(td) - 1 else '├ ', T4),
                                  tglyph(x), (' ', T1), (txt, ttxt(x))], [], False))
    w = 76
    k = min(len(rows), rb - 5)
    si = next(i for i, x in enumerate(rows) if x[2])
    TD['top'] = scroll(TD.get('top', 0), si, k, len(rows))
    n, tot = plan_count(st, T)
    top, c0 = popup_frame(s, rb, k, w, [('tasks', ACCB)], [(f'{n}/{tot}', T1), (' · ', T4), ('15 agents', RUNC)],
                          [('↑↓', T2), (' move · ', T3), ('→←', T2), (' open/close · ', T3), ('ctrl+t', T2),
                           (' close', T3)])
    if TD['top'] > 0:
        s.segs(top, c0 + 10, [(' ', ACCD), (f'↑ {TD["top"]} more', T3), (' ', ACCD)])
    if len(rows) - TD['top'] - k > 0:
        s.segs(rb - 1, c0 + 2, [(' ', ACCD), (f'↓ {len(rows) - TD["top"] - k} more', T3), (' ', ACCD)])
    for i in range(k):
        left, right, sel = rows[TD['top'] + i]
        r = top + 1 + i
        if sel:
            s.tint(r, c0 + 1, c0 + w - 1, SELBG)
            s.put(r, c0 + 1, '▌', ACC)
        rc = s.rsegs(r, c0 + w - 3, right) if right else c0 + w - 3
        put_clip(s, r, c0 + 2, seg_clip(left, rc - 2 - (c0 + 2)), rc - 1)


def tasks1(tl):
    st = tl.st
    st['shift'] = 14000
    st['todo_key'] = True
    st['todo_draw'] = todo_tree
    tl.cap('A 14-item plan, 15 agents: the status line still shows only "4/14 tasks  ctrl+t"')
    tl.hold(2000)
    tl.key('ctrl+t')
    TD = dict(sel=0, open=set(), top=0)
    st['todo'] = TD
    tl.cap('ctrl+t opens the todo-1 popup: the main plan; each delegated item names its agent and its progress')
    tl.hold(3200)
    tl.cap('Items take their state from their agents: spinner while running, orange ◆ when one waits on you')
    tl.hold(2400)
    tl.cap('↓ to "fix flaky tests", → opens agent 4\'s own todo list under it, live')
    for i in range(1, 5):
        tl.key('↓')
        TD['sel'] = i
        tl.hold(300)
    tl.hold(300)
    tl.key('→')
    TD['open'].add(4)
    tl.hold(4200)
    tl.cap('An item split across several agents nests each agent, then its todos')
    tl.key('←')
    TD['open'].discard(4)
    tl.hold(400)
    for i in range(5, 11):
        tl.key('↓')
        TD['sel'] = i
        tl.hold(260)
    tl.key('→')
    TD['open'].add(10)
    tl.hold(4800)
    tl.cap('Opened items stay open while you move; the list scrolls when it outgrows the screen')
    tl.key('↑')
    TD['sel'] = 9
    tl.hold(300)
    for i in (8, 7, 6, 5):
        tl.key('↑')
        TD['sel'] = i
        tl.hold(260)
    tl.key('→')
    TD['open'].add(5)
    tl.hold(3000)
    tl.cap('ctrl+t closes it')
    tl.key('ctrl+t')
    st['todo'] = None
    tl.hold(2000)


def todo_tabs(s, st, t, rb):
    """tasks-2: the popup has two tabs, the plan and the agents; enter drills into one agent's list."""
    TD = st['todo']
    T = t + st['shift']
    w = 84
    rows = []
    n, tot = plan_count(st, T)
    adone = atot = 0
    for a in st['ags']:
        td = ag_todos(a, snap(a, T))
        adone += sum(1 for _, x in td if x == 'done')
        atot += len(td)
    if TD['tab'] == 'plan':
        for i, (text, s_, ns) in enumerate(plan_state(st['ags'], T)):
            sel = i == TD['sel']
            right = [((('agent ' if len(ns) == 1 else 'agents ') + ', '.join(map(str, ns))) if ns else 'main',
                      RUNC if ns else T3), ('  ', T1), ('→' if ns else ' ', T3)]
            rows.append(([tglyph(s_, t, ns[0] if ns else 0), (' ', T1), (text, T0B if sel else ttxt(s_))], right, sel))
        foot = [('↑↓', T2), (' move · ', T3), ('enter', T2), (' its agent · ', T3), ('tab', T2), (' agents', T3)]
    elif TD['tab'] == 'agents':
        for i, a in enumerate(st['ags']):
            sn = snap(a, T)
            td = ag_todos(a, sn)
            d = sum(1 for _, x in td if x == 'done')
            sel = i == TD['sel']
            cur = next((txt for txt, x in td if x in ('doing', 'wait', 'fail')), 'all done')
            if sn['st'] == 'wait':
                cur = 'waiting on you: ' + cur
            rows.append(([sglyph(sn['st'], t, a['n']), (' ', T1), (str(a['n']).rjust(2), T3), ('  ', T1),
                          (a['name'].ljust(27), T0B if sel else T1)] + mini_bar(d, len(td), 8) +
                         [(f' {d}/{len(td)}', T3), ('   ', T1), (cur, ACC if sn['st'] == 'wait' else T2)],
                         [], sel))
        foot = [('↑↓', T2), (' move · ', T3), ('enter', T2), (' open · ', T3), ('tab', T2), (' plan', T3)]
    else:
        a = st['ags'][TD['agent'] - 1]
        sn = snap(a, T)
        td = ag_todos(a, sn)
        rows.append(([sglyph(sn['st'], t, a['n']), (' ', T1), (f'agent {a["n"]}', RUNB), (' · ', T4),
                      (a['name'], T0B)], [(SWORD[sn['st']] + ' ' + clock(sn['el']), T3)], False))
        rows.append(([('  ', T1)] + activity(a, sn, T, False), [], False))
        rows.append(([], [], False))
        for txt, x in td:
            rows.append(([('  ', T1), tglyph(x), (' ', T1), (txt, ttxt(x))], [], False))
        rows.append(([], [], False))
        rows.append(([('  part of ', T3), (next(p[0] for p in PLAN if a['n'] in p[1]), T2), ('  (plan item)', T3)],
                     [], False))
        foot = [('[ ]', T2), (' other agents · ', T3), ('esc', T2), (' back', T3)]
    k = min(len(rows), rb - 5)
    si = next((i for i, x in enumerate(rows) if x[2]), 0)
    TD['top'] = scroll(TD.get('top', 0), si, k, len(rows)) if TD['tab'] != 'one' else 0
    tabs = [('plan', f'{n}/{tot}'), ('agents', f'{adone}/{atot}')]
    title = []
    for i, (nm, cnt) in enumerate(tabs):
        on = TD['tab'] == nm or (TD['tab'] == 'one' and nm == 'agents')
        title += [('   ' if i else '', T1), (nm, S(PAL['accent'], b=True, u=True) if on else T2), (' ' + cnt, T1 if on
                                                                                                    else T3)]
    if TD['tab'] == 'one':
        title += [(' › ', T3), (f'agent {TD["agent"]}', RUNB)]
    top, c0 = popup_frame(s, rb, k, w, title, [('tasks', ACCB)], foot)
    if len(rows) - TD['top'] - k > 0:
        s.segs(rb - 1, c0 + 2, [(' ', ACCD), (f'↓ {len(rows) - TD["top"] - k} more', T3), (' ', ACCD)])
    for i in range(k):
        left, right, sel = rows[TD['top'] + i]
        r = top + 1 + i
        if sel:
            s.tint(r, c0 + 1, c0 + w - 1, SELBG)
            s.put(r, c0 + 1, '▌', ACC)
        rc = s.rsegs(r, c0 + w - 3, right) if right else c0 + w - 3
        put_clip(s, r, c0 + 3, seg_clip(left, rc - 2 - (c0 + 3)), rc - 1)


def tasks2(tl):
    st = tl.st
    st['shift'] = 14000
    st['todo_key'] = True
    st['todo_draw'] = todo_tabs
    tl.cap('A 14-item plan, 15 agents with their own todos: "4/14 tasks  ctrl+t" in the status line')
    tl.hold(2000)
    tl.key('ctrl+t')
    TD = dict(tab='plan', sel=0, top=0, agent=None)
    st['todo'] = TD
    tl.cap('ctrl+t opens the popup on the plan tab: the 14 items, each naming the agent doing it')
    tl.hold(3000)
    tl.cap('↓ to an item and enter jumps to its agent\'s own todo list')
    for i in range(1, 5):
        tl.key('↓')
        TD['sel'] = i
        tl.hold(320)
    tl.hold(400)
    tl.key('enter')
    TD['tab'], TD['agent'] = 'one', 4
    tl.cap('Agent 4\'s list: its current step, its todos ticking live, and the plan item it belongs to')
    tl.hold(4200)
    tl.cap('] steps to the next agent\'s list')
    tl.key(']')
    TD['agent'] = 5
    tl.hold(1800)
    tl.key(']')
    TD['agent'] = 6
    tl.hold(2200)
    tl.cap('esc goes up to the agents tab: every agent, a progress bar and the todo it is on')
    tl.key('esc')
    TD['tab'], TD['sel'] = 'agents', 5
    tl.hold(3600)
    tl.cap('↓ and enter open any agent\'s list from here too')
    for i in (6, 7, 8, 9, 10):
        tl.key('↓')
        TD['sel'] = i
        tl.hold(280)
    tl.key('enter')
    TD['tab'], TD['agent'] = 'one', 11
    tl.hold(3200)
    tl.key('esc')
    TD['tab'] = 'agents'
    tl.hold(800)
    tl.cap('tab goes back to the plan; ctrl+t closes')
    tl.key('tab')
    TD['tab'], TD['sel'], TD['top'] = 'plan', 0, 0
    tl.hold(1800)
    tl.key('ctrl+t')
    st['todo'] = None
    tl.hold(1800)


# ======================================================================
# Page output (comp_a's caption + comp_b's key badge)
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
.ctl .key{{min-width:9ch;color:#ff8f40;border:1px solid #3a2a20;border-radius:3px;padding:2px 8px;text-align:center;opacity:0;transition:opacity .15s}}
.ctl .key.on{{opacity:1}}
.cap{{padding:2px 8px 12px;font:13px "Cascadia Mono",Consolas,monospace;color:#ff8f40;min-height:1.3em}}
{css}
</style></head>
<body>
<pre id="scr"></pre>
<div class="ctl"><button id="pp">❚❚ pause</button><button id="rp">↻ replay</button>
<span>speed</span><button data-s="0.5">0.5×</button><button data-s="1" class="on">1×</button><button data-s="2">2×</button>
<span class="key" id="ky">&nbsp;</span>
<input id="sb" type="range" min="0" max="1000" value="0" step="1"><span class="tm" id="tm"></span></div>
<div class="cap" id="cap"></div>
<script>
{js}
</script></body></html>
'''

JS = r'''(function(){
var R=__ROWS__,F=__FR__,KEYS=__KEYS__,CAP=__CAP__;
var st=[],a=0;for(var i=0;i<F.length;i++){st.push(a);a+=F[i][0];}var total=a;
function at(t){var lo=0,hi=st.length-1;while(lo<hi){var m=(lo+hi+1)>>1;if(st[m]<=t)lo=m;else hi=m-1;}return lo;}
function capAt(t){var c='';for(var i=0;i<CAP.length;i++){if(CAP[i][0]<=t)c=CAP[i][1];else break;}return c;}
function keyAt(t){var lab='';for(var k=0;k<KEYS.length;k++){if(KEYS[k][0]<=t&&t-KEYS[k][0]<900)lab=KEYS[k][1];}return lab;}
var pre=document.getElementById('scr'),pp=document.getElementById('pp'),rp=document.getElementById('rp');
var sb=document.getElementById('sb'),tm=document.getElementById('tm'),ky=document.getElementById('ky'),cp=document.getElementById('cap');
var t=0,cur=-1,lc=null,hold=0,playing=true,speed=1,drag=false,last=performance.now(),PAUSE=2200;
sb.max=String(total);
function paint(i){var f=F[i],o=[];for(var k=1;k<f.length;k++)o.push(R[f[k]]);pre.innerHTML=o.join('\n');}
function show(){var i=at(t);if(i!==cur){cur=i;paint(i);}
 var lab=keyAt(t);if(lab){ky.textContent=lab;ky.className='key on';}else{ky.className='key';}
 var c=capAt(t);if(c!==lc){lc=c;cp.textContent=c;}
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


def write_page(p, tl):
    book = Book()
    fd = book.frames(tl.frames)
    css_ = '\n'.join(f'.{c}{{{k}}}' for k, c in book.styles.items())
    js = (JS.replace('__ROWS__', json.dumps(book.rows, ensure_ascii=False))
          .replace('__FR__', json.dumps(fd, separators=(',', ':')))
          .replace('__KEYS__', json.dumps(tl.keys, ensure_ascii=False, separators=(',', ':')))
          .replace('__CAP__', json.dumps(tl.caps, ensure_ascii=False)))
    page = PAGE.format(id=p['id'], css=css_, js=js)
    d = OUT / p['id']
    d.mkdir(parents=True, exist_ok=True)
    (d / 'index.html').write_text(page, encoding='utf-8')
    (d / 'meta.json').write_text(json.dumps({'title': p['title'], 'direction': p['direction'], 'notes': p['notes']},
                                            ensure_ascii=False, indent=2) + '\n', encoding='utf-8')
    return page


# /agents joins the / menu (menu-2) for these pages
if not any(c[0] == '/agents' for c in cb.CMDS):
    cb.CMDS.insert(4, ('/agents', 'list running agents and switch to one', 'h7'))

DV, DP, DS, DN, DT = 'Agents: default view', 'Agents: panel', 'Agents: switch in', 'Agents: needs you', 'Todos at scale'

PAGES = [
    dict(id='agents-1', direction=DV, title='Default: status-line count only', run=agents1,
         notes='Nothing in the chat: the status line carries "⠋ 15 agents · 9 running · 2 waiting · 4 done · 1 failed '
               ' ctrl+b", each number in its state colour (waiting in bold orange, failed red) and flashing when it '
               'changes. The composer\'s ember light runs slow and faint while only agents are busy.'),
    dict(id='agents-2', direction=DV, title='Default: count + chat lines for waiting/failed', run=agents2,
         notes='The same count, plus one line in the chat for each agent that needs you or failed: "◆ agent 2 · '
               'write users migration  needs approval: psql …" with a live wait timer flush right, or a red × line '
               'with the error. Running and finished agents never post.'),
    dict(id='agents-3', direction=DV, title='Default: live strip of agent glyphs', run=agents3,
         notes='A one-row strip above the input with one glyph per agent: an ember spinner while running, a '
               'blinking orange ◆ when waiting, a green ✓ when done, a red × when failed. A selected glyph (faint '
               'fill) shows that agent\'s name, step and time; it follows each change, rests on waiting agents, '
               'otherwise slowly cycles.'),
    dict(id='apanel-1', direction=DP, title='Panel: popup list above the input', run=apanel1,
         notes='/agents (it is in the / menu) or ctrl+b opens a square ember box above the input: filter tabs with '
               'counts on its top edge (all · running · waiting · done · failed), one row per agent (state, number, '
               'name, current step, tools, time), 8 rows with ↑/↓ more, s to sort by number, state or time. Only '
               'the selected row is painted.'),
    dict(id='apanel-2', direction=DP, title='Panel: live side panel', run=apanel2,
         notes='ctrl+b opens a 46-column panel on the right that stays open while you chat; the transcript narrows. '
               'Focused (ember edge) it takes ↑↓, tab filters, s sorts and the selected agent shows its step on a '
               'second line; esc hands the keys back but the panel stays live, with waiting agents keeping their '
               'second line.'),
    dict(id='apanel-3', direction=DP, title='Panel: full-screen dashboard', run=apanel3,
         notes='ctrl+b opens an htop-like screen: a stacked state meter, totals, a sortable table (#, STATE, TIME, '
               'TOKENS, the sorted header in orange with ↓), and a live preview of the selected agent\'s transcript '
               'under it. Paints the header row, the selected row and the key bar; esc goes back to the chat.'),
    dict(id='aswitch-1', direction=DS, title='Switch in: full-screen, read-only', run=aswitch1,
         notes='enter on an agent opens its whole transcript full-screen: the brief from h7 on a dark apricot band, '
               'its steps as tool lines, live. A painted ember header bar ("viewing agent 4/15: … · running · '
               'read-only", [ ] prev/next, esc to return), an ember rail down the left and "agent 4/15" in the '
               'status line mean you never mistake it for the main chat. The input becomes a read-only notice.'),
    dict(id='aswitch-2', direction=DS, title='Switch in: full-screen, you can talk to it', run=aswitch2,
         notes='Same screen, but the input is addressed to the agent ("to agent 4", ember border and ❯): your message '
               'lands in its transcript as your orange band and it answers. When the agent you step to is waiting, '
               'its approval or question box replaces the input right there. [ ] step through agents.'),
    dict(id='aswitch-3', direction=DS, title='Switch in: peek split under the chat', run=aswitch3,
         notes='enter peeks instead: the agent\'s transcript opens in a 15-row split under your chat, behind an '
               'ember rule ("peek · agent 4/15: … · running") and an ember rail. The input stays the main chat\'s; '
               '[ ] change the agent being peeked at, esc closes.'),
    dict(id='aneed-1', direction=DN, title='Needs you: its box pops up in your chat', run=aneed1, ev=EV_NEED,
         notes='The approval-1 box takes the input\'s place as soon as an agent needs you, with "from agent 2 · '
               'write users migration" on its top edge; your draft is kept. With two at once it says "1 of 2" and '
               'lists the next under the options; answering one opens the next, and each leaves a one-line record.'),
    dict(id='aneed-2', direction=DN, title='Needs you: orange badge, open and switch in', run=aneed2, ev=EV_NEED,
         notes='Nothing interrupts: an orange " 2 waiting " badge (a small painted chip) appears in the status line. '
               'ctrl+b, tab to the waiting filter, enter switches into the agent where its box replaces the input; '
               '] jumps to the next waiting agent. The badge empties as you answer.'),
    dict(id='aneed-3', direction=DN, title='Needs you: an inbox you clear one by one', run=aneed3, ev=EV_INBOX,
         notes='Requests queue in an inbox line above the input ("◆ inbox 2 · 1 agent 2 needs approval: … · 2 agent 6 '
               'asks: …"), oldest first, without popping up. ctrl+n opens the next one as the usual box tagged '
               '"inbox 1 of 3"; answering opens the next until "✓ inbox clear".'),
    dict(id='tasks-1', direction=DT, title='Todos at scale: grouped tree in the popup', run=tasks1,
         notes='todo-1\'s popup with the 14-item plan. Each delegated item names its agent with a mini progress rule '
               '(or "3 agents" when split); its state comes from its agents (spinner, orange ◆ when one waits on '
               'you, red × when one failed). → opens the agent\'s own todos nested under the item, ← closes.'),
    dict(id='tasks-2', direction=DT, title='Todos at scale: plan and agents tabs', run=tasks2,
         notes='The same popup with two tabs on its edge: the plan ("4/14") and the agents (all their todos '
               'together). enter on a plan item '
               'drills into its agent\'s list (current step, todos, the plan item it serves); [ ] steps between '
               'agents; esc goes up to the agents tab, one row per agent with a bar and the todo it is on.'),
]


def build(p):
    st = state(ags=mk_agents(p.get('ev', EV0)))
    tl = TL(p, st)
    p['run'](tl)
    return tl, write_page(p, tl)


def main():
    out = open(sys.stdout.fileno(), 'w', encoding='utf-8', closefd=False)
    dump = '--dump' in sys.argv
    only = sys.argv[sys.argv.index('--dump') + 1] if dump else None
    want = [float(x) for x in sys.argv[sys.argv.index('--at') + 1].split(',')] if '--at' in sys.argv else []
    for p in PAGES:
        if only and p['id'] != only:
            continue
        tl, page = build(p)
        print(f"{p['id']}: {len(tl.frames)} frames / {tl.t / 1000:.1f}s, {len(page) // 1024} KiB", file=out)
        if dump:
            acc = 0
            for grid, d_ in tl.frames:
                while want and acc / 1000 >= want[0]:
                    print(f"===== {p['id']} t={acc / 1000:.1f}s", file=out)
                    print(text_of(grid), file=out)
                    want.pop(0)
                acc += d_
    probs = PROBLEMS + WARN
    for w in probs[:40]:
        print('PROBLEM', w, file=out)
    print(f'{len(probs)} problems', file=out)
    return 1 if probs else 0


if __name__ == '__main__':
    sys.exit(main())
