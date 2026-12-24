# Changelog: Plugins

Changes to the Plugins service (`h7:GetService("Plugins")`). The format is
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/). The version is the
service's own (design spec §4.4): a removal or a changed signature needs a
major bump, an addition a minor one, and a scope change a bump.

## [2.0.0] - unreleased

### Added

- The Plugins service, first version of plugin API v2. Uses the plugins it depends on.
- Preview: in H7 0.5.0 `All`, `Registry`, `Detail`, `SettingsOf`,
  `SaveSettings`, `KeysOf`, `Rebind`, `Grants` and `Revoke` are not wired to
  the runtime: each throws `h7/unavailable`, and `h7/scope_denied` without
  the `manage` scope. Only Official plugins may use `manage`: H7 refuses
  every manage call of any other plugin, and the publish gates refuse a
  community or verified plugin that declares it.
