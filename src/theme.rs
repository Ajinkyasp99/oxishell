//! Themes in the Warp theme format (https://github.com/warpdotdev/themes).
//!
//! A theme colours the whole window, not only the terminal: background (solid
//! or a top→bottom gradient, optionally an image), accent (solid or a
//! left→right gradient), foreground, surface shading (`details: darker|lighter`)
//! and the 16 ANSI colours. Built-in themes are bundled Warp theme files; users
//! can drop any Warp `.yaml` theme into `~/.config/oxishell/themes/`.
//!
//! The special theme `default` keeps the native GNOME/libadwaita look and
//! follows the system light/dark setting.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use yaml_rust2::{Yaml, YamlLoader};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rgb(pub u8, pub u8, pub u8);

impl Rgb {
    pub fn parse(s: &str) -> Option<Rgb> {
        let h = s.trim().trim_start_matches('#');
        // Byte slicing below needs ASCII; `from_str_radix` alone would also take a `+`.
        if !h.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let v = |i: usize, n: usize| u8::from_str_radix(&h[i..i + n], 16).ok();
        match h.len() {
            6 | 8 => Some(Rgb(v(0, 2)?, v(2, 2)?, v(4, 2)?)),
            3 => Some(Rgb(v(0, 1)? * 17, v(1, 1)? * 17, v(2, 1)? * 17)),
            _ => None,
        }
    }
    pub fn hex(&self) -> String {
        format!("#{:02x}{:02x}{:02x}", self.0, self.1, self.2)
    }
    /// Relative luminance (sRGB approximation), 0..1.
    pub fn luminance(&self) -> f64 {
        let c = |v: u8| {
            let x = v as f64 / 255.0;
            if x <= 0.03928 {
                x / 12.92
            } else {
                ((x + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * c(self.0) + 0.7152 * c(self.1) + 0.0722 * c(self.2)
    }
    /// Linear blend: t=0 → self, t=1 → other.
    pub fn mix(&self, o: Rgb, t: f64) -> Rgb {
        let m = |a: u8, b: u8| (a as f64 + (b as f64 - a as f64) * t).round().clamp(0.0, 255.0) as u8;
        Rgb(m(self.0, o.0), m(self.1, o.1), m(self.2, o.2))
    }
    pub fn rgba(&self, a: f64) -> String {
        format!("rgba({},{},{},{a:.3})", self.0, self.1, self.2)
    }
    /// max − min channel, 0..1: how much colour (vs. grey) there is.
    pub fn chroma(&self) -> f64 {
        let mx = self.0.max(self.1).max(self.2) as f64;
        let mn = self.0.min(self.1).min(self.2) as f64;
        (mx - mn) / 255.0
    }
    /// (hue 0..360, saturation 0..1, lightness 0..1)
    pub fn to_hsl(&self) -> (f64, f64, f64) {
        let (r, g, b) = (self.0 as f64 / 255.0, self.1 as f64 / 255.0, self.2 as f64 / 255.0);
        let mx = r.max(g).max(b);
        let mn = r.min(g).min(b);
        let l = (mx + mn) / 2.0;
        let d = mx - mn;
        if d == 0.0 {
            return (0.0, 0.0, l);
        }
        let s = d / (1.0 - (2.0 * l - 1.0).abs());
        let h = if mx == r {
            60.0 * (((g - b) / d).rem_euclid(6.0))
        } else if mx == g {
            60.0 * ((b - r) / d + 2.0)
        } else {
            60.0 * ((r - g) / d + 4.0)
        };
        (h, s.min(1.0), l)
    }
    pub fn from_hsl(h: f64, s: f64, l: f64) -> Rgb {
        let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
        let hp = h.rem_euclid(360.0) / 60.0;
        let x = c * (1.0 - (hp.rem_euclid(2.0) - 1.0).abs());
        let (r, g, b) = match hp as u32 {
            0 => (c, x, 0.0),
            1 => (x, c, 0.0),
            2 => (0.0, c, x),
            3 => (0.0, x, c),
            4 => (x, 0.0, c),
            _ => (c, 0.0, x),
        };
        let m = l - c / 2.0;
        let v = |t: f64| ((t + m) * 255.0).round().clamp(0.0, 255.0) as u8;
        Rgb(v(r), v(g), v(b))
    }
}

/// Standard hue of each ANSI slot (black and white are never changed).
const SLOT_HUE: [f64; 8] = [0.0, 0.0, 120.0, 50.0, 215.0, 300.0, 180.0, 0.0];
/// Below this chroma an ANSI colour reads as "almost white/grey".
const WASHED_OUT: f64 = 0.42;

/// Make washed-out (pastel, near-white) colour slots readable as real colours:
/// they get the slot's standard hue at a saturation and lightness that stand
/// out from the foreground. Colours that are already vivid are kept.
pub fn vivid(c: Rgb, slot: usize, bright: bool, dark_bg: bool) -> Rgb {
    if slot == 0 || slot == 7 || c.chroma() >= WASHED_OUT {
        return c;
    }
    let (_, s, l) = c.to_hsl();
    let (s_min, lo, hi) = match (dark_bg, bright) {
        (true, false) => (0.70, 0.50, 0.64),
        (true, true) => (0.80, 0.60, 0.74),
        (false, false) => (0.65, 0.30, 0.42),
        (false, true) => (0.70, 0.38, 0.50),
    };
    Rgb::from_hsl(SLOT_HUE[slot], s.max(s_min), l.clamp(lo, hi))
}

const BLACK: Rgb = Rgb(0, 0, 0);
const WHITE: Rgb = Rgb(255, 255, 255);

/// Colours of code structure in the editor (see [`Theme::code_colours`]).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CodeColours {
    /// Brackets, tags and blocks by depth, over and over.
    pub depth: [Rgb; 5],
    /// Variables by the number of their name, over and over.
    pub names: [Rgb; 7],
    /// Code outside the block in focus.
    pub dim: Rgb,
}

const NAMES_ON_DARK: [Rgb; 7] = [
    Rgb(0xf0, 0xa6, 0xa0),
    Rgb(0xa8, 0xd0, 0x8d),
    Rgb(0x8f, 0xc7, 0xf0),
    Rgb(0xe3, 0xb7, 0xee),
    Rgb(0xe8, 0xcf, 0x86),
    Rgb(0x86, 0xd6, 0xcb),
    Rgb(0xc0, 0xb6, 0xf5),
];
const NAMES_ON_LIGHT: [Rgb; 7] = [
    Rgb(0xa3, 0x3a, 0x32),
    Rgb(0x3d, 0x6e, 0x1f),
    Rgb(0x14, 0x60, 0x8f),
    Rgb(0x83, 0x38, 0x9a),
    Rgb(0x7a, 0x5a, 0x00),
    Rgb(0x0b, 0x6b, 0x62),
    Rgb(0x57, 0x47, 0xa8),
];
/// Least contrast of code colours with the background. Lower than for grey text,
/// so that light themes keep colours that can be told apart.
const CODE_CONTRAST: f64 = 3.2;

fn contrast(a: Rgb, b: Rgb) -> f64 {
    let (a, b) = (a.luminance(), b.luminance());
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

/// `c`, moved toward white or black until it can be read on `background`.
fn readable(c: Rgb, background: Rgb) -> Rgb {
    let to = if contrast(WHITE, background) > contrast(BLACK, background) {
        WHITE
    } else {
        BLACK
    };
    (0..=20)
        .map(|i| c.mix(to, i as f64 / 20.0))
        .find(|c| contrast(*c, background) >= CODE_CONTRAST)
        .unwrap_or(to)
}

/// Too close to tell apart as neighbours.
fn alike(a: Rgb, b: Rgb) -> bool {
    distance(a, b) < 40.0
}

fn distance(a: Rgb, b: Rgb) -> f64 {
    let d = |a: u8, b: u8| (a as f64 - b as f64).powi(2);
    (d(a.0, b.0) + d(a.1, b.1) + d(a.2, b.2)).sqrt()
}

/// A colour that is either solid or a two-stop gradient.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Paint {
    Solid(Rgb),
    /// Background: top → bottom. Accent: left → right.
    Gradient(Rgb, Rgb),
}

impl Paint {
    pub fn average(&self) -> Rgb {
        match self {
            Paint::Solid(c) => *c,
            Paint::Gradient(a, b) => a.mix(*b, 0.5),
        }
    }
    pub fn first(&self) -> Rgb {
        match self {
            Paint::Solid(c) | Paint::Gradient(c, _) => *c,
        }
    }
    fn css(&self, direction: &str) -> String {
        match self {
            Paint::Solid(c) => c.hex(),
            Paint::Gradient(a, b) => format!("linear-gradient(to {direction}, {}, {})", a.hex(), b.hex()),
        }
    }
}

/// Red, green, blue, alpha, each 0–1.
pub type Rgba = (f32, f32, f32, f32);

/// Colours of the diff view (see [`Theme::diff_colors`]).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DiffColors {
    pub add_line: Rgba,
    pub add_char: Rgba,
    pub del_line: Rgba,
    pub del_char: Rgba,
    /// A block both removed and added, in the overview ruler.
    pub modified: Rgba,
    /// Diagonal lines filling the rows one side lacks.
    pub hatch: Rgba,
}

#[derive(Debug, Clone, PartialEq)]
pub struct BackgroundImage {
    pub path: PathBuf,
    /// 0–100: how strongly the image shows through the background colour.
    pub opacity: u8,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Theme {
    pub id: String,
    pub name: String,
    pub background: Paint,
    pub accent: Paint,
    pub foreground: Rgb,
    pub cursor: Option<Rgb>,
    /// `details: lighter` → UI surfaces lighter than the background; otherwise darker.
    pub details_lighter: bool,
    pub normal: [Rgb; 8],
    pub bright: [Rgb; 8],
    pub background_image: Option<BackgroundImage>,
    /// The native libadwaita look (the `default` theme).
    pub native: bool,
    pub user: bool,
}

const COLOR_NAMES: [&str; 8] = ["black", "red", "green", "yellow", "blue", "magenta", "cyan", "white"];
const TANGO: [&str; 16] = [
    "#2e3436", "#cc0000", "#4e9a06", "#c4a000", "#3465a4", "#75507b", "#06989a", "#d3d7cf", "#555753", "#ef2929", "#8ae234", "#fce94f",
    "#729fcf", "#ad7fa8", "#34e2e2", "#eeeeec",
];

fn title_case(id: &str) -> String {
    id.split(['_', '-', ' '])
        .filter(|w| !w.is_empty())
        .map(|w| {
            let mut c = w.chars();
            c.next()
                .map(|f| f.to_uppercase().collect::<String>() + c.as_str())
                .unwrap_or_default()
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn paint(y: &Yaml, a: &str, b: &str) -> Option<Paint> {
    if let Some(s) = y.as_str() {
        return Rgb::parse(s).map(Paint::Solid);
    }
    let first = Rgb::parse(y[a].as_str()?)?;
    let second = Rgb::parse(y[b].as_str()?)?;
    Some(Paint::Gradient(first, second))
}

/// Parse a Warp theme file. `base_dir` resolves a relative `background_image.path`.
pub fn parse_warp(id: &str, text: &str, base_dir: Option<&Path>) -> Result<Theme, String> {
    let docs = YamlLoader::load_from_str(text).map_err(|e| format!("{id}: invalid YAML: {e}"))?;
    let y = docs.first().ok_or_else(|| format!("{id}: empty theme file"))?;
    let background = paint(&y["background"], "top", "bottom").ok_or_else(|| format!("{id}: missing or invalid `background`"))?;
    let foreground = y["foreground"]
        .as_str()
        .and_then(Rgb::parse)
        .ok_or_else(|| format!("{id}: missing or invalid `foreground`"))?;
    let accent = paint(&y["accent"], "left", "right").unwrap_or(Paint::Solid(foreground));
    let tc = &y["terminal_colors"];
    let mut normal = [BLACK; 8];
    let mut bright = [BLACK; 8];
    for (i, n) in COLOR_NAMES.iter().enumerate() {
        let fallback = Rgb::parse(TANGO[i]).unwrap();
        normal[i] = tc["normal"][*n].as_str().and_then(Rgb::parse).unwrap_or(fallback);
        bright[i] = tc["bright"][*n].as_str().and_then(Rgb::parse).unwrap_or(normal[i]);
    }
    let background_image = match (&y["background_image"]["path"].as_str(), base_dir) {
        (Some(p), Some(dir)) => {
            let path = Path::new(p);
            let path = if path.is_absolute() { path.to_path_buf() } else { dir.join(path) };
            let opacity = y["background_image"]["opacity"].as_i64().unwrap_or(30).clamp(0, 100) as u8;
            path.is_file().then_some(BackgroundImage { path, opacity })
        }
        _ => None,
    };
    Ok(Theme {
        id: id.to_string(),
        name: y["name"].as_str().map(str::to_string).unwrap_or_else(|| title_case(id)),
        background,
        accent,
        foreground,
        cursor: y["cursor"].as_str().and_then(Rgb::parse),
        details_lighter: y["details"].as_str() == Some("lighter"),
        normal,
        bright,
        background_image,
        native: false,
        user: false,
    })
}

/// The native look; colours depend on the system light/dark preference.
pub fn default_theme(dark: bool) -> Theme {
    let pal: Vec<Rgb> = TANGO.iter().map(|c| Rgb::parse(c).unwrap()).collect();
    let (fg, bg) = if dark {
        (Rgb(0xe6, 0xe6, 0xe6), Rgb(0x1e, 0x1e, 0x22))
    } else {
        (Rgb(0x20, 0x21, 0x24), Rgb(0xfb, 0xfb, 0xfb))
    };
    Theme {
        id: "default".into(),
        name: "Default (system)".into(),
        background: Paint::Solid(bg),
        accent: Paint::Solid(Rgb(0x35, 0x84, 0xe4)),
        foreground: fg,
        cursor: None,
        details_lighter: !dark,
        normal: pal[..8].try_into().unwrap(),
        bright: pal[8..].try_into().unwrap(),
        background_image: None,
        native: true,
        user: false,
    }
}

fn builtins() -> &'static [Theme] {
    static B: OnceLock<Vec<Theme>> = OnceLock::new();
    B.get_or_init(|| {
        crate::theme_builtin::BUILTIN
            .iter()
            .filter_map(|(id, text)| {
                parse_warp(id, text, None)
                    .map_err(|e| eprintln!("oxishell: bundled theme {e}"))
                    .ok()
            })
            .collect()
    })
}

pub fn user_dir() -> PathBuf {
    crate::paths::config_dir().join("themes")
}

/// Themes from `dir` (*.yaml, *.yml). Invalid files are reported, not fatal.
pub fn load_dir(dir: &Path) -> (Vec<Theme>, Vec<String>) {
    let (mut out, mut errors) = (Vec::new(), Vec::new());
    let Ok(rd) = std::fs::read_dir(dir) else { return (out, errors) };
    let mut files: Vec<PathBuf> = rd
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "yaml" || x == "yml"))
        .collect();
    files.sort();
    for p in files {
        let id = p.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        match std::fs::read_to_string(&p)
            .map_err(|e| e.to_string())
            .and_then(|t| parse_warp(&id, &t, Some(dir)))
        {
            Ok(mut t) => {
                t.user = true;
                out.push(t);
            }
            Err(e) => errors.push(format!("{}: {e}", p.display())),
        }
    }
    (out, errors)
}

/// Older config names → current ids.
fn alias(name: &str) -> &str {
    match name {
        "solarized" => "solarized_dark",
        "gruvbox" => "gruvbox_dark",
        other => other,
    }
}

/// Every available theme: default, then built-ins and user themes sorted by
/// name. A user theme with the same id replaces the built-in one.
pub fn all(dark: bool) -> Vec<Theme> {
    let mut list: Vec<Theme> = builtins().to_vec();
    for t in load_dir(&user_dir()).0 {
        list.retain(|b| b.id != t.id);
        list.push(t);
    }
    list.sort_by_key(|t| t.name.to_lowercase());
    list.insert(0, default_theme(dark));
    list
}

/// Resolve a configured theme name; unknown names fall back to `default`.
pub fn resolve(name: &str, dark: bool) -> (Theme, bool) {
    let id = alias(name);
    if id == "default" {
        return (default_theme(dark), true);
    }
    match all(dark).into_iter().find(|t| t.id == id) {
        Some(t) => (t, true),
        None => (default_theme(dark), false),
    }
}

impl Theme {
    /// Whether the rest of the UI should use the dark libadwaita style.
    pub fn is_dark(&self) -> bool {
        self.background.average().luminance() < 0.4
    }

    /// Colours of the diff view: added lines in the theme's green, removed
    /// lines in its red, changed blocks (overview ruler) in its blue.
    pub fn diff_colors(&self) -> DiffColors {
        let f = |c: Rgb, a: f32| (c.0 as f32 / 255.0, c.1 as f32 / 255.0, c.2 as f32 / 255.0, a);
        let (line, char) = if self.is_dark() { (0.15, 0.35) } else { (0.12, 0.28) };
        let (green, red) = (self.normal[2], self.normal[1]);
        DiffColors {
            add_line: f(green, line),
            add_char: f(green, char),
            del_line: f(red, line),
            del_char: f(red, char),
            modified: f(self.normal[4], 1.0),
            hatch: f(self.foreground, 0.08),
        }
    }

    /// Colours for brackets, blocks and variables in the editor, readable on the
    /// theme's background.
    pub fn code_colours(&self) -> CodeColours {
        let (background, dark) = (self.background.average(), self.is_dark());
        let (normal, bright) = self.vivid_palette();
        let palette = if dark { bright } else { normal };
        let mut depth = [WHITE; 5];
        // Yellow, magenta, cyan, green, blue.
        for (i, slot) in [3, 5, 6, 2, 4].into_iter().enumerate() {
            let colour = readable(palette[slot], background);
            let near = |c: Rgb| (i > 0 && alike(c, depth[i - 1])) || (i == 4 && alike(c, depth[0]));
            depth[i] = if near(colour) {
                readable(Rgb::from_hsl(SLOT_HUE[slot], 0.65, if dark { 0.65 } else { 0.38 }), background)
            } else {
                colour
            };
        }
        let names = if dark { NAMES_ON_DARK } else { NAMES_ON_LIGHT };
        CodeColours {
            depth,
            names: names.map(|c| readable(c, background)),
            dim: background.mix(self.foreground, 0.34),
        }
    }

    /// The 16 ANSI colours with washed-out slots made vivid (see [`vivid`]).
    pub fn vivid_palette(&self) -> ([Rgb; 8], [Rgb; 8]) {
        let dark = self.background.average().luminance() < self.foreground.luminance();
        let mut n = self.normal;
        let mut b = self.bright;
        for i in 0..8 {
            n[i] = vivid(n[i], i, false, dark);
            b[i] = vivid(b[i], i, true, dark);
        }
        (n, b)
    }

    /// True when the terminal must be transparent so a gradient/image behind it shows.
    pub fn layered_background(&self) -> bool {
        matches!(self.background, Paint::Gradient(..)) || self.background_image.is_some()
    }

    /// Background opacity that applies: themes with a background image stay opaque.
    fn effective_opacity(&self, opacity: u8) -> u8 {
        if self.background_image.is_some() {
            100
        } else {
            opacity.clamp(50, 100)
        }
    }

    /// The terminal paints no background of its own and shows the window's
    /// (gradient and image themes, or a see-through window).
    pub fn transparent_terminal(&self, opacity: u8) -> bool {
        self.layered_background() || self.effective_opacity(opacity) < 100
    }

    /// CSS for a see-through window background at `opacity` percent. Only
    /// backgrounds get alpha, so text stays fully opaque. Empty at 100%.
    pub fn opacity_css(&self, opacity: u8) -> String {
        let pct = self.effective_opacity(opacity);
        if pct >= 100 {
            return String::new();
        }
        let a = f64::from(pct) / 100.0;
        let bg = match self.background {
            Paint::Solid(c) => c.rgba(a),
            Paint::Gradient(top, bottom) => format!("linear-gradient(to bottom, {}, {})", top.rgba(a), bottom.rgba(a)),
        };
        let (header, sidebar) = if self.native {
            (
                format!("alpha(@headerbar_bg_color, {a:.2})"),
                format!("alpha(@sidebar_bg_color, {a:.2})"),
            )
        } else {
            // Gradient themes already show their background through the panels.
            let s = self.surface().rgba(if self.layered_background() { 0.0 } else { a });
            (s.clone(), s)
        };
        format!(
            ".oxishell-window {{ background: transparent; }}
.oxishell-root vte-terminal, .oxishell-root scrolledwindow, .oxishell-root overlay, .oxishell-root stack, .oxishell-root paned {{ background: transparent; }}
.oxishell-root {{ background: {bg}; }}
.oxishell-root headerbar, .oxishell-root .statusbar {{ background: {header}; }}
.oxishell-root .sidebar-pane {{ background: {sidebar}; }}
"
        )
    }

    /// Panels (header, sidebar, status bar) shade.
    pub fn surface(&self) -> Rgb {
        let bg = self.background.average();
        if self.details_lighter {
            bg.mix(WHITE, 0.07)
        } else {
            bg.mix(BLACK, 0.22)
        }
    }

    /// GTK CSS that themes the whole window. Empty for the native theme.
    pub fn css(&self) -> String {
        if self.native {
            return String::new();
        }
        let fg = self.foreground;
        let accent = self.accent.first();
        let accent_fg = if accent.luminance() > 0.45 { BLACK } else { WHITE };
        let surface = self.surface();
        let raised = if self.is_dark() {
            surface.mix(WHITE, 0.06)
        } else {
            surface.mix(BLACK, 0.04)
        };
        let bg_avg = self.background.average();
        // Chip colours from the palette: bright variants read better on dark themes.
        let chip = if self.is_dark() { self.bright } else { self.normal };
        let mut bg_css = self.background.css("bottom");
        if let Some(img) = &self.background_image {
            let veil = bg_avg.rgba(1.0 - img.opacity as f64 / 100.0);
            let url = format!("file://{}", img.path.display()).replace('"', "%22");
            bg_css = format!(
                "linear-gradient({veil}, {veil}), url(\"{url}\") center / cover no-repeat, {}",
                bg_avg.hex()
            );
        }
        let see_through = if self.layered_background() {
            ".oxishell-root vte-terminal, .oxishell-root scrolledwindow, .oxishell-root overlay, .oxishell-root stack, .oxishell-root paned { background: transparent; }\n"
        } else {
            ""
        };
        see_through.to_string()
            + &format!(
                r#"/* generated from theme "{name}" */
@define-color accent_bg_color {a};
@define-color accent_color {a};
@define-color accent_fg_color {afg};
@define-color window_bg_color {bg};
@define-color window_fg_color {fg};
@define-color view_bg_color {bg};
@define-color view_fg_color {fg};
@define-color headerbar_bg_color {surf};
@define-color headerbar_fg_color {fg};
@define-color headerbar_backdrop_color {surf};
@define-color sidebar_bg_color {surf};
@define-color sidebar_fg_color {fg};
@define-color sidebar_backdrop_color {surf};
@define-color popover_bg_color {raised};
@define-color popover_fg_color {fg};
@define-color dialog_bg_color {raised};
@define-color dialog_fg_color {fg};
@define-color card_bg_color {card};
@define-color card_fg_color {fg};
.oxishell-root {{ background: {bgcss}; color: {fg}; }}
.oxishell-root headerbar {{ background: {surf_t}; box-shadow: none; }}
.oxishell-root .sidebar-pane {{ background: {surf_t}; }}
.oxishell-root .statusbar {{ background: {surf_t}; color: {fg_dim}; }}
.oxishell-root headerbar, .oxishell-root .statusbar {{ border-color: {line}; }}
.oxishell-root .sidebar-pane {{ border-right: 1px solid {line}; }}
.ws-list > row:selected .ws-card {{ background: {sel}; }}
.badge {{ background: {accent_css}; color: {afg}; }}
.pane.focused {{ border-color: {focus}; }}
.pane.attention {{ border-color: {a}; box-shadow: 0 0 0 1px {a}, 0 0 10px {glow}; }}
.ws-attention, .notif-unread .ws-name {{ color: {a}; }}
.chip-env {{ color: {chip_env}; }}
.chip-dir {{ color: {chip_dir}; }}
.chip-git {{ color: {chip_git}; }}
.compose-chip.compose-up:not(:hover), .compose-dot.compose-up {{ color: {chip_git}; }}
.ws-session-dot.dot-running {{ color: {chip_dir}; }}
.ws-session-dot.dot-waiting {{ color: {chip_env}; }}
.ws-session-dot.dot-done {{ color: {chip_git}; }}
.compose-chip.compose-pending:not(:hover), .compose-dot.compose-pending {{ color: {chip_env}; }}
.compose-chip.compose-down:not(:hover), .compose-dot.compose-down {{ color: {chip_red}; }}
.ghost {{ color: {ghost}; }}
"#,
                name = self.name,
                a = accent.hex(),
                afg = accent_fg.hex(),
                bg = bg_avg.hex(),
                fg = fg.hex(),
                surf = surface.hex(),
                raised = raised.hex(),
                card = fg.rgba(0.06),
                bgcss = bg_css,
                surf_t = surface.rgba(if self.layered_background() { 0.0 } else { 1.0 }),
                fg_dim = fg.rgba(0.7),
                sel = accent.rgba(0.22),
                line = fg.rgba(0.08),
                accent_css = self.accent.css("right"),
                focus = accent.rgba(0.55),
                glow = accent.rgba(0.6),
                chip_env = chip[3].hex(),
                chip_dir = chip[4].hex(),
                chip_git = chip[2].hex(),
                chip_red = chip[1].hex(),
                ghost = fg.rgba(0.4),
            )
            + &workspace_color_css(&chip, fg)
    }
}

/// Sidebar stripe and icon colours for workspaces, from the theme's palette
/// (the same slots the context chips use) so they always fit the theme.
fn workspace_color_css(chip: &[Rgb; 8], fg: Rgb) -> String {
    let mut css = String::new();
    for name in crate::model::WORKSPACE_COLORS {
        let color = match name {
            "red" => chip[1].hex(),
            "green" => chip[2].hex(),
            "yellow" => chip[3].hex(),
            "blue" => chip[4].hex(),
            "magenta" => chip[5].hex(),
            "cyan" => chip[6].hex(),
            _ => fg.rgba(0.45),
        };
        css.push_str(&format!(
            ".ws-color-{name} {{ background: {color}; }}\n.ws-icon.ws-color-{name} {{ color: {color}; background: none; }}\n"
        ));
    }
    css
}

#[cfg(test)]
mod tests {

    #[test]
    fn diff_colors_use_the_themes_green_and_red_with_spec_alphas() {
        let dark = default_theme(true);
        let c = dark.diff_colors();
        let rgb = |x: Rgb| (x.0 as f32 / 255.0, x.1 as f32 / 255.0, x.2 as f32 / 255.0);
        assert_eq!((c.add_line.0, c.add_line.1, c.add_line.2), rgb(dark.normal[2]));
        assert_eq!((c.del_line.0, c.del_line.1, c.del_line.2), rgb(dark.normal[1]));
        assert_eq!((c.add_line.3, c.add_char.3, c.del_line.3, c.del_char.3), (0.15, 0.35, 0.15, 0.35));
        let light = default_theme(false).diff_colors();
        assert_eq!((light.add_line.3, light.add_char.3), (0.12, 0.28));
        assert_eq!(c.hatch.3, 0.08);
    }

    #[test]
    fn code_colours_are_readable_and_distinct_in_every_theme() {
        let mut same = default_theme(true);
        same.bright[5] = same.bright[3];
        same.bright[4] = same.bright[3];
        for t in builtins().iter().cloned().chain([default_theme(true), default_theme(false), same]) {
            let (c, background) = (t.code_colours(), t.background.average());
            for x in c.depth.iter().chain(&c.names) {
                assert!(contrast(*x, background) >= 3.2, "{}: {}", t.id, x.hex());
            }
            for i in 0..5 {
                let (a, b) = (c.depth[i], c.depth[(i + 1) % 5]);
                assert!(distance(a, b) >= 40.0, "{}: {} {}", t.id, a.hex(), b.hex());
            }
        }
        let dracula = builtins().iter().find(|t| t.id == "dracula").unwrap().code_colours();
        assert_eq!(dracula.depth[1].hex(), "#ff79c6", "a readable theme colour is used as it is");
    }

    fn solid_theme() -> Theme {
        builtins()
            .iter()
            .find(|t| matches!(t.background, Paint::Solid(_)) && t.background_image.is_none())
            .unwrap()
            .clone()
    }

    #[test]
    fn full_opacity_changes_nothing() {
        for t in builtins().iter().cloned().chain([default_theme(true), default_theme(false)]) {
            assert_eq!(t.opacity_css(100), "", "{}", t.id);
            assert_eq!(t.transparent_terminal(100), t.layered_background(), "{}", t.id);
        }
    }

    #[test]
    fn lower_opacity_makes_backgrounds_translucent_not_text() {
        let t = solid_theme();
        assert!(t.transparent_terminal(85));
        let css = t.opacity_css(85);
        let bg = t.background.average().rgba(0.85);
        assert!(css.contains(&format!(".oxishell-root {{ background: {bg}; }}")), "{css}");
        assert!(css.contains(&t.surface().rgba(0.85)), "{css}");
        assert!(css.contains("vte-terminal") && css.contains("background: transparent"), "{css}");
        assert!(!css.contains("opacity:"), "text must stay opaque: {css}");
    }

    #[test]
    fn gradients_keep_their_shape_and_native_uses_libadwaita_colours() {
        let g = builtins()
            .iter()
            .find(|t| matches!(t.background, Paint::Gradient(..)) && t.background_image.is_none())
            .unwrap();
        let css = g.opacity_css(80);
        assert!(css.contains("linear-gradient(to bottom, rgba("), "{css}");
        assert!(css.contains(",0.800)"), "{css}");

        let native = default_theme(true);
        let css = native.opacity_css(85);
        let bg = native.background.average().rgba(0.85);
        assert!(
            css.contains(&format!(".oxishell-root {{ background: {bg}; }}")),
            "terminal colour: {css}"
        );
        for c in ["headerbar_bg_color", "sidebar_bg_color"] {
            assert!(css.contains(&format!("alpha(@{c}, 0.85)")), "{c}: {css}");
        }
        assert!(css.contains(".oxishell-window { background: transparent; }"), "{css}");
    }

    #[test]
    fn image_themes_and_out_of_range_values_are_handled() {
        let mut t = solid_theme();
        t.background_image = Some(BackgroundImage {
            path: "/x/bg.jpg".into(),
            opacity: 40,
        });
        assert_eq!(t.opacity_css(70), "", "image backgrounds stay opaque");
        assert!(t.transparent_terminal(70), "as before: the image shows through the terminal");
        let s = solid_theme();
        assert!(s.opacity_css(10).contains(",0.500)"), "clamped to 50%");
    }

    #[test]
    fn workspace_colours_come_from_the_theme_palette() {
        let t = builtins().iter().find(|t| t.id == "cyber_wave").unwrap();
        let css = t.css();
        let chip = if t.is_dark() { t.bright } else { t.normal };
        for (name, slot) in [("red", 1), ("yellow", 3), ("green", 2), ("cyan", 6), ("blue", 4), ("magenta", 5)] {
            let rule = format!(".ws-color-{name} {{ background: {}; }}", chip[slot].hex());
            assert!(css.contains(&rule), "missing {rule}");
            let icon = format!(".ws-icon.ws-color-{name} {{ color: {}; background: none; }}", chip[slot].hex());
            assert!(css.contains(&icon), "missing {icon}");
        }
        assert!(css.contains(".ws-color-gray {"));
        for name in crate::model::WORKSPACE_COLORS {
            assert!(css.contains(&format!(".ws-color-{name} ")), "{name}");
        }
    }

    use super::*;

    #[test]
    fn hsl_round_trip() {
        for c in [
            Rgb(255, 130, 114),
            Rgb(0, 0, 0),
            Rgb(254, 253, 194),
            Rgb(18, 52, 86),
            Rgb(255, 255, 255),
        ] {
            let (h, s, l) = c.to_hsl();
            let back = Rgb::from_hsl(h, s, l);
            let near = |a: u8, b: u8| (a as i32 - b as i32).abs() <= 1;
            assert!(near(c.0, back.0) && near(c.1, back.1) && near(c.2, back.2), "{c:?} -> {back:?}");
        }
    }

    #[test]
    fn vivid_palette_fixes_pastel_slots_only() {
        let t = builtins().iter().find(|t| t.id == "cyber_wave").unwrap();
        let (n, b) = t.vivid_palette();
        // Pastel yellow/blue/cyan (#fefdc2, #a5d5fe, #d0d1fe) become real colours.
        for i in [3, 4, 6] {
            assert!(n[i].chroma() >= 0.5, "slot {i}: {:?}", n[i]);
            assert!(n[i] != t.normal[i]);
        }
        for (i, c) in b.iter().enumerate().take(7).skip(1) {
            assert!(c.chroma() >= 0.4, "bright slot {i}: {c:?}");
        }
        // Already-vivid colours and black/white are untouched.
        assert_eq!(n[1], t.normal[1]);
        assert_eq!(n[0], t.normal[0]);
        assert_eq!(n[7], t.normal[7]);
        // Cyan and blue stay distinguishable.
        let (hc, _, _) = n[6].to_hsl();
        let (hb, _, _) = n[4].to_hsl();
        assert!((hc - hb).abs() > 20.0);
        // Strong Tango colours are unchanged.
        let d = default_theme(true);
        for i in [1, 2, 3, 4, 6] {
            assert_eq!(d.vivid_palette().0[i], d.normal[i]);
        }
    }

    #[test]
    fn every_bundled_theme_parses() {
        assert_eq!(builtins().len(), crate::theme_builtin::BUILTIN.len());
        for t in builtins() {
            assert!(!t.name.is_empty());
            assert!(!t.css().is_empty());
        }
    }

    #[test]
    fn parses_gradients_and_colors() {
        let y = "background:\n  top: \"#002633\"\n  bottom: \"#000000\"\naccent:\n  left: '#007972'\n  right: '#7b008f'\nforeground: \"#fff\"\ndetails: lighter\nterminal_colors:\n  normal:\n    red: \"#ff8272\"\n";
        let t = parse_warp("cyber_wave", y, None).unwrap();
        assert_eq!(t.name, "Cyber Wave");
        assert_eq!(t.background, Paint::Gradient(Rgb(0, 0x26, 0x33), Rgb(0, 0, 0)));
        assert_eq!(t.accent, Paint::Gradient(Rgb(0, 0x79, 0x72), Rgb(0x7b, 0, 0x8f)));
        assert_eq!(t.foreground, Rgb(255, 255, 255));
        assert_eq!(t.normal[1], Rgb(0xff, 0x82, 0x72));
        assert_eq!(t.bright[1], t.normal[1], "missing bright falls back to normal");
        assert!(t.details_lighter && t.layered_background() && t.is_dark());
        assert!(t.css().contains("linear-gradient(to bottom, #002633, #000000)"));
    }

    #[test]
    fn rejects_broken_theme_files() {
        assert!(parse_warp("x", "foreground: '#fff'", None).is_err());
        assert!(parse_warp("x", "background: 'nothex'\nforeground: '#fff'", None).is_err());
        assert!(parse_warp("x", "[[[", None).is_err());
    }

    #[test]
    fn user_dir_themes_and_background_image() {
        let dir = std::env::temp_dir().join(format!("oxishell-themes-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("bg.jpg"), b"x").unwrap();
        std::fs::write(
            dir.join("mine.yaml"),
            "name: My Theme\nbackground: '#101010'\nforeground: '#eeeeee'\naccent: '#ff0000'\nbackground_image:\n  path: bg.jpg\n  opacity: 40\n",
        )
        .unwrap();
        std::fs::write(dir.join("broken.yml"), "nope: [").unwrap();
        let (themes, errors) = load_dir(&dir);
        assert_eq!(themes.len(), 1);
        assert_eq!(errors.len(), 1);
        let t = &themes[0];
        assert_eq!(t.name, "My Theme");
        assert_eq!(t.background_image.as_ref().unwrap().opacity, 40);
        assert!(t.css().contains("bg.jpg"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn resolve_aliases_and_unknown() {
        assert_eq!(resolve("solarized", true).0.id, "solarized_dark");
        assert_eq!(resolve("dracula", true).0.id, "dracula");
        let (t, found) = resolve("does_not_exist", true);
        assert!(t.native && !found);
        assert!(default_theme(true).css().is_empty());
    }

    #[test]
    fn color_math() {
        assert_eq!(Rgb::parse("#abc"), Some(Rgb(0xaa, 0xbb, 0xcc)));
        assert_eq!(Rgb(0, 0, 0).mix(Rgb(255, 255, 255), 0.5), Rgb(128, 128, 128));
        assert!(Rgb(255, 255, 255).luminance() > 0.99);
    }

    #[test]
    fn non_hex_colours_are_rejected_without_panicking() {
        // Same byte lengths as valid colours, but not ASCII hex digits.
        for bad in ["#aé123", "#é1", "#ab€c", "#+12345", "#ggg", "#12 456", "#aé12345"] {
            assert_eq!(Rgb::parse(bad), None, "{bad:?}");
        }
        let theme = "background: \"#aé123\"\nforeground: \"#ffffff\"\naccent: \"#ffffff\"\n";
        assert!(parse_warp("bad", theme, None).is_err());
    }
}
