//! The TUI's colours: foreground tones on the terminal's own background,
//! with an accent taken from the screensaver's time-of-day palette.

use h7_protocol::ui::StyleToken;
use ratatui::style::{Color, Modifier, Style};

use crate::palette::palette_at;

/// The least contrast ratio (WCAG 2) of any text tone against both
/// reference backgrounds of its variant, at every hour. A little over the
/// 4.5:1 of body text, to leave room for rounding.
pub const MIN_CONTRAST: f64 = 4.6;

/// The least saturation (HSV) of the accent. The palette blends its stops
/// channel by channel, so between two far hues (peach at dawn, cyan at noon)
/// it passes through greys that read like `muted`; the accent is pushed back
/// to at least this saturation, keeping its hue and brightness.
const MIN_SATURATION: f64 = 0.6;

/// What a dark-variant accent too dark to read is blended towards.
const LIGHT_BLEND: [f64; 3] = [225.0, 225.0, 235.0];

/// What a light-variant accent too pale to read is blended towards.
const DARK_BLEND: [f64; 3] = [20.0, 24.0, 40.0];

/// A meaning a piece of text carries; the theme alone maps it to a colour.
/// Every tone is a foreground; the few backgrounds are [`Surface`]s.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Tone {
    /// The terminal's own text colour: the agent's prose, the input.
    Text,
    /// What you wrote, in the transcript: brighter than the agent's prose
    /// (and bold where it is drawn), so the two never read alike.
    User,
    Muted,
    Dim,
    /// The hour's colour: the prompt, the selection, a running turn.
    Accent,
    Code,
    Ok,
    Warn,
    Err,
    Add,
    Del,
    /// The user colour (`fg.marker`): the `▌` of your messages, the
    /// dot of reads and searches.
    Marker,
    /// The agent's prose (`fg.assistant`): a little softer than yours.
    Assistant,
}

/// A background a whole row can be drawn on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Surface {
    /// Your message's band (`bg.user`).
    User,
    /// An added diff line (`diff.add_bg`).
    Add,
    /// A removed diff line (`diff.del_bg`).
    Del,
}

/// Every text tone; the contrast test walks it.
#[cfg(test)]
pub const TEXT_TONES: &[Tone] = &[
    Tone::Text,
    Tone::User,
    Tone::Muted,
    Tone::Dim,
    Tone::Accent,
    Tone::Code,
    Tone::Ok,
    Tone::Warn,
    Tone::Err,
    Tone::Add,
    Tone::Del,
    Tone::Marker,
    Tone::Assistant,
];

/// Dark or light terminal background.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Variant {
    #[default]
    Dark,
    Light,
}

/// The backgrounds each variant must stay readable on: the darkest and
/// lightest common one.
#[cfg(test)]
pub const REFERENCE_BG: &[(Variant, [[u8; 3]; 2])] = &[
    (Variant::Dark, [[0x0f, 0x11, 0x17], [0x1e, 0x1e, 0x1e]]),
    (Variant::Light, [[0xff, 0xff, 0xff], [0xf5, 0xf5, 0xf5]]),
];

impl Variant {
    /// `flag` (`--theme`) wins; then `H7_THEME` (`dark`/`light`); then
    /// `COLORFGBG`, light when its last field is 7 or 15; otherwise dark.
    pub fn detect(var: impl Fn(&str) -> Option<String>, flag: Option<Variant>) -> Variant {
        if let Some(flag) = flag {
            return flag;
        }
        match var("H7_THEME").as_deref() {
            Some("light") => return Variant::Light,
            Some("dark") => return Variant::Dark,
            _ => {}
        }
        match var("COLORFGBG") {
            Some(v) if matches!(v.rsplit(';').next(), Some("7" | "15")) => Variant::Light,
            _ => Variant::Dark,
        }
    }

    /// The variant `--theme` names.
    pub fn parse(name: &str) -> Option<Variant> {
        match name {
            "dark" => Some(Variant::Dark),
            "light" => Some(Variant::Light),
            _ => None,
        }
    }
}

