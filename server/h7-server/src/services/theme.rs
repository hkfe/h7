//! Theme: colour tokens and motion. Every plugin reads `Theme.Current`,
//! `Theme.Reduced` and `Theme:Ms`; only one with scope `define` (the
//! themes and motion plugins) registers palettes, picks the active one and
//! sets the motion spec.
//!
//! The primitive is v1's: the `theme` and `motion` UI pieces every window
//! keeps. The host makes them and hands each change to `publish`, the
//! hub's delivery to every window (a stand-in until Windows, M4.5). An
//! empty piece means the client's own, built-in one, as in v1.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use h7_lua::error::H7Error;
use h7_protocol::{Anim, UiPiece};
use tokio::sync::watch;

use super::{Caller, SCOPE_DENIED, bad_argument, error};

/// `Theme:Register`: a token is missing, a key is not a token, or a value
/// is not `#rrggbb`.
pub const THEME_INCOMPLETE: &str = "h7/theme_incomplete";

/// `Theme:Register`: `fg` on `bg` is under [`MIN_CONTRAST`].
pub const THEME_CONTRAST: &str = "h7/theme_contrast";

/// The colour roles of `apis/theme/Theme.d.luau` but `bg`: a palette gives
/// every one, and [`BACKGROUND`], and nothing else.
pub const TOKENS: &[&str] = &[
    "fg",
    "t0",
    "t0b",
    "t1",
    "t2",
    "t3",
    "t4",
    "hair",
    "faint",
    "cursor",
    "accent",
    "accent_dim",
    "accent_deep",
    "ok",
    "warn",
    "err",
    "err_dim",
    "user_bg",
    "user_mark",
    "user_fg",
    "assistant",
    "strong",
    "code",
    "heading",
    "code_kw",
    "code_str",
    "lnum",
    "tool_text",
    "look",
    "edit",
    "create",
    "run",
    "fail",
    "web",
    "mcp",
    "agent",
    "think",
    "think_txt",
    "plan",
    "add_fg",
    "del_fg",
    "add_bg",
    "del_bg",
    "diff_txt",
    "sel_bg",
    "meter_on",
    "meter_off",
    "agent_band",
    "agent_rail",
    "head_bg",
    "badge_bg",
    "badge_fg",
    "src_h7",
    "src_claude",
    "src_user",
    "src_project",
    "src_skill",
    "src_plugin",
    "src_script",
    "gold",
    "forge_1",
    "forge_2",
    "forge_3",
    "forge_4",
    "forge_light",
];

/// Not a token a prop may use, but every palette needs it: what colours
/// fade towards, and what `fg` is read against.
pub const BACKGROUND: &str = "bg";

/// The least `fg`/`bg` contrast a palette may have: approval cards are
/// drawn in it, and must stay readable (spec 9.5).
pub const MIN_CONTRAST: f64 = 3.0;

/// The client's built-in timings (`clients/tui/src/ui/motion.ts`), for
/// `Theme:Ms` before the motion plugin sets its own.
const BUILT_IN_MS: &[(&str, u64)] = &[
    ("instant", 0),
    ("fast", 120),
    ("normal", 240),
    ("slow", 480),
    ("step", 80),
    ("generation", 330),
    ("refresh", 1000),
    ("pulse", 1200),
    ("sweep", 2200),
    ("rest", 3800),
];

/// The most frames a second a motion spec may ask for.
pub const MAX_FPS: f64 = 120.0;

/// `Theme.Current`.
#[derive(Debug, Clone, PartialEq)]
pub struct ThemeInfo {
    pub name: String,
    /// True for a light palette: its `bg` is light.
    pub light: bool,
}

impl ThemeInfo {
    /// Before any palette is used: the client's built-in ember.
    pub fn built_in() -> ThemeInfo {
        ThemeInfo {
            name: "ember".into(),
            light: false,
        }
    }
}

/// `Theme:Ms`'s argument.
#[derive(Debug, Clone, PartialEq)]
pub enum MsOf {
    Token(String),
    Ms(f64),
}

/// `Theme:SetMotion(spec)`, as Luau gives it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MotionSpec {
    /// Milliseconds by name.
    pub tokens: BTreeMap<String, f64>,
    /// Cubic Bezier control points by name: four numbers each.
    pub easings: BTreeMap<String, Vec<f64>>,
    pub presets: BTreeMap<String, Anim>,
    pub fps: Option<f64>,
    /// The user asked for reduced motion (the motion plugin's `reduced`
    /// setting). Not in the apis sketch's `MotionSpec`: this is how
    /// `Theme.Reduced` learns it.
    pub reduced: Option<bool>,
}

