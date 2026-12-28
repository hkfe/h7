# Changelog: Tools

Changes to the Tools service (`h7:GetService("Tools")`). The format is
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/). The version is the
service's own (design spec §4.4): a removal or a changed signature needs a
major bump, an addition a minor one, and a scope change a bump.

## [2.0.0] - unreleased

### Added

- The Tools service, first version of plugin API v2. Gives the agent new tools: {tools}.
- H7 0.5.0 refused a plugin.toml that declares `[tools.<name>]` or `tools`
  in `[services]`. The next H7 serves the tools to Claude Code threads over
  MCP.
- `[tools.<name>] input`: the tool's JSON Schema, inline in plugin.toml.
- `ToolContext.Session` holds only the thread's `Id`; `AgentId` is always nil.
