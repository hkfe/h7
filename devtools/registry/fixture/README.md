A plugin that passes every publish gate. `.github/workflows/plugins.yml`
checks it (gates, `h7 plugin check`, `h7 plugin test`, review) when a pull
request changes the gates but no plugin, so a change to them runs them.
It is not in the registry.
