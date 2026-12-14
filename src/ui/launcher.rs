//! The tab bar's "+" menu: open a terminal, split, compose files, find an open
//! tab, or start an agent in a new tab with an optional model and prompt.
//!
//! An agent starts the way a user would start it: oxishell opens a terminal
//! tab and types the command into its shell, so the user's own PATH, shell
//! setup and agent config apply, and the tab is an ordinary terminal after.
//! The New tab shortcut (Ctrl+Shift+T on Linux, ⌘⇧T on macOS) and
//! double-clicking the empty bar still open a plain terminal at once.
//!
//! Same on Linux and macOS; only the shortcuts shown in tooltips differ.

use super::AppRc;
use crate::model::{TabId, WorkspaceId};
use gtk4::prelude::*;
use gtk4::{glib, Orientation};
use std::cell::RefCell;
use std::rc::Rc;

/// Agents the launcher offers, in menu order.
const AGENTS: &[&str] = &["claude", "codex", "gemini", "agy", "opencode", "qoder", "grok"];

/// Model choices for agents whose CLI takes stable model aliases: (label,
/// value for the agent's model flag; `None` keeps its default).
fn models(agent: &str) -> &'static [(&'static str, Option<&'static str>)] {
    match agent {
        "claude" => &[
            ("Default", None),
            ("Opus", Some("opus")),
            ("Sonnet", Some("sonnet")),
            ("Haiku", Some("haiku")),
        ],
        "grok" => &[("Default", None), ("Grok 4.7", Some("grok-4.7")), ("Grok 4.6", Some("grok-4.6"))],
        _ => &[],
    }
}

/// Effort levels for agents whose CLI takes one: (label, value; `None`
/// keeps the agent's own setting). Claude Code, Antigravity and Grok: `--effort`;
/// Codex: its `model_reasoning_effort` setting through `-c`.
fn efforts(agent: &str) -> &'static [(&'static str, Option<&'static str>)] {
    match agent {
        "claude" | "agy" => &[
            ("Default", None),
            ("Low", Some("low")),
            ("Medium", Some("medium")),
            ("High", Some("high")),
            ("XHigh", Some("xhigh")),
            ("Max", Some("max")),
        ],
        "codex" => &[
            ("Default", None),
            ("Low", Some("low")),
            ("Medium", Some("medium")),
            ("High", Some("high")),
        ],
        "grok" => &[
            ("Default", None),
            ("Low", Some("low")),
            ("Medium", Some("medium")),
            ("High", Some("high")),
            ("XHigh", Some("xhigh")),
        ],
        _ => &[],
    }
}

/// Whether the agent's CLI takes a first prompt on its command line.
fn takes_prompt(agent: &str) -> bool {
    matches!(agent, "claude" | "codex" | "gemini" | "agy" | "grok")
}

/// The shell command that starts `agent` with `model`, `effort` and a first
/// `prompt` (each only where the agent's CLI takes it).
pub fn command(agent: &str, model: Option<&str>, effort: Option<&str>, prompt: &str) -> String {
    let mut cmd = crate::agents::binary(agent).to_string();
    if let Some(m) = model.filter(|_| !models(agent).is_empty()) {
        cmd.push_str(" --model ");
        cmd.push_str(&crate::agents::shell_quote(m));
    }
    if let Some(e) = effort.filter(|e| efforts(agent).iter().any(|(_, v)| *v == Some(*e))) {
        match agent {
            "claude" | "agy" | "grok" => {
                cmd.push_str(" --effort ");
                cmd.push_str(&crate::agents::shell_quote(e));
            }
            "codex" => {
                cmd.push_str(" -c ");
                cmd.push_str(&crate::agents::shell_quote(&format!("model_reasoning_effort=\"{e}\"")));
            }
            _ => {}
        }
    }
    let prompt = prompt.trim();
    if !prompt.is_empty() && takes_prompt(agent) {
        // Gemini and Antigravity only stay interactive with their prompt behind -i.
        if matches!(agent, "gemini" | "agy") {
            cmd.push_str(" -i");
        } else if agent == "grok" {
            cmd.push_str(" --");
        }
        cmd.push(' ');
        cmd.push_str(&crate::agents::shell_quote(prompt));
    }
    cmd
}

