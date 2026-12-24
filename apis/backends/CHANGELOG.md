# Changelog: Backends

Changes to the Backends service (`h7:GetService("Backends")`). The format is
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/). The version is the
service's own (design spec §4.4): a removal or a changed signature needs a
major bump, an addition a minor one, and a scope change a bump.

## [2.1.0] - unreleased

### Added

- `Backends:Usage(id)`: how much of its plan a backend has used, asked now.

## [2.0.0] - unreleased

### Added

- The Backends service, first version of plugin API v2. Sees which agent CLIs are available and what they can do.
