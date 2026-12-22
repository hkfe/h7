# git

The folder's git branch at the right of the top line, for each window:

    h7.dev  fix the login button                      feature/login ●3 ↑2

- `●3`: three changed files (staged, unstaged or untracked). `show_counts = false` shows `●` alone.
- `↑2 ↓1`: commits to push and to pull. `show_ahead_behind = false` hides them.
- `@3f9a2c1`: a detached head. `rebasing !2`: an operation under way, with conflicted files.

Both settings can be set per repository in its `.h7/config.toml`.

Screenshots: `assets/clean.png`, `assets/dirty.png`.
