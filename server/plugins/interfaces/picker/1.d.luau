--!strict
-- The picker interface 1.0 (plugin API v3 9.3, 13.2): a mount interface.
--
-- A provider declares [provides] picker = "1.0" and a mount named
-- "picker" (UI:Mount({ Id = "picker", OnAsk = ..., ... })). When the
-- setting ui/picker names it, a window opens that mount for a pick or
-- multi ask and feeds it through plugin.ui_event with the events below:
-- the mount's OnAsk(kind, event) hears them. The provider only draws:
-- each choice row carries its choice id, and the window answers. Nothing
-- here answers a prompt. No draw within 500 ms of ask_shown, or an error
-- in OnAsk, and the window draws its own picker; it counts as a fault.
-- A mount already drawn when it hears ask_shown counts as drawn.

--- One choice as the ask gives it.
export type PickerChoice = {
	Id: string,
	Label: string,
	Help: string?,
	Group: string?,
}

--- `ask_shown`: an ask opened. Choices is nil when the ask has a source.
export type PickerShown = {
	Prompt: string,
	Form: "pick" | "multi",
	Question: string,
	Choices: { PickerChoice }?,
	Source: string?,
}

--- `ask_query`: the person typed in the window's filter. For an ask
--- with a source, the window also sends, once and with empty Text, the
--- Choices it lists, and More when more were left: the rows it moves over
--- and answers from.
export type PickerQuery = {
	Text: string,
	Choices: { PickerChoice }?,
	More: boolean?,
}

--- `ask_highlight`: the window's highlight moved to this choice.
export type PickerHighlight = {
	Id: string,
}
