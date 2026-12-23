--!strict
-- Input: slash commands and Neovim-style key maps. Every binding is an action
-- with an id ("<plugin>.<name>") that users remap in config.toml [keys].

--- Where a key map applies.
---   global      everywhere unless a more specific mode maps the key
---   composer    while the input has focus and is not empty
---   transcript  while moving through the chat's rows (Esc in an empty input)
---   surface     while one of this plugin's floats, screens or splits has focus
--- @since 2.0
export type Mode = "global" | "composer" | "transcript" | "surface"

--- What a command or key gets.
--- @since 2.0
export type Invocation = {
	Window: Window,
	--- The window's thread, if any.
	Session: Session?,
	--- A command's text after its name, trimmed; "" for keys.
	Args: string,
	--- In transcript mode: the focused row.
	Row: ChatRow?,
}

--- @since 2.0
export type CommandSpec = {
	--- Without the slash. Must be declared in plugin.toml [commands].
	Name: string,
	Description: string,
	--- Usage shown in the / menu: "<branch> [task]".
	Args: string?,
	--- Completions for the argument, as the user types.
	Complete: ((partial: string, inv: Invocation) -> { string })?,
	Run: (inv: Invocation) -> (),
}

--- @since 2.0
export type MapSpec = {
	--- The action's name; its id is "<plugin>.<Action>".
	Action: string,
	--- Default keys: "ctrl+b", a chord "<leader>g s", or several.
	Keys: string | { string },
	Mode: Mode?,
	--- Shown by which-key and in help.
	Desc: string,
	Run: (inv: Invocation) -> (),
}

--- @since 2.0
export type IdleSpec = {
	AfterMs: number,
	Run: (inv: Invocation) -> (),
}

--- A binding as the user sees it, after overrides.
--- @since 2.0
export type Binding = {
	Action: string,
	Keys: { string },
	Mode: Mode,
	Desc: string,
	--- "default", "user" (config.toml) or "folder" (a repo's .h7, narrowing only).
	Source: "default" | "user" | "folder",
	--- Who else wants one of this binding's keys in the same mode: actions of
	--- other plugins (the first by tier then name keeps the key), and "h7"
	--- when it asked for a key H7 reserves, which no plugin keeps.
	Conflicts: { string },
}

declare extern type Input with
	--- The leader key ("ctrl+space" unless the user set [keys] leader).
	--- @since 2.0
	Leader: ReadValue<string>
	--- This plugin's bindings after user overrides, before any folder's
	--- unbinds (Source is never "folder" here). One instance serves every
	--- window, and a repo's .h7 may unbind a key in its folder only: for
	--- what one window sees, use BindingsIn.
	--- @since 2.0
	Bindings: ReadValue<{ Binding }>

	--- @since 2.0
	function Command(self, spec: CommandSpec): Handle
	--- Map keys to an action. A key H7 reserves (ctrl+c, ctrl+d, ctrl+r,
	--- ctrl+j, ctrl+o, ctrl+v, alt+v, the scroll keys) is never given to a
	--- plugin, whatever its tier: that key is dropped from the binding (its
	--- Binding.Keys leaves it out), its Conflicts lists "h7", and [keys]
	--- cannot bind it either (Plugins:Rebind fails with h7/key_reserved). A
	--- key another plugin holds in the same mode is a conflict: the first by
	--- tier then name keeps it, /plugins shows the conflict, and the user
	--- decides in [keys]. No plugin key answers an approval or question
	--- card: core's card keys come first while one shows (spec 9.5).
	--- @since 2.0
	function Map(self, spec: MapSpec): Handle
	--- Run when no key or click came for AfterMs in a window. Lasting.
	--- @since 2.0
	function Idle(self, spec: IdleSpec): Handle
	--- This plugin's bindings as a window sees them: user overrides, then
	--- the unbinds of the .h7 of its thread's folder. Follows the window
	--- when it switches to a thread in another folder.
	--- @since 2.0
	function BindingsIn(self, win: Window): ReadValue<{ Binding }>
	--- The keys bound to an action id, for hints ("ctrl+b"). With win, as
	--- that window sees them (its folder's unbinds applied), so two windows
	--- on different folders can differ; without, as in Bindings.
	--- @since 2.0
	function KeysFor(self, action: string, win: Window?): ReadValue<{ string }>
end