/// What `Theme:Register` hands back; dropping it takes the palette away.
#[derive(Debug, Clone, PartialEq)]
pub struct PaletteHandle {
    pub name: String,
    owner: String,
    /// Which registration of `name` this is: registering it again makes a
    /// new one, and an older handle no longer takes it away.
    generation: u64,
}

/// Hands a changed piece to every window. The host calls it with its state
/// locked, so pieces reach windows in the order the state changed: it must
/// not call back into the Theme host. Lock order: Theme state, then
/// whatever `publish` takes (the hub's windows, M4.5).
pub type Publish = Arc<dyn Fn(UiPiece) + Send + Sync>;

/// Whether the user asked for reduced motion outside the motion plugin:
/// `config.toml`'s `[motion] reduced`, which 0.4 read and the guide still
/// names. Read each time a spec is set.
pub type AskedReduced = Arc<dyn Fn() -> bool + Send + Sync>;

struct Palette {
    /// The plugin that registered it.
    owner: String,
    generation: u64,
    colors: BTreeMap<String, String>,
}

#[derive(Default)]
struct State {
    palettes: BTreeMap<String, Palette>,
    /// The last registration's generation.
    generation: u64,
    active: Option<String>,
    motion: Option<UiPiece>,
    ms: BTreeMap<String, u64>,
}

/// The Theme host.
#[derive(Clone)]
pub struct ThemeHost {
    state: Arc<Mutex<State>>,
    current: Arc<watch::Sender<ThemeInfo>>,
    reduced: Arc<watch::Sender<bool>>,
    publish: Publish,
    asked_reduced: AskedReduced,
}

impl ThemeHost {
    pub fn new(publish: Publish) -> ThemeHost {
        ThemeHost {
            state: Arc::default(),
            current: Arc::new(watch::channel(ThemeInfo::built_in()).0),
            reduced: Arc::new(watch::channel(false).0),
            publish,
            asked_reduced: Arc::new(|| false),
        }
    }

    /// The host with `asked`: a spec is reduced when it says so or when
    /// `asked` does (see [`AskedReduced`]).
    pub fn with_asked_reduced(mut self, asked: AskedReduced) -> ThemeHost {
        self.asked_reduced = asked;
        self
    }

    /// `Theme.Current`, a value that changes.
    pub fn current(&self) -> watch::Receiver<ThemeInfo> {
        self.current.subscribe()
    }

    /// `Theme.Reduced`, a value that changes.
    pub fn reduced(&self) -> watch::Receiver<bool> {
        self.reduced.subscribe()
    }

    /// The user's `motion.reduced` in config.toml: `Theme.Reduced` until
    /// a motion plugin sets the spec (`Theme:SetMotion`), which then
    /// decides. While the motion plugin is a v1 script, this is how a v2
    /// plugin hears that the user asked for reduced motion.
    pub fn config_reduced(&self, on: bool) {
        let state = self.lock();
        if state.motion.is_none() {
            self.reduced
                .send_if_modified(|was| std::mem::replace(was, on) != on);
        }
        drop(state);
    }

    /// The pieces a window that just opened keeps: the theme piece while a
    /// palette is in use, the motion piece once a spec is set. One not set
    /// is left out, so a v1 script's piece of that kind still holds.
    pub fn pieces(&self) -> Vec<UiPiece> {
        let state = self.lock();
        let palette = (state.active.as_ref()).is_some_and(|n| state.palettes.contains_key(n));
        let mut out = Vec::new();
        if palette {
            out.push(theme_piece(&state));
        }
        if state.motion.is_some() {
            out.push(motion_piece(&state));
        }
        out
    }

    /// `Theme:Ms(token)`: milliseconds of a motion token, or of a number.
    pub fn ms(&self, of: &MsOf) -> Result<u64, H7Error> {
        match of {
            MsOf::Ms(ms) => to_ms(*ms).ok_or_else(|| {
                bad_argument(format!(
                    "Theme:Ms takes milliseconds of 0 or more, not {ms}"
                ))
            }),
            MsOf::Token(token) => {
                let state = self.lock();
                let built_in = BUILT_IN_MS
                    .iter()
                    .find(|(t, _)| t == token)
                    .map(|(_, ms)| *ms);
                state
                    .ms
                    .get(token)
                    .copied()
                    .or(built_in)
                    .ok_or_else(|| bad_argument(format!("{token:?} is not a motion token")))
            }
        }
    }

