# Notify

Shows notifications from your operating system

OS notifications. Each plugin may send at most 6 notes a minute
(60 s); one more fails with h7/too_many. H7 drops control characters but
newline and tab, and cuts a title longer than 120 characters or a body
longer than 400 to that length, the last one an ellipsis. Quiet hours and
when to notify are the plugin's policy.

| | |
|---|---|
| Version | 2.0.0 |
| Set | capability |
| Stability | stable |
| Sensitivity | sensitive: one line each |

## Notify

### `Notify:Send`

```luau
function Send(self, note: Note): (boolean, H7Error?)
```

true once handed to the OS. false and an error when the note is not shown: h7/too_many past 6 notes a minute, h7/unavailable when notifications are off or cannot be shown now. Throws h7/bad_argument for a missing or blank Title, a missing Body, an Urgency that is not low, normal or critical, or a Session that is not one.

Since 2.0.

## Types

### `Note`

```luau
export type Note = {
	Title: string,
	Body: string,
	--- A later note with the same tag replaces this one where the OS
	--- supports it (Linux, FreeBSD); elsewhere notes stack.
	Tag: string?,
	Urgency: ("low" | "normal" | "critical")?,
	--- The thread a click opens, where the OS supports actions.
	Session: Session?,
}
```

Since 2.0.
