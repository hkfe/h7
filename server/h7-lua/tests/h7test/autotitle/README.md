# autotitle

Names each chat in 3 to 6 words with a small model, after your first message, then checks the title again as the chat goes on.

| Setting | Default | What it does |
|---|---|---|
| `model` | `haiku` | The model that writes titles. |
| `every_prompts` | 6 | Check again after this many of your messages. 0: never by count. |
| `every_minutes` | 30 | Check again after this long, if you sent something since. 0: never by time. |

A chat you named with `/rename` keeps its name. Each title is one short model call; `/usage` shows them under autotitle.

Screenshot: `assets/titles.png`.
