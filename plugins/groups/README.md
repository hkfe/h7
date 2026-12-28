# groups

Threads grouped by repository, folder or tag. The threads list (the agents
plugin) shows a heading per group when there are two or more.

- `/group`: how threads are grouped, and this thread's group and tags.
- `/group by repo|folder|tag|none`: kept across restarts. `/group by
  default` goes back to the `by` setting.
- `/tag <name>`: tag this thread's chat; `/tag -<name>` removes the tag;
  `/tag` alone lists them. At most 8 tags of letters, digits, `_`, `.` and
  `-`, each up to 32 characters.

By repository, a linked worktree counts as its main repository, and the
group is labelled `owner/name` from the origin remote, else with the
repository's folder name. By tag, a thread goes under its first tag.

## Settings

- `by`: `repo` (default), `folder`, `tag` or `none`.

## For other plugins

groups exports (see `src/exports.luau`):

- `Groups`: every group by its label, live: `{ Name, Chats }`, with the
  chat ids in thread order.
- `GroupOf(chatId)`: the group of a chat, or nil.

```luau
-- plugin.toml: [dependencies] groups = "^1.2"
local Plugins = h7:GetService("Plugins")
local groups = Plugins:Get("groups")
```

Screenshot: `assets/groups.png`.
