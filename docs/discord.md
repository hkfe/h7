# Discord Rich Presence

The `discord` plugin shows what you do in H7 on your Discord profile, one card for all your threads:

- `Coding with Claude`, or `Working on <title · folder>` if you let it (see Privacy);
- `Running Bash`, `Working`, `Waiting for you` or `Idle`, then `· 2 agents` when other threads work too;
- the time since that began;
- the h7 logo.

The card is about the thread that waits for you, else one that works, else the one a window shows. It changes as soon as a turn starts or ends, a tool runs, an approval or question comes, or you switch threads. It goes away when no H7 window is open and nothing works.

It works with whichever Discord desktop app is running: Stable, PTB or Canary.

## Install

```
h7 plugin install discord
```

Inside H7 the command is `/plugin install discord`. The first time the plugin shows something, H7 asks whether it may. Your answer is kept under `[plugins.allowed]` in `~/.h7/config.toml`.

`/plugin info discord` shows the connection, for example `connected to Discord` or `Discord is not running; trying every 30 s`.

- **Retries:** when Discord is not running, H7 tries again every 30 s without any notice, and finds Discord again after a restart.
- **Rate:** it sends at most one update every 5 s, and at most 4 in any 20 s, even across a reconnect (Discord allows 5 in 20 s). It always sends the latest one.
- **At exit:** it clears the activity when H7 stops.

## Privacy

Set these under `[plugins.discord]` in `config.toml`:

```toml
[plugins.discord]
show_title = false     # the chat's name (yours or autotitle's), never its first message
show_folder = false    # the chat's folder name
show_action = false    # the program or file's name: "Running cargo" or "Edit lib.rs", not "Running Bash" (never arguments, URLs, searches or folders)
show_model = true      # Opus, Sonnet or Haiku, in the logo's tooltip
model_images = []      # model art your app has: "opus", "sonnet", "haiku"
# client_id = "..."    # your own Discord app; see below
```

Or type `/plugin settings discord` in the app to edit them in a form.

The old `[discord]` table still works for any key that `[plugins.discord]` does not set, until H7 0.5; `/plugin info discord` names each key read from it.

With the defaults, Discord shows `Coding with Claude` and the tool (`Running Bash`), never a title, a path or a command.

## Your own Discord app

H7 uses the `h7.dev` Discord app by default. To show your own name and art instead, make an app yourself:

1. Open the [Discord Developer Portal](https://discord.com/developers/applications) and pick **New Application**. Name it `h7.dev`, or whatever Discord should show after "Playing".
2. Under **General Information**, upload [`docs/brand/h7-logo-1024.png`](brand/h7-logo-1024.png) as the **App Icon**.
3. Under **Rich Presence → Art Assets**, upload [`docs/brand/h7-logo-512.png`](brand/h7-logo-512.png) with the key `h7`. This is the large image.
4. Optionally, upload model art with the keys `opus`, `sonnet` and `haiku`. Then list those keys in `model_images`.
5. Copy the **Application ID** from **General Information** into `config.toml`:

   ```toml
   [plugins.discord]
   client_id = "123456789012345678"
   ```

   Or, from a shell: `h7-server config set plugins.discord.client_id '"123456789012345678"'`.

The plugin passes `client_id` to H7 with each update (`app_id` in `h7.presence.set`), so you don't need to restart H7. If the setting is missing or empty, H7 uses the `h7.dev` app.

Your own app needs the `discord` plugin 0.3.1 or later: from H7 0.4.1, H7 no longer reads `client_id` itself, and older plugins do not pass it, so H7 shows the `h7.dev` app. While the plugin is older than 0.3.1, `/plugin info discord` and `server.log` say so. `discord` is not a default plugin, so update it yourself: `h7 plugin update discord`. When a loose `scripts/discord.luau` and the `scripts/discord/` plugin folder both exist, the loose file loads instead of the plugin: remove it if you want the plugin to load.

New art assets can take a few minutes to show up in Discord.

## For plugin authors

The plugin uses `h7.presence`, which only a plugin with a `--! permissions: presence` line may call. [CONTRIBUTING](../CONTRIBUTING.md#writing-a-plugin) describes the API.

H7's default app id is `DEFAULT_CLIENT_ID` in `server/h7-discord/src/lib.rs`.