    /// `Theme:Register(name, palette)`: every [`TOKENS`] and [`BACKGROUND`]
    /// as `#rrggbb` and no other key ([`THEME_INCOMPLETE`]), `fg` readable
    /// on `bg` ([`THEME_CONTRAST`]). The plugin that registered a
    /// name may register it again; another may not.
    pub fn register(
        &self,
        caller: &Caller,
        define: bool,
        name: &str,
        colors: BTreeMap<String, String>,
    ) -> Result<PaletteHandle, H7Error> {
        need_define(caller, define, "Theme:Register")?;
        check_name(name)?;
        check_palette(&colors)?;
        let owner = caller.id().label();
        let mut state = self.lock();
        if let Some(had) = state.palettes.get(name)
            && had.owner != owner
        {
            return Err(bad_argument(format!(
                "palette {name:?} is {}'s; pick another name",
                had.owner
            )));
        }
        state.generation += 1;
        let generation = state.generation;
        state.palettes.insert(
            name.to_string(),
            Palette {
                owner: owner.clone(),
                generation,
                colors,
            },
        );
        if state.active.as_deref() == Some(name) {
            self.changed_theme(&state);
        }
        Ok(PaletteHandle {
            name: name.to_string(),
            owner,
            generation,
        })
    }

    /// A palette's handle was dropped (or its plugin stopped): it goes, and
    /// if it was the active one, windows go back to their own. A handle from
    /// before the name was registered again does nothing.
    pub fn unregister(&self, handle: &PaletteHandle) {
        let mut state = self.lock();
        match state.palettes.get(&handle.name) {
            Some(p) if p.owner == handle.owner && p.generation == handle.generation => {}
            _ => return,
        }
        state.palettes.remove(&handle.name);
        if state.active.as_deref() == Some(handle.name.as_str()) {
            state.active = None;
            self.changed_theme(&state);
        }
    }

    /// `Theme:Use(name)`: makes a registered palette the active one.
    pub fn use_palette(&self, caller: &Caller, define: bool, name: &str) -> Result<(), H7Error> {
        need_define(caller, define, "Theme:Use")?;
        let mut state = self.lock();
        if !state.palettes.contains_key(name) {
            return Err(bad_argument(format!(
                "no palette {name:?}: Theme:Register it first"
            )));
        }
        if state.active.as_deref() != Some(name) {
            state.active = Some(name.to_string());
            self.changed_theme(&state);
        }
        Ok(())
    }

