# autotitle

Names each chat in 3 to 6 words with a small model, after your first message, then checks the title again as the chat goes on: every few prompts or every few minutes, whichever comes first, and only after you sent something new.

| Setting | Default | What it does |
|---|---|---|
| `model` | `haiku` | The model that writes titles. |
| `every_prompts` | 6 | Check again after this many of your messages. 0: never by count. It was `every` before 0.5.0; the old key still works. |
| `every_minutes` | 30 | Check again after this long, if you sent something since. 0: never by time. |

```toml
[plugins.autotitle]
model = "haiku"
every_prompts = 6
every_minutes = 30
```

A chat you named with `/rename` keeps its name: autotitle stops naming it, also when you rename it while a title is being written. Titles survive a restart, so a reopened chat is not titled again until it is due. If a title fails, autotitle asks again after your next message. If its store is full, chats are still titled, but those titles are kept only until H7 restarts, and a warning says so.

Each title is one short model call. `/usage` shows them under autotitle on its Plugins tab.

Turn it off with `plugins.disabled = ["autotitle"]` in `config.toml`.
