use std::{cell::RefCell, rc::Rc};

use smol_str::SmolStr;
use ui_core::{
    event::KeyCode,
    interaction::{EventPhase, Propagation, RoutedEvent},
    math::{LogicalEdges, LogicalPx, px},
    style::{Cursor, LayoutStyle, VisualStyle},
    text::{TextAlign, TextEditor},
    tree::{FocusPolicy, NodeId},
};

use crate::{
    kit::{Icon, IconName, UiContext},
    theme::{ControlSize, SurfaceRole, TextRole},
};

pub struct TextInput {
    pub value: SmolStr,
    pub placeholder: SmolStr,
    pub size: ControlSize,
    pub width: Option<LogicalPx>,
    pub leading_icon: Option<IconName>,
    pub suffix: Option<SmolStr>,
    pub disabled: bool,
    pub invalid: bool,
    pub focused: bool,
    pub a11y_label: SmolStr,
}

impl TextInput {
    pub fn new(value: impl Into<SmolStr>) -> Self {
        Self {
            value: value.into(),
            placeholder: SmolStr::new_static(""),
            size: ControlSize::Sm,
            width: None,
            leading_icon: None,
            suffix: None,
            disabled: false,
            invalid: false,
            focused: false,
            a11y_label: SmolStr::new_static("text input"),
        }
    }

    pub fn placeholder(mut self, text: impl Into<SmolStr>) -> Self {
        self.placeholder = text.into();
        self
    }

    pub const fn size(mut self, size: ControlSize) -> Self {
        self.size = size;
        self
    }

    pub const fn width(mut self, width: LogicalPx) -> Self {
        self.width = Some(width);
        self
    }

    pub const fn leading_icon(mut self, icon: IconName) -> Self {
        self.leading_icon = Some(icon);
        self
    }

    pub fn suffix(mut self, suffix: impl Into<SmolStr>) -> Self {
        self.suffix = Some(suffix.into());
        self
    }

    pub const fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub const fn invalid(mut self, invalid: bool) -> Self {
        self.invalid = invalid;
        self
    }

    pub const fn focused(mut self, focused: bool) -> Self {
        self.focused = focused;
        self
    }

    pub fn a11y_label(mut self, label: impl Into<SmolStr>) -> Self {
        self.a11y_label = label.into();
        self
    }

    pub fn mount(&self, ctx: &mut UiContext<'_>, parent: NodeId) -> (NodeId, NodeId) {
        let h = ctx.theme.density.control_height(self.size);
        let mut visual = ctx.theme.surface_visual(SurfaceRole::Sunken);
        if self.invalid {
            visual = visual.with_border(px(1.0), ctx.theme.palette.danger);
        } else if self.focused {
            visual = visual.with_border(px(1.0), ctx.theme.palette.accent_border);
            visual.focus_ring = Some(ctx.theme.focus_ring());
        }
        if self.disabled {
            visual = visual.with_opacity(0.45);
        }

        let mut layout = LayoutStyle::default()
            .row()
            .height(h)
            .padding(LogicalEdges::xy(px(8.0), px(0.0)))
            .align_center()
            .gap(px(6.0), px(0.0))
            .overflow_hidden();
        layout = match self.width {
            Some(w) => layout.width(w),
            None => layout.width_percent(1.0),
        };

        let container = ctx.mount_box(parent, layout, visual);
        ctx.set_cursor(
            container,
            if self.disabled {
                Cursor::NotAllowed
            } else {
                Cursor::Text
            },
        );
        ctx.set_enabled(container, !self.disabled);

        if let Some(icon) = self.leading_icon {
            Icon::new(icon)
                .size(px(12.0))
                .color(ctx.theme.palette.text_muted)
                .mount(ctx, container);
        }

        let is_empty = self.value.is_empty();
        let shown = if is_empty {
            self.placeholder.clone()
        } else {
            self.value.clone()
        };
        let fg = if is_empty {
            ctx.theme.palette.text_muted
        } else {
            ctx.theme.palette.text_primary
        };
        let text_node = ctx.mount_text(
            container,
            shown,
            TextRole::Body,
            fg,
            LayoutStyle::default().flex_grow(1.0),
        );
        ctx.set_a11y(
            text_node,
            accesskit::Role::TextInput,
            self.a11y_label.clone(),
            Some(self.value.clone()),
        );
        ctx.set_focusable(
            text_node,
            if self.disabled {
                FocusPolicy::None
            } else {
                FocusPolicy::TabStop
            },
        );
        let editor = TextEditor::with_text(self.value.as_str(), false);
        ctx.window.editors.insert(text_node, editor);

        if let Some(suf) = &self.suffix {
            ctx.mount_text(
                container,
                suf.clone(),
                TextRole::Micro,
                ctx.theme.palette.text_muted,
                LayoutStyle::default().flex_shrink(0.0),
            );
        }

        (container, text_node)
    }