/// Declares every fixed colour a theme sets, by the name a theme file uses
/// for it. A new token is one line here plus its value in `DARK` and
/// `LIGHT`; theme files and `h7 theme dump` pick it up.
macro_rules! tokens {
    ($( $(#[$doc:meta])* $name:literal => $field:ident ),* $(,)?) => {
        /// One variant's fixed colours (spec §9.2), each named as in a
        /// theme file. The accent and the text colour are not here: by
        /// default they follow the hour and the terminal (see `Shade`).
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub struct Tokens {
            $( $(#[$doc])* pub $field: [u8; 3], )*
        }

        impl Tokens {
            /// Every token name, in declaration order.
            pub const NAMES: &'static [&'static str] = &[$($name),*];

            /// The token called `name`, to change it.
            pub fn slot(&mut self, name: &str) -> Option<&mut [u8; 3]> {
                match name {
                    $( $name => Some(&mut self.$field), )*
                    _ => None,
                }
            }

            /// The value of the token called `name`.
            pub fn get(&self, name: &str) -> Option<[u8; 3]> {
                match name {
                    $( $name => Some(self.$field), )*
                    _ => None,
                }
            }
        }
    };
}

tokens! {
    /// What you wrote, in the transcript.
    "fg.user" => user,
    /// Tool rows.
    "fg.muted" => muted,
    /// Meta: notices, hints, secondary text.
    "fg.dim" => dim,
    "fg.code" => code,
    "fg.ok" => ok,
    "fg.warn" => warn,
    "fg.err" => err,
    "fg.add" => add,
    "fg.del" => del,
    /// Rules and borders.
    "fg.rule" => line,
    /// The `▌` of your messages, the dot of reads and searches.
    "fg.marker" => marker,
    /// The agent's prose: a little softer than yours.
    "fg.assistant" => assistant,
    /// The six session identity colours.
    "swatch.1" => swatch1,
    "swatch.2" => swatch2,
    "swatch.3" => swatch3,
    "swatch.4" => swatch4,
    "swatch.5" => swatch5,
    "swatch.6" => swatch6,
    /// The band behind your message.
    "bg.user" => bg_user,
    /// The faint band behind an added diff line.
    "diff.add_bg" => add_bg,
    /// The faint band behind a removed diff line.
    "diff.del_bg" => del_bg,
}

impl Tokens {
    fn swatches(&self) -> [[u8; 3]; 6] {
        [
            self.swatch1,
            self.swatch2,
            self.swatch3,
            self.swatch4,
            self.swatch5,
            self.swatch6,
        ]
    }
}

/// The tokens that may also be `"auto"`: the terminal's own text colour and
/// the hour's accent, unless a theme pins them.
pub const AUTO_TOKENS: &[&str] = &["fg.text", "fg.accent"];

/// One variant of a theme: its fixed tokens, and the text and accent
/// colours when the theme pins them (`None`: the terminal's text colour,
/// the accent of the hour).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Shade {
    pub tokens: Tokens,
    pub text: Option<[u8; 3]>,
    pub accent: Option<[u8; 3]>,
}

impl Shade {
    /// Every token of the shade by name, `None` for one left `"auto"`.
    pub fn get(&self, name: &str) -> Option<Option<[u8; 3]>> {
        match name {
            "fg.text" => Some(self.text),
            "fg.accent" => Some(self.accent),
            _ => self.tokens.get(name).map(Some),
        }
    }

    /// Sets the token `name` (`None`: `"auto"`). Err when there is no such
    /// token or it cannot be `"auto"`.
    pub fn set(&mut self, name: &str, value: Option<[u8; 3]>) -> Result<(), String> {
        match (name, value) {
            ("fg.text", v) => self.text = v,
            ("fg.accent", v) => self.accent = v,
            (_, Some(rgb)) => {
                *self
                    .tokens
                    .slot(name)
                    .ok_or_else(|| format!("unknown token `{name}`"))? = rgb;
            }
            (_, None) if self.tokens.get(name).is_some() => {
                return Err(format!("`{name}` cannot be \"auto\""));
            }
            (_, None) => return Err(format!("unknown token `{name}`")),
        }
        Ok(())
    }
}

/// Every name a theme file can set: the auto tokens, then the fixed ones.
pub fn token_names() -> impl Iterator<Item = &'static str> {
    AUTO_TOKENS.iter().chain(Tokens::NAMES).copied()
}

const DARK: Tokens = Tokens {
    user: [0xf4, 0xf6, 0xff],
    muted: [0xa3, 0xa7, 0xb8],
    dim: [0x86, 0x8a, 0x9c],
    code: [0xd9, 0xb8, 0xff],
    ok: [0x5a, 0xd4, 0x8c],
    warn: [0xf0, 0xc4, 0x5c],
    err: [0xff, 0x6e, 0x6e],
    add: [0x7f, 0xe3, 0xa3],
    del: [0xff, 0x9a, 0x9a],
    line: [0x3d, 0x44, 0x59],
    marker: [0x82, 0xaa, 0xff],
    assistant: [0xc8, 0xcb, 0xd2],
    swatch1: [0x7a, 0xa2, 0xff],
    swatch2: [0xff, 0x8f, 0xc8],
    swatch3: [0xff, 0xb8, 0x6b],
    swatch4: [0x6f, 0xe0, 0xd0],
    swatch5: [0xc3, 0x9b, 0xff],
    swatch6: [0xd8, 0xcf, 0x6a],
    bg_user: [0x2a, 0x2d, 0x35],
    // `fg.add` and `fg.del` at 13% over a #1e1e1e background.
    add_bg: [0x2b, 0x38, 0x2f],
    del_bg: [0x3b, 0x2e, 0x2e],
};

const LIGHT: Tokens = Tokens {
    user: [0x0b, 0x0e, 0x24],
    muted: [0x3d, 0x42, 0x54],
    dim: [0x63, 0x68, 0x7a],
    code: [0x7b, 0x3f, 0xb8],
    ok: [0x14, 0x6c, 0x34],
    warn: [0x7d, 0x52, 0x00],
    err: [0xb8, 0x1d, 0x29],
    add: [0x17, 0x66, 0x3a],
    del: [0xb0, 0x22, 0x2c],
    line: [0xc9, 0xce, 0xdb],
    marker: [0x2f, 0x5f, 0xd0],
    assistant: [0x2b, 0x2f, 0x3a],
    swatch1: [0x2f, 0x5f, 0xd0],
    swatch2: [0xc0, 0x30, 0x7f],
    swatch3: [0xa8, 0x5a, 0x00],
    swatch4: [0x14, 0x7f, 0x72],
    swatch5: [0x70, 0x40, 0xc0],
    swatch6: [0x7a, 0x70, 0x10],
    bg_user: [0xec, 0xee, 0xf3],
    // `fg.add` and `fg.del` at 13% over a white background.
    add_bg: [0xe1, 0xeb, 0xe5],
    del_bg: [0xf5, 0xe2, 0xe4],
};

/// The name of the built-in theme, and the default.
pub const EMBER: &str = "ember";

/// A whole theme: a name and a shade for each background. What a theme
/// file resolves to; `Theme` draws one variant of it at an hour.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Palette {
    pub name: String,
    pub dark: Shade,
    pub light: Shade,
}

