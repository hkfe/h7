# autotitle

Names each chat from what it is about, in 3 to 6 words, by asking a
small model (Haiku): after the first exchange, then every few turns in
case the topic changed. A name the user gave (`/rename`) is kept: the
plugin stops naming that chat.

Settings, in `config.toml`:

```toml
[autotitle]
model = "haiku"   # the model to ask
every = 6         # turns between checks that the topic still fits
```

Each call runs the user's own `claude` headless, with no tools, at most
$0.05 and 60 s. Turn it off with `plugins.disabled = ["autotitle"]`.
