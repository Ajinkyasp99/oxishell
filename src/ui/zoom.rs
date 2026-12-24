//! Keyboard aliases and Ctrl-wheel (Cmd-wheel on macOS) input for the existing
//! font zoom actions, and the sizes they give editor and diff tabs and the side
//! panels (workspaces, Project Explorer, Source Control).

use super::AppRc;
use crate::config::Config;
use gtk4::glib::translate::IntoGlib;
use gtk4::prelude::*;
use gtk4::{gdk, glib};
use std::collections::HashMap;

pub fn add_key_aliases(map: &mut HashMap<(u32, gdk::ModifierType), String>, config: &Config) {
    let ctrl = super::primary_mask();
    for (action, aliases) in [
        (
            "zoom-in",
            vec![
                (gdk::Key::plus, ctrl),
                (gdk::Key::plus, ctrl | gdk::ModifierType::SHIFT_MASK),
                (gdk::Key::KP_Add, ctrl),
            ],
        ),
        ("zoom-out", vec![(gdk::Key::KP_Subtract, ctrl)]),
    ] {
        // User bindings (including disabling zoom) take precedence over aliases.
        if config.shortcuts.get(action).is_some_and(|custom| {
            crate::config::DEFAULT_SHORTCUTS
                .iter()
                .any(|(name, default, _)| *name == action && custom != default)
        }) {
            continue;
        }
        for (key, mods) in aliases {
            map.entry((key.into_glib(), mods)).or_insert_with(|| action.into());
        }
    }
}

pub(super) fn scroll_action(state: gdk::ModifierType, dy: f64) -> Option<&'static str> {
    if state != super::primary_mask() || !dy.is_finite() || dy == 0.0 {
        return None;
    }
    Some(if dy < 0.0 { "zoom-in" } else { "zoom-out" })
}

/// CSS that zooms everything but the terminals (they have `font_scale`) by `scale`.
pub(super) fn css(scale: f64) -> String {
    text_css(scale) + &panel_css(scale)
}

/// Text of editor and diff tabs. `.file-diff` is 0.95em in style.css.
fn text_css(scale: f64) -> String {
    format!(
        ".editor-view {{ font-size: {scale:.2}em; }}\n.file-diff {{ font-size: {:.3}em; }}\n",
        scale * 0.95
    )
}

