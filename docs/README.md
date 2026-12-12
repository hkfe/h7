# Documentation

Two kinds of documentation live here. Keep them apart.

| Folder | What | Published |
|---|---|---|
| `docs/book/` | User documentation: install, the window, the CLI, backends, plugins, security. An [mdBook](https://rust-lang.github.io/mdBook/). | Yes, at `/docs/` on the website. |
| `docs/superpowers/` | Internal design documents: specs and milestone plans. | **Never.** Nothing in the site build reads this folder. |
| `site/` | The landing page: hand-written `index.html`, `style.css`, `hour.js`. | Yes, at `/`. |

Rules for anything published:

- No internal planning content, no names, emails or home paths.
- No links to source files in the repository (it is private). Link releases
  only once they exist.
- Features not merged into `staging` are marked **Coming in v0**, not
  documented as available.
- No Node or Python in the toolchain: mdBook is a Rust binary, the landing
  page is static HTML and CSS.

## Book layout

- `docs/book/book.toml`: configuration. The book builds into `site/docs/`
  (ignored by git), so one static site serves `/` and `/docs/`.
- `docs/book/src/SUMMARY.md`: the table of contents. Every page must be listed.
- `docs/book/theme/h7.css`, `docs/book/theme/hour.js`: the theme, matching the
  landing page (`site/style.css`, `site/hour.js`; keep `hour.js` identical in
  both places).
- `docs/book/src/changelog.md` includes the root `CHANGELOG.md`.
- The CLI reference (`cli.md`) mirrors the clap definitions in
  `crates/h7/src/main.rs`, `crates/h7/src/cmd/` and `crates/h7/src/tui/mod.rs`.
  Update it with any flag change.

## Preview locally

Install the pinned mdBook (0.5.4) and a Rust static file server once:

```sh
cargo install mdbook --version 0.5.4 --locked
cargo install miniserve --locked
```

Build the book and serve the whole site (landing page and docs together):

```sh
mdbook build docs/book                              # writes site/docs/
miniserve site --index index.html -p 8788           # http://127.0.0.1:8788/
```

While editing, rebuild on every change in a second terminal:

```sh
mdbook watch docs/book
```

`mdbook serve docs/book` also works for the book alone, but serves it at `/`
rather than `/docs/`, so links to the landing page do not resolve there.

Before you push, run what CI runs:

```sh
MDBOOK=mdbook bash scripts/build-docs.sh    # build with your installed mdbook
mdbook test docs/book
bash scripts/check-site-links.sh site       # every relative link resolves
```

## CI

`.github/workflows/docs.yml` runs on pull requests and pushes that touch
`docs/book/`, `site/`, `CHANGELOG.md`, `vercel.json` or the two scripts. It
builds the book with the pinned mdBook (`scripts/build-docs.sh` downloads the
official linux x86_64 release and verifies its SHA-256), runs `mdbook test`,
and checks every relative link in the built site. It is separate from the
main CI workflow.

## Deploy

The site is meant for Vercel, configured by `vercel.json` at the repository
root. Nothing is deployed yet.

- Framework preset: **Other**. Root directory: the repository root.
- Build command: `bash scripts/build-docs.sh` (from `vercel.json`). It downloads
  mdBook 0.5.4 for linux x86_64, checks its SHA-256, and runs
  `mdbook build docs/book`. No install step.
- Output directory: `site`.
- `vercel.json` also sets clean URLs, cache headers and security headers. The
  landing page's Content-Security-Policy allows only same-origin scripts and
  styles; `/docs/` additionally allows inline scripts and styles, which
  mdBook's generated pages need.

To change the mdBook version, update `MDBOOK_VERSION` and `MDBOOK_SHA256` in
`scripts/build-docs.sh` (the checksum of
`mdbook-v<version>-x86_64-unknown-linux-musl.tar.gz` from the mdBook release),
and the version in this file.
