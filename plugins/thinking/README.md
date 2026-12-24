# thinking

A few words after each finished thinking block's line in the chat, so it reads "thought for 7s about parsing argv". The words fade in. Rows of a reopened chat get them too.

| Setting | Default | What it does |
|---|---|---|
| `summary` | `visible` | `visible`: the first words of the thinking text. `model`: a few words from a small model, one call at a time per thread; the first words show meanwhile, and when it has no answer. `off`: only the duration. |
| `model` | `haiku` | The model that writes summaries when `summary = "model"`. |

```toml
[plugins.thinking]
summary = "visible"
model = "haiku"
```

Redacted thinking has no text, so its line shows only the duration. With `summary = "model"`, each summary is one short model call; `/usage` shows them under thinking on its Plugins tab.

![A thinking row with its words](assets/thinking.png)
