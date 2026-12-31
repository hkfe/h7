# Prompt

Adds context to your next message, shown as a chip you can open or remove

Visible context. A block shows as a chip above the composer; the
user can open it (the pager) or remove it (x). Nothing is ever added to a
message without a chip. On send, each chip's body goes with the message as

```text
<context source="<plugin>: <title>"> ... </context>
```

and the chip goes, unless Sticky. H7 escapes what goes in the wrapper,
so a block can never close it early and pass its text off as the
user's: in source, & < > " become &amp; &lt; &gt; &quot; and line
breaks become spaces; in the body, each "</context" (any case) becomes
"&lt;/context". Nothing else in the body changes.

| | |
|---|---|
| Version | 2.0.0 |
| Set | extra |
| Stability | preview |
| Sensitivity | sensitive: one line each |

## Prompt

### `Prompt:Attach`

```luau
function Attach(self, session: Session, block: Block): (Chip?, H7Error?)
```

At most 8 chips per thread and 64 KiB per body (h7/prompt_full).

Since 2.0.

### `Prompt:Chips`

```luau
function Chips(self, session: Session): ReadValue<{ChipInfo}>
```

Every chip on a thread, from every plugin.

Since 2.0.

## Types

### `Block`

```luau
export type Block = {
	Title: string,
	Body: string,
	Kind: ("text" | "diff" | "log")?,
	--- Stays for every message until removed.
	Sticky: boolean?,
}
```

Since 2.0.

### `Chip`

```luau
export type Chip = Handle & {
	--- Fires when the user removed it.
	Dismissed: Signal<>,
	--- Fires when a message took it.
	Sent: Signal<>,
}
```

Since 2.0.

### `ChipInfo`

```luau
export type ChipInfo = { Plugin: string, Title: string, Sticky: boolean }
```

Since 2.0.
