use std::{cell::RefCell, rc::Rc};

use smol_str::{SmolStr, format_smolstr};
use ui_core::{
    event::KeyCode,
    interaction::{EventPhase, Propagation, RoutedEvent},
    math::{LogicalEdges, LogicalPx, px},
    style::{Cursor, LayoutStyle, VisualStyle},
    text::{TextAlign, TextEditor},
    tree::{FocusPolicy, NodeId},
};

use crate::{
    controls::{ButtonTone, IconButton},
    kit::{Icon, IconName, UiContext, attach_input_motion},
    theme::{ControlSize, SurfaceRole, TextRole},
};

type TextCallback = Rc<RefCell<dyn FnMut(SmolStr)>>;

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
    pub password: bool,
    pub clearable: bool,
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
            password: false,
            clearable: false,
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

    pub const fn password(mut self, password: bool) -> Self {
        self.password = password;
        self
    }

    pub const fn clearable(mut self, clearable: bool) -> Self {
        self.clearable = clearable;
        self
    }

    pub fn a11y_label(mut self, label: impl Into<SmolStr>) -> Self {
        self.a11y_label = label.into();
        self
    }

    fn mount_inner(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        clear_cb: Option<TextCallback>,
    ) -> (NodeId, NodeId) {
        let h = ctx.theme.density.control_height(self.size);
        let mut visual = ctx.theme.surface_visual(SurfaceRole::Sunken);
        let rest_border = if self.invalid {
            ctx.theme.palette.danger
        } else if self.focused {
            ctx.theme.palette.accent_border
        } else {
            ctx.theme.palette.divider
        };
        visual = visual.with_border(px(1.0), rest_border);
        if self.focused {
            visual.focus_ring = Some(ctx.theme.focus_ring());
        }
        if self.disabled {
            visual = visual.with_opacity(0.45);
        }
        let rest_bg = visual.background;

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
        attach_input_motion(
            ctx,
            container,
            rest_bg,
            rest_border,
            self.invalid,
            self.disabled,
        );

        if let Some(icon) = self.leading_icon {
            Icon::new(icon)
                .size(px(12.0))
                .color(ctx.theme.palette.text_muted)
                .mount(ctx, container);
        }

        let slot = ctx.mount_box(
            container,
            LayoutStyle::default()
                .relative()
                .row()
                .flex_grow(1.0)
                .height_percent(1.0)
                .align_center()
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let mut editor = TextEditor::with_text(self.value.as_str(), false);
        editor.set_caret_color(ctx.theme.palette.accent);
        editor.set_selection_color(ctx.theme.palette.accent.with_opacity(0.28));
        if self.password {
            editor.set_mask_char(Some('•'));
        }
        let (display, _) = editor.display_text_and_spans();

        let text_node = ctx.mount_text(
            slot,
            SmolStr::from(display),
            TextRole::Body,
            ctx.theme.palette.text_primary,
            LayoutStyle::default().width_percent(1.0),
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
        ctx.window.editors.insert(text_node, editor);

        if self.value.is_empty() && !self.placeholder.is_empty() {
            let ph = ctx.mount_text(
                slot,
                self.placeholder.clone(),
                TextRole::Body,
                ctx.theme.palette.text_muted,
                LayoutStyle::default().absolute().inset_xy(px(0.0), px(0.0)),
            );
            if let Ok(rare) = ctx.window.tree.rare_mut(ph) {
                rare.pointer_transparent = true;
            }
        }

        if self.clearable
            && !self.disabled
            && !self.value.is_empty()
            && let Some(cb) = clear_cb
        {
            IconButton::new(IconName::Close, "Clear")
                .tone(ButtonTone::Ghost)
                .size(ControlSize::Xs)
                .mount_with(ctx, container, move || {
                    (cb.borrow_mut())(SmolStr::new_static(""));
                });
        }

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

    pub fn mount(&self, ctx: &mut UiContext<'_>, parent: NodeId) -> (NodeId, NodeId) {
        self.mount_inner(ctx, parent, None)
    }

    pub fn mount_with(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        on_change: impl FnMut(SmolStr) + 'static,
        mut on_submit: impl FnMut(SmolStr) + 'static,
    ) -> (NodeId, NodeId) {
        let shared_change: Rc<RefCell<dyn FnMut(SmolStr)>> = Rc::new(RefCell::new(on_change));
        let current = Rc::new(RefCell::new(self.value.clone()));
        let clear_cb = if self.clearable {
            let ch = Rc::clone(&shared_change);
            let cur = Rc::clone(&current);
            let wrapped: Rc<RefCell<dyn FnMut(SmolStr)>> =
                Rc::new(RefCell::new(move |val: SmolStr| {
                    *cur.borrow_mut() = val.clone();
                    (ch.borrow_mut())(val);
                }));
            Some(wrapped)
        } else {
            None
        };
        let (container, text_node) = self.mount_inner(ctx, parent, clear_cb);
        if self.disabled {
            return (container, text_node);
        }

        let cur_for_ed = Rc::clone(&current);
        let ch_for_ed = Rc::clone(&shared_change);
        ctx.window
            .interaction
            .on_editor_change(text_node, move |next| {
                let val = SmolStr::from(next);
                *cur_for_ed.borrow_mut() = val.clone();
                (ch_for_ed.borrow_mut())(val);
            });

        let cur_for_submit = Rc::clone(&current);
        ctx.window
            .interaction
            .on_event(text_node, EventPhase::Target, move |ev| {
                if let RoutedEvent::KeyDown {
                    key: KeyCode::Enter,
                    ..
                } = &ev.event
                {
                    on_submit(cur_for_submit.borrow().clone());
                    return Propagation::Stop;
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
    pub step: f64,
    pub min: Option<f64>,
    pub max: Option<f64>,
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
            step: 1.0,
            min: None,
            max: None,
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

    pub const fn step(mut self, step: f64) -> Self {
        self.step = step;
        self
    }

    pub const fn range(mut self, min: f64, max: f64) -> Self {
        self.min = Some(min);
        self.max = Some(max);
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
        let rest_border = if self.invalid {
            ctx.theme.palette.danger
        } else if self.focused {
            ctx.theme.palette.accent_border
        } else {
            ctx.theme.palette.divider
        };
        visual = visual.with_border(px(1.0), rest_border);
        if self.focused {
            visual.focus_ring = Some(ctx.theme.focus_ring());
        }
        if self.disabled {
            visual = visual.with_opacity(0.45);
        }
        let rest_bg = visual.background;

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
        ctx.set_enabled(field, !self.disabled);
        attach_input_motion(
            ctx,
            field,
            rest_bg,
            rest_border,
            self.invalid,
            self.disabled,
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
        let mut editor = TextEditor::with_text(self.value.as_str(), false);
        editor.set_caret_color(ctx.theme.palette.accent);
        editor.set_selection_color(ctx.theme.palette.accent.with_opacity(0.28));
        ctx.window.editors.insert(text_node, editor);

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

    pub fn mount_with(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        on_change: impl FnMut(SmolStr) + 'static,
    ) -> (NodeId, NodeId) {
        let (wrap, text_node) = self.mount(ctx, parent);
        if self.disabled {
            return (wrap, text_node);
        }
        let shared = Rc::new(RefCell::new(on_change));
        let current = Rc::new(RefCell::new(self.value.clone()));
        let step = self.step;
        let min = self.min;
        let max = self.max;

        let ch_ed = Rc::clone(&shared);
        let cur_ed = Rc::clone(&current);
        ctx.window
            .interaction
            .on_editor_change(text_node, move |raw| {
                let filtered = filter_numeric_text(raw);
                *cur_ed.borrow_mut() = filtered.clone();
                (ch_ed.borrow_mut())(filtered);
            });

        let ch_key = Rc::clone(&shared);
        let cur_key = Rc::clone(&current);
        ctx.window
            .interaction
            .on_event(text_node, EventPhase::Target, move |ev| {
                if let RoutedEvent::KeyDown { key, .. } = ev.event {
                    let delta = match key {
                        KeyCode::ArrowUp => Some(step),
                        KeyCode::ArrowDown => Some(-step),
                        _ => None,
                    };
                    if let Some(d) = delta {
                        let base = cur_key
                            .borrow()
                            .replace(',', "")
                            .parse::<f64>()
                            .unwrap_or(0.0);
                        let mut next = base + d;
                        if let Some(lo) = min {
                            next = next.max(lo);
                        }
                        if let Some(hi) = max {
                            next = next.min(hi);
                        }
                        let decimals = step_decimals(step);
                        let formatted = if decimals == 0 {
                            format_smolstr!("{:.0}", next)
                        } else {
                            format_smolstr!("{:.*}", decimals, next)
                        };
                        *cur_key.borrow_mut() = formatted.clone();
                        (ch_key.borrow_mut())(formatted);
                        return Propagation::Stop;
                    }
                }
                Propagation::Continue
            });
        (wrap, text_node)
    }
}

fn filter_numeric_text(raw: &str) -> SmolStr {
    let mut out = String::with_capacity(raw.len());
    let mut seen_dot = false;
    for (idx, ch) in raw.chars().enumerate() {
        if ch.is_ascii_digit() {
            out.push(ch);
        } else if ch == '.' && !seen_dot {
            seen_dot = true;
            out.push(ch);
        } else if ch == '-' && idx == 0 {
            out.push(ch);
        }
    }
    SmolStr::from(out)
}

fn step_decimals(step: f64) -> usize {
    let s = step.abs();
    if !s.is_finite() || s <= 0.0 {
        return 0;
    }
    let mut scaled = s;
    let mut d = 0usize;
    while d < 6 && (scaled - scaled.round()).abs() > 1e-6 {
        scaled *= 10.0;
        d += 1;
    }
    d
}
