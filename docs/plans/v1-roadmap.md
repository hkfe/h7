# H7 roadmap to 1.0

This is the plan from 0.5.0 to 1.0.0. Each wave is one minor release with a
theme, its scope and an exit bar. A wave ships when its exit bar passes, not
on a date. Estimates are rough and only for ordering.

The GitHub Project mirrors this file: one item per milestone, with a **Wave**
field (0.5 to 1.0). This file is the source of truth; change it by PR.

## What 1.0 means

1.0 is all three of these at once:

1. **A stable plugin API.** The 0.5 plugin system is frozen under semver.
   An H7 upgrade never breaks a published plugin that only uses stable APIs.
2. **A public launch.** A stranger can find H7, install it on any of the three
   systems with a signed installer, follow the docs, and publish a plugin to an
   open registry.
3. **Every supported client and backend is first class.** The TUI, the web
   client, the desktop apps and the mobile app all show the same chats and
   approvals. Claude, Codex, Gemini and OpenCode are supported, not
   experimental, with the differences between them written down.

Two rules hold in every wave:

- **The approval card always shows the real input**, drawn by the core, on
  every client. No plugin, theme or client can hide or change it.
- **H7 drives the real CLIs.** It never impersonates a vendor's client or uses
  a subscription login outside that vendor's own CLI.

## The waves at a glance

| Wave | Theme | Status |
|---|---|---|
| 0.5 | Plugins v2 | In progress (phases A and B done, C running) |
| 0.6 | Hardening and process | Next |
| 0.7 | Web client stable, remote access | Planned |
| 0.8 | Backends out of experimental | Planned |
| 0.9 | Desktop apps | Planned, starts with a decision |
| 0.10 | Mobile | Planned |
| 1.0 | API freeze and launch | Planned |

0.6 comes first because every later wave adds surface on top of 0.5, which is
a large rewrite. Waves after 0.6 can overlap where they touch different code,
but each still ships in this order.

## 0.5: Plugins v2 (in progress)

