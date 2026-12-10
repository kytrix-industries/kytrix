use std::{cell::RefCell, rc::Rc};

use smol_str::{SmolStr, format_smolstr};
use ui_core::{
    app::EditorOp,
    color::Color,
    event::{KeyCode, PointerButton},
    interaction::{EventPhase, Propagation, RoutedEvent},
    math::{LogicalEdges, LogicalPx, px},
    style::{Cursor, LayoutStyle, VisualStyle},
    text::{TextAlign, TextEditor, TextInputFilter, TextWrap},
    tree::{FocusPolicy, NodeId},
};

use crate::{
    kit::{Icon, IconName, UiContext, attach_button_motion, attach_input_motion},
    theme::{ControlSize, SurfaceRole, TextRole},
};

fn build_input_box_visual(
    ctx: &UiContext<'_>,
    invalid: bool,
    focused: bool,
    disabled: bool,
) -> (VisualStyle, Color, Color) {
    let p = ctx.theme.palette;
    let rest_border = if invalid {
        p.danger
    } else if focused {
        p.accent
    } else {
        p.content_border
    };
    let mut visual = ctx
        .theme
        .surface_visual(SurfaceRole::Content)
        .with_border(px(1.0), rest_border);
    if focused {
        visual.focus_ring = Some(ctx.theme.focus_ring());
    }
    if disabled {
        visual = visual.with_opacity(0.45);
    }
    let rest_bg = visual.background;
    (visual, rest_bg, rest_border)
}

fn wire_container_focus_delegate(ctx: &mut UiContext<'_>, container: NodeId, text_node: NodeId) {
    let ops = ctx.window.editor_ops();
    for phase in [EventPhase::Target, EventPhase::Bubble] {
        let ops_clone = Rc::clone(&ops);
        ctx.window
            .interaction
            .on_event(container, phase, move |ev| {
                if ev.target != text_node
                    && matches!(
                        ev.event,
                        RoutedEvent::PointerDown {
                            button: PointerButton::Primary,
                            ..
                        }
                    )
                {
                    ops_clone
                        .borrow_mut()
                        .push(EditorOp::Focus { node: text_node });
                    return Propagation::Stop;
                }
                Propagation::Continue
            });
    }
}

fn mount_clear_button(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    text_node: NodeId,
    initial_visible: bool,
) -> NodeId {
    let mut layout = LayoutStyle::default()
        .row()
        .size(px(16.0), px(16.0))
        .flex_shrink(0.0)
        .align_center()
        .justify_center();
    if !initial_visible {
        layout = layout.display_none();
    }
    let btn = ctx.mount_box(
        parent,
        layout,
        VisualStyle::default()
            .with_background(Color::TRANSPARENT)
            .with_radius(px(8.0)),
    );
    ctx.set_a11y(
        btn,
        accesskit::Role::Button,
        SmolStr::new_static("Clear"),
        None,
    );
    ctx.set_focusable(btn, FocusPolicy::None);
    ctx.set_cursor(btn, Cursor::Pointer);
    attach_button_motion(ctx, btn, Color::TRANSPARENT, None, false, false);

    let icon = Icon::new(IconName::XCircle)
        .size(px(12.0))
        .color(ctx.theme.palette.text_muted)
        .mount(ctx, btn);
    ctx.window
        .tree
        .rare_mut(icon)
        .expect("live clear icon")
        .pointer_transparent = true;

    let ops = ctx.window.editor_ops();
    ctx.window
        .interaction
        .on_event(btn, EventPhase::Target, move |ev| match ev.event {
            RoutedEvent::PointerDown {
                button: PointerButton::Primary,
                ..
            } => Propagation::Stop,
            RoutedEvent::Click { .. } => {
                ops.borrow_mut().push(EditorOp::Clear {
                    node: text_node,
                    refocus: true,
                });
                Propagation::Stop
            }
            _ => Propagation::Continue,
        });
    btn
}

pub struct TextInput {
    pub value: SmolStr,
    pub placeholder: SmolStr,
    pub size: ControlSize,
    pub width: Option<LogicalPx>,
    pub leading_icon: Option<IconName>,
    pub suffix: Option<SmolStr>,
    pub max_length: Option<usize>,
    pub show_count: bool,
    pub disabled: bool,
    pub read_only: bool,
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
            max_length: None,
            show_count: false,
            disabled: false,
            read_only: false,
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

    pub const fn max_length(mut self, max: usize) -> Self {
        self.max_length = Some(max);
        self
    }

    pub const fn show_count(mut self, show: bool) -> Self {
        self.show_count = show;
        self
    }