/// What the menu's list shows for a search: open tabs whose title matches,
/// then matching agents. Empty search: every agent.
#[derive(Debug, PartialEq)]
enum Item {
    Tab { tab: TabId, title: String, workspace: String },
    Agent(&'static str),
    Settings,
}

fn items(query: &str, tabs: &[(TabId, String, String)]) -> Vec<Item> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        let mut v: Vec<Item> = AGENTS.iter().map(|a| Item::Agent(a)).collect();
        v.push(Item::Settings);
        return v;
    }
    let mut v: Vec<Item> = tabs
        .iter()
        .filter(|(_, title, _)| title.to_lowercase().contains(&q))
        .take(6)
        .map(|(tab, title, ws)| Item::Tab {
            tab: *tab,
            title: title.clone(),
            workspace: ws.clone(),
        })
        .collect();
    v.extend(
        AGENTS
            .iter()
            .filter(|a| a.to_lowercase().contains(&q) || crate::agents::display_name(a).to_lowercase().contains(&q))
            .map(|a| Item::Agent(a)),
    );
    v
}

struct Menu {
    popover: gtk4::Popover,
    list: gtk4::ListBox,
    items: Vec<Item>,
    options: gtk4::Revealer,
    options_box: gtk4::Box,
    /// Agent the options show, its chosen model and effort, and the prompt field.
    agent: Option<&'static str>,
    model: Option<&'static str>,
    effort: Option<&'static str>,
    prompt: Option<gtk4::Entry>,
}

type MenuRc = Rc<RefCell<Menu>>;

fn icon_label(icon: &str, text: &str) -> gtk4::Box {
    let b = gtk4::Box::new(Orientation::Horizontal, 8);
    let i = gtk4::Image::from_icon_name(icon);
    i.add_css_class("launcher-icon");
    let l = gtk4::Label::builder()
        .label(text)
        .xalign(0.0)
        .hexpand(true)
        .ellipsize(gtk4::pango::EllipsizeMode::End)
        .build();
    b.append(&i);
    b.append(&l);
    b
}