/// Sizes in the side panels that style.css (or libadwaita) gives in pixels, so
/// they do not follow the panel's own font size: `(selector, properties, px)`.
/// Keep the values the same as there. Sizes in `em` need no entry.
const PANEL_PX: &[(&str, &[&str], f64)] = &[
    // Icons; the more specific ones below win.
    (".sidebar-pane image, .project-files image", &["-gtk-icon-size"], 16.0),
    (".sidebar-pane .ws-group-chevron", &["-gtk-icon-size"], 12.0),
    (".sidebar-pane .ws-group-emblem image", &["-gtk-icon-size"], 14.0),
    (".project-files .scm-empty image", &["-gtk-icon-size"], 32.0),
    (
        ".project-files treeexpander expander",
        &["min-width", "min-height", "-gtk-icon-size"],
        11.0,
    ),
    (".project-files treeexpander indent", &["min-width"], 14.0),
    // Workspaces sidebar.
    (".sidebar-pane .ws-search", &["min-height"], 30.0),
    (".sidebar-pane .ws-section", &["min-height"], 30.0),
    (".sidebar-pane .ws-section-toggle", &["min-height"], 26.0),
    (".sidebar-pane .ws-section-toggle", &["font-size"], 13.0),
    (".sidebar-pane .ws-section-button", &["min-width", "min-height"], 24.0),
    (".sidebar-pane .ws-section-count", &["font-size"], 11.0),
    (".sidebar-pane .ws-group", &["min-height"], 30.0),
    (".sidebar-pane .ws-group-add", &["min-width", "min-height"], 25.0),
    (".sidebar-pane .ws-group-emblem", &["min-width", "min-height"], 24.0),
    (".sidebar-pane .ws-group-name", &["font-size"], 13.0),
    (".sidebar-pane .ws-group-count", &["font-size"], 11.0),
    (".sidebar-pane .ws-meta", &["font-size"], 11.0),
    (".sidebar-pane .ws-close", &["min-width", "min-height"], 22.0),
    (".sidebar-pane .ws-session-dot", &["min-width"], 10.0),
    (".sidebar-pane .agent-ring", &["min-width", "min-height"], 8.0),
    (".sidebar-pane .ws-session-step", &["min-height"], 16.0),
    (".sidebar-pane .ws-session-step", &["margin-left"], 36.0),
    // Right panel: Explorer | Source Control, then the two pages.
    (".project-files .oxi-seg button", &["min-height"], 22.0),
    (".project-files .oxi-seg button", &["font-size"], 12.0),
    (".project-files > box > button", &["min-width"], 26.0),
    (".project-files .project-find", &["min-height"], 30.0),
    (".project-files .project-find entry", &["min-height"], 28.0),
    (".project-files .project-find .find-in-files", &["min-height"], 22.0),
    (".project-files .project-row", &["min-height"], 30.0),
    (".project-files .project-row button", &["min-width", "min-height"], 26.0),
    (".project-files .project-row button image", &["-gtk-icon-size"], 14.0),
    (".project-files .project-branch image", &["-gtk-icon-size"], 12.0),
    (".project-files listview row", &["min-height"], 24.0),
    (".project-files .tree-pinned-row", &["min-height"], 24.0),
    (".project-files .row-actions button", &["min-width", "min-height"], 20.0),
    (".project-files .tree-entry", &["min-height"], 20.0),
    (".project-files .project-results > row", &["min-height"], 24.0),
    (".project-files .project-result-sub", &["font-size"], 11.0),
    (".project-files .project-results-note", &["font-size"], 12.0),
    (".project-files .scm-title", &["min-height"], 26.0),
    (".project-files .commit-split > button", &["min-height"], 32.0),
    (".project-files .scm-group-head", &["min-height"], 26.0),
    (".project-files .scm-list > row, .project-files .scm-row", &["min-height"], 24.0),
    (".project-files .scm-actions button", &["min-width", "min-height"], 20.0),
];

/// How far the side panels follow the zoom. Terminals and editors go from 0.5
/// to 3; past these the panels would crowd out the text or be unreadable.
const PANEL_ZOOM: std::ops::RangeInclusive<f64> = 0.7..=1.5;

/// The workspaces sidebar and the right panel. Nothing at 100%, where
/// style.css alone applies.
fn panel_css(scale: f64) -> String {
    let scale = scale.clamp(*PANEL_ZOOM.start(), *PANEL_ZOOM.end());
    if (scale - 1.0).abs() < 0.001 {
        return String::new();
    }
    let px = |v: f64| (v * scale).round();
    // libadwaita gives `.heading` an absolute size.
    let mut css = format!(".sidebar-pane, .project-files {{ font-size: {scale:.2}em; }}\n.project-files .heading {{ font-size: 1em; }}\n");
    for (selector, properties, v) in PANEL_PX {
        let body: String = properties.iter().map(|p| format!(" {p}: {}px;", px(*v))).collect();
        css += &format!("{selector} {{{body} }}\n");
    }
    // A file keeps the room of the arrow: its 11px and the padding beside it.
    css += &format!(
        ".project-files treeexpander indent.no-arrow {{ min-width: {}px; }}\n",
        px(11.0) + 5.0
    );
    // The guide from a project's folder icon to its cards: its middle is half an
    // emblem (24px) into the header, the elbow half a card title (22px) down.
    let (x, y) = (13.0 + px(12.0), 10.0 + px(11.0));
    css += &format!(
        ".sidebar-pane .ws-group:not(.collapsed) {{ background-position: {}px bottom; }}\n\
         .sidebar-pane .ws-list > row.ws-in-group {{ margin-left: {x}px; background-position: 0 0, 0 {y}px; }}\n\
         .sidebar-pane .ws-list > row.ws-in-group.ws-last-in-group {{ background-size: 1px {}px, 9px 1px; }}\n",
        x - 9.0,
        y + 1.0
    );
    // Menus opened from a panel keep the size of every other menu.
    css + ".sidebar-pane popover, .project-files popover { font-size: 1rem; }\n\
           .sidebar-pane popover image, .project-files popover image { -gtk-icon-size: 16px; }\n"
}

