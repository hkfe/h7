# Changelog: Plugins

Changes to the Plugins service (`h7:GetService("Plugins")`). The format is
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/). The version is the
service's own (design spec §4.4): a removal or a changed signature needs a
major bump, an addition a minor one, and a scope change a bump.

## [2.0.0] - unreleased

### Added

- The Plugins service, first version of plugin API v2. Uses the plugins it depends on.
- Preview: `Export`, `Get` and `Log` work. The other `manage` members
  (`All`, `Install` and the rest) are not wired to the runtime in H7 0.5.0:
  each throws `h7/unavailable`, and `h7/scope_denied` without the `manage`
  scope. Only
  Official plugins may declare `manage`; H7 refuses to load any other that
  does.
