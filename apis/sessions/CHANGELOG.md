# Changelog: Sessions

Changes to the Sessions service (`h7:GetService("Sessions")`). The format is
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/). The version is the
service's own (design spec §4.4): a removal or a changed signature needs a
major bump, an addition a minor one, and a scope change a bump.

## [2.1.0] - unreleased

### Added

- `Session:Swap(backend)`, with the new scope `swap`: another coding agent
  goes on with the thread, in place. `Session.Backend` follows it.

## [2.0.0] - unreleased

### Added

- The Sessions service, first version of plugin API v2. Sees your threads: their folder, model, state and what the agent does.