/// Open the menu under `button`, for workspace `wid`.
pub(super) fn open(app: &AppRc, wid: WorkspaceId, button: &gtk4::Button) {
    let popover = gtk4::Popover::new();
    popover.add_css_class("launcher");
    popover.set_has_arrow(false);
    popover.set_position(gtk4::PositionType::Bottom);
    popover.set_halign(gtk4::Align::Start);
    popover.set_parent(button);
    // Unparent once closed (the bar may be rebuilt meanwhile).

    let menu_box = gtk4::Box::new(Orientation::Vertical, 0);
    menu_box.add_css_class("launcher-menu");
    let workspace = app.inner.borrow().state.workspace(wid).map(|ws| ws.name.clone());
    let heading = icon_label("tab-new-symbolic", workspace.as_deref().unwrap_or("New tab"));
    heading.add_css_class("launcher-heading");
    menu_box.append(&heading);
    let search = gtk4::SearchEntry::builder()
        .placeholder_text("Find an agent or switch to a tab")
        .build();
    search.add_css_class("launcher-search");

    // Quick actions, with their shortcuts in the tooltips.
    let quick = gtk4::Grid::builder()
        .column_homogeneous(true)
        .column_spacing(6)
        .row_spacing(6)
        .build();
    quick.add_css_class("launcher-quick");
    let list = gtk4::ListBox::new();
    list.add_css_class("launcher-list");
    list.set_selection_mode(gtk4::SelectionMode::Single);
    let scroll = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .propagate_natural_height(true)
        .max_content_height(210)
        .child(&list)
        .build();
    menu_box.append(&quick);
    menu_box.append(&search);
    menu_box.append(&scroll);

    let options_box = gtk4::Box::new(Orientation::Vertical, 0);
    options_box.add_css_class("launcher-options");
    let options = gtk4::Revealer::builder().child(&options_box).build();
    super::motion::reveal(&options, gtk4::RevealerTransitionType::SlideDown);
    menu_box.append(&options);
    popover.set_child(Some(&menu_box));

    let menu: MenuRc = Rc::new(RefCell::new(Menu {
        popover: popover.clone(),
        list: list.clone(),
        items: Vec::new(),
        options,
        options_box,
        agent: None,
        model: None,
        effort: None,
        prompt: None,
    }));

    // The menu's handlers only hold it weakly; the popover keeps it alive
    // while open. Closing drops it (and the cycle through the popover) and
    // unparents the popover, as the bar may be rebuilt meanwhile.
    let keep = RefCell::new(Some(menu.clone()));
    popover.connect_closed(move |p| {
        keep.borrow_mut().take();
        super::motion::unparent_closed_popover(p);
    });

    let quick_actions = [
        ("utilities-terminal-symbolic", "New terminal", "new-tab", "launcher-terminal"),
        ("view-dual-symbolic", "Split right", "split-right", "launcher-split"),
        ("folder-open-symbolic", "Open folder in new tab", "folder-in-tab", "launcher-folder"),
        ("view-list-symbolic", "Compose", "compose-files", "launcher-compose"),
    ];
    for (index, (icon, label, action, class)) in (0..).zip(quick_actions) {
        let b = gtk4::Button::builder().child(&icon_label(icon, label)).build();
        b.add_css_class("flat");
        b.add_css_class(class);
        b.set_tooltip_text(Some(&crate::config::with_shortcut(label, action)));
        let (w, m) = (app.weak(), Rc::downgrade(&menu));
        b.connect_clicked(move |_| {
            let (Some(a), Some(m)) = (w.upgrade(), m.upgrade()) else { return };
            m.borrow().popover.popdown();
            glib::idle_add_local_once(move || match action {
                "new-tab" => a.report(a.new_tab(Some(wid), None).map(|_| ())),
                "folder-in-tab" => super::sidebar::choose_folder_in_tab(&a, wid),
                other => a.run_action(other),
            });
        });
        quick.attach(&b, index % 2, index / 2, 1, 1);
    }
    fill(app, &menu, wid, "");
    {
        let (w, m) = (app.weak(), Rc::downgrade(&menu));
        search.connect_search_changed(move |s| {
            if let (Some(a), Some(m)) = (w.upgrade(), m.upgrade()) {
                fill(&a, &m, wid, &s.text());
            }
        });
    }
    // Enter in the search field runs the selected (else the first) row.
    {
        let (w, m) = (app.weak(), Rc::downgrade(&menu));
        search.connect_activate(move |_| {
            let (Some(a), Some(m)) = (w.upgrade(), m.upgrade()) else { return };
            let list = m.borrow().list.clone();
            if let Some(row) = list.selected_row().or_else(|| list.row_at_index(0)) {
                run_item(&a, &m, wid, row.index());
            }
        });
    }
    // Up and Down move through the list without leaving the search field.
    {
        let key = gtk4::EventControllerKey::new();
        let (w, m) = (app.weak(), Rc::downgrade(&menu));
        key.connect_key_pressed(move |_, keyval, _, _| {
            let (Some(a), Some(m)) = (w.upgrade(), m.upgrade()) else {
                return glib::Propagation::Proceed;
            };
            let step = match keyval {
                gtk4::gdk::Key::Down => 1,
                gtk4::gdk::Key::Up => -1,
                _ => return glib::Propagation::Proceed,
            };
            select_step(&a, &m, wid, step);
            glib::Propagation::Stop
        });
        search.add_controller(key);
    }
    {
        let (w, m) = (app.weak(), Rc::downgrade(&menu));
        list.connect_row_activated(move |_, row| {
            let (Some(a), Some(m)) = (w.upgrade(), m.upgrade()) else { return };
            let agent = match m.borrow().items.get(row.index() as usize) {
                Some(Item::Agent(agent)) => Some(*agent),
                _ => None,
            };
            if let Some(agent) = agent {
                show_options(&a, &m, wid, agent);
            } else {
                run_item(&a, &m, wid, row.index());
            }
        });
    }
    // Keep the inline options in sync when navigating the list by keyboard.
    {
        let (w, m) = (app.weak(), Rc::downgrade(&menu));
        list.connect_row_selected(move |list, row| {
            let (Some(a), Some(m), Some(row)) = (w.upgrade(), m.upgrade(), row) else {
                return;
            };
            if list.focus_child().is_none() {
                return;
            }
            let Ok(b) = m.try_borrow() else { return };
            let agent = match b.items.get(row.index() as usize) {
                Some(Item::Agent(a)) => Some(*a),
                Some(_) => None,
                None => return,
            };
            drop(b);
            match agent {
                Some(agent) => show_options(&a, &m, wid, agent),
                None => hide_options(&m),
            }
        });
    }
    // Typing goes to the search field as soon as the menu is up.
    {
        let search = search.downgrade();
        popover.connect_map(move |_| {
            if let Some(s) = search.upgrade() {
                s.grab_focus();
            }
        });
    }
    popover.popup();
}

