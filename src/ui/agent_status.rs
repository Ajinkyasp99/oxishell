use super::{motion, pane::Pane, set_class};
use crate::agent_info::{self, TurnStatus};
use crate::agents::{self, AgentState};
use gtk4::prelude::*;
use gtk4::Orientation;
use std::time::Instant;

/// Shared by the pane strip, workspace card, session line and tab.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Glyph {
    Run,
    Wait,
    Done,
    Seen,
    None,
}

impl Glyph {
    pub fn of(agent: bool, state: Option<AgentState>) -> Self {
        match (agent, state) {
            (false, _) => Self::None,
            (true, Some(AgentState::Running)) => Self::Run,
            (true, Some(AgentState::Waiting)) => Self::Wait,
            (true, Some(AgentState::Idle)) => Self::Done,
            (true, _) => Self::Seen,
        }
    }

    pub fn rank(self) -> u8 {
        match self {
            Self::Wait => 4,
            Self::Run => 3,
            Self::Done => 2,
            Self::Seen => 1,
            Self::None => 0,
        }
    }

    pub fn color_class(self) -> &'static str {
        match self {
            Self::Run => "dot-running",
            Self::Wait => "dot-waiting",
            Self::Done => "dot-done",
            Self::Seen => "dot-detected",
            Self::None => "dot-none",
        }
    }
}

pub(super) struct GlyphWidget {
    pub widget: gtk4::Box,
    text: gtk4::Label,
    ring: gtk4::Box,
}

impl GlyphWidget {
    pub fn new() -> Self {
        let widget = gtk4::Box::new(Orientation::Horizontal, 0);
        widget.add_css_class("ws-session-dot");
        widget.set_valign(gtk4::Align::Center);
        widget.set_visible(false);
        let text = gtk4::Label::builder().width_chars(1).build();
        text.add_css_class("ws-glyph");
        let ring = gtk4::Box::new(Orientation::Horizontal, 0);
        ring.add_css_class("agent-ring");
        ring.set_valign(gtk4::Align::Center);
        widget.append(&text);
        widget.append(&ring);
        Self { widget, text, ring }
    }

    pub fn set(&self, glyph: Glyph) {
        for candidate in [Glyph::Run, Glyph::Wait, Glyph::Done, Glyph::Seen, Glyph::None] {
            set_class(&self.widget, candidate.color_class(), glyph == candidate);
        }
        self.ring.set_visible(glyph == Glyph::Run);
        let text = match glyph {
            Glyph::Wait => "?",
            Glyph::Done => "✓",
            Glyph::Seen => "·",
            _ => "",
        };
        self.text.set_visible(!text.is_empty());
        if self.text.text() != text {
            self.text.set_label(text);
        }
        self.widget.set_visible(glyph != Glyph::None);
    }
}

pub(super) fn animate(widget: &impl IsA<gtk4::Widget>) -> bool {
    widget.is_mapped()
        && widget.settings().is_gtk_enable_animations()
        && widget
            .root()
            .and_downcast::<gtk4::Window>()
            .is_some_and(|window| window.is_active())
}

/// Swaps visible labels in the stack so the outgoing line can slide away.
pub(super) struct StepText {
    pub widget: gtk4::Stack,
    labels: [gtk4::Label; 2],
}

impl StepText {
    pub fn new() -> Self {
        let widget = gtk4::Stack::new();
        widget.set_hexpand(true);
        widget.set_transition_duration(motion::NORMAL_MS);
        let labels = std::array::from_fn(|_| {
            let label = gtk4::Label::builder()
                .xalign(0.0)
                .ellipsize(gtk4::pango::EllipsizeMode::End)
                .build();
            widget.add_child(&label);
            label
        });
        Self { widget, labels }
    }

    pub fn set(&self, text: &str) {
        let current = usize::from(self.widget.visible_child().as_ref() == Some(self.labels[1].upcast_ref()));
        if self.labels[current].text() == text {
            return;
        }
        let incoming = &self.labels[1 - current];
        incoming.set_label(text);
        let animate = animate(&self.widget);
        self.widget.set_transition_type(if animate {
            gtk4::StackTransitionType::SlideUp
        } else {
            gtk4::StackTransitionType::None
        });
        self.widget.set_visible_child(incoming);
        self.labels[current].remove_css_class("agent-step-enter");
        if animate {
            incoming.add_css_class("agent-step-enter");
        }
    }
}

