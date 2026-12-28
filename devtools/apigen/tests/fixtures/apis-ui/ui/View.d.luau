--!strict

--- @since 2.0
declare extern type Node with
end

--- @since 2.0
export type Children = { Node } | ReadValue<{ Node }>

--- Props every component takes.
--- @since 2.0
export type Common = {
	--- Keeps identity in a live list:
	---   - unique among its siblings;
	---   - the same on every render.
	Key: string?,
	Visible: CanBeState<boolean>?,
}

--- @since 2.0
export type Style = { Bold: CanBeState<boolean>? }

--- @since 2.0
export type TextProps = Common & Style & {
	--- The text, "quoted" too.
	Text: CanBeState<string>,
	Overflow: ("wrap" | "clip")?,
}

--- @since 2.1
export type BoxProps = Common & {
	Children: Children,
	Title: Node?,
	Open: Value<boolean>?,
	OnClose: (() -> ())?,
}