impl Palette {
    /// The built-in theme.
    pub fn ember() -> Palette {
        Palette {
            name: EMBER.to_owned(),
            dark: Shade {
                tokens: DARK,
                text: None,
                accent: None,
            },
            light: Shade {
                tokens: LIGHT,
                text: None,
                accent: None,
            },
        }
    }

    /// The built-in theme called `name`, if there is one.
    pub fn builtin(name: &str) -> Option<Palette> {
        (name == EMBER).then(Palette::ember)
    }

    pub fn shade(&self, variant: Variant) -> &Shade {
        match variant {
            Variant::Dark => &self.dark,
            Variant::Light => &self.light,
        }
    }

    pub fn shade_mut(&mut self, variant: Variant) -> &mut Shade {
        match variant {
            Variant::Dark => &mut self.dark,
            Variant::Light => &mut self.light,
        }
    }
}

impl Default for Palette {
    fn default() -> Self {
        Palette::ember()
    }
}

/// How many colours the terminal shows. Themes are written in 24-bit
/// colour; a smaller terminal gets the nearest colour it has.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ColorDepth {
    #[default]
    TrueColor,
    Ansi256,
    Ansi16,
}

impl ColorDepth {
    /// 24-bit where `Caps` found it (`truecolor`); otherwise 256 colours,
    /// unless `TERM` names a terminal known to have only 16.
    pub fn detect(var: impl Fn(&str) -> Option<String>, truecolor: bool) -> ColorDepth {
        if truecolor {
            return ColorDepth::TrueColor;
        }
        let term = var("TERM").unwrap_or_default();
        if term.contains("256") {
            return ColorDepth::Ansi256;
        }
        let sixteen = matches!(
            term.as_str(),
            "linux" | "xterm" | "vt100" | "vt220" | "ansi" | "cygwin" | "screen" | "rxvt"
        ) || term.ends_with("-16color")
            || term.ends_with("-color");
        if sixteen {
            ColorDepth::Ansi16
        } else {
            ColorDepth::Ansi256
        }
    }

    /// `rgb` as this depth draws it.
    pub fn paint(self, rgb: [u8; 3]) -> Color {
        match self {
            ColorDepth::TrueColor => color(rgb),
            ColorDepth::Ansi256 => Color::Indexed(nearest_256(rgb)),
            ColorDepth::Ansi16 => nearest_16(rgb),
        }
    }
}

fn distance(a: [u8; 3], b: [u8; 3]) -> u32 {
    (0..3)
        .map(|i| {
            let d = i32::from(a[i]) - i32::from(b[i]);
            (d * d) as u32
        })
        .sum()
}

/// The nearest of the xterm 256-colour palette's 6×6×6 cube and grey ramp
/// (the first 16 vary from terminal to terminal, so they are never picked).
fn nearest_256(rgb: [u8; 3]) -> u8 {
    const LEVELS: [u8; 6] = [0, 95, 135, 175, 215, 255];
    let step = |c: u8| {
        (0..6)
            .min_by_key(|&i| (i32::from(LEVELS[i]) - i32::from(c)).abs())
            .unwrap_or(0)
    };
    let [r, g, b] = rgb.map(step);
    let cube = [LEVELS[r], LEVELS[g], LEVELS[b]];
    let cube_index = 16 + 36 * r + 6 * g + b;
    let mean = (u32::from(rgb[0]) + u32::from(rgb[1]) + u32::from(rgb[2])) / 3;
    let grey_step = ((mean.saturating_sub(3)) / 10).min(23);
    let grey_level = (8 + 10 * grey_step) as u8;
    let grey = [grey_level; 3];
    if distance(rgb, grey) < distance(rgb, cube) {
        232 + grey_step as u8
    } else {
        cube_index as u8
    }
}