The spec is `2026-12-19-h7-050-design.md` (PR #690) and its plan outline.

- Track R: drafts, the editable queue, steering (behind a probe), environments
  per thread, usage-limit resume, crash receipts, safer updates.
- M0 to M9: `apis/` and codegen, the authoring CLI, one Luau VM per plugin with
  reactive values, the 27 services, server-rendered plugin UI on protocol 8,
  the package manager with signing, tools over MCP, the defaults ported,
  the registry and plugin docs.
- M10: v2 into staging, pre-releases for at least a week, then 0.5.0.

**Exit bar:** the parity ledger is complete (no v1 behaviour lost), every
default plugin runs on v2, the 20 official plugins are published and signed,
and 0.5.0-pre has run a week without a new crash.

## 0.6: Hardening and process

Make 0.5 solid and make the repo ready for collaborators.

**Reliability and performance**
- A soak test: the server runs for 24 hours with scripted fake-claude chats,
  restarts and plugin reloads, and its memory and handle counts stay flat.
- Budgets in CI: startup time, memory per idle thread, per-plugin load time
  (M3.8's harness), TUI frame time.
- Crash-free sessions as a number: crash receipts (R5) counted per release.
- The same results on Windows, macOS and Linux: e2e and snapshot runs on all
  three for every release.
- Steering: handle the extra turn after a stopped steer (PR #740's finding) or
  use the CLI's interrupt options, then turn it on.

**Review debt**
- The Codex review round owed on every 0.5 PR, plus fixes.

**Collaborators and process**
- CONTRIBUTING rewritten for outside contributors: setup on each system,
  the layout rules, how to run only affected tests, how review works.
- Issue templates, triage labels, a `good first issue` set.
- Branch rules and CODEOWNERS reviewed now that there are collaborators.
- A release rhythm: who cuts releases, what goes in a patch, how hotfixes work.
- CI under 8 minutes median on PRs (sharding, PR #739, plus caching).

**Exit bar:** a 24-hour soak passes on all three systems, every budget has a
CI job, the Codex catch-up is done, and an outside contributor has landed a PR
using only the docs.

## 0.7: Web client stable, remote access

`h7 web` (PR #758) becomes a supported client, then reachable from another
device.

**Web client**
- Parity with the TUI: plugin UI (protocol 8 views), the queue, steering,
  forks, groups, the plan, usage, settings.
- Themes from plugins, a light theme, the review fixes from the gallery (code
  ligatures off, Deny always visible, path wrapping, line counts).
- Accessibility: keyboard-only use, screen reader labels, contrast.
- The approval invariant tested in the browser, like the TUI's.

**Remote access** (the base for 0.9 and 0.10)
- Pairing a device with a one-time code; per-device tokens you can revoke.
- An encrypted connection that works without opening ports (a relay or a
  tunnel; decided in the wave's first task).
- Remote approvals need a recent unlock on the device; the server logs which
  device approved what.
- A security review of the whole remote path before release.

**Exit bar:** every TUI feature works in the browser, a paired phone browser
can answer an approval through the relay, and the security review has no open
high findings.

## 0.8: Backends out of experimental

**Scope**
- Codex: finish PR #742 (or its successor) on top of the `Backends` registry;
  no Claude calls inside Codex threads.
- Gemini, OpenCode and ACP agents: chats, approvals, resume, usage, limits.
- A capability matrix per backend in the docs, and plugins that read caps
  instead of names.
- Drift recordings per backend (like `devtools/drift` for Claude) and a CI
  job that flags a CLI change.
- Per-thread backend choice in every client.

**Exit bar:** each backend passes the same conformance suite through
fake CLIs, has a drift recording for its current version, and has run a week
on nightly without a backend-specific crash.

## 0.9: Desktop apps

**First task: decide the approach.** A spike compares wrapping the web client
(Tauri or Electron) with fully native apps, on download size, memory, how
native it feels, auto-update, and the cost of keeping parity. The decision is
written up before any app code.

**Scope**
- Windows and macOS apps (Linux if the approach gives it cheaply) that start
  or attach to the local h7-server.
- Tray or menu bar presence, system notifications for "needs you", deep links
  into a chat.
- Signed and notarised builds with auto-update, tied to the H7 release.

**Exit bar:** signed apps install and update on Windows and macOS, and show the
same chats as the TUI and web client at the same time.

## 0.10: Mobile

**Scope**
- iOS and Android apps over 0.7's remote access: the chat list, reading chats,
  answering approvals, sending and queueing messages.
- Push notifications when a thread needs you, without the server exposing a
  port.
- The approval card on a phone still shows the full real input, with nothing
  truncated silently.

**Exit bar:** both apps are in TestFlight and the Play testing track, can
answer an approval from a home machine, and push arrives within seconds.

## 1.0: API freeze and launch

**Scope**
- The plugin API frozen: every `apis/` entry marked stable or experimental;
  the semver gate blocks breaking a stable one.
- The registry open to outside authors: publishing, review for first publish
  and new scopes, signing, yanking.
- Signed installers on every system, package managers up to date (winget,
  Homebrew, Scoop, apt).
- The site and docs at h7.adam.lol complete: guides for each client and
  backend, the plugin reference, migration from 0.x.
- A full security review (approval gate, sandbox, remote access, the registry).
- 1.0.0-rc builds for at least two weeks.

**Exit bar:** two weeks of rc with no release-blocking bug, every exit bar of
the earlier waves still passing, and the security review closed.

## Open decisions

| Decision | Decided in |
|---|---|
| Relay or tunnel for remote access | 0.7, first task |
| Desktop app approach (web wrapper or native) | 0.9, first task |
| Whether Linux gets a desktop app for 1.0 | 0.9 |
| The `h7.dev` brand text in the TUI and Discord, now that the site is h7.adam.lol | 0.6 |
| Which backends are "supported" at 1.0 if one lags | 0.8 exit review |
