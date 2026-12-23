--!strict
-- UI: two components and a method that is not one.

declare extern type UI with
	--- @since 2.0
	function Toast(self, text: string): ()
	--- A line of text.
	--- @since 2.0
	Text: (props: TextProps) -> Node
	--- @since 2.1
	Box: (props: BoxProps) -> Node
	--- @since 2.0
	Spacer: (props: Common?) -> Node
end