/// The ANSI colour of `rgb`'s hue, bright when it is bright. The 16 vary
/// too much between terminals for a nearest match by distance: hue and
/// brightness are what survive. Greyish colours go to the four greys.
fn nearest_16(rgb: [u8; 3]) -> Color {
    let [r, g, b] = rgb.map(f64::from);
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let chroma = max - min;
    if chroma < 40.0 || chroma / max.max(1.0) < 0.25 {
        return match max {
            m if m < 64.0 => Color::Black,
            m if m < 160.0 => Color::DarkGray,
            m if m < 224.0 => Color::Gray,
            _ => Color::White,
        };
    }
    let hue = if max == r {
        60.0 * ((g - b) / chroma).rem_euclid(6.0)
    } else if max == g {
        60.0 * ((b - r) / chroma + 2.0)
    } else {
        60.0 * ((r - g) / chroma + 4.0)
    };
    let bright = max > 180.0;
    let pick = |dim: Color, light: Color| if bright { light } else { dim };
    match hue {
        h if !(30.0..330.0).contains(&h) => pick(Color::Red, Color::LightRed),
        h if h < 90.0 => pick(Color::Yellow, Color::LightYellow),
        h if h < 150.0 => pick(Color::Green, Color::LightGreen),
        h if h < 210.0 => pick(Color::Cyan, Color::LightCyan),
        h if h < 270.0 => pick(Color::Blue, Color::LightBlue),
        _ => pick(Color::Magenta, Color::LightMagenta),
    }
}

/// The style of everything the view draws. Without colour every style is
/// `Style::default()`: no colours and no modifiers, so the view never relies
/// on a style alone to say something.
///
/// Two themes are equal when they draw the same: the runtime compares the
/// theme of the moment with the one on screen to know whether to draw
/// again. So a theme holds nothing finer than what reaches the screen:
/// 8-bit colours.
#[derive(Debug, Clone, PartialEq)]
pub struct Theme {
    color: bool,
    variant: Variant,
    depth: ColorDepth,
    /// The accent in 24-bit colour, before `depth` rounds it; `None` without
    /// colour.
    accent: Option<[u8; 3]>,
    /// The colour of each tone, in `TEXT_TONES` order; `None` for the
    /// terminal default (and for every tone without colour).
    tones: [Option<Color>; 13],
    line: Option<Color>,
    /// The background of each [`Surface`]; `None` without colour.
    surfaces: [Option<Color>; 3],
    swatches: [Option<Color>; 6],
    pub assistant: Style,
    pub approval_pending: Style,
    pub error: Style,
    /// Notices, the exit line and other secondary text.
    pub dim: Style,
    /// The selected row of a list: bold in the accent, never a background.
    pub selection: Style,
    pub border: Style,
    /// Overlay titles and the section titles of the help.
    pub title: Style,
    /// A message in the status line.
    pub message: Style,
}

fn color([r, g, b]: [u8; 3]) -> Color {
    Color::Rgb(r, g, b)
}

fn index(tone: Tone) -> usize {
    match tone {
        Tone::Text => 0,
        Tone::User => 1,
        Tone::Muted => 2,
        Tone::Dim => 3,
        Tone::Accent => 4,
        Tone::Code => 5,
        Tone::Ok => 6,
        Tone::Warn => 7,
        Tone::Err => 8,
        Tone::Add => 9,
        Tone::Del => 10,
        Tone::Marker => 11,
        Tone::Assistant => 12,
    }
}

fn surface_index(surface: Surface) -> usize {
    match surface {
        Surface::User => 0,
        Surface::Add => 1,
        Surface::Del => 2,
    }
}

impl Theme {
    /// The built-in theme for a local time of day, `hour` in 0..24, on a
    /// `variant` background, in 24-bit colour. With `no_color` (`--no-color`
    /// or `NO_COLOR`) it has no colours at all.
    pub fn new(hour: f64, variant: Variant, no_color: bool) -> Self {
        Theme::build(
            &Palette::ember(),
            hour,
            variant,
            no_color,
            ColorDepth::TrueColor,
        )
    }

    /// `palette`'s `variant` for an hour, in the colours `depth` has.
    pub fn build(
        palette: &Palette,
        hour: f64,
        variant: Variant,
        no_color: bool,
        depth: ColorDepth,
    ) -> Self {
        let shade = *palette.shade(variant);
        let (accent, tones, line, surfaces, swatches) = if no_color {
            (None, [None; 13], None, [None; 3], [None; 6])
        } else {
            let t = &shade.tokens;
            let accent = shade.accent.unwrap_or_else(|| {
                let stop = vivid(palette_at(hour)[1]);
                match variant {
                    Variant::Dark => readable(stop, LIGHT_BLEND, [0x1e, 0x1e, 0x1e]),
                    Variant::Light => readable(stop, DARK_BLEND, [0xf5, 0xf5, 0xf5]),
                }
            });
            let paint = |rgb| Some(depth.paint(rgb));
            let tones = [
                shade.text.and_then(paint),
                paint(t.user),
                paint(t.muted),
                paint(t.dim),
                paint(accent),
                paint(t.code),
                paint(t.ok),
                paint(t.warn),
                paint(t.err),
                paint(t.add),
                paint(t.del),
                paint(t.marker),
                paint(t.assistant),
            ];
            let surfaces = [t.bg_user, t.add_bg, t.del_bg].map(paint);
            (
                Some(accent),
                tones,
                paint(t.line),
                surfaces,
                t.swatches().map(paint),
            )
        };
        let fg = |tone: Tone| match tones[index(tone)] {
            Some(c) => Style::new().fg(c),
            None => Style::new(),
        };
        let bold = |style: Style| {
            if no_color {
                style
            } else {
                style.add_modifier(Modifier::BOLD)
            }
        };
        let rule = match line {
            Some(c) => Style::new().fg(c),
            None => Style::new(),
        };
        Theme {
            color: !no_color,
            variant,
            depth,
            accent,
            tones,
            line,
            surfaces,
            swatches,
            assistant: fg(Tone::Assistant),
            approval_pending: bold(fg(Tone::Warn)),
            error: fg(Tone::Err),
            dim: fg(Tone::Dim),
            selection: bold(fg(Tone::Accent)),
            border: rule,
            title: bold(fg(Tone::Text)),
            message: fg(Tone::Accent),
        }
    }

