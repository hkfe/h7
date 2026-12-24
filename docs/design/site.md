# h7.adam.lol: design direction

What the site looks like and sounds like, the page map, and who owns which
file. The base stylesheet (`site/style.css`) implements the tokens below.
`/design/specimen` shows every one of them on one page (it is not indexed).

## What is wrong today

![The landing page, desktop: a replayed terminal session, then the install command and three columns](images/before-landing.png)

- **The landing page has no headline.** The `h1` is screen-reader only.
  The first thing you see is a scripted terminal replay (`site.js`, 550
  lines) that types out a session. It is drawn faithfully, but it is still
  a fake terminal animation, and it says nothing until it has played.
- **Everything is monospace.** Body copy, headings and nav are all one mono
  face at nearly one size, so nothing leads. Long paragraphs in mono read
  slowly.
- **It does not use the brand.** The pixel logo in `docs/brand` is
  nowhere; the favicon is the text "h7". There is no header, so no way to
  the docs except the footer.
- **The real screenshots are unused.** `docs/images/readme/*.png` are
  real frames of today's TUI; the site shows none of them.
- **The facts are three identical columns with a dot each**, which is the
  template look we are avoiding.
- **An ember glow** sits under the terminal and the docs window.
- **Mobile.** The replay is cut off on the right; the install command is
  truncated; the docs put 30 nav links before the page; the docs pages are
  wider than the phone (the search results list sticks out 120px), so the
  whole page scrolls sideways.
- **The docs mimic a terminal window** (title bar, `> ` before every
  `h1`). Fine as a nod, tiring as a reading surface.
- **The docs miss the plugin API.** `docs/plugins/*.md` (what is core,
  the manifest, the contract, the API) are not on the site.
- **The screenshots' thread title is "Fake answer".** fake-claude's
  default reply became the chat's title when the README frames were
  rendered. Re-rendering needs cargo (`clients/tui/scripts/render-readme-images.tsx`
  with a `complete` set for the title). The README frames that were in
  `site/img/shots/` had their title row cropped off for that reason; the
  landing's frames in `site/img/landing/` are drawn again with a real
  title and replace them.

<img src="images/before-landing-mobile.png" width="260" alt="The landing page on a phone: the terminal is cut off on the right and the install command is truncated">
<img src="images/before-docs-mobile.png" width="320" alt="The docs index on a phone: a wall of nav links before the content, and a page wider than the screen">

## Direction

An editorial page about a terminal app. The product is shown by real
frames of it; the page around them is calm type on the TUI's own black,
with the ember accent used sparingly. One idea per section. No decoration
the TUI itself would not have.

### Type

No web fonts: nothing to download, no flash, the CSP stays `font-src 'self'`.

| Role | Stack (`style.css`) |
| --- | --- |
| Text (`--sans`) | `-apple-system, BlinkMacSystemFont, "Segoe UI Variable Text", "Segoe UI", system-ui, Roboto, "Helvetica Neue", Arial, sans-serif` |
| Headings (`--display`) | the same, with `"Segoe UI Variable Display"` for the Windows optical size |
| Literal (`--mono`) | `ui-monospace, "Cascadia Mono", "Cascadia Code", "SF Mono", Menlo, Consolas, "DejaVu Sans Mono", "Liberation Mono", monospace` |

Mono is for what you type or read off the screen: commands, keys, paths,
config, and the small `.label` lines. Everything else is sans.

Scale: a major third (1.25) from 17px. Headings are weight 600 with slight
negative tracking; body is 400.

| Token | px | Use | Line height |
| --- | --- | --- | --- |
| `--fs-2xl` | 34 to 54 (fluid) | the landing's one headline | 1.15 |
| `--fs-xl` | 30 to 34 (fluid) | page `h1` | 1.15 |
| `--fs-lg` | 27 | `h2` | 1.3 |
| `--fs-md` | 21 | `h3`, `.lede` | 1.3 / 1.45 |
| `--fs-base` | 17 | body | 1.6 |
| `--fs-sm` | 15 | captions, code blocks, nav, footer, tables | 1.6 |
| `--fs-xs` | 13 | `.label` (mono) | 1.6 |

No other sizes, with one exception: inline `code` is 0.9em and `kbd` 0.85em
of the text around them, so mono sits at the same visual size as the
proportional face in any step. Prose is at most `--measure` (68ch) wide.

### Space and grid

A 4px base: `--s1` 4, `--s2` 8, `--s3` 12, `--s4` 16, `--s5` 24, `--s6` 32,
`--s7` 48, `--s8` 64, `--s9` 96, `--s10` 128. Use only these.