    /// `Theme:SetMotion(spec)`: the shared timings, easings and presets.
    pub fn set_motion(
        &self,
        caller: &Caller,
        define: bool,
        spec: MotionSpec,
    ) -> Result<(), H7Error> {
        need_define(caller, define, "Theme:SetMotion")?;
        let mut tokens = BTreeMap::new();
        for (token, ms) in &spec.tokens {
            let ms = to_ms(*ms).ok_or_else(|| {
                bad_argument(format!(
                    "motion token {token:?} is {ms}, not milliseconds of 0 or more"
                ))
            })?;
            tokens.insert(token.clone(), ms);
        }
        let mut easings = BTreeMap::new();
        for (easing, points) in &spec.easings {
            let curve: [f64; 4] = (points.as_slice().try_into().ok())
                .filter(|p: &[f64; 4]| p.iter().all(|n| n.is_finite()))
                // x1 and x2 outside 0..1 bend the curve back in time.
                .filter(|p| (0.0..=1.0).contains(&p[0]) && (0.0..=1.0).contains(&p[2]))
                .ok_or_else(|| {
                    bad_argument(format!(
                        "easing {easing:?} takes four numbers (x1, y1, x2, y2), x1 and x2 in 0 to 1"
                    ))
                })?;
            easings.insert(easing.clone(), curve);
        }
        let fps = match spec.fps {
            None => None,
            Some(fps) if fps.is_finite() && (1.0..=MAX_FPS).contains(&fps) => {
                Some(fps.round() as u32)
            }
            Some(fps) => {
                return Err(bad_argument(format!("Fps is 1 to {MAX_FPS}, not {fps}")));
            }
        };
        let reduced = spec.reduced.unwrap_or(false) || (self.asked_reduced)();
        let piece = UiPiece::Motion {
            tokens: tokens.clone(),
            easings,
            presets: spec.presets,
            reduced,
            fps,
        };
        // Published under the lock, as `changed_theme` does: two calls at
        // once cannot leave windows on one spec and the state on the other.
        let mut state = self.lock();
        state.ms = tokens;
        state.motion = Some(piece.clone());
        self.reduced
            .send_if_modified(|was| std::mem::replace(was, reduced) != reduced);
        (self.publish)(piece);
        drop(state);
        Ok(())
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Tells every window and `Theme.Current` of the active palette.
    fn changed_theme(&self, state: &State) {
        let info = match state
            .active
            .as_ref()
            .and_then(|n| Some((n, state.palettes.get(n)?)))
        {
            Some((name, palette)) => ThemeInfo {
                name: name.clone(),
                light: palette
                    .colors
                    .get(BACKGROUND)
                    .and_then(|bg| rgb(bg))
                    .is_some_and(is_light),
            },
            None => ThemeInfo::built_in(),
        };
        self.current.send_if_modified(|was| {
            let changed = *was != info;
            *was = info;
            changed
        });
        (self.publish)(theme_piece(state));
    }
}

fn need_define(caller: &Caller, define: bool, method: &str) -> Result<(), H7Error> {
    if define {
        return Ok(());
    }
    Err(error(
        SCOPE_DENIED,
        format!(
            "{} may not call {method}: add define to [services] theme in plugin.toml",
            caller.plugin
        ),
    ))
}

fn check_name(name: &str) -> Result<(), H7Error> {
    let fits = !name.is_empty()
        && name.len() <= 32
        && (name.bytes())
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-');
    if fits {
        return Ok(());
    }
    Err(bad_argument(format!(
        "a palette's name is 1 to 32 of a-z, 0-9, _ and -, not {name:?}"
    )))
}

fn check_palette(colors: &BTreeMap<String, String>) -> Result<(), H7Error> {
    let missing: Vec<&str> = (TOKENS.iter().chain([&BACKGROUND]))
        .filter(|t| !colors.contains_key(**t))
        .copied()
        .collect();
    if !missing.is_empty() {
        return Err(error(
            THEME_INCOMPLETE,
            format!(
                "the palette has no {}: give every token",
                missing.join(", ")
            ),
        ));
    }
    if let Some(key) = (colors.keys()).find(|k| *k != BACKGROUND && !TOKENS.contains(&k.as_str())) {
        return Err(error(
            THEME_INCOMPLETE,
            format!("{key:?} is not a token: a palette gives the tokens and bg, nothing else"),
        ));
    }
    for (key, value) in colors {
        if rgb(value).is_none() {
            return Err(error(
                THEME_INCOMPLETE,
                format!("{key} is {value:?}: a colour is \"#rrggbb\""),
            ));
        }
    }
    let (fg, bg) = (rgb(&colors["fg"]), rgb(&colors[BACKGROUND]));
    if let (Some(fg), Some(bg)) = (fg, bg) {
        let ratio = contrast(fg, bg);
        if ratio < MIN_CONTRAST {
            return Err(error(
                THEME_CONTRAST,
                format!(
                    "fg on bg has a contrast of {ratio:.2}; a palette needs {MIN_CONTRAST} or more"
                ),
            ));
        }
    }
    Ok(())
}

/// Milliseconds as a whole number, if `ms` is one of 0 or more.
fn to_ms(ms: f64) -> Option<u64> {
    (ms.is_finite() && ms >= 0.0 && ms <= u32::MAX as f64).then(|| ms.round() as u64)
}

/// `#rrggbb` as three bytes.
fn rgb(color: &str) -> Option<[u8; 3]> {
    let hex = color.strip_prefix('#')?;
    if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let byte = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).ok();
    Some([byte(0)?, byte(2)?, byte(4)?])
}