    /// The dark theme for an hour, built in (tests, and scratch drawing).
    pub fn for_hour(hour: f64, no_color: bool) -> Self {
        Theme::new(hour, Variant::Dark, no_color)
    }

    /// A surface as a background style; `Style::default()` without colour.
    pub fn surface(&self, surface: Surface) -> Style {
        match self.surfaces[surface_index(surface)] {
            Some(c) => Style::new().bg(c),
            None => Style::new(),
        }
    }

    /// Whether this theme has colours.
    pub fn color(&self) -> bool {
        self.color
    }

    /// The accent in 24-bit colour, before the terminal's depth rounds it
    /// (for the screensaver, which dims it); `None` without colour.
    pub fn accent_rgb(&self) -> Option<[u8; 3]> {
        self.accent
    }

    /// How many colours the terminal shows.
    pub fn depth(&self) -> ColorDepth {
        self.depth
    }

    /// The background this theme is for.
    pub fn variant(&self) -> Variant {
        self.variant
    }

    /// A tone as a foreground style; `Style::default()` without colour.
    pub fn fg(&self, tone: Tone) -> Style {
        match self.tones[index(tone)] {
            Some(c) => Style::new().fg(c),
            None => Style::new(),
        }
    }

    /// The colour of rules and borders: a line, not text.
    pub fn rule(&self) -> Style {
        match self.line {
            Some(c) => Style::new().fg(c),
            None => Style::new(),
        }
    }

    /// A session's identity colour, from its id alone (FNV-1a into six).
    pub fn swatch(&self, session_id: &str) -> Style {
        let mut hash: u32 = 0x811c_9dc5;
        for byte in session_id.bytes() {
            hash ^= u32::from(byte);
            hash = hash.wrapping_mul(0x0100_0193);
        }
        match self.swatches[(hash % 6) as usize] {
            Some(c) => Style::new().fg(c),
            None => Style::new(),
        }
    }

    /// The style a plugin's style token names.
    pub fn token(&self, token: StyleToken) -> Style {
        match token {
            StyleToken::Text => self.fg(Tone::Text),
            StyleToken::Dim => self.fg(Tone::Dim),
            StyleToken::Accent => self.fg(Tone::Accent),
            StyleToken::Title => self.title,
            StyleToken::Code => self.fg(Tone::Code),
            StyleToken::Ok => self.fg(Tone::Ok),
            StyleToken::Warn => self.fg(Tone::Warn),
            StyleToken::Error => self.fg(Tone::Err),
        }
    }
}

/// `stop` with at least `MIN_SATURATION`: for a fixed hue and value
/// (brightness), each channel's distance below the brightest channel is in
/// proportion to the saturation, so scaling those distances changes only
/// the saturation. A grey (no hue) stays grey.
fn vivid(stop: [f64; 3]) -> [f64; 3] {
    let value = stop.iter().copied().fold(f64::MIN, f64::max);
    let least = stop.iter().copied().fold(f64::MAX, f64::min);
    if value <= 0.0 || value == least {
        return stop;
    }
    let saturation = (value - least) / value;
    if saturation >= MIN_SATURATION {
        return stop;
    }
    let k = MIN_SATURATION / saturation;
    stop.map(|c| value - (value - c) * k)
}

/// A palette colour stop blended towards `towards` by the least amount (if
/// any) that makes it readable on `bg`: a contrast ratio of at least
/// `MIN_CONTRAST`.
fn readable(stop: [f64; 3], towards: [f64; 3], bg: [u8; 3]) -> [u8; 3] {
    const STEPS: u32 = 64;
    let scaled = stop.map(|c| c.clamp(0.0, 255.0));
    let mut bytes = scaled.map(|c| c.round() as u8);
    for step in 1..=STEPS {
        if contrast_rgb(bytes, bg) >= MIN_CONTRAST {
            break;
        }
        let t = f64::from(step) / f64::from(STEPS);
        bytes = [0, 1, 2].map(|i| (scaled[i] + (towards[i] - scaled[i]) * t).round() as u8);
    }
    bytes
}

