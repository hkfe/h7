# Log

Writes to its log

The plugin's log (in /plugins, `l`) and its declared problems.
Log lines never show in the chat; problems do, rate-limited.
A line's fields must be JSON: log a caught error as tostring(err).

| | |
|---|---|
| Version | 2.0.0 |
| Set | plugin |
| Stability | stable |
| Sensitivity | basic: listed together |

## Log

### `Log:Info`

```luau
function Info(self, message: string, fields: JsonObject?): ()
```

Since 2.0.

### `Log:Warn`

```luau
function Warn(self, message: string, fields: JsonObject?): ()
```

Since 2.0.

### `Log:Error`

```luau
function Error(self, message: string, fields: JsonObject?): ()
```

Since 2.0.

### `Log:Problem`

```luau
function Problem(self, code: string, vars: {[string]: any}?): H7Error
```

Show problem "<plugin>/<code>" from plugin.toml [errors] (a small notice; `l` opens the log) and record it for /plugins. Returns the error value.

Since 2.0.

### `Log:Fail`

```luau
function Fail(self, code: string, vars: {[string]: any}?): never
```

Problem, then raise it. Like every H7 error, what it raises reads "<plugin>/<code>: <message>" (tostring(err) after a pcall); it is not the H7Error table Problem returns, so err.code is nil.

Since 2.0.
