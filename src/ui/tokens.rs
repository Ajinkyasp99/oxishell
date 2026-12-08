//! Design tokens: the one table of spacing, radii, type sizes, fixed heights
//! and motion that `style.css` uses through `var(--name)`.
//!
//! GTK 4.14 (Ubuntu 24.04, the oldest GTK oxishell supports) has no CSS custom
//! properties, so the stylesheet is expanded here before it is loaded: every
//! `var(--name)` becomes the token's value. The result is the same on Linux and
//! macOS. Colours are not in this table: they are `@define-color oxi_*` names at
//! the top of style.css, built from the theme's own colours so every theme and
//! both light and dark keep working.
//!
//! Motion values come from [`super::motion`], so CSS transitions and animations
//! driven from code share one set of durations. When GTK animations are off
//! (GNOME "Reduce animation", or macOS "Reduce motion" via
//! [`super::motion::follow_os`]) GTK skips every CSS transition by itself.

use super::motion;

/// `(name, value)` for every token, without the leading `--`.
pub fn tokens() -> Vec<(&'static str, String)> {
    let ms = |v: u32| format!("{v}ms");
    let px = |v: u32| format!("{v}px");
    vec![
        // 4/8 spacing scale.
        ("s1", px(4)),
        ("s2", px(8)),
        ("s3", px(12)),
        ("s4", px(16)),
        ("s5", px(24)),
        ("s6", px(32)),
        // Corner radii: controls, tabs and rows, cards and popovers, windows.
        ("r1", px(4)),
        ("r2", px(6)),
        ("r3", px(8)),
        ("r4", px(12)),
        // Type sizes: meta, tabs and small labels, body, headings, page titles.
        ("fs1", px(11)),
        ("fs2", px(12)),
        ("fs3", px(13)),
        ("fs4", px(15)),
        ("fs5", px(20)),
        // Fixed heights: tab bar, list rows, status bar.
        ("tab-h", px(TAB_HEIGHT as u32)),
        ("row-h", px(24)),
        ("bar-h", px(24)),
        // Motion.
        ("t-fast", ms(motion::FAST_MS)),
        ("t-norm", ms(motion::NORMAL_MS)),
        ("t-slow", ms(motion::SLOW_MS)),
        ("ease", motion::EASE_OUT_CSS.to_string()),
        // Interface font (bundled, see fonts.rs). Terminals and the editor keep
        // their monospace font.
        ("ui-font", "\"Inter Variable\", \"Inter\", system-ui, sans-serif".to_string()),
    ]
}

/// Height of a tab and of the whole tab bar, in pixels.
pub const TAB_HEIGHT: i32 = 36;

/// `css` with every known `var(--name)` replaced by its value. Unknown names
/// are left as they are (the unit test keeps style.css free of them).
pub fn expand(css: &str) -> String {
    let table = tokens();
    let mut out = String::with_capacity(css.len());
    let mut rest = css;
    while let Some(start) = rest.find("var(--") {
        out.push_str(&rest[..start]);
        let after = &rest[start + "var(--".len()..];
        let Some(end) = after.find(')') else {
            out.push_str(&rest[start..]);
            return out;
        };
        let name = &after[..end];
        match table.iter().find(|(n, _)| *n == name) {
            Some((_, value)) => out.push_str(value),
            None => out.push_str(&rest[start..start + "var(--".len() + end + 1]),
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    out
}

/// The app stylesheet, ready for `CssProvider::load_from_string`.
pub fn stylesheet() -> String {
    expand(include_str!("style.css"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expand_replaces_known_tokens_and_keeps_unknown_ones() {
        assert_eq!(expand("a { padding: var(--s2) var(--s3); }"), "a { padding: 8px 12px; }");
        assert_eq!(
            expand("transition: opacity var(--t-fast) var(--ease);"),
            "transition: opacity 120ms cubic-bezier(0.33, 1, 0.68, 1);"
        );
        assert_eq!(expand("x: var(--nope);"), "x: var(--nope);");
        assert_eq!(expand("x: var(--s1"), "x: var(--s1");
    }

    #[test]
    fn stylesheet_uses_only_known_tokens() {
        let css = stylesheet();
        assert!(
            !css.contains("var(--"),
            "unknown token left in style.css: {}",
            &css[css.find("var(--").unwrap()..][..40]
        );
    }

    #[test]
    fn motion_tokens_match_motion_constants() {
        let t = tokens();
        let get = |n: &str| t.iter().find(|(k, _)| *k == n).unwrap().1.clone();
        assert_eq!(get("t-fast"), "120ms");
        assert_eq!(get("t-norm"), "180ms");
        assert_eq!(get("t-slow"), "250ms");
        assert_eq!(get("tab-h"), "36px");
    }

    #[test]
    fn spacing_is_on_the_4px_grid() {
        for (name, value) in tokens() {
            if name.starts_with('s') && name.len() == 2 {
                let n: u32 = value.trim_end_matches("px").parse().unwrap();
                assert_eq!(n % 4, 0, "{name} = {value}");
            }
        }
    }
}
