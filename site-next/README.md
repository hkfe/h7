# site-next: draft of the new h7.adam.lol

A built, static preview of the redesigned website, for review only. Nothing here
is served yet, and `site/` is untouched.

View it locally (paths are absolute, so serve this folder as the root):

    cd site-next
    python -m http.server 8000 --bind 127.0.0.1

Then open http://127.0.0.1:8000/.

Pages: `/` home, `/docs/`, `/plugins/` and one page per plugin, `/status/`,
`/roadmap/`. `/changelog/` is built from CHANGELOG.md by
devtools/docs/changelog.py, not kept here. Alternatives for some home sections are under
`/lab/` (`sec-a` to `sec-e` security, `plug-a`, `plug-b` plugins).

Screenshots are in `_shots/`.

Known before this can ship:

- The home security section shows all five isolation levels alike. 0.6
  enforces the first two; I2 runs as I1 (and says so, #1837), I3 and I4 are
  refused. Do not publish it until they are enforced, or label the planned
  ones.
- The token figure on the home page is a fixed placeholder until
  `/api/tokens` answers.
- This is generated output; folding it into `site/` and the docs and plugin
  library builders is a separate step.
