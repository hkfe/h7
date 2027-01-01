# Theme

Reads the colour theme and motion settings

Colour tokens and motion. Plugins never use raw colours: every colour
prop takes a Token, and `h7 plugin check` rejects "#rrggbb" anywhere outside
Theme:Register.

| | |
|---|---|
| Version | 2.0.0 |
| Set | core |
| Stability | stable |
| Sensitivity | basic: listed together |

## Scopes

| Scope | What it lets a plugin do | Implies | Notes |
|---|---|---|---|
| `define` | Sets H7's colour palette and animation timings |  |  |

## Theme

### `Theme.Current`

```luau
Current: ReadValue<ThemeInfo>
```

The active palette's name and kind.

Since 2.0.

### `Theme.Reduced`

```luau
Reduced: ReadValue<boolean>
```

True when the user asked for reduced motion: MotionSpec.Reduced (the motion plugin's setting) or the client's own. Animations show their still frame.

Since 2.0.

### `Theme:Ms`

```luau
function Ms(self, token: string | number): number
```

Milliseconds of a motion token ("fast", "normal", ...), or of a number.

Since 2.0.

### `Theme:Register`

```luau
function Register(self, name: string, palette: Palette): Handle
```

Define a palette: every Token must be given, as "#rrggbb". Fails with h7/theme_incomplete when a Token is missing, a key is not a Token or a value is not "#rrggbb" (Palette catches a missing Token before run time, not an unknown key). Fails with h7/theme_contrast when fg on bg is under 3:1 (WCAG contrast ratio): approval cards use these, and must stay readable (spec 9.5). A theme may recolour a card, never change its layout or text.

Since 2.0. Needs `define`.

### `Theme:Use`

```luau
function Use(self, name: string): ()
```

Make a registered palette the active one.

Since 2.0. Needs `define`.

### `Theme:SetMotion`

```luau
function SetMotion(self, spec: MotionSpec): ()
```

Set the shared motion spec.

Since 2.0. Needs `define`.

## Types

### `Token`

```luau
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
```

A colour by role. The active palette maps each to a colour; a client without colour draws by role (bold, dim, reverse).

Since 2.0.

### `Palette`

```luau
export type Palette = {
	-- the background, then text, brightest to faintest; t0b is t0 in bold weight
	bg: string, fg: string, t0: string, t0b: string, t1: string, t2: string, t3: string, t4: string,
	hair: string, faint: string, cursor: string,
	accent: string, accent_dim: string, accent_deep: string,
	ok: string, warn: string, err: string, err_dim: string,
	-- the transcript
	user_bg: string, user_mark: string, user_fg: string, assistant: string, strong: string, code: string, heading: string,
	code_kw: string, code_str: string, lnum: string, tool_text: string,
	-- tool kinds
	look: string, edit: string, create: string, run: string, fail: string, web: string, mcp: string, agent: string, think: string, think_txt: string, plan: string,
	-- diffs and selection
	add_fg: string, del_fg: string, add_bg: string, del_bg: string, diff_txt: string, sel_bg: string,
	meter_on: string, meter_off: string,
	-- subagents and badges
	agent_band: string, agent_rail: string, head_bg: string, badge_bg: string, badge_fg: string,
	-- where a command, skill or setting comes from
	src_h7: string, src_claude: string, src_user: string, src_project: string, src_skill: string, src_plugin: string, src_script: string,
	-- light and flicker
	gold: string, forge_1: string, forge_2: string, forge_3: string, forge_4: string, forge_light: string,
}
```

A full palette for Theme:Register: every Token, each as "#rrggbb". A missing Token does not type-check; Register refuses an unknown key at run time (h7/theme_incomplete).

Since 2.0.

### `Preset`

```luau
export type Preset =
	"spinner" | "spinner_dots" | "spinner_line" | "twinkle"
	| "flicker" | "pulse" | "ember_sweep" | "bead" | "bead_idle"
	| "sparkle_text" | "sparkle_star"
	| "fade_in" | "fade_out" | "tween"
```

A named animation from the motion spec. The client runs it on its own frame clock; the server never sends frames. "sparkle_text" and "sparkle_star" are sparkle's old effects, folded into motion in 0.5.0.

Since 2.0.

### `ThemeInfo`

```luau
export type ThemeInfo = {
	Name: string,
	--- True for a light palette.
	Light: boolean,
}
```

The active theme.

Since 2.0.

### `MotionSpec`

```luau
export type MotionSpec = {
	Tokens: { [string]: number },
	Easings: { [string]: { number } },
	Presets: { [string]: { [string]: any } },
	Fps: number?,
	--- The motion plugin's `reduced` setting: animations show their still
	--- frame. Theme.Reduced is true when this or the client asks for it.
	Reduced: boolean?,
}
```

Timings, easings and presets, as the motion plugin defines them.

Since 2.0.