/// Relative luminance (WCAG 2).
fn luminance([r, g, b]: [u8; 3]) -> f64 {
    let channel = |c: u8| {
        let c = f64::from(c) / 255.0;
        if c <= 0.039_28 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * channel(r) + 0.7152 * channel(g) + 0.0722 * channel(b)
}

/// True when `bg` contrasts more with black than with white, so only a
/// dark `fg` reads on it.
fn is_light(bg: [u8; 3]) -> bool {
    contrast(bg, [0, 0, 0]) > contrast(bg, [255, 255, 255])
}

/// The contrast ratio of two colours (WCAG 2): 1 to 21.
fn contrast(a: [u8; 3], b: [u8; 3]) -> f64 {
    let (la, lb) = (luminance(a), luminance(b));
    (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
}

fn theme_piece(state: &State) -> UiPiece {
    match state
        .active
        .as_ref()
        .and_then(|n| Some((n, state.palettes.get(n)?)))
    {
        Some((name, palette)) => UiPiece::Theme {
            name: name.clone(),
            colors: palette.colors.clone(),
        },
        None => UiPiece::Theme {
            name: String::new(),
            colors: BTreeMap::new(),
        },
    }
}

fn motion_piece(state: &State) -> UiPiece {
    state.motion.clone().unwrap_or(UiPiece::Motion {
        tokens: BTreeMap::new(),
        easings: BTreeMap::new(),
        presets: BTreeMap::new(),
        reduced: false,
        fps: None,
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use crate::services::BAD_ARGUMENT;

    type Sent = Arc<Mutex<Vec<UiPiece>>>;

    fn host() -> (ThemeHost, Sent) {
        let sent: Sent = Arc::default();
        let into = Arc::clone(&sent);
        let host = ThemeHost::new(Arc::new(move |piece| into.lock().unwrap().push(piece)));
        (host, sent)
    }

    /// Every token, light grey on near black; `bg` as given.
    fn palette(bg: &str) -> BTreeMap<String, String> {
        let mut colors: BTreeMap<String, String> = TOKENS
            .iter()
            .map(|t| (t.to_string(), "#cccccc".to_string()))
            .collect();
        colors.insert(BACKGROUND.into(), bg.into());
        colors
    }

    fn themes() -> Caller {
        Caller::new("themes")
    }

    /// The names in the `export type Token = ...` union of the contract.
    fn contract_tokens() -> Vec<String> {
        // Read, not embedded: scripts/registry.py refuses any embedded
        // .luau under server/h7-server/src (the defaults come from build.rs).
        let path =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../apis/theme/Theme.d.luau");
        let d = std::fs::read_to_string(path).unwrap();
        let d = d.as_str();
        let start = d.find("export type Token =").unwrap();
        let rest = &d[start..];
        let end = rest.find("\n\n").unwrap();
        (rest[..end].lines())
            .filter(|l| !l.trim_start().starts_with("--"))
            .flat_map(|l| l.split('"').skip(1).step_by(2))
            .map(str::to_string)
            .collect()
    }

    #[test]
    fn the_token_list_matches_the_apis_sketch() {
        let mut ours: Vec<String> = (TOKENS.iter().chain([&BACKGROUND]))
            .map(|t| t.to_string())
            .collect();
        let mut theirs = contract_tokens();
        assert!(theirs.contains(&"src_h7".to_string()), "{theirs:?}");
        ours.sort_unstable();
        theirs.sort_unstable();
        assert_eq!(ours, theirs, "TOKENS and bg are apis/theme Token");
        let mut sorted = TOKENS.to_vec();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted.len(), TOKENS.len(), "no token twice");
    }

    #[test]
    fn register_then_use_sends_the_palette_and_changes_current() {
        let (host, sent) = host();
        let current = host.current();
        assert_eq!(*current.borrow(), ThemeInfo::built_in());
        host.register(&themes(), true, "night", palette("#0c0c0c"))
            .unwrap();
        assert!(sent.lock().unwrap().is_empty(), "not active yet");
        host.use_palette(&themes(), true, "night").unwrap();
        let sent = sent.lock().unwrap();
        assert!(
            matches!(&sent[..], [UiPiece::Theme { name, colors }] if name == "night" && colors["bg"] == "#0c0c0c"),
            "{sent:?}"
        );
        assert!(current.has_changed().unwrap());
        assert_eq!(current.borrow().name, "night");
        assert!(!current.borrow().light);
    }

    #[test]
    fn a_light_background_makes_a_light_theme() {
        let (host, _) = host();
        let mut ash = palette("#f4f2ee");
        ash.insert("fg".into(), "#2a2622".into());
        host.register(&themes(), true, "ash", ash).unwrap();
        host.use_palette(&themes(), true, "ash").unwrap();
        assert!(host.current().borrow().light);
    }

    #[test]
    fn a_mid_grey_background_is_light() {
        // White on #b0b0b0 is about 2.2:1; only a dark fg reads on it.
        let (host, _) = host();
        let mut grey = palette("#b0b0b0");
        grey.insert("fg".into(), "#000000".into());
        host.register(&themes(), true, "grey", grey).unwrap();
        host.use_palette(&themes(), true, "grey").unwrap();
        assert!(host.current().borrow().light);
        assert!(!is_light([0x40, 0x40, 0x40]));
    }

    #[test]
    fn a_palette_gives_no_key_but_the_tokens_and_bg() {
        let (host, _) = host();
        let mut colors = palette("#000000");
        colors.insert("extra".into(), "#ff8f40".into());
        let err = host.register(&themes(), true, "x", colors).unwrap_err();
        assert_eq!(err.code, THEME_INCOMPLETE);
        assert!(err.message.contains("\"extra\""), "{}", err.message);
        let mut odd = palette("#000000");
        odd.insert("Not A Name".into(), "#ff8f40".into());
        let err = host.register(&themes(), true, "x", odd).unwrap_err();
        assert_eq!(err.code, THEME_INCOMPLETE);
    }

    #[test]
    fn defining_needs_the_scope() {
        let (host, sent) = host();
        let reader = Caller::new("saver");
        let err = host
            .register(&reader, false, "x", palette("#000000"))
            .unwrap_err();
        assert_eq!(err.code, SCOPE_DENIED);
        assert!(err.message.contains("[services] theme"), "{}", err.message);
        assert_eq!(
            host.use_palette(&reader, false, "x").unwrap_err().code,
            SCOPE_DENIED
        );
        let err = host
            .set_motion(&reader, false, MotionSpec::default())
            .unwrap_err();
        assert_eq!(err.code, SCOPE_DENIED);
        assert!(sent.lock().unwrap().is_empty());
    }

    #[test]
    fn a_palette_must_give_every_token_as_hex() {
        let (host, _) = host();
        let mut short = palette("#000000");
        short.remove("warn");
        let err = host.register(&themes(), true, "x", short).unwrap_err();
        assert_eq!(err.code, THEME_INCOMPLETE);
        assert!(err.message.contains("warn"), "{}", err.message);
        let mut no_src = palette("#000000");
        no_src.remove("src_h7");
        let err = host.register(&themes(), true, "x", no_src).unwrap_err();
        assert_eq!(err.code, THEME_INCOMPLETE);
        assert!(err.message.contains("src_h7"), "{}", err.message);
        let mut no_bg = palette("#000000");
        no_bg.remove("bg");
        let err = host.register(&themes(), true, "x", no_bg).unwrap_err();
        assert_eq!(err.code, THEME_INCOMPLETE);
        for bad in ["red", "#abc", "#gggggg", "cccccc", "#cccccc0"] {
            let mut colors = palette("#000000");
            colors.insert("accent".into(), bad.into());
            let err = host.register(&themes(), true, "x", colors).unwrap_err();
            assert_eq!(err.code, THEME_INCOMPLETE, "{bad}");
        }
        // A bad name is a bad argument, not an incomplete palette.
        for name in ["", "Ember", "a b", &"x".repeat(33)] {
            let err = host
                .register(&themes(), true, name, palette("#000000"))
                .unwrap_err();
            assert_eq!(err.code, BAD_ARGUMENT, "{name:?}");
        }
    }

    #[test]
    fn a_palette_with_too_little_contrast_is_refused() {
        let (host, _) = host();
        let mut dim = palette("#000000");
        dim.insert("fg".into(), "#444444".into());
        let err = host.register(&themes(), true, "dim", dim).unwrap_err();
        assert_eq!(err.code, THEME_CONTRAST);
        assert!(err.message.contains("contrast"), "{}", err.message);
        assert!((contrast([0, 0, 0], [255, 255, 255]) - 21.0).abs() < 1e-9);
    }

    #[test]
    fn a_name_is_its_first_plugins() {
        let (host, _) = host();
        host.register(&themes(), true, "ember", palette("#000000"))
            .unwrap();
        // The owner may register it again.
        host.register(&themes(), true, "ember", palette("#111111"))
            .unwrap();
        let err = host
            .register(&Caller::new("other"), true, "ember", palette("#000000"))
            .unwrap_err();
        assert_eq!(err.code, BAD_ARGUMENT);
        assert!(err.message.contains("themes"), "{}", err.message);
    }

    #[test]
    fn use_needs_a_registered_palette() {
        let (host, _) = host();
        let err = host.use_palette(&themes(), true, "ash").unwrap_err();
        assert_eq!(err.code, BAD_ARGUMENT);
    }

    #[test]
    fn dropping_the_active_palette_gives_windows_their_own() {
        let (host, sent) = host();
        let handle = host
            .register(&themes(), true, "ember", palette("#000000"))
            .unwrap();
        host.use_palette(&themes(), true, "ember").unwrap();
        host.unregister(&handle);
        let last = sent.lock().unwrap().last().cloned().unwrap();
        assert_eq!(
            last,
            UiPiece::Theme {
                name: String::new(),
                colors: BTreeMap::new()
            }
        );
        assert_eq!(*host.current().borrow(), ThemeInfo::built_in());
        assert!(host.use_palette(&themes(), true, "ember").is_err());
    }

    #[test]
    fn dropping_an_old_handle_keeps_the_palette_registered_again() {
        let (host, sent) = host();
        let old = host
            .register(&themes(), true, "ember", palette("#000000"))
            .unwrap();
        let new = host
            .register(&themes(), true, "ember", palette("#111111"))
            .unwrap();
        host.use_palette(&themes(), true, "ember").unwrap();
        let before = sent.lock().unwrap().len();
        host.unregister(&old);
        assert_eq!(sent.lock().unwrap().len(), before, "nothing changed");
        assert_eq!(host.current().borrow().name, "ember");
        assert!(
            matches!(&host.pieces()[0], UiPiece::Theme { colors, .. } if colors["bg"] == "#111111")
        );
        host.unregister(&new);
        assert_eq!(*host.current().borrow(), ThemeInfo::built_in());
    }

    #[test]
    fn set_motion_publishes_in_the_order_the_state_changed() {
        // Each publish reads the state's spec: under the lock it is always
        // the one being published.
        let host_cell: Arc<Mutex<Option<ThemeHost>>> = Arc::default();
        let seen: Arc<Mutex<Vec<bool>>> = Arc::default();
        let (cell, into) = (Arc::clone(&host_cell), Arc::clone(&seen));
        let host = ThemeHost::new(Arc::new(move |_piece| {
            let host = cell.lock().unwrap().clone().unwrap();
            // The lock is held: try_lock fails, so nothing changes it now.
            into.lock().unwrap().push(host.state.try_lock().is_err());
        }));
        *host_cell.lock().unwrap() = Some(host.clone());
        host.set_motion(&Caller::new("motion"), true, MotionSpec::default())
            .unwrap();
        assert_eq!(*seen.lock().unwrap(), [true]);
        *host_cell.lock().unwrap() = None;
    }

    #[test]
    fn reduced_motion_asked_in_config_holds_whatever_the_spec_says() {
        let sent: Arc<Mutex<Vec<UiPiece>>> = Arc::default();
        let into = Arc::clone(&sent);
        let host = ThemeHost::new(Arc::new(move |piece| into.lock().unwrap().push(piece)))
            .with_asked_reduced(Arc::new(|| true));
        let reduced = host.reduced();
        host.set_motion(&Caller::new("motion"), true, MotionSpec::default())
            .unwrap();
        assert!(*reduced.borrow());
        assert!(matches!(
            &sent.lock().unwrap()[..],
            [UiPiece::Motion { reduced: true, .. }]
        ));
    }

    #[test]
    fn set_motion_sends_the_spec_and_sets_ms_and_reduced() {
        let (host, sent) = host();
        let reduced = host.reduced();
        assert_eq!(
            host.ms(&MsOf::Token("fast".into())).unwrap(),
            120,
            "built in"
        );
        let spec = MotionSpec {
            tokens: BTreeMap::from([("fast".into(), 90.0), ("glow".into(), 1500.4)]),
            easings: BTreeMap::from([("standard".into(), vec![0.4, 0.0, 0.2, 1.0])]),
            presets: BTreeMap::from([("pulse".into(), Anim::default())]),
            fps: Some(30.0),
            reduced: Some(true),
        };
        host.set_motion(&Caller::new("motion"), true, spec).unwrap();
        assert_eq!(host.ms(&MsOf::Token("fast".into())).unwrap(), 90);
        assert_eq!(host.ms(&MsOf::Token("glow".into())).unwrap(), 1500);
        // A token the spec leaves out keeps the client's built-in timing.
        assert_eq!(host.ms(&MsOf::Token("slow".into())).unwrap(), 480);
        assert_eq!(host.ms(&MsOf::Ms(12.6)).unwrap(), 13);
        assert!(*reduced.borrow());
        let sent = sent.lock().unwrap();
        assert!(
            matches!(&sent[..], [UiPiece::Motion { reduced: true, fps: Some(30), tokens, .. }] if tokens["fast"] == 90),
            "{sent:?}"
        );
        assert_eq!(
            host.pieces(),
            [sent[0].clone()],
            "no palette: no theme piece"
        );
    }

    // config.toml's motion.reduced holds until a motion plugin sets the
    // spec, which then decides.
    #[test]
    fn reduced_follows_the_config_until_the_motion_spec_says() {
        let (host, sent) = host();
        let reduced = host.reduced();
        host.config_reduced(true);
        assert!(*reduced.borrow());
        host.config_reduced(false);
        assert!(!*reduced.borrow());
        host.config_reduced(true);
        let spec = MotionSpec {
            tokens: BTreeMap::new(),
            easings: BTreeMap::new(),
            presets: BTreeMap::new(),
            fps: None,
            reduced: Some(false),
        };
        host.set_motion(&Caller::new("motion"), true, spec).unwrap();
        assert!(!*reduced.borrow());
        host.config_reduced(true);
        assert!(!*reduced.borrow(), "the spec decides once set");
        assert_eq!(sent.lock().unwrap().len(), 1, "the config sends no piece");
    }

    #[test]
    fn wrong_timings_are_refused() {
        let (host, _) = host();
        for ms in [-1.0, f64::NAN, f64::INFINITY] {
            assert_eq!(
                host.ms(&MsOf::Ms(ms)).unwrap_err().code,
                BAD_ARGUMENT,
                "{ms}"
            );
        }
        assert_eq!(
            host.ms(&MsOf::Token("nope".into())).unwrap_err().code,
            BAD_ARGUMENT
        );
        let motion = Caller::new("motion");
        let bad = [
            MotionSpec {
                tokens: BTreeMap::from([("fast".into(), -5.0)]),
                ..MotionSpec::default()
            },
            MotionSpec {
                easings: BTreeMap::from([("e".into(), vec![0.0, 1.0])]),
                ..MotionSpec::default()
            },
            MotionSpec {
                easings: BTreeMap::from([("e".into(), vec![1.5, 0.0, 0.2, 1.0])]),
                ..MotionSpec::default()
            },
            MotionSpec {
                easings: BTreeMap::from([("e".into(), vec![0.4, 0.0, -0.1, 1.0])]),
                ..MotionSpec::default()
            },
            MotionSpec {
                fps: Some(0.0),
                ..MotionSpec::default()
            },
            MotionSpec {
                fps: Some(500.0),
                ..MotionSpec::default()
            },
        ];
        for spec in bad {
            let err = host.set_motion(&motion, true, spec.clone()).unwrap_err();
            assert_eq!(err.code, BAD_ARGUMENT, "{spec:?}");
        }
    }

    #[test]
    fn a_new_window_gets_only_the_pieces_that_were_set() {
        // Nothing set: no piece, so a v1 script's theme and motion hold.
        let (host, _) = host();
        assert!(host.pieces().is_empty());
        // A palette registered but not used is not sent either.
        host.register(&themes(), true, "night", palette("#0c0c0c"))
            .unwrap();
        assert!(host.pieces().is_empty());
        host.use_palette(&themes(), true, "night").unwrap();
        assert!(
            matches!(&host.pieces()[..], [UiPiece::Theme { name, .. }] if name == "night"),
            "{:?}",
            host.pieces()
        );
        host.set_motion(&Caller::new("motion"), true, MotionSpec::default())
            .unwrap();
        assert!(matches!(
            &host.pieces()[..],
            [UiPiece::Theme { .. }, UiPiece::Motion { .. }]
        ));
    }
}
