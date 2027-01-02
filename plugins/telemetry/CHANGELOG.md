# telemetry

## 0.5.0

- Plugin error reports for plugin authors (plugin API v3 17.6): a new setting, **Share plugin error reports** (`plugin_reports`), off by default. On, the plugin reads H7's daily report of what registry plugins did wrong (`Plugins:Reports`, needs the `plugins` `reports` scope, asked on first use) and sends it to `/api/plugin-reports` with its own random id, a day after you turn it on and then once a day. The due time and an unsent report are kept in Storage, so a restart does not put a report off. Off forgets the id.

## 0.4.1

- Specs only: they run with H7's gates and give the consent for `net` `request` that a person gives when H7 asks. No change in behaviour.

## 0.4.0

- Plugin API 3 (`schema = 4`): needs H7 0.6.0 or newer (`[h7] min`).

## 0.3.0

- Lists the scopes its calls need: `storage` `write`, `net` `request`. H7 0.6 grants a scope that is not basic only when the plugin lists it.

## 0.2.0

- `/telemetry` says where sharing stands with an H7 note (`UI:Notify`) in the window that ran it, instead of a toast mount; a newer note replaces the older one.

## 0.1.1

- The README names the advanced `endpoint` setting.

## 0.1.0

- New default plugin. Asks before sending anything; with a yes, sends an anonymous token count (random install id, tokens since the last send, H7 version, format number) once an hour.
