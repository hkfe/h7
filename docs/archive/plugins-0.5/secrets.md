# Secrets

Uses the secret settings you enter, sent only to the hosts each one lists

Handles to secret settings (secret = true, in <home>/secrets.toml)
and redaction of text before it leaves H7.

| | |
|---|---|
| Version | 2.0.0 |
| Set | capability |
| Stability | stable |
| Sensitivity | sensitive: one line each |

## Secrets

### `Secrets:Get`

```luau
function Get(self, key: string): Secret?
```

The handle for one of this plugin's own secret settings, or nil while unset (always nil for a folder's view). key is a setting of the calling plugin's plugin.toml; another plugin's secrets are out of reach, and Net refuses a Secret another plugin got.

Since 2.0.

### `Secrets:Redact`

```luau
function Redact(self, text: string, extraNames: {string}?): string
```

Take home paths, user names, emails, tokens, keys and account or session ids out of text, and the extra names given.

Since 2.0.

### `Secrets:NamesIn`

```luau
function NamesIn(self, text: string): {string}
```

The user names in the home paths of text, to pass to Redact.

Since 2.0.