/// Rebuild the list for `query`.
fn fill(app: &AppRc, menu: &MenuRc, wid: WorkspaceId, query: &str) {
    let tabs: Vec<(TabId, String, String)> = {
        let i = app.inner.borrow();
        i.state
            .workspaces
            .iter()
            .flat_map(|ws| ws.tabs.iter().map(|t| (t.id, super::tabs::tab_label(&i, t), ws.name.clone())))
            .collect()
    };
    let items = items(query, &tabs);
    let list = menu.borrow().list.clone();
    while let Some(c) = list.first_child() {
        list.remove(&c);
    }
    for item in &items {
        let content = match item {
            Item::Tab { title, workspace, .. } => {
                let b = icon_label("utilities-terminal-symbolic", title);
                let sub = gtk4::Label::new(Some(workspace));
                sub.add_css_class("launcher-sub");
                b.append(&sub);
                b
            }
            Item::Agent(agent) => {
                let b = icon_label(super::icons::agent(agent), &crate::agents::display_name(agent));
                let chev = gtk4::Image::from_icon_name("go-down-symbolic");
                chev.add_css_class("launcher-chev");
                b.append(&chev);
                b
            }
            Item::Settings => icon_label("emblem-system-symbolic", "Agent settings…"),
        };
        let row = gtk4::ListBoxRow::new();
        row.add_css_class("launcher-row");
        row.set_child(Some(&content));
        if let Item::Agent(agent) = item {
            row.add_css_class(&format!("launcher-agent-{agent}"));
        }
        list.append(&row);
    }
    let first_agent = items.first().and_then(|i| match i {
        Item::Agent(a) if !query.trim().is_empty() => Some(*a),
        _ => None,
    });
    menu.borrow_mut().items = items;
    list.select_row(list.row_at_index(0).as_ref());
    match first_agent {
        Some(agent) => show_options(app, menu, wid, agent),
        None => hide_options(menu),
    }
}

fn select_step(app: &AppRc, menu: &MenuRc, wid: WorkspaceId, step: i32) {
    let (list, n) = {
        let m = menu.borrow();
        (m.list.clone(), m.items.len() as i32)
    };
    if n == 0 {
        return;
    }
    let at = list.selected_row().map_or(-1, |r| r.index());
    let next = (at + step).rem_euclid(n);
    if let Some(r) = list.row_at_index(next) {
        list.select_row(Some(&r));
        let agent = match menu.borrow().items.get(next as usize) {
            Some(Item::Agent(a)) => Some(*a),
            _ => None,
        };
        match agent {
            Some(agent) => show_options(app, menu, wid, agent),
            None => hide_options(menu),
        }
    }
}

fn hide_options(menu: &MenuRc) {
    let mut m = menu.borrow_mut();
    m.agent = None;
    m.prompt = None;
    m.options.set_reveal_child(false);
}

