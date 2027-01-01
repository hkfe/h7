# How we would like reports written

## Layout and length
- Short: one page or less where possible.
- Sections in this order: Summary, Impact, Affected code, Reproduction, Suggested fix.
- One root cause per report. If several call sites share it, list them in one report.

## What every report should state
- The attacker's starting position, as one of: Claude CLI output (or a chat file), a plugin, a repository or folder the user opens, another local user, a network server reached by h7.http, a release or registry download, or a GitHub event seen by a workflow.
- Which invariant from .github/oss-scanner/threat_model.md breaks (for example the approval gate, the plugin sandbox, consent, folder trust, scrubbing).
- The severity, with one sentence saying why, using the scale in threat_model.md.
- The file paths and function names involved, and the commit you looked at.
- The platform if it matters (Windows named pipe or Unix socket, for example).
- What the user has to do for it to happen (install a plugin, trust a folder, approve something). If the user must approve the harmful action itself, say so: that is out of scope.

## Reproduction
- Prefer a Rust test that fails now and passes after the fix, written like the existing tests in the crate.
- Otherwise give exact steps with a temporary H7_HOME and fake-claude. Never the real claude CLI and never ~/.h7.

## Style
- Plain English, short sentences. No Markdown tables.
- Start the title with the component, for example "h7-lua: ..." or "dispatch-bot: ...".
- Do not include secrets, tokens or personal paths in the report.
