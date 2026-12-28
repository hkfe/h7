# h7.adam.lol: design direction

What the site looks like and sounds like, the page map, and which file does
what. The base stylesheet (`site/style.css`) implements the tokens below.
`/design/specimen` shows them on one page (it is not indexed).

## Direction

The homepage is for anyone who has heard of coding agents; the docs are for
people who use H7. Both are bold where they open and calm where you read.

- **The homepage** has one idea: the mark is a block of keys, so whatever you
  can press is a key with the same sides and goes down when pressed. Nothing
  else is boxed. The colours are those of the key: the ember field, the ink
  top, and its shaded sides (`--under`, `--side`). It opens with the
  headline and the mark, then the app at work, the agents, the house rules, the
  default plugins as a keyboard and the install command. No numbered markers,
  no capitals for labels, no small headings above headings.
- **The docs** and the plugin library keep the header, the buttons and the
  large page title. Everything under them is quiet: no movement, no colour but
  links and the current page.
- **Real pictures only.** The product is shown by its own interface. No
  drawn illustrations and no decoration.

### What changes often

H7 is at an early stage. The homepage names no version, date or count, so a
release does not make it wrong. It says plainly what is not in a release yet
("only in the nightly builds for now", "not available to download yet");
check those lines at each release. Docs mark a thing that is not in the
latest release with "In the nightly builds; not in <version>."

### Movement (homepage only)

- `site/motion.js` plays the app at work over the still picture: captures of
  the desktop app on its mock server, one per step, each holding only what
  changed (`site/img/home/film`, listed in `film.json`). It pauses off
  screen and has a Pause button.
- The mark is a block of keys: they rise once, go down under the pointer, and
  a click sends a wave through them. A dot passes between
  Claude and Codex.
- Without JavaScript, or with reduced motion, the page is complete and still.

### Type

Instrument Sans for everything you read, in sentence case;
JetBrains Mono for code and commands. All are our own copies in `site/fonts`
(SIL Open Font License), with system fonts behind them; the CSP stays
`font-src 'self'`. Prose is at most `--measure` (68ch) wide.

### Space and grid

A 4px base: `--s1` 4, `--s2` 8, `--s3` 12, `--s4` 16, `--s5` 24, `--s6` 32,
`--s7` 48, `--s8` 64, `--s9` 96, `--s10` 128. Use only these.

- Between blocks of prose: 16. Before a heading: 48. Heading to its text: 12.
- Page edge: 24 on phones, 32 from 720px. Content is at most 1200px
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

`--ember` (`#ff8f40`) is also a ground: the header on every page and the
homepage's opening, with `--bg` text on it (8.6:1). In running text the accent
stays a signal: no orange headings or code in the docs, no glows.
Inline code is `--t1` on `--faint`, no border (only `kbd` has one), and
short code never wraps, so a flag like `--no-path` or `/usage` stays whole.
Code over 24 characters gets `.long` from the docs build: it wraps at its
spaces and after each inner `/` (a `<wbr>`), and anywhere only when a part
is still wider than the line. Code blocks are `--t1` on `--raised`; a block
of shell commands wraps the same way instead of scrolling.

### Screenshots

- Only real frames of the TUI or the desktop app. A picture of the desktop app
  says that it cannot be downloaded yet. The docs' are `site/img/landing/{chat,approval,threads}`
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
  folder names the chat. The frames in `site/img/landing` are
  that world at 128x42 cells, drawn to PNG with `h7-snap render` and
  cropped to what the caption is about. On phones a frame is never the
  whole window: the chat is 50 columns, cut after the first edit's diff;
  the approval is 60 columns, the "waiting for you" row and the
  `Bash command` box under it, so all five
  answers show whole; the threads list is 50 columns, as it is. There
  they run to the screen's edges in the docs,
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

| URL | Source |
| --- | --- |
| `/` | `site/index.html` |
| `/docs` | `render_index` in `devtools/docs/h7docs/render.py` |
| `/docs/guide/*` | `docs/guide/*.md` |
| `/docs/plugins/*` (writing plugins) | `docs/plugins/guide/*.md`, `docs/plugins/{manifest,core-and-plugins}.md` |
| `/docs/plugins/api/*` | `docs/plugins/api/*.md`, written by apigen: do not edit them |
| `/plugins` (the plugin library) | `devtools/docs/h7docs/library.py`, from the index of `plugins/` |
| `/design/specimen` | `site/design/specimen.html` |
| `/install.sh`, `/install.ps1` | copied by `scripts/site-build.sh` |

`docs/plugins/api.md` and `contract.md` describe the retired v1 plugin API and
are not on the site. The old `/docs/api/*` addresses redirect (`vercel.json`).

## Files

| File | What |
| --- | --- |
| `site/style.css` | tokens, type, header, footer and shared parts, for every page |
| `site/index.html`, `landing.css`, `site.js`, `motion.js`, `img/home/` | the homepage |
| `site/docs.css`, `site/docs.js`, `devtools/docs/` | the docs and the plugin library |
| `devtools/docs/h7docs/chrome.py` | the header and footer; static pages hold a copy, which a test checks |
| `site/design/` | the specimen |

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