    pub fn mount_with(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        mut on_change: impl FnMut(SmolStr) + 'static,
        mut on_submit: impl FnMut(SmolStr) + 'static,
    ) -> (NodeId, NodeId) {
        let (container, text_node) = self.mount(ctx, parent);
        if self.disabled {
            return (container, text_node);
        }
        let current = Rc::new(RefCell::new(self.value.clone()));
        let cur_for_key = Rc::clone(&current);
        ctx.window
            .interaction
            .on_event(text_node, EventPhase::Target, move |ev| {
                if let RoutedEvent::KeyDown {
                    key,
                    modifiers,
                    text,
                    ..
                } = &ev.event
                {
                    if *key == KeyCode::Enter {
                        on_submit(cur_for_key.borrow().clone());
                        return Propagation::Stop;
                    }
                    let mut buf = cur_for_key.borrow_mut();
                    let mut changed = false;
                    match key {
                        KeyCode::Backspace => {
                            if !buf.is_empty() {
                                let mut s = buf.to_string();
                                s.pop();
                                *buf = SmolStr::from(s);
                                changed = true;
                            }
                        }
                        KeyCode::Delete => {}
                        _ => {
                            if !modifiers.primary_command()
                                && !modifiers.contains(ui_core::event::Modifiers::ALT)
                                && let Some(t) = text.as_ref()
                                && !t.is_empty()
                                && !t.chars().all(|c| c.is_control())
                            {
                                let mut s = buf.to_string();
                                s.push_str(t.as_str());
                                *buf = SmolStr::from(s);
                                changed = true;
                            }
                        }
                    }
                    if changed {
                        let next = buf.clone();
                        drop(buf);
                        on_change(next);
                        return Propagation::Stop;
                    }
                }
                Propagation::Continue
            });
        (container, text_node)
    }
}

pub struct NumericInput {
    pub label: Option<SmolStr>,
    pub value: SmolStr,
    pub unit: Option<SmolStr>,
    pub size: ControlSize,
    pub width: Option<LogicalPx>,
    pub disabled: bool,
    pub invalid: bool,
    pub focused: bool,
}

impl NumericInput {
    pub fn new(value: impl Into<SmolStr>) -> Self {
        Self {
            label: None,
            value: value.into(),
            unit: None,
            size: ControlSize::Sm,
            width: None,
            disabled: false,
            invalid: false,
            focused: false,
        }
    }

    pub fn label(mut self, label: impl Into<SmolStr>) -> Self {
        self.label = Some(label.into());
        self
    }

    pub fn unit(mut self, unit: impl Into<SmolStr>) -> Self {
        self.unit = Some(unit.into());
        self
    }

    pub const fn size(mut self, size: ControlSize) -> Self {
        self.size = size;
        self
    }

    pub const fn width(mut self, width: LogicalPx) -> Self {
        self.width = Some(width);
        self
    }

    pub const fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub const fn invalid(mut self, invalid: bool) -> Self {
        self.invalid = invalid;
        self
    }

    pub const fn focused(mut self, focused: bool) -> Self {
        self.focused = focused;
        self
    }

    pub fn mount(&self, ctx: &mut UiContext<'_>, parent: NodeId) -> (NodeId, NodeId) {
        let mut wrap_layout = LayoutStyle::default().column().gap(px(0.0), px(3.0));
        wrap_layout = match self.width {
            Some(w) => wrap_layout.width(w),
            None => wrap_layout.width_percent(1.0),
        };
        let wrap = ctx.mount_box(parent, wrap_layout, VisualStyle::default());
        if let Some(lbl) = &self.label {
            ctx.mount_text(
                wrap,
                lbl.clone(),
                TextRole::Micro,
                ctx.theme.palette.text_muted,
                LayoutStyle::default(),
            );
        }

        let h = ctx.theme.density.control_height(self.size);
        let mut visual = ctx.theme.surface_visual(SurfaceRole::Sunken);
        if self.invalid {
            visual = visual.with_border(px(1.0), ctx.theme.palette.danger);
        } else if self.focused {
            visual = visual.with_border(px(1.0), ctx.theme.palette.accent_border);
            visual.focus_ring = Some(ctx.theme.focus_ring());
        }
        if self.disabled {
            visual = visual.with_opacity(0.45);
        }

        let field = ctx.mount_box(
            wrap,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .height(h)
                .padding(LogicalEdges::xy(px(8.0), px(0.0)))
                .align_center()
                .gap(px(6.0), px(0.0)),
            visual,
        );
        ctx.set_cursor(
            field,
            if self.disabled {
                Cursor::NotAllowed
            } else {
                Cursor::Text
            },
        );

        let mut ts = ctx
            .theme
            .text_style(TextRole::Numeric, ctx.theme.palette.text_primary);
        ts.align = TextAlign::End;
        let text_node = ctx.mount_text_styled(
            field,
            self.value.clone(),
            ts,
            LayoutStyle::default().flex_grow(1.0),
        );
        ctx.set_a11y(
            text_node,
            accesskit::Role::SpinButton,
            self.label
                .clone()
                .unwrap_or_else(|| SmolStr::new_static("numeric input")),
            Some(self.value.clone()),
        );
        ctx.set_focusable(
            text_node,
            if self.disabled {
                FocusPolicy::None
            } else {
                FocusPolicy::TabStop
            },
        );
        ctx.window
            .editors
            .insert(text_node, TextEditor::with_text(self.value.as_str(), false));

        if let Some(u) = &self.unit {
            ctx.mount_text(
                field,
                u.clone(),
                TextRole::Micro,
                ctx.theme.palette.text_muted,
                LayoutStyle::default().flex_shrink(0.0),
            );
        }

        (wrap, text_node)
    }
}