pub(super) struct Strip {
    pub widget: gtk4::Box,
    actions: gtk4::Box,
    glyph: GlyphWidget,
    step: StepText,
    model: gtk4::Label,
    clock: gtk4::Label,
}

impl Strip {
    pub fn new(actions: &gtk4::Box) -> Self {
        let widget = gtk4::Box::new(Orientation::Horizontal, 6);
        widget.add_css_class("agent-strip");
        widget.set_visible(false);
        let glyph = GlyphWidget::new();
        let step = StepText::new();
        step.widget.add_css_class("agent-strip-step");
        let model = gtk4::Label::new(None);
        model.add_css_class("agent-strip-model");
        let clock = gtk4::Label::new(None);
        clock.add_css_class("agent-strip-timer");
        let meta = gtk4::Box::new(Orientation::Horizontal, 6);
        meta.add_css_class("agent-strip-meta");
        meta.append(&model);
        meta.append(&clock);
        widget.append(&glyph.widget);
        widget.append(&step.widget);
        widget.append(&meta);
        Self {
            widget,
            actions: actions.clone(),
            glyph,
            step,
            model,
            clock,
        }
    }

    pub fn sync(&self, pane: &Pane, enabled: bool) {
        let Some(status) = pane.strip_status().filter(|_| enabled) else {
            self.widget.set_visible(false);
            self.step.set("");
            self.widget.set_tooltip_text(None);
            return;
        };
        let Some((agent, _, message)) = &pane.agent else { return };
        let summary = pane.agent_title.as_deref().or(pane.agent_prompt.as_deref());
        let text = status.strip_text(pane.agent_step.as_deref(), message.as_deref(), summary);
        let (class, glyph) = match status {
            TurnStatus::Ready | TurnStatus::Quiet => ("strip-ready", Glyph::Seen),
            TurnStatus::Running => ("strip-running", Glyph::Run),
            TurnStatus::Waiting => ("strip-waiting", Glyph::Wait),
            TurnStatus::Done => ("strip-done", Glyph::Done),
        };
        for candidate in ["strip-ready", "strip-running", "strip-waiting", "strip-done"] {
            set_class(&self.widget, candidate, class == candidate);
        }
        self.glyph.set(glyph);
        self.step.set(&text);
        let model = pane.agent_model.as_deref().and_then(agent_info::short_model);
        set_optional(&self.model, model.as_deref());
        self.widget.set_margin_end(if pane.chips.bar.is_visible() {
            0
        } else {
            self.actions.measure(Orientation::Horizontal, -1).0
        });
        let mut tooltip = format!("{}\n{}", agents::display_name(agent), status.label());
        if text != status.label() {
            tooltip.push('\n');
            tooltip.push_str(&text);
        }
        if status == TurnStatus::Done {
            if let Some(step) = pane.agent_step.as_deref().filter(|step| Some(*step) != summary) {
                tooltip.push('\n');
                tooltip.push_str(step);
            }
        }
        if let Some(summary) = summary.filter(|summary| !text.ends_with(summary)) {
            tooltip.push('\n');
            tooltip.push_str(summary);
        }
        self.widget.set_tooltip_text(Some(&tooltip));
        self.widget.set_visible(true);
        self.tick(pane, Instant::now());
    }

    pub fn tick(&self, pane: &Pane, now: Instant) {
        if !self.widget.is_visible() {
            return;
        }
        let text = match pane.strip_status() {
            Some(TurnStatus::Running) => pane
                .turn_started
                .map(|start| agent_info::turn_clock(now.saturating_duration_since(start))),
            Some(TurnStatus::Waiting) => pane
                .turn_started
                .zip(pane.turn_waiting)
                .map(|(start, wait)| agent_info::turn_clock(wait.saturating_duration_since(start))),
            Some(TurnStatus::Done) => pane.turn_took.map(agent_info::turn_duration),
            _ => None,
        };
        set_optional(&self.clock, text.as_deref());
    }
}

fn set_optional(label: &gtk4::Label, text: Option<&str>) {
    let text = text.unwrap_or_default();
    if label.text() != text {
        label.set_label(text);
    }
    label.set_visible(!text.is_empty());
}