/// Relative luminance of an sRGB colour (WCAG 2).
fn luminance_rgb(rgb: [u8; 3]) -> f64 {
    let [r, g, b] = rgb.map(|c| {
        let c = f64::from(c) / 255.0;
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    });
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

/// The WCAG 2 contrast ratio of two sRGB colours.
fn contrast_rgb(a: [u8; 3], b: [u8; 3]) -> f64 {
    let (a, b) = (luminance_rgb(a), luminance_rgb(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Relative luminance of an RGB colour (WCAG 2).
    fn luminance(c: Color) -> f64 {
        let Color::Rgb(r, g, b) = c else {
            panic!("not an RGB colour: {c:?}");
        };
        luminance_rgb([r, g, b])
    }

    /// WCAG contrast ratio between two colours.
    fn contrast(a: Color, b: Color) -> f64 {
        let (a, b) = (luminance(a), luminance(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    #[test]
    fn no_color_produces_only_default_styles() {
        for hour in [0.0, 6.5, 12.0, 19.25] {
            for variant in [Variant::Dark, Variant::Light] {
                let theme = Theme::new(hour, variant, true);
                assert!(!theme.color());
                assert!(TEXT_TONES.iter().all(|t| theme.fg(*t) == Style::default()));
                for style in [
                    theme.message,
                    theme.selection,
                    theme.title,
                    theme.border,
                    theme.rule(),
                ] {
                    assert_eq!(style, Style::default());
                }
            }
        }
    }

    #[test]
    fn every_text_tone_is_readable_on_both_reference_backgrounds() {
        for (variant, backgrounds) in REFERENCE_BG {
            for tenth in 0..240 {
                let theme = Theme::new(f64::from(tenth) / 10.0, *variant, false);
                for bg in backgrounds {
                    for tone in TEXT_TONES.iter().filter(|t| **t != Tone::Text) {
                        let fg = theme.fg(*tone).fg.expect("a coloured tone");
                        let ratio = contrast(fg, Color::Rgb(bg[0], bg[1], bg[2]));
                        assert!(
                            ratio >= MIN_CONTRAST,
                            "{variant:?} {tone:?} on {bg:?} at {tenth}: {ratio:.2}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn no_tone_carries_a_background() {
        for variant in [Variant::Dark, Variant::Light] {
            let theme = Theme::new(12.0, variant, false);
            for tone in TEXT_TONES {
                assert_eq!(theme.fg(*tone).bg, None, "{tone:?}");
            }
            assert_eq!(theme.rule().bg, None);
            assert_eq!(theme.swatch("a1b2c3").bg, None);
            for style in [theme.selection, theme.border] {
                assert_eq!(style.bg, None);
            }
        }
    }

    #[test]
    fn only_the_accent_follows_the_hour() {
        let noon = Theme::new(12.0, Variant::Dark, false);
        let dusk = Theme::new(18.0, Variant::Dark, false);
        assert_ne!(noon.fg(Tone::Accent), dusk.fg(Tone::Accent));
        for tone in [
            Tone::User,
            Tone::Muted,
            Tone::Dim,
            Tone::Code,
            Tone::Ok,
            Tone::Warn,
            Tone::Err,
            Tone::Add,
            Tone::Del,
        ] {
            assert_eq!(noon.fg(tone), dusk.fg(tone), "{tone:?}");
        }
    }

    #[test]
    fn without_colour_every_tone_and_surface_is_plain() {
        let t = Theme::new(12.0, Variant::Light, true);
        for tone in [Tone::Text, Tone::Accent, Tone::Err, Tone::Add] {
            assert_eq!(t.fg(tone), Style::default());
        }
        assert_eq!(t.swatch("a1b2c3"), Style::default());
    }

    #[test]
    fn the_swatch_depends_on_the_id_only() {
        let t = Theme::for_hour(12.0, false);
        assert_eq!(t.swatch("a1b2c3"), t.swatch("a1b2c3"));
        let distinct: std::collections::HashSet<_> = ["a", "b", "c", "d", "e", "f", "g", "h"]
            .iter()
            .map(|id| format!("{:?}", t.swatch(id)))
            .collect();
        assert!(distinct.len() >= 4);
    }

    #[test]
    fn light_is_chosen_by_flag_or_a_light_colorfgbg() {
        let none = |_: &str| None;
        assert_eq!(Variant::detect(none, None), Variant::Dark);
        assert_eq!(Variant::detect(none, Some(Variant::Light)), Variant::Light);
        assert_eq!(
            Variant::detect(
                |k: &str| (k == "COLORFGBG").then(|| "0;15".to_owned()),
                None
            ),
            Variant::Light
        );
        assert_eq!(
            Variant::detect(
                |k: &str| (k == "H7_THEME").then(|| "light".to_owned()),
                None
            ),
            Variant::Light
        );
        assert_eq!(
            Variant::detect(
                |k: &str| (k == "COLORFGBG").then(|| "15;0".to_owned()),
                None
            ),
            Variant::Dark
        );
    }

    #[test]
    fn style_tokens_map_onto_tones() {
        let t = Theme::for_hour(12.0, false);
        assert_eq!(t.token(StyleToken::Dim), t.fg(Tone::Dim));
        assert_eq!(t.token(StyleToken::Accent), t.fg(Tone::Accent));
        assert_eq!(t.token(StyleToken::Error), t.fg(Tone::Err));
        assert_eq!(
            t.token(StyleToken::Title),
            t.fg(Tone::Text).add_modifier(Modifier::BOLD)
        );
    }

    #[test]
    fn the_accent_comes_from_the_palette_of_the_hour() {
        let noon = Theme::for_hour(12.0, false);
        assert_eq!(noon.selection.fg, noon.fg(Tone::Accent).fg);
        assert_ne!(noon, Theme::for_hour(0.0, false));
        assert_eq!(Theme::for_hour(0.0, false), Theme::for_hour(24.0, false));
    }

    /// The runtime draws again when the theme is no longer equal to the one
    /// on screen: a second later it almost always still is.
    #[test]
    fn themes_differ_only_when_what_they_draw_does() {
        const SECOND: f64 = 1.0 / 3600.0;
        let mut changes = 0;
        let mut theme = Theme::for_hour(15.0, false);
        for second in 1..=60 {
            let next = Theme::for_hour(15.0 + f64::from(second) * SECOND, false);
            if next != theme {
                changes += 1;
                theme = next;
            }
        }
        assert!(changes <= 6, "{changes} changes in a minute");
        assert_ne!(Theme::for_hour(15.0, false), Theme::for_hour(15.5, false));
    }

    #[test]
    fn without_colour_the_theme_never_changes() {
        let noon = Theme::for_hour(12.0, true);
        for hour in [0.0, 6.5, 12.0 + 1.0 / 3600.0, 19.25] {
            assert_eq!(Theme::for_hour(hour, true), noon, "at {hour}h");
        }
    }

    /// The roles the owner could not tell apart: your text, tool rows
    /// (muted), meta (dim) and the accent are coloured apart from each
    /// other at every hour, and your text is brighter than the agent's
    /// (the terminal's own, 0xcc grey in Windows Terminal) on dark.
    #[test]
    fn user_text_tool_rows_meta_and_accent_are_told_apart() {
        fn rgb(style: Style) -> [f64; 3] {
            match style.fg {
                Some(Color::Rgb(r, g, b)) => [r, g, b].map(f64::from),
                other => panic!("not an RGB colour: {other:?}"),
            }
        }
        fn apart(a: [f64; 3], b: [f64; 3]) -> f64 {
            (0..3).map(|i| (a[i] - b[i]).powi(2)).sum::<f64>().sqrt()
        }
        for variant in [Variant::Dark, Variant::Light] {
            for quarter in 0..96 {
                let t = Theme::new(f64::from(quarter) / 4.0, variant, false);
                let roles = [
                    ("user", rgb(t.fg(Tone::User))),
                    ("tool", rgb(t.fg(Tone::Muted))),
                    ("meta", rgb(t.fg(Tone::Dim))),
                    ("accent", rgb(t.fg(Tone::Accent))),
                ];
                for (i, (a, ca)) in roles.iter().enumerate() {
                    for (b, cb) in &roles[i + 1..] {
                        let d = apart(*ca, *cb);
                        assert!(d >= 30.0, "{variant:?} {a}/{b} at {quarter}: {d:.0}");
                    }
                }
            }
        }
        let dark = Theme::new(12.0, Variant::Dark, false);
        let user = luminance(dark.fg(Tone::User).fg.unwrap());
        assert!(user > luminance(Color::Rgb(0xcc, 0xcc, 0xcc)) * 1.4);
    }

    #[test]
    fn vivid_keeps_hue_and_brightness_and_lifts_only_greyish_stops() {
        // Dawn-to-noon midway: grey-green, lifted to 60% saturation.
        let [r, g, b] = vivid([160.0, 180.0, 165.0]);
        assert!((g - 180.0).abs() < 1e-9 && r < g && b < g && b > r);
        assert!(((g - r) / g - MIN_SATURATION).abs() < 1e-9);
        assert_eq!(vivid([0.0, 212.0, 255.0]), [0.0, 212.0, 255.0]);
        assert_eq!(vivid([90.0, 90.0, 90.0]), [90.0, 90.0, 90.0]);
        assert_eq!(vivid([0.0; 3]), [0.0; 3]);
    }

    #[test]
    fn surfaces_are_backgrounds_in_truecolor_and_indexed_elsewhere() {
        let dark = Theme::new(12.0, Variant::Dark, false);
        assert_eq!(
            dark.surface(Surface::User).bg,
            Some(Color::Rgb(0x2a, 0x2d, 0x35))
        );
        for surface in [Surface::User, Surface::Add, Surface::Del] {
            let style = dark.surface(surface);
            assert_eq!(style.fg, None, "{surface:?} is a background only");
            let Some(Color::Rgb(r, g, b)) = style.bg else {
                panic!("{surface:?}: {style:?}");
            };
            // Faint: close to the background it is blended onto.
            assert!(luminance_rgb([r, g, b]) < 0.05, "{surface:?}");
        }
        let Some(Color::Rgb(r, g, b)) = dark.surface(Surface::Add).bg else {
            unreachable!()
        };
        assert!(g > r && g > b, "the add tint is green");
        let Some(Color::Rgb(r, g, b)) = dark.surface(Surface::Del).bg else {
            unreachable!()
        };
        assert!(r > g && r > b, "the del tint is red");
        let indexed = Theme::build(
            &Palette::ember(),
            12.0,
            Variant::Dark,
            false,
            ColorDepth::Ansi256,
        );
        for surface in [Surface::User, Surface::Add, Surface::Del] {
            assert!(
                matches!(indexed.surface(surface).bg, Some(Color::Indexed(_))),
                "{surface:?}"
            );
        }
        let light = Theme::new(12.0, Variant::Light, false);
        let Some(Color::Rgb(r, g, b)) = light.surface(Surface::User).bg else {
            unreachable!()
        };
        assert!(luminance_rgb([r, g, b]) > 0.8, "a light band on light");
        let plain = Theme::build(
            &Palette::ember(),
            12.0,
            Variant::Dark,
            true,
            ColorDepth::Ansi256,
        );
        assert_eq!(plain.surface(Surface::User), Style::default());
    }

    #[test]
    fn your_text_reads_on_your_band_and_the_agent_is_softer() {
        for variant in [Variant::Dark, Variant::Light] {
            let t = Theme::new(12.0, variant, false);
            let band = t.surface(Surface::User).bg.unwrap();
            assert!(contrast(t.fg(Tone::User).fg.unwrap(), band) >= 7.0);
            assert!(contrast(t.fg(Tone::Marker).fg.unwrap(), band) >= 3.0);
        }
        let dark = Theme::new(12.0, Variant::Dark, false);
        assert!(
            luminance(dark.fg(Tone::Assistant).fg.unwrap())
                < luminance(dark.fg(Tone::User).fg.unwrap())
        );
    }

    #[test]
    fn every_token_has_a_name_and_a_theme_draws_it() {
        let mut palette = Palette::ember();
        palette.dark.tokens.bg_user = [1, 2, 3];
        palette.dark.accent = Some([200, 100, 50]);
        let t = Theme::build(&palette, 12.0, Variant::Dark, false, ColorDepth::TrueColor);
        assert_eq!(t.surface(Surface::User).bg, Some(Color::Rgb(1, 2, 3)));
        assert_eq!(t.fg(Tone::Accent).fg, Some(Color::Rgb(200, 100, 50)));
        assert_eq!(t.fg(Tone::Text).fg, None, "auto: the terminal's own");
        let plain = Theme::build(&palette, 12.0, Variant::Dark, true, ColorDepth::TrueColor);
        assert_eq!(plain.surface(Surface::User).bg, None);
        // Names are unique.
        let names: std::collections::HashSet<_> = token_names().collect();
        assert_eq!(names.len(), token_names().count());
    }

    #[test]
    fn colour_depth_follows_the_terminal() {
        let term = |t: &'static str| move |k: &str| (k == "TERM").then(|| t.to_owned());
        assert_eq!(
            ColorDepth::detect(term("xterm-256color"), true),
            ColorDepth::TrueColor
        );
        assert_eq!(
            ColorDepth::detect(term("xterm-256color"), false),
            ColorDepth::Ansi256
        );
        assert_eq!(ColorDepth::detect(term("linux"), false), ColorDepth::Ansi16);
        assert_eq!(ColorDepth::detect(term("xterm"), false), ColorDepth::Ansi16);
        assert_eq!(
            ColorDepth::detect(|_: &str| None, false),
            ColorDepth::Ansi256
        );
    }

    #[test]
    fn smaller_depths_pick_the_nearest_colour() {
        assert_eq!(ColorDepth::Ansi256.paint([0, 0, 0]), Color::Indexed(16));
        assert_eq!(
            ColorDepth::Ansi256.paint([255, 255, 255]),
            Color::Indexed(231)
        );
        assert_eq!(
            ColorDepth::Ansi256.paint([0xff, 0x6e, 0x6e]),
            Color::Indexed(203)
        );
        assert_eq!(
            ColorDepth::Ansi256.paint([0x80, 0x80, 0x80]),
            Color::Indexed(244)
        );
        assert_eq!(
            ColorDepth::Ansi16.paint([0xff, 0x6e, 0x6e]),
            Color::LightRed
        );
        assert_eq!(
            ColorDepth::Ansi16.paint([0x5a, 0xd4, 0x8c]),
            Color::LightGreen
        );
        assert_eq!(ColorDepth::Ansi16.paint([0x14, 0x6c, 0x34]), Color::Green);
        assert_eq!(
            ColorDepth::Ansi16.paint([0x86, 0x8a, 0x9c]),
            Color::DarkGray
        );
        let t = Theme::build(
            &Palette::ember(),
            12.0,
            Variant::Dark,
            false,
            ColorDepth::Ansi16,
        );
        assert!(
            TEXT_TONES
                .iter()
                .filter(|t| **t != Tone::Text)
                .all(|tone| matches!(
                    t.fg(*tone).fg,
                    Some(c) if !matches!(c, Color::Rgb(..) | Color::Indexed(_))
                ))
        );
    }

    #[test]
    fn dim_stays_dimmer_than_ordinary_text() {
        let ordinary = luminance(Color::Rgb(204, 204, 204));
        for quarter in 0..=96 {
            let theme = Theme::for_hour(f64::from(quarter) / 4.0, false);
            let dim = luminance(theme.dim.fg.unwrap());
            assert!(dim < ordinary * 0.75, "dim at {quarter}: {dim:.3}");
        }
    }
}
