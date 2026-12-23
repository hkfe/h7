--!strict
-- Prompt: visible context. A block shows as a chip above the composer; the
-- user can open it (the pager) or remove it (x). Nothing is ever added to a
-- message without a chip. On send, each chip's body goes with the message as
--   <context source="<plugin>: <title>"> ... </context>
-- and the chip goes, unless Sticky. H7 escapes what goes in the wrapper,
-- so a block can never close it early and pass its text off as the
-- user's: in source, & < > " become &amp; &lt; &gt; &quot; and line
-- breaks become spaces; in the body, each "</context" (any case) becomes
-- "&lt;/context". Nothing else in the body changes.

--- @since 2.0
export type Block = {
	Title: string,
	Body: string,
	Kind: ("text" | "diff" | "log")?,
	--- Stays for every message until removed.
	Sticky: boolean?,
}

--- @since 2.0
export type Chip = Handle & {
	--- Fires when the user removed it.
	Dismissed: Signal<>,
	--- Fires when a message took it.
	Sent: Signal<>,
}

--- @since 2.0
export type ChipInfo = { Plugin: string, Title: string, Sticky: boolean }

declare extern type Prompt with
	--- At most 8 chips per thread and 64 KiB per body (h7/prompt_full).
	--- @since 2.0
	function Attach(self, session: Session, block: Block): (Chip?, H7Error?)
	--- Every chip on a thread, from every plugin.
	--- @since 2.0
	function Chips(self, session: Session): ReadValue<{ ChipInfo }>
end