    pub const fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub const fn read_only(mut self, read_only: bool) -> Self {
        self.read_only = read_only;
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

    pub fn mount(&self, ctx: &mut UiContext<'_>, parent: NodeId) -> (NodeId, NodeId) {
        let h = ctx.theme.density.control_height(self.size);
        let (visual, rest_bg, rest_border) =
            build_input_box_visual(ctx, self.invalid, self.focused, self.disabled);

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
                .row()
                .flex_grow(1.0)
                .height_percent(1.0)
                .min_width(px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let mut editor = TextEditor::with_text(self.value.as_str(), false);
        editor.set_caret_color(ctx.theme.palette.accent);
        editor.set_selection_color(ctx.theme.palette.accent.with_opacity(0.28));
        editor.set_max_chars(self.max_length);
        editor.set_read_only(self.read_only);
        if self.password {
            editor.set_mask_char(Some('•'));
        }
        if !self.placeholder.is_empty() {
            editor.set_placeholder(self.placeholder.clone(), ctx.theme.palette.text_muted);
        }
        let (display, _) = editor.display_text_and_spans();

        let mut ts = ctx
            .theme
            .text_style(TextRole::Body, ctx.theme.palette.text_primary);
        ts.wrap = TextWrap::NoWrap;
        let text_node = ctx.mount_text_styled(
            slot,
            SmolStr::from(display),
            ts,
            LayoutStyle::default()
                .fill()
                .min_width(px(0.0))
                .overflow_hidden(),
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
        ctx.set_cursor(
            text_node,
            if self.disabled {
                Cursor::NotAllowed
            } else {
                Cursor::Text
            },
        );

        if self.clearable && !self.disabled && !self.read_only {
            let btn = mount_clear_button(ctx, container, text_node, !self.value.is_empty());
            editor.set_clear_button_node(Some(btn));
        }

        if self.show_count
            && let Some(max) = self.max_length
        {
            let counter = ctx.mount_text(
                container,
                format_smolstr!("{}/{max}", editor.char_count()),
                TextRole::Micro,
                ctx.theme.palette.text_muted,
                LayoutStyle::default().flex_shrink(0.0),
            );
            editor.set_counter_text_node(Some(counter));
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

        ctx.window.editors.insert(text_node, editor);
        if !self.disabled {
            wire_container_focus_delegate(ctx, container, text_node);
        }

        (container, text_node)
    }

    pub fn mount_with(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        on_change: impl FnMut(SmolStr) + 'static,
        on_submit: impl FnMut(SmolStr) + 'static,
    ) -> (NodeId, NodeId) {
        self.mount_with_boxed(ctx, parent, Box::new(on_change), Box::new(on_submit))
    }

    fn mount_with_boxed(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        mut on_change: Box<dyn FnMut(SmolStr)>,
        mut on_submit: Box<dyn FnMut(SmolStr)>,
    ) -> (NodeId, NodeId) {
        let (container, text_node) = self.mount(ctx, parent);
        if self.disabled {
            return (container, text_node);
        }
        let current = Rc::new(RefCell::new(self.value.clone()));
        let cur_for_ed = Rc::clone(&current);
        ctx.window
            .interaction
            .on_editor_change(text_node, move |next| {
                let val = SmolStr::from(next);
                *cur_for_ed.borrow_mut() = val.clone();
                on_change(val);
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

pub struct TextArea {
    pub value: SmolStr,
    pub placeholder: SmolStr,
    pub rows: usize,
    pub max_lines: Option<usize>,
    pub max_length: Option<usize>,
    pub show_count: bool,
    pub width: Option<LogicalPx>,
    pub disabled: bool,
    pub read_only: bool,
    pub invalid: bool,
    pub focused: bool,
    pub clearable: bool,
    pub a11y_label: SmolStr,
}

impl TextArea {
    pub fn new(value: impl Into<SmolStr>) -> Self {
        Self {
            value: value.into(),
            placeholder: SmolStr::new_static(""),
            rows: 4,
            max_lines: None,
            max_length: None,
            show_count: false,
            width: None,
            disabled: false,
            read_only: false,
            invalid: false,
            focused: false,
            clearable: false,
            a11y_label: SmolStr::new_static("text area"),
        }
    }

    pub fn placeholder(mut self, text: impl Into<SmolStr>) -> Self {
        self.placeholder = text.into();
        self
    }

    pub const fn rows(mut self, rows: usize) -> Self {
        self.rows = rows;
        self
    }

    pub const fn max_lines(mut self, max_lines: usize) -> Self {
        self.max_lines = Some(max_lines);
        self
    }

    pub const fn max_length(mut self, max: usize) -> Self {
        self.max_length = Some(max);
        self
    }

    pub const fn show_count(mut self, show: bool) -> Self {
        self.show_count = show;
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

    pub const fn read_only(mut self, read_only: bool) -> Self {
        self.read_only = read_only;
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

    pub const fn clearable(mut self, clearable: bool) -> Self {
        self.clearable = clearable;
        self
    }

    pub fn a11y_label(mut self, label: impl Into<SmolStr>) -> Self {
        self.a11y_label = label.into();
        self
    }

    pub fn mount(&self, ctx: &mut UiContext<'_>, parent: NodeId) -> (NodeId, NodeId) {
        let (visual, rest_bg, rest_border) =
            build_input_box_visual(ctx, self.invalid, self.focused, self.disabled);
        let body_spec = ctx.theme.typography.spec(TextRole::Body);
        let line_h = body_spec.size.value() * body_spec.line_height;
        let show_clear = self.clearable && !self.disabled && !self.read_only;
        let show_counter = self.show_count && self.max_length.is_some();
        let has_footer = show_clear || show_counter;
        let total_h =
            (self.rows.max(1) as f32) * line_h + 12.0 + if has_footer { 20.0 } else { 0.0 };

        let mut layout = LayoutStyle::default()
            .column()
            .height(px(total_h.round()))
            .padding(LogicalEdges::xy(px(8.0), px(6.0)))
            .gap(px(0.0), px(4.0))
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

        let mut editor = TextEditor::with_text(self.value.as_str(), true);
        editor.set_caret_color(ctx.theme.palette.accent);
        editor.set_selection_color(ctx.theme.palette.accent.with_opacity(0.28));
        editor.set_max_chars(self.max_length);
        editor.set_max_lines(self.max_lines);
        editor.set_read_only(self.read_only);
        if !self.placeholder.is_empty() {
            editor.set_placeholder(self.placeholder.clone(), ctx.theme.palette.text_muted);
        }
        let (display, _) = editor.display_text_and_spans();

        let mut ts = ctx
            .theme
            .text_style(TextRole::Body, ctx.theme.palette.text_primary);
        ts.wrap = TextWrap::Word;
        let text_node = ctx.mount_text_styled(
            container,
            SmolStr::from(display),
            ts,
            LayoutStyle::default()
                .width_percent(1.0)
                .flex_grow(1.0)
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
        );
        ctx.set_a11y(
            text_node,
            accesskit::Role::MultilineTextInput,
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
        ctx.set_cursor(
            text_node,
            if self.disabled {
                Cursor::NotAllowed
            } else {
                Cursor::Text
            },
        );

        if has_footer {
            let footer = ctx.mount_box(
                container,
                LayoutStyle::default()
                    .row()
                    .width_percent(1.0)
                    .height(px(16.0))
                    .flex_shrink(0.0)
                    .align_center()
                    .justify_end()
                    .gap(px(6.0), px(0.0)),
                VisualStyle::default(),
            );
            if let Some(max) = self.max_length
                && self.show_count
            {
                let counter = ctx.mount_text(
                    footer,
                    format_smolstr!("{}/{max}", editor.char_count()),
                    TextRole::Micro,
                    ctx.theme.palette.text_muted,
                    LayoutStyle::default().flex_shrink(0.0),
                );
                editor.set_counter_text_node(Some(counter));
            }
            if show_clear {
                let btn = mount_clear_button(ctx, footer, text_node, !self.value.is_empty());
                editor.set_clear_button_node(Some(btn));
            }
        }

        ctx.window.editors.insert(text_node, editor);
        if !self.disabled {
            wire_container_focus_delegate(ctx, container, text_node);
        }

        (container, text_node)
    }

    pub fn mount_with(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        on_change: impl FnMut(SmolStr) + 'static,
    ) -> (NodeId, NodeId) {
        self.mount_with_boxed(ctx, parent, Box::new(on_change))
    }

    fn mount_with_boxed(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        mut on_change: Box<dyn FnMut(SmolStr)>,
    ) -> (NodeId, NodeId) {
        let (container, text_node) = self.mount(ctx, parent);
        if !self.disabled {
            ctx.window
                .interaction
                .on_editor_change(text_node, move |next| {
                    on_change(SmolStr::from(next));
                });
        }
        (container, text_node)
    }
}

pub struct NumericInput {
    pub label: Option<SmolStr>,
    pub value: SmolStr,
    pub placeholder: SmolStr,
    pub unit: Option<SmolStr>,
    pub size: ControlSize,
    pub width: Option<LogicalPx>,
    pub step: f64,
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub allow_decimal: bool,
    pub allow_negative: bool,
    pub max_length: Option<usize>,
    pub clearable: bool,
    pub read_only: bool,
    pub disabled: bool,
    pub invalid: bool,
    pub focused: bool,
}

impl NumericInput {
    pub fn new(value: impl Into<SmolStr>) -> Self {
        Self {
            label: None,
            value: value.into(),
            placeholder: SmolStr::new_static(""),
            unit: None,
            size: ControlSize::Sm,
            width: None,
            step: 1.0,
            min: None,
            max: None,
            allow_decimal: true,
            allow_negative: true,
            max_length: None,
            clearable: false,
            read_only: false,
            disabled: false,
            invalid: false,
            focused: false,
        }
    }

    pub fn label(mut self, label: impl Into<SmolStr>) -> Self {
        self.label = Some(label.into());
        self
    }

    pub fn placeholder(mut self, text: impl Into<SmolStr>) -> Self {
        self.placeholder = text.into();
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

    pub const fn allow_decimal(mut self, allow: bool) -> Self {
        self.allow_decimal = allow;
        self
    }

    pub const fn allow_negative(mut self, allow: bool) -> Self {
        self.allow_negative = allow;
        self
    }

    pub const fn max_length(mut self, max: usize) -> Self {
        self.max_length = Some(max);
        self
    }

    pub const fn clearable(mut self, clearable: bool) -> Self {
        self.clearable = clearable;
        self
    }

    pub const fn read_only(mut self, read_only: bool) -> Self {
        self.read_only = read_only;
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
        let (visual, rest_bg, rest_border) =
            build_input_box_visual(ctx, self.invalid, self.focused, self.disabled);

        let field = ctx.mount_box(
            wrap,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .height(h)
                .padding(LogicalEdges::xy(px(8.0), px(0.0)))
                .align_center()
                .gap(px(6.0), px(0.0))
                .overflow_hidden(),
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

        let slot = ctx.mount_box(
            field,
            LayoutStyle::default()
                .row()
                .flex_grow(1.0)
                .height_percent(1.0)
                .min_width(px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let mut ts = ctx
            .theme
            .text_style(TextRole::Numeric, ctx.theme.palette.text_primary);
        ts.align = TextAlign::End;
        ts.wrap = TextWrap::NoWrap;
        let text_node = ctx.mount_text_styled(
            slot,
            self.value.clone(),
            ts,
            LayoutStyle::default()
                .fill()
                .min_width(px(0.0))
                .overflow_hidden(),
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
        ctx.set_cursor(
            text_node,
            if self.disabled {
                Cursor::NotAllowed
            } else {
                Cursor::Text
            },
        );

        let mut editor = TextEditor::with_text(self.value.as_str(), false);
        editor.set_caret_color(ctx.theme.palette.accent);
        editor.set_selection_color(ctx.theme.palette.accent.with_opacity(0.28));
        editor.set_input_filter(Some(TextInputFilter::Numeric {
            allow_decimal: self.allow_decimal,
            allow_negative: self.allow_negative,
        }));
        editor.set_max_chars(self.max_length);
        editor.set_read_only(self.read_only);
        if !self.placeholder.is_empty() {
            editor.set_placeholder(self.placeholder.clone(), ctx.theme.palette.text_muted);
        }

        if self.clearable && !self.disabled && !self.read_only {
            let btn = mount_clear_button(ctx, field, text_node, !self.value.is_empty());
            editor.set_clear_button_node(Some(btn));
        }

        if let Some(u) = &self.unit {
            ctx.mount_text(
                field,
                u.clone(),
                TextRole::Micro,
                ctx.theme.palette.text_muted,
                LayoutStyle::default().flex_shrink(0.0),
            );
        }

        ctx.window.editors.insert(text_node, editor);

        if !self.disabled {
            wire_container_focus_delegate(ctx, field, text_node);
            if !self.read_only {
                let current = Rc::new(RefCell::new(self.value.clone()));
                let cur_ed = Rc::clone(&current);
                ctx.window
                    .interaction
                    .on_editor_change(text_node, move |next| {
                        *cur_ed.borrow_mut() = SmolStr::from(next);
                    });

                let step = self.step;
                let min = self.min;
                let max = self.max;
                let ops = ctx.window.editor_ops();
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
                                let base = current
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
                                ops.borrow_mut().push(EditorOp::SetText {
                                    node: text_node,
                                    text: formatted,
                                    emit_change: true,
                                });
                                return Propagation::Stop;
                            }
                        }
                        Propagation::Continue
                    });
            }
        }

        (wrap, text_node)
    }

    pub fn mount_with(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        on_change: impl FnMut(SmolStr) + 'static,
    ) -> (NodeId, NodeId) {
        self.mount_with_boxed(ctx, parent, Box::new(on_change))
    }

    fn mount_with_boxed(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        mut on_change: Box<dyn FnMut(SmolStr)>,
    ) -> (NodeId, NodeId) {
        let (wrap, text_node) = self.mount(ctx, parent);
        if !self.disabled {
            ctx.window
                .interaction
                .on_editor_change(text_node, move |next| {
                    on_change(SmolStr::from(next));
                });
        }
        (wrap, text_node)
    }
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