/// Show model, effort and prompt controls below the selected agent list.
fn show_options(app: &AppRc, menu: &MenuRc, wid: WorkspaceId, agent: &'static str) {
    if menu.borrow().agent == Some(agent) {
        return;
    }
    let options_box = menu.borrow().options_box.clone();
    while let Some(c) = options_box.first_child() {
        options_box.remove(&c);
    }
    let name = crate::agents::display_name(agent);
    let title = gtk4::Label::builder().label(&name).xalign(0.0).build();
    title.add_css_class("launcher-options-title");
    options_box.append(&title);

    let choices = models(agent);
    if choices.is_empty() {
        let note = gtk4::Label::builder()
            .label(format!("{name} starts with its own default model."))
            .xalign(0.0)
            .wrap(true)
            .build();
        note.add_css_class("launcher-note");
        options_box.append(&note);
    } else {
        let row = gtk4::Box::new(Orientation::Horizontal, 2);
        row.add_css_class("launcher-models");
        row.append(&option_label("Model"));
        let mut group: Option<gtk4::ToggleButton> = None;
        for (label, value) in choices {
            let b = gtk4::ToggleButton::with_label(label);
            b.add_css_class("flat");
            if let Some(g) = &group {
                b.set_group(Some(g));
            } else {
                group = Some(b.clone());
                b.set_active(true);
            }
            let m = Rc::downgrade(menu);
            b.connect_toggled(move |b| {
                if let (true, Some(m)) = (b.is_active(), m.upgrade()) {
                    m.borrow_mut().model = *value;
                }
            });
            row.append(&b);
        }
        options_box.append(&row);
    }

    // Effort, where the agent takes one: Default keeps its own setting.
    let levels = efforts(agent);
    if !levels.is_empty() {
        let row = gtk4::Box::new(Orientation::Horizontal, 2);
        row.add_css_class("launcher-effort");
        row.set_widget_name("launcher-effort");
        row.append(&option_label("Effort"));
        let mut group: Option<gtk4::ToggleButton> = None;
        for (label, value) in levels {
            let b = gtk4::ToggleButton::with_label(label);
            b.add_css_class("flat");
            if let Some(g) = &group {
                b.set_group(Some(g));
            } else {
                group = Some(b.clone());
                b.set_active(true);
            }
            let m = Rc::downgrade(menu);
            b.connect_toggled(move |b| {
                if let (true, Some(m)) = (b.is_active(), m.upgrade()) {
                    m.borrow_mut().effort = *value;
                }
            });
            row.append(&b);
        }
        options_box.append(&row);
    }

    let prompt = gtk4::Entry::builder().placeholder_text("Add a prompt (optional)").build();
    prompt.add_css_class("launcher-prompt");
    if !takes_prompt(agent) {
        prompt.set_sensitive(false);
        prompt.set_placeholder_text(Some(&format!("{name} takes its first prompt in the tab")));
    }
    options_box.append(&prompt);
    let go = gtk4::Button::builder()
        .child(&icon_label("utilities-terminal-symbolic", &format!("Start {name}")))
        .build();
    go.add_css_class("launcher-go");
    go.add_css_class("suggested-action");
    options_box.append(&go);
    {
        let (w, m) = (app.weak(), Rc::downgrade(menu));
        let launch = move || {
            if let (Some(a), Some(m)) = (w.upgrade(), m.upgrade()) {
                let list = m.borrow().list.clone();
                if let Some(r) = list.selected_row() {
                    run_item(&a, &m, wid, r.index());
                }
            }
        };
        let l = launch.clone();
        prompt.connect_activate(move |_| l());
        go.connect_clicked(move |_| launch());
    }
    {
        let mut m = menu.borrow_mut();
        m.agent = Some(agent);
        m.model = None;
        m.effort = None;
        m.prompt = Some(prompt);
        m.options.set_reveal_child(true);
    }
    super::motion::once(&options_box, "oxi-enter", super::motion::NORMAL_MS as u64);
}

fn option_label(text: &str) -> gtk4::Label {
    let label = gtk4::Label::new(Some(text));
    label.set_xalign(0.0);
    label.set_width_chars(6);
    label.add_css_class("launcher-field");
    label
}

