# Plugin system v2: owner's decisions (ideation rounds, started 2026-12-19)

## Round 1
- Services: Roblox-style getter, `h7:GetService("UI")`, loaded on demand.
- Permissions: declaring a service in plugin.toml IS the permission (one concept). Getting an undeclared service fails; install prompt lists services in plain words.
- Strictness, all of it: `--!strict` + luau-analyze against H7 types; StyLua + selene with H7's rules; registry CI refuses to publish failures; `h7 plugin check` locally (and on save in h7 dev).
- Migration: clean break to API v2. `h7 plugin migrate` codemod; port all defaults and the registry before release; no shims.

## Round 2
- Events: Roblox Signals per service (`:Connect`, `:Once`, `:Wait`, Connection `:Disconnect`).
- UI: declarative + reactive (Fusion/React-style; H7 diffs and redraws).
- Naming: PascalCase, Roblox-like (`Sessions:GetAll()`, `Session.Model`, `ToolCalled:Connect`).
- Launch services: Core set (UI, Input, Theme, Sessions, Chat, Settings, Storage), Capability set (Net, Exec, Fs, Secrets, Notify, Presence, Clipboard), Plugin set (Plugins, Tasks, Log). Power set: owner asked for an explanation, and whether there should be many more services.

## Round 3
- Power set at launch, all four: Agents, Approvals (narrow-only), History, Model.
- Extra services in plan: Tools + Prompt, Workspace + Git, Backends + Windows. (Not chosen: Diff, Usage, Hooks as separate services.)
- Permissions: service + scope (Sessions = read|drive, Fs = paths, Net = hosts); prompt says exactly what.
- No runtime asks: manifest only; more needs a new version and a prompt on update.

## Round 4
- /plugins: lazy.nvim-style full-screen manager; tabs Installed/Browse/Updates/Logs; single keys (i u x d r c l); live progress; details pane.
- Detail page: README + screenshots; services and permissions (plain words, diff since last version, hosts); live health (load time, budget use, errors, log, events); settings form + keys inline.
- Manage: profiling (startup per plugin, slowest handlers, lazy loads) and dev mode (local folder, hot reload, inline check errors). Not chosen: rollback + pin, sync across machines.
- Library: git-backed index + browsable h7.dev/plugins site (search, categories, screenshots, verified badges); publish by PR; CI enforces checks.

## Round 5
- Surfaces, all: chat row decorations (+ custom rows), Neovim-style splits/sidebars, floats + full screens (stacking, focus), bars + segments (status, top bar, composer edges, winbar).
- Components: rich themed set (Text, Row/Column/Stack, List, Tree, Table, Form fields, Tabs, Progress, Spinner, Badge, KeyHint, Markdown, Code, Diff).
- Styling: theme tokens only; strict check rejects raw colours.
- Input: Neovim-like keymaps (modes, leader, chords, which-key hints, conflict detection, user overrides).

## Round 6
- UI runtime: server-side Luau; reactive tree diffed on the server, sent as client-neutral view description; all clients render the same, windows in sync.
- Isolation: one Luau VM per plugin (own budget, crash containment, per-plugin profiling, per-plugin service handles).
- Scope: one instance per plugin for the machine, folder-aware via Sessions/Workspace; per-folder = config only. (Fixes Discord-style "installed but idle" bugs.)
- Loading: lazy by manifest trigger (command, key, event, file type, folder pattern); eager on request; profiler shows load times.

