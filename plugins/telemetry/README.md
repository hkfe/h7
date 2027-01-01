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

Settings: `share_tokens` (above) and, advanced, `endpoint`, the counter's
address (default `https://h7.adam.lol/api/tokens`; the plugin may reach
only h7.adam.lol).

The full privacy note: [docs/guide/privacy.md](../../docs/guide/privacy.md).
