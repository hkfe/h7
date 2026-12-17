# Discord Rich Presence

The `discord` plugin shows what you do in H7 on your Discord profile:

- the chat (or `Idle`);
- `Working · 3 agents`, `Waiting for approval` or `Idle`;
- the time since the turn or the chat started;
- the h7 logo.

It works with whichever Discord desktop app is running: Stable, PTB or Canary.

## Install

```
h7 plugin install discord
```

Inside H7 the command is `/plugin install discord`. The first time the plugin shows something, H7 asks whether it may. Your answer is kept under `[plugins.allowed]` in `~/.h7/config.toml`.

`/plugin info discord` shows the connection, for example `connected to Discord` or `Discord is not running; trying every 30 s`.

- **Retries:** when Discord is not running, H7 tries again every 30 s without any notice, and finds Discord again after a restart.
- **Rate:** it sends at most one update every 15 s, always the latest one.
- **At exit:** it clears the activity when H7 stops.

## Privacy

Set these under `[discord]` in `config.toml`:

```toml
[discord]
show_title = false     # the chat's title; titles can be private
show_folder = false    # the chat's folder name
show_model = true      # Opus, Sonnet or Haiku, in the logo's tooltip
model_images = []      # model art your app has: "opus", "sonnet", "haiku"
# client_id = "..."    # your own Discord app; see below
```

With the defaults, Discord shows `In a chat` or `Idle`, never a title or a path.

## Your own Discord app

H7 uses the `h7.dev` Discord app by default. To show your own name and art instead, make an app yourself:

1. Open the [Discord Developer Portal](https://discord.com/developers/applications) and pick **New Application**. Name it `h7.dev`, or whatever Discord should show after "Playing".
2. Under **General Information**, upload [`docs/brand/h7-logo-1024.png`](brand/h7-logo-1024.png) as the **App Icon**.
3. Under **Rich Presence → Art Assets**, upload [`docs/brand/h7-logo-512.png`](brand/h7-logo-512.png) with the key `h7`. This is the large image.
4. Optionally, upload model art with the keys `opus`, `sonnet` and `haiku`. Then list those keys in `model_images`.
5. Copy the **Application ID** from **General Information** into `config.toml`:

   ```toml
   [discord]
   client_id = "123456789012345678"
   ```

H7 reads `client_id` again before each connection, so you don't need to restart it. If the setting is missing or empty, H7 uses the `h7.dev` app.

New art assets can take a few minutes to show up in Discord.

## For plugin authors

The plugin uses `h7.presence`, which only a plugin with a `--! permissions: presence` line may call. [CONTRIBUTING](../CONTRIBUTING.md#writing-a-plugin) describes the API.

H7's default app id is `DEFAULT_CLIENT_ID` in `crates/h7-discord/src/lib.rs`.