- Between blocks of prose: 16. Before a heading: 48. Heading to its text: 12.
- Between landing sections: 96 on desktop, 64 on phones.
- Page edge: 24 on phones, 32 from 720px. Content is at most 1120px
  (`.wrap`).
- `.grid` is 12 columns with 24px gutters; children span all 12 below
  720px, and `.span-3` to `.span-9` above. Left-aligned by default:
  nothing is centred except a lone button inside its own box.

### Palette

The TUI's ember palette (`clients/tui/src/ui/theme.ts`, `FALLBACK`).
Contrast against `--bg`; `devtools/docs/tests` checks the text tokens.

| Token | Hex | Role |
| --- | --- | --- |
| `--bg` | `#0c0c0c` | the page |
| `--raised` | `#141414` | code blocks, command boxes |
| `--faint` | `#1f1f1f` | hover and selected rows, `kbd` |
| `--hair` | `#262626` | rules, borders, the screenshot frame |
| `--t0` | `#ececec` | headings, strong (16.6:1) |
| `--t1` | `#cccccc` | body (12.2:1) |
| `--t2` | `#8c8c8c` | captions, meta, footer (5.8:1) |
| `--t3`, `--t4` | `#5f5f5f`, `#363636` | never text: ornaments, borders |
| `--accent` | `#ff8f40` | focus ring, the current page, one primary action per view (8.6:1) |
| `--accent-dim` | `#a8602e` | link underlines |

The accent is a signal, not a fill: no orange headings, no orange
section backgrounds, no orange code, no gradients, no glows, no shadows.
Inline code is `--t1` on `--faint`, no border (only `kbd` has one), and
short code never wraps, so a flag like `--no-path` or `/usage` stays whole.
Code over 24 characters gets `.long` from the docs build: it wraps at its
spaces and after each inner `/` (a `<wbr>`), and anywhere only when a part
is still wider than the line. Code blocks are `--t1` on `--raised`; a block
of shell commands wraps the same way instead of scrolling.

### Screenshots

- Only real frames of the TUI (or, later, the web client). Never a mock,
  never a typed-out animation. Today's are `site/img/landing/{chat,approval,threads}`
  (1176px wide) and their `-phone` crops: WebP (lossless) with the PNG as fallback,
  unless the WebP comes out larger, as the threads frames do; then the
  PNG alone.
- Shown as they are, in `.shot`: a 1px `--hair` border, the 6px radius,
  nothing else. No fake window buttons, tilt, glow or device frame.
- Always `width` and `height` (no layout shift), `loading="lazy"` except
  the first one on a page, and alt text that says what happens in the
  frame, not "screenshot of H7".
- A `figcaption` in `--t2` says what to notice, in one sentence.
- On phones a 128-column frame is too small to read at the screen width.
  Draw the same moment again at 50 columns (about 0.8 scale at 390 wide) and serve it with
  `<source media="(max-width: 719px)">` (with its own `width` and
  `height`), so the frame fits the screen and nothing scrolls sideways.
  When 50 columns would cut text the caption or the reader needs, draw
  that frame wider, up to 60 columns (about 0.7 scale at 390 wide), so
  the text shows whole.
- New frames: headless only (`render-readme-images.tsx`, which needs a
  cargo build of h7-server and fake-claude). Do not recapture from a real
  desktop. Never show the test harness's "Fake answer" title: a
  `fake-claude.control.json` with `{"complete": "..."}` in the project
  folder names the chat. The landing's frames in `site/img/landing` are
  that world at 128x42 cells, drawn to PNG with `h7-snap render` and
  cropped to what the caption is about. On phones a frame is never the
  whole window: the chat is 50 columns, cut after the first edit's diff;
  the approval is 60 columns, the "waiting for you" row and the
  `Bash command` box under it, so all five
  answers show whole; the threads list is 50 columns, as it is. There
  they run to the screen's edges, on the landing page and in the docs,
  so the text is as large as the width allows.

### Voice

Plain, specific, confident. Say what happens on screen, name the command,
the key and the file. British spelling, as the docs (colour). Sentence
case headings. No exclamation marks, no emoji, no claims we cannot point
at (no user counts, logos, testimonials or benchmarks). "H7" is the
product, `h7` the command. Preview status is said once, plainly, not
hidden.

