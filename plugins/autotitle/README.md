# autotitle

Names each chat in 3 to 6 words with a small model, after your first message, then checks the title again as the chat goes on: every few prompts or every few minutes, whichever comes first, and only after you sent something new.

| Setting | Default | What it does |
|---|---|---|
| `model` | `haiku` | The model that writes titles. |
| `every_prompts` | 6 | Check again after this many of your messages. 0: never by count. |
| `every_minutes` | 30 | Check again after this long, if you sent something since. 0: never by time. |

In `/plugins`, or `<home>/plugins/autotitle/settings.toml`:

```toml
model = "haiku"
every_prompts = 6
every_minutes = 30
```

A chat you named with `/rename` keeps its name: autotitle stops naming it, also when you rename it while a title is being written. When it last titled each chat is kept across restarts, so a reopened chat is not titled again until it is due. If a title fails, autotitle asks once more a minute later, then waits for your next message.

It reads your chats' messages and the agent's text (the Threads service), asks H7's helper model for the title (the Backends service), and renames the chat at its own address (the Thread service). Each title is one short helper call.