fn run_item(app: &AppRc, menu: &MenuRc, wid: WorkspaceId, index: i32) {
    let (item_agent, item_tab, settings) = {
        let m = menu.borrow();
        match m.items.get(index as usize) {
            Some(Item::Agent(a)) => (Some(*a), None, false),
            Some(Item::Tab { tab, .. }) => (None, Some(*tab), false),
            Some(Item::Settings) => (None, None, true),
            None => return,
        }
    };
    let cmd = item_agent.map(|agent| {
        let m = menu.borrow();
        // Use the options for the selected agent.
        let (model, effort, prompt) = if m.agent == Some(agent) {
            (
                m.model,
                m.effort,
                m.prompt.as_ref().map(|p| p.text().to_string()).unwrap_or_default(),
            )
        } else {
            (None, None, String::new())
        };
        command(agent, model, effort, &prompt)
    });
    menu.borrow().popover.popdown();
    let a = app.clone();
    glib::idle_add_local_once(move || {
        if let Some(cmd) = cmd {
            match a.new_tab(Some(wid), None) {
                Ok((_, pane)) => {
                    if let Some(p) = a.inner.borrow().panes.get(&pane) {
                        p.send_input(format!("{cmd}\n").as_bytes());
                    }
                }
                Err(e) => a.toast(&e),
            }
        } else if let Some(tab) = item_tab {
            a.report(a.select_tab(tab));
        } else if settings {
            a.run_action("settings");
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agent_commands_carry_model_and_prompt_only_where_the_cli_takes_them() {
        assert_eq!(command("claude", None, None, ""), "claude");
        assert_eq!(
            command("claude", Some("opus"), None, " fix the tests "),
            "claude --model opus 'fix the tests'"
        );
        assert_eq!(command("codex", None, None, "it's done?"), "codex 'it'\\''s done?'");
        assert_eq!(command("gemini", None, None, "hi"), "gemini -i hi");
        assert_eq!(command("agy", None, None, "hi"), "agy -i hi");
        assert_eq!(command("grok", None, None, ""), "grok");
        assert_eq!(
            command("grok", Some("grok-4.7"), Some("xhigh"), " review the tests "),
            "grok --model grok-4.7 --effort xhigh -- 'review the tests'"
        );
        assert_eq!(command("grok", None, Some("max"), "--always-approve"), "grok -- --always-approve");
        // No model aliases or first prompt known for these: started plain.
        assert_eq!(command("codex", Some("opus"), None, ""), "codex");
        assert_eq!(command("qoder", None, None, "hi"), "qodercli");
        assert_eq!(command("opencode", None, None, "hi"), "opencode");
    }

    #[test]
    fn effort_goes_to_the_flag_each_agent_reads() {
        assert_eq!(command("claude", None, Some("high"), ""), "claude --effort high");
        assert_eq!(command("claude", None, Some("max"), "go"), "claude --effort max go");
        assert_eq!(command("agy", None, Some("xhigh"), "go"), "agy --effort xhigh -i go");
        assert_eq!(command("codex", None, Some("low"), ""), "codex -c 'model_reasoning_effort=\"low\"'");
        // Not a level that agent has, or an agent without one: left out.
        assert_eq!(command("codex", None, Some("max"), ""), "codex");
        assert_eq!(command("gemini", None, Some("high"), "hi"), "gemini -i hi");
    }

    #[test]
    fn search_lists_matching_tabs_then_agents() {
        let tabs = vec![
            (1, "Claude · fix tabs".to_string(), "api".to_string()),
            (2, "zsh".to_string(), "web".to_string()),
        ];
        let all = items("", &tabs);
        assert_eq!(all.len(), AGENTS.len() + 1);
        assert_eq!(all.last(), Some(&Item::Settings));
        let found = items("cla", &tabs);
        assert_eq!(
            found,
            vec![
                Item::Tab {
                    tab: 1,
                    title: "Claude · fix tabs".into(),
                    workspace: "api".into()
                },
                Item::Agent("claude")
            ]
        );
        assert_eq!(items("agy", &tabs), vec![Item::Agent("agy")]);
        assert_eq!(items("antigrav", &tabs), vec![Item::Agent("agy")]);
        assert_eq!(items("grok build", &tabs), vec![Item::Agent("grok")]);
        assert!(items("nothing here", &tabs).is_empty());
    }
}