| Don't | Do |
| --- | --- |
| Supercharge your workflow with seamless multi-agent orchestration. | Close the terminal and the turn keeps going. Open the chat again, from one window or several, and it is still live. |
| Enterprise-grade, secure approvals. | When Claude asks to run a tool, the input box turns into the question: `1` allows, `2` allows for the session, `n` says no. |
| An infinitely extensible plugin ecosystem. | The right side of the status line, the threads list and the screensaver are Luau plugins. Edit them or turn them off. |
| Get started in seconds! | `curl -fsSL https://raw.githubusercontent.com/hkfe/h7/staging/packaging/install/install.sh \| sh` checks the download against `SHA256SUMS` and installs into `~/.h7`. |
| Works with everything you already love. | It runs the real `claude` CLI, so your settings, `CLAUDE.md`, MCP servers, commands and skills apply. A folder that brings its own `.claude/settings.json` or `.mcp.json` gets only your user settings, and no MCP servers, until you trust it. |

Banned words: supercharge, unleash, next-generation, seamless, effortless,
revolutionize, blazing, powerful, robust, cutting-edge, game-changing.

## Page map

| URL | Source | Owner |
| --- | --- | --- |
| `/` | `site/index.html` | landing |
| `/docs` | `render_index` in `devtools/docs/h7docs/render.py` | docs |
| `/docs/guide/{install,first-thread,keys,config,plugins,update,troubleshooting}` | `docs/guide/*.md` | docs |
| `/docs/plugins/*` (the registry: one page per plugin) | `plugin-registry`, `h7docs/plugins.py` | docs |
| New: the plugin API, e.g. `/docs/api/{core-and-plugins,manifest,contract,api}` | `docs/plugins/*.md` (`api.md` is generated: render it, do not edit it) | docs |
| Optional: `/docs/guide/{packages,docker,backends}` | `docs/{packages,docker,backends}.md` | docs |
| `/design/specimen` | `site/design/specimen.html` | shared (S0) |
| `/install.sh`, `/install.ps1` | copied by `scripts/site-build.sh` | unchanged |

The landing page: a headline that says what H7 is, the install command,
then one section per idea (chats outlive the window; every thread in one
list; approvals in the chat; built on your own Claude Code; plugins), each
with a real frame or a concrete command. Not a feature grid.

## Who owns what

Each lane edits only its own files. Shared files change only when a lane
cannot do without it, in a small, separate commit that says why.

**Landing lane**

- `site/index.html` (keep the `site-header` and `site-footer` marker
  blocks; refill them with `python devtools/docs/h7docs/chrome.py site/index.html`)
- `site/landing.css` (today: the old landing styles, moved out of the base)
- `site/site.js` (the replay; delete or replace it)
- `site/img/landing/` (new, landing-only pictures)

**Docs lane**

- `site/docs.css`, `site/docs.js`
- `devtools/docs/build.py`, `devtools/docs/h7docs/{render,markdown,model,plugins}.py`,
  `devtools/docs/tests/` (keep `ChromeTest` and `ContrastTest` passing)
- the plugin API section (`docs/plugins/*.md` as sources; content
  changes only to fix what breaks rendering)
- `site/img/docs/` (new, docs-only pictures)
- known bugs to fix: the search results list overflows on phones; the
  nav comes before the page on phones

**Shared (S0): touch minimally**

- `site/style.css`: tokens, type, layout, header, footer, `.prose`,
  `.cmd`, `.button`, `.shot`, `.label`, `.lede`, `kbd`, tables
- `devtools/docs/h7docs/chrome.py`: the header and footer HTML; the docs
  pages call it, static pages hold a copy (a test checks the copies)
- `site/favicon.svg`, `site/img/h7-mark.svg` (the pixel logo, traced from
  `docs/brand/h7-logo-512.png`), `site/img/apple-touch-icon.png`
- `site/img/landing/` (the optimised screenshots)
- `site/design/specimen.html`, `site/design/specimen.css`, this file
- `vercel.json`, `scripts/site-build.sh`, `.github/workflows/site.yml`

## Rules for every page

- Load `/style.css` first, then the page's own stylesheet. No inline
  `style=` or `<script>`: the CSP (`vercel.json`) blocks them.
- Link every stylesheet and script with `?v=` and a hash of the file:
  `vercel.json` caches CSS and JS for a day but HTML not at all. The docs
  pages get it from `chrome.asset`; after changing a CSS or JS file, run
  `python devtools/docs/h7docs/chrome.py site/index.html site/design/specimen.html`
  (a test fails until you do).
- No external requests: fonts, scripts, analytics, images are all ours.
- One `h1`, headings in order, `main id="content"` (the skip link targets
  it), visible focus, every image with `alt` (empty only if decorative).
- Pages work without JavaScript; scripts only add (copy buttons, search).
- Check at 390px and 1440px wide, headless.
