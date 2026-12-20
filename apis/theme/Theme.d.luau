--!strict
-- Theme: colour tokens and motion. Plugins never use raw colours: every colour
-- prop takes a Token, and `h7 plugin check` rejects "#rrggbb" anywhere outside
-- Theme:Register.

--- A colour by role. The active palette maps each to a colour; a client
--- without colour draws by role (bold, dim, reverse).
--- @since 2.0
export type Token =
	-- the background, then text, brightest to faintest; t0b is t0 in bold weight
	"bg" | "fg" | "t0" | "t0b" | "t1" | "t2" | "t3" | "t4"
	| "hair" | "faint" | "cursor"
	| "accent" | "accent_dim" | "accent_deep"
	| "ok" | "warn" | "err" | "err_dim"
	-- the transcript
	| "user_bg" | "user_mark" | "user_fg" | "assistant" | "strong" | "code" | "heading"
	| "code_kw" | "code_str" | "lnum" | "tool_text"
	-- tool kinds
	| "look" | "edit" | "create" | "run" | "fail" | "web" | "mcp" | "agent" | "think" | "think_txt" | "plan"
	-- diffs and selection
	| "add_fg" | "del_fg" | "add_bg" | "del_bg" | "diff_txt" | "sel_bg"
	| "meter_on" | "meter_off"
	-- subagents and badges
	| "agent_band" | "agent_rail" | "head_bg" | "badge_bg" | "badge_fg"
	-- where a command, skill or setting comes from
	| "src_h7" | "src_claude" | "src_user" | "src_project" | "src_skill" | "src_plugin" | "src_script"
	-- light and flicker
	| "gold" | "forge_1" | "forge_2" | "forge_3" | "forge_4" | "forge_light"

--- A named animation from the motion spec. The client runs it on its own
--- frame clock; the server never sends frames. "sparkle_text" and
--- "sparkle_star" are sparkle's old effects, folded into motion in 0.5.0.
--- @since 2.0
export type Preset =
	"spinner" | "spinner_dots" | "spinner_line" | "twinkle"
	| "flicker" | "pulse" | "ember_sweep" | "bead" | "bead_idle"
	| "sparkle_text" | "sparkle_star"
	| "fade_in" | "fade_out" | "tween"

--- The active theme.
--- @since 2.0
export type ThemeInfo = {
	Name: string,
	--- True for a light palette.
	Light: boolean,
}

--- Timings, easings and presets, as the motion plugin defines them.
--- @since 2.0
export type MotionSpec = {
	Tokens: { [string]: number },
	Easings: { [string]: { number } },
	Presets: { [string]: { [string]: any } },
	Fps: number?,
	--- The motion plugin's `reduced` setting: animations show their still
	--- frame. Theme.Reduced is true when this or the client asks for it.
	Reduced: boolean?,
}

declare extern type Theme with
	--- The active palette's name and kind.
	--- @since 2.0
	Current: ReadValue<ThemeInfo>
	--- True when the user asked for reduced motion: MotionSpec.Reduced (the
	--- motion plugin's setting) or the client's own. Animations show their
	--- still frame.
	--- @since 2.0
	Reduced: ReadValue<boolean>
	--- Milliseconds of a motion token ("fast", "normal", ...), or of a number.
	--- @since 2.0
	function Ms(self, token: string | number): number

	--- Define a palette: every Token must be given, as "#rrggbb". Fails with
	--- h7/theme_contrast when fg on bg is under 3:1 (WCAG contrast ratio):
	--- approval cards use these, and must stay readable (spec 9.5). A theme
	--- may recolour a card, never change its layout or text.
	--- @scope define
	--- @since 2.0
	function Register(self, name: string, palette: { [Token]: string }): Handle
	--- Make a registered palette the active one.
	--- @scope define
	--- @since 2.0
	function Use(self, name: string): ()
	--- Set the shared motion spec.
	--- @scope define
	--- @since 2.0
	function SetMotion(self, spec: MotionSpec): ()
end