/// Ctrl + wheel (⌘ + wheel on macOS) over `widget` zooms.
pub fn attach_scroll(app: &AppRc, widget: &impl IsA<gtk4::Widget>) {
    // DISCRETE normalizes trackpad deltas as well as mouse-wheel notches.
    let controller =
        gtk4::EventControllerScroll::new(gtk4::EventControllerScrollFlags::VERTICAL | gtk4::EventControllerScrollFlags::DISCRETE);
    controller.set_propagation_phase(gtk4::PropagationPhase::Capture);
    let w = app.weak();
    controller.connect_scroll(move |controller, _, dy| {
        let mods = controller.current_event_state() & gtk4::accelerator_get_default_mod_mask();
        let Some(action) = scroll_action(mods, dy) else {
            return glib::Propagation::Proceed;
        };
        let Some(app) = w.upgrade() else {
            return glib::Propagation::Proceed;
        };
        app.run_action(action);
        glib::Propagation::Stop
    });
    widget.add_controller(controller);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plus_and_keypad_aliases_preserve_custom_shortcuts() {
        let ctrl = super::super::primary_mask();
        let mut map = HashMap::new();
        add_key_aliases(&mut map, &Config::default());
        assert_eq!(map[&(gdk::Key::plus.into_glib(), ctrl)], "zoom-in");
        assert_eq!(map[&(gdk::Key::plus.into_glib(), ctrl | gdk::ModifierType::SHIFT_MASK)], "zoom-in");
        assert_eq!(map[&(gdk::Key::KP_Add.into_glib(), ctrl)], "zoom-in");
        assert_eq!(map[&(gdk::Key::KP_Subtract.into_glib(), ctrl)], "zoom-out");
        map.insert((gdk::Key::plus.into_glib(), ctrl), "new-workspace".into());
        add_key_aliases(&mut map, &Config::default());
        assert_eq!(map[&(gdk::Key::plus.into_glib(), ctrl)], "new-workspace");
        for binding in ["", "<Alt>z"] {
            let mut config = Config::default();
            config.shortcuts.insert("zoom-in".into(), binding.into());
            let mut map = HashMap::new();
            add_key_aliases(&mut map, &config);
            assert!(!map.contains_key(&(gdk::Key::plus.into_glib(), ctrl)));
        }
    }

    #[test]
    fn text_css_follows_the_zoom() {
        assert_eq!(
            text_css(1.0),
            ".editor-view { font-size: 1.00em; }\n.file-diff { font-size: 0.950em; }\n"
        );
        // Ten steps of 0.1 do not add up to exactly 2.
        let scale = (0..10).fold(1.0, |s, _| s + 0.1);
        assert!(text_css(scale).starts_with(".editor-view { font-size: 2.00em; }"));
    }

    #[test]
    fn side_panels_follow_the_zoom_and_are_untouched_at_100() {
        assert_eq!(css(1.0), text_css(1.0));
        // Zoomed in and back out: not exactly 1.
        assert_eq!(panel_css(1.0 + 0.1 + 0.1 + 0.1 - 0.1 - 0.1 - 0.1), "");
        let zoomed = css(1.5);
        for rule in [
            ".sidebar-pane, .project-files { font-size: 1.50em; }",
            ".sidebar-pane image, .project-files image { -gtk-icon-size: 24px; }",
            ".project-files listview row { min-height: 36px; }",
            ".project-files .scm-actions button { min-width: 30px; min-height: 30px; }",
        ] {
            assert!(zoomed.contains(rule), "{rule} missing in {zoomed}");
        }
        assert_eq!(panel_css(3.0), panel_css(1.5));
        assert_eq!(panel_css(0.5), panel_css(0.7));
    }

    #[test]
    fn only_primary_vertical_scroll_zooms() {
        let ctrl = super::super::primary_mask();
        assert_eq!(scroll_action(ctrl, -1.0), Some("zoom-in"));
        assert_eq!(scroll_action(ctrl, 1.0), Some("zoom-out"));
        assert_eq!(scroll_action(gdk::ModifierType::empty(), -1.0), None);
        assert_eq!(scroll_action(ctrl | gdk::ModifierType::SHIFT_MASK, 1.0), None);
        assert_eq!(scroll_action(ctrl, 0.0), None);
        assert_eq!(scroll_action(ctrl, f64::NAN), None);
    }
}
