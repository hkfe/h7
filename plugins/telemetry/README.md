# telemetry

Shares an anonymous count of the tokens H7 processes, for the "tokens
processed using H7" figure on h7.adam.lol. Only after you say yes.

The setting **Share an anonymous token count** (`share_tokens`) is on by
default, but nothing is sent until you answer the question H7 asks the
first time it has used tokens:

> Share an anonymous count of tokens H7 processes? Only a random install
> id, the token count and the H7 version are sent. Nothing about your work.

- **Yes**: once an hour, H7 sends the tokens processed since the last send.
  Tokens from before your yes are never sent.
- **No**: nothing is sent, and H7 does not ask again unless you turn the
  setting off and on.
- **No answer**: nothing is sent; H7 asks again at most once a day.

One send is exactly this JSON, and nothing else:

```json
{"schema":1,"install_id":"<32 random hex digits>","tokens":1234,"version":"0.6.0"}
```

`/telemetry` says what it does now; `/telemetry yes` and `/telemetry no`
answer the question. Turning the setting off forgets the id, the answer
and the count. Turning it on again asks again, and a yes makes a new id.

## Plugin error reports

A separate setting, **Share plugin error reports** (`plugin_reports`), is
off by default. Turned on, it helps plugin authors fix their plugins: H7
counts what plugins installed from the registry do wrong, and a day
later, then once a day, this plugin sends the counts to `https://h7.adam.lol/api/plugin-reports`,
which shows them on each plugin's health page. The first time, H7 asks
you to let the plugin read the report; a no stops it until you turn the
setting off and on.

Per plugin and version, a batch holds error counts by code, the plugin
file lines and function names they came from, refusals by scope, health()
runs and errors, and hook faults by point; once per batch, the H7 version,
your OS and a random id of its own (never the token count's id). Never
messages, prompts, file contents, paths, settings or thread ids, and never
plugins from a folder, a fork or the agent. Off forgets the id, the due
time and anything unsent, and H7 drops its counts.

Settings: `share_tokens` and `plugin_reports` (above) and, advanced,
`endpoint`, the counter's address (default
`https://h7.adam.lol/api/tokens`), and `reports_endpoint`, the plugin
reports' address (default `https://h7.adam.lol/api/plugin-reports`). The
plugin may reach only h7.adam.lol.

The full privacy note: [docs/guide/privacy.md](../../docs/guide/privacy.md).