## Round 7
- Layout: fixed (plugin.toml, src/init.luau + src/*.luau, tests/*.spec.luau, README.md, CHANGELOG.md, assets/); check rejects anything else.
- Publish gate, all mandatory: passing tests (headless, fake H7), docs + screenshots, semver + changelog (service/scope changes need a version bump), maintainer review on first publish and on any new service/scope.
- Dev tools, all: `h7 plugin new/check/test`, generated type defs + luau-lsp config, `h7 plugin play` playground, h7.dev/docs/plugins site generated from types.
- Errors: contained + reported (small notice, l for log; repeated failures auto-disable with notice; traces only in log and /plugins).

## Round 8
- Inter-plugin: typed exports declared in manifest; consumers declare dependency; `Plugins:Get("worktree")`; safe cross-VM calls; semver-checked; deps auto-installed.
- Storage: typed stores (DataStore-like Get/Set/Update/Keys), declared schema, per-plugin quota, scopes global / folder / thread, migrations between plugin versions.
- Trust: signed registry builds; tiers Official / Verified / Community shown in /plugins and prompts; local dev = Unverified.
- Repo plugins: config only, narrowing. `.h7/` may recommend plugins (user asked) and set settings; never adds services or widens.

## Round 9
- Tools: `Tools:Register{name, description, schema, handler}`; H7 serves them over MCP per thread; works for other backends too.
- Tool approval: through H7's gate like any tool; manifest may mark read-only (allowed by default); never bypasses.
- Prompt: visible context blocks (`Prompt:Attach`), shown as chips above composer; user can open/remove; nothing hidden.
- Model: any model, no cap (owner trusts the install prompt). Still show per-plugin usage in /usage (observability, not a limit).

## Round 10
- API versioning: per service semver (ui = "^2.1" in manifest).
- Reactivity: Fusion-style (Value, Computed, Observer, ForPairs/ForValues, Spring/Tween).
- Live state: reactive Values everywhere (Session.Status, Session.Model, Windows.Focused, Theme.Current, Settings.x); signals for one-off events.
- Testing: built-in harness (tests/*.spec.luau, describe/it/expect, mock for every service incl. fake clock/net, text render snapshots); `h7 plugin test` = CI.

## Round 11
- First step: written spec, AND decide the plugin list. Owner: "too many unneeded ones; keep things simple with what I like; make our stuff really good." Also: full audit that core isn't too coupled; design an `apis/` folder.
- Proof plugins: agents + status, approvals + git, discord + notifications, dispatch. (Owner has never seen the git plugin in practice; explain.)
- Release: 0.5.0, nightly first; ships when all kept defaults are ported, registry passes checks, docs site up.
- Then: write spec, then full superpowers subagent-driven development.
- Also asked: deep research on nassir90's baude (owner forked it; check latest upstream): features, engineering practice, core backend to borrow. Ideas for 0.5.0 outside plugins. Further core-coupling research.

## Round 12: the plugin list for 0.5.0
- KEEP (port to v2, polish):
  - Proof: agents, status, approvals, git, discord, notifications, dispatch
  - Essentials: chats, models, manager (/plugins), themes, motion
  - Workflow: worktrees, fork, groups
  - Insight: usage, autotitle (NEW: re-run every N minutes or every N prompts, both settings), thinking
  - Flair: working, saver, sparkle
- CUT (delete from repo + registry; stays in git history): search, timeline, celebrate.
- Note: History service stays (usage needs it); the full-text index may become unused once search is cut; audit decides.

## Round 13 (spec open questions, batch 1)
- Q10: Enter queues, ctrl+enter steers.
- Q2: PR follower in git, off by default.
- Q7: registry stays in the h7 monorepo (no separate h7-plugins repo). Rename to plugins/ assumed (owner picked "stay in monorepo" option which included rename).
- Q8: NOT a flag. Continuous PRs into a `v2` branch, then one v2 -> staging merge.
- New ask: every commit/PR I make should be co-authored by an "h7-agent" identity (like Claude's Co-Authored-By).

## Round 14
- Co-author: create a NEW GitHub App "h7-agent" just for co-authoring (dispatch keeps h7-dispatch[bot]). Trailer: `Co-authored-by: h7-agent[bot] <ID+h7-agent[bot]@users.noreply.github.com>`.
- Scope: my commits/PRs AND an H7 product feature (commits Claude makes in H7 threads get the trailer; setting, default on). Not added to dispatch PRs specifically.
- Q1: discord stays opt-in. Q3: sparkle folded into motion (one plugin fewer -> 20 kept).
- Q4: leader ctrl+space. Q5: auto-resume after usage-limit reset ON (with notice).

## Round 15
- Q6: Luau toolchain downloaded on first use (pinned, checksummed, ~/.h7/tools).
- Q11: no spending notice (usage only in /usage).
- Q13: any plugin with the UI service may replace any tool row (owner's choice). Core invariant kept regardless: approval cards are drawn by core and show the real input; no plugin can decorate or replace an approval card (authority rule).
- Q14: inbox in 0.5.x. Q15: canonical tool view lands before v2.
- Q9 (springs client-side presets) and Q12 (Send stays on Sessions): take the spec's proposals.
- h7-agent App created: bot id 371237253; trailer Co-authored-by: h7-agent[bot] <371237253+h7-agent[bot]@users.noreply.github.com>
