# Plugin API reference

Every service a plugin gets with `h7:GetService(name)`, by set. A plugin
declares each one it uses under `[services]` in its `plugin.toml`.

- [Shared types and the h7 global](shared.md)
- [The test harness](testing.md)

## core

| Service | Version | What it is |
|---|---|---|
| [UI](ui.md) | 2.0.0 | Draws bars, panels, floats, screens and chat-row decorations in H7's windows |
| [Input](input.md) | 2.0.0 | Adds commands and key maps |
| [Theme](theme.md) | 2.0.0 | Reads the colour theme and motion settings |
| [Sessions](sessions.md) | 2.1.0 | Your threads |
| [Chat](chat.md) | 2.0.0 | Your chats |
| [Settings](settings.md) | 2.0.0 | Reads its own settings |
| [Storage](storage.md) | 2.0.0 | Keeps its own data |

## capability

| Service | Version | What it is |
|---|---|---|
| [Net](net.md) | 2.0.0 | Connects to {hosts} |
| [Exec](exec.md) | 2.0.0 | Runs these programs on your computer: {programs} |
| [Fs](fs.md) | 2.0.0 | Uses files on your computer |
| [Secrets](secrets.md) | 2.0.0 | Uses the secret settings you enter, sent only to the hosts each one lists |
| [Notify](notify.md) | 2.0.0 | Shows notifications from your operating system |
| [Presence](presence.md) | 2.0.0 | Shows what you do in H7 on your {providers} profile |
| [Clipboard](clipboard.md) | 2.0.0 | Copies text to your clipboard |

## plugin

| Service | Version | What it is |
|---|---|---|
| [Plugins](plugins.md) | 2.0.0 | Uses the plugins it depends on |
| [Tasks](tasks.md) | 2.0.0 | Runs timers and background tasks |
| [Log](log.md) | 2.0.0 | Writes to its log |

## power

| Service | Version | What it is |
|---|---|---|
| [Agents](agents.md) | 2.0.0 | Subagents and background threads |
| [Approvals](approvals.md) | 2.0.0 | Tool approvals |
| [History](history.md) | 2.0.0 | The chats stored on this computer |
| [Model](model.md) | 2.0.0 | Asks AI models questions with your account (it may cost you money or usage) |

## extra

| Service | Version | What it is |
|---|---|---|
| [Tools](tools.md) | 2.0.0 | Gives the agent new tools: {tools} |
| [Prompt](prompt.md) | 2.0.0 | Adds context to your next message, shown as a chip you can open or remove |
| [Workspace](workspace.md) | 2.0.0 | Sees which folders and repositories your threads are in |
| [Git](git.md) | 2.0.0 | Git in your threads' folders |
| [Backends](backends.md) | 2.1.0 | Sees which agent CLIs are available and what they can do |
| [Windows](windows.md) | 2.0.0 | Sees which H7 windows are open and what they show |
