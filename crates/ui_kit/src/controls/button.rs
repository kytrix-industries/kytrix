use std::{cell::RefCell, rc::Rc};

use smol_str::SmolStr;
use ui_core::{
    color::Color,
    event::KeyCode,
    interaction::{EventPhase, Propagation, RoutedEvent},
    math::{LogicalEdges, px},
    style::{Cursor, GradientKind, GradientStyle, LayoutStyle, VisualStyle},
    text::TextStyle,
    tree::{FocusPolicy, NodeId},
};

use crate::{
    controls::Spinner,
    kit::{ContentBox, Icon, IconName, UiContext, attach_button_motion, wire_click_handler},
    theme::{ControlSize, SurfaceRole},
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ButtonTone {
    Primary,
    #[default]
    Default,
    Secondary,
    Ghost,
    Buy,
    Sell,
    Danger,
}

pub struct Button {
    pub label: SmolStr,
    pub tone: ButtonTone,
    pub size: ControlSize,
    pub leading_icon: Option<IconName>,
    pub trailing_icon: Option<IconName>,
    pub active: bool,
    pub disabled: bool,
    pub loading: bool,
    pub full_width: bool,
    pub focused_ring: bool,
    pub tabular: bool,
}

impl Button {
    pub fn new(label: impl Into<SmolStr>) -> Self {
        Self {
            label: label.into(),
            tone: ButtonTone::Default,
            size: ControlSize::Sm,
            leading_icon: None,
            trailing_icon: None,
            active: false,
            disabled: false,
            loading: false,
            full_width: false,
            focused_ring: false,
            tabular: false,
        }
    }

    pub const fn tone(mut self, tone: ButtonTone) -> Self {
        self.tone = tone;
        self
    }

    pub const fn size(mut self, size: ControlSize) -> Self {
        self.size = size;
        self
    }

    pub const fn leading_icon(mut self, icon: IconName) -> Self {
        self.leading_icon = Some(icon);
        self
    }

    pub const fn trailing_icon(mut self, icon: IconName) -> Self {
        self.trailing_icon = Some(icon);
        self
    }

    pub const fn active(mut self, active: bool) -> Self {
        self.active = active;
        self
    }

    pub const fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub const fn loading(mut self, loading: bool) -> Self {
        self.loading = loading;
        self
    }

    pub const fn full_width(mut self, full: bool) -> Self {
        self.full_width = full;
        self
    }

    pub const fn focused_ring(mut self, focused: bool) -> Self {
        self.focused_ring = focused;
        self
    }

    pub const fn tabular(mut self, tabular: bool) -> Self {
        self.tabular = tabular;
        self
    }

    pub fn mount(&self, ctx: &mut UiContext<'_>, parent: NodeId) -> NodeId {
        self.mount_boxed(ctx, parent, None)
    }

    pub fn mount_with(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        on_click: impl FnMut() + 'static,
    ) -> NodeId {
        self.mount_boxed(ctx, parent, Some(Box::new(on_click)))
    }

    fn mount_boxed(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        on_click: Option<Box<dyn FnMut()>>,
    ) -> NodeId {
        let h = ctx.theme.density.control_height(self.size);
        let pad_x = ctx.theme.density.control_pad_x(self.size);
        let font_sz = ctx.theme.density.control_font_size(self.size);
        let effective_disabled = self.disabled || self.loading;
        let (mut visual, fg) = self.resolve_visual(ctx);
        let rest_bg = visual.background;
        let has_rim = visual.rim.is_some();
        let rest_border = if let Some(rim) = visual.rim {
            Some(rim.bottom_hairline)
        } else if visual.border.width.value() > 0.0 && !visual.border.color.is_transparent() {
            Some(visual.border.color)
        } else {
            None
        };
        if self.disabled {
            visual.shadow = None;
            visual = visual.with_opacity(0.50);
        } else if self.loading {
            visual = visual.with_opacity(0.78);
        }
        if self.focused_ring {
            visual.focus_ring = Some(ctx.theme.focus_ring());
        }

        let mut layout = LayoutStyle::default()
            .row()
            .height(h)
            .padding(LogicalEdges::xy(pad_x, px(0.0)))
            .align_center()
            .justify_center()
            .gap(px(5.0), px(0.0));
        if self.full_width {
            layout = layout.width_percent(1.0);
        }

        let node = ctx.mount_box(parent, layout, visual);
        ctx.set_a11y(node, accesskit::Role::Button, self.label.clone(), None);
        ctx.set_focusable(
            node,
            if effective_disabled {
                FocusPolicy::None
            } else {
                FocusPolicy::TabStop
            },
        );
        ctx.set_cursor(
            node,
            if self.disabled {
                Cursor::NotAllowed
            } else if self.loading {
                Cursor::Default
            } else {
                Cursor::Pointer
            },
        );
        ctx.set_enabled(node, !effective_disabled);
        attach_button_motion(ctx, node, rest_bg, rest_border, has_rim, effective_disabled);
        if let Some(cb) = on_click {
            wire_click_handler(ctx, node, effective_disabled, cb);
        }

        let icon_sz = px((font_sz.value() + 1.0).clamp(11.0, 15.0));
        if self.loading {
            Spinner::new(icon_sz).color(fg).mount(ctx, node);
        } else if let Some(icon) = self.leading_icon {
            Icon::new(icon).size(icon_sz).color(fg).mount(ctx, node);
        }
        let mut ts = TextStyle::default()
            .with_size(font_sz)
            .with_weight(
                if matches!(
                    self.tone,
                    ButtonTone::Primary | ButtonTone::Buy | ButtonTone::Sell
                ) {
                    600
                } else {
                    500
                },
            )
            .with_color(fg);
        ts.tabular_nums = self.tabular;
        if self.tabular {
            ts.font_family = SmolStr::new_static("monospace");
        }
        ctx.mount_text_styled(node, self.label.clone(), ts, LayoutStyle::default());
        if !self.loading
            && let Some(icon) = self.trailing_icon
        {
            Icon::new(icon).size(icon_sz).color(fg).mount(ctx, node);
        }
        node
    }

    fn resolve_visual(&self, ctx: &UiContext<'_>) -> (VisualStyle, Color) {
        let p = &ctx.theme.palette;
        let r = ctx.theme.radius.control;
        match self.tone {
            ButtonTone::Primary => (
                VisualStyle::default()
                    .with_background(p.accent)
                    .with_gradient(GradientStyle {
                        kind: GradientKind::Vertical,
                        start: p.accent_top,
                        end: p.accent_bottom,
                    })
                    .with_radius(r)
                    .with_border(px(1.0), p.accent_cta_border)
                    .with_shadow(p.control_shadow),
                p.on_accent,
            ),
            ButtonTone::Default => {
                let vis = ctx.theme.surface_visual(SurfaceRole::Control);
                (vis, p.text_primary)
            }
            ButtonTone::Secondary => (
                VisualStyle::default()
                    .with_background(p.control_subtle)
                    .with_radius(r)
                    .with_border(px(1.0), p.content_border),
                p.text_primary,
            ),
            ButtonTone::Ghost => {
                if self.active {
                    (
                        VisualStyle::default()
                            .with_background(p.accent_soft)
                            .with_radius(r)
                            .with_border(px(1.0), p.accent_border),
                        p.accent,
                    )
                } else {
                    (VisualStyle::default().with_radius(r), p.text_secondary)
                }
            }
            ButtonTone::Buy => (
                VisualStyle::default()
                    .with_background(p.market_up_soft)
                    .with_radius(r)
                    .with_border(px(1.0), p.market_up_border),
                p.market_up,
            ),
            ButtonTone::Sell => (
                VisualStyle::default()
                    .with_background(p.market_down_soft)
                    .with_radius(r)
                    .with_border(px(1.0), p.market_down_border),
                p.market_down,
            ),
            ButtonTone::Danger => (
                VisualStyle::default()
                    .with_background(p.danger_soft)
                    .with_radius(r)
                    .with_border(px(1.0), p.danger.with_opacity(0.42)),
                p.danger,
            ),
        }
    }
}

pub struct IconButton {
    pub icon: IconName,
    pub label: SmolStr,
    pub tone: ButtonTone,
    pub size: ControlSize,
    pub active: bool,
    pub disabled: bool,
}

impl IconButton {
    pub fn new(icon: IconName, a11y_label: impl Into<SmolStr>) -> Self {
        Self {
            icon,
            label: a11y_label.into(),
            tone: ButtonTone::Ghost,
            size: ControlSize::Sm,
            active: false,
            disabled: false,
        }
    }

    pub const fn tone(mut self, tone: ButtonTone) -> Self {
        self.tone = tone;
        self
    }

    pub const fn size(mut self, size: ControlSize) -> Self {
        self.size = size;
        self
    }

    pub const fn active(mut self, active: bool) -> Self {
        self.active = active;
        self
    }

    pub const fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub fn mount_with(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        on_click: impl FnMut() + 'static,
    ) -> NodeId {
        self.mount_with_boxed(ctx, parent, Box::new(on_click))
    }

    fn mount_with_boxed(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        on_click: Box<dyn FnMut()>,
    ) -> NodeId {
        let dim = ctx.theme.density.control_height(self.size);
        let dummy = Button {
            label: self.label.clone(),
            tone: self.tone,
            size: self.size,
            leading_icon: None,
            trailing_icon: None,
            active: self.active,
            disabled: self.disabled,
            loading: false,
            full_width: false,
            focused_ring: false,
            tabular: false,
        };
        let (mut visual, fg) = dummy.resolve_visual(ctx);
        let rest_bg = visual.background;
        let has_rim = visual.rim.is_some();
        let rest_border = if let Some(rim) = visual.rim {
            Some(rim.bottom_hairline)
        } else if visual.border.width.value() > 0.0 && !visual.border.color.is_transparent() {
            Some(visual.border.color)
        } else {
            None
        };
        if self.disabled {
            visual.shadow = None;
            visual = visual.with_opacity(0.50);
        }
        let node = ctx.mount_box(
            parent,
            LayoutStyle::default()
                .row()
                .size(dim, dim)
                .align_center()
                .justify_center(),
            visual,
        );
        ctx.set_a11y(node, accesskit::Role::Button, self.label.clone(), None);
        ctx.set_focusable(
            node,
            if self.disabled {
                FocusPolicy::None
            } else {
                FocusPolicy::TabStop
            },
        );
        ctx.set_cursor(
            node,
            if self.disabled {
                Cursor::NotAllowed
            } else {
                Cursor::Pointer
            },
        );
        ctx.set_enabled(node, !self.disabled);
        attach_button_motion(ctx, node, rest_bg, rest_border, has_rim, self.disabled);
        wire_click_handler(ctx, node, self.disabled, on_click);
        let icon_sz = px((dim.value() * 0.56).clamp(11.0, 16.0));
        Icon::new(self.icon)
            .size(icon_sz)
            .color(fg)
            .mount(ctx, node);
        node
    }
}

#[derive(Clone, Debug)]
pub struct SegmentedOption {
    pub id: SmolStr,
    pub label: SmolStr,
}

impl SegmentedOption {
    pub fn new(id: impl Into<SmolStr>, label: impl Into<SmolStr>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
        }
    }
}

pub struct SegmentedControl {
    pub options: Vec<SegmentedOption>,
    pub selected: usize,
    pub size: ControlSize,
}

impl SegmentedControl {
    pub fn new(options: Vec<SegmentedOption>, selected: usize) -> Self {
        Self {
            options,
            selected,
            size: ControlSize::Xs,
        }
    }

    pub const fn size(mut self, size: ControlSize) -> Self {
        self.size = size;
        self
    }

    pub fn mount(&self, ctx: &mut UiContext<'_>, parent: NodeId) -> (NodeId, Vec<NodeId>) {
        self.mount_boxed(ctx, parent, None)
    }

    pub fn mount_with(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        on_select: impl FnMut(usize) + 'static,
    ) -> (NodeId, Vec<NodeId>) {
        self.mount_boxed(ctx, parent, Some(Box::new(on_select)))
    }

    fn mount_boxed(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        on_select: Option<Box<dyn FnMut(usize)>>,
    ) -> (NodeId, Vec<NodeId>) {
        let track = ContentBox::new()
            .layout(
                LayoutStyle::default()
                    .row()
                    .padding(LogicalEdges::all(px(2.0)))
                    .gap(px(2.0), px(0.0))
                    .align_center(),
            )
            .mount(ctx, parent);
        ctx.set_a11y(
            track,
            accesskit::Role::RadioGroup,
            SmolStr::new_static("segmented control"),
            None,
        );
        let count = self.options.len();
        let current = self.selected;
        let shared = on_select.map(|cb| Rc::new(RefCell::new(cb)));
        let mut nodes = Vec::with_capacity(count);
        for (idx, opt) in self.options.iter().enumerate() {
            let is_sel = idx == self.selected;
            let btn_builder = Button::new(opt.label.clone())
                .tone(if is_sel {
                    ButtonTone::Default
                } else {
                    ButtonTone::Ghost
                })
                .size(self.size)
                .active(is_sel)
                .tabular(true);
            let btn = if let Some(shared_cb) = &shared {
                let cb = Rc::clone(shared_cb);
                btn_builder.mount_with(ctx, track, move || {
                    (cb.borrow_mut())(idx);
                })
            } else {
                btn_builder.mount(ctx, track)
            };
            nodes.push(btn);
        }
        if count > 1
            && let Some(shared_cb) = shared
        {
            let cb = Rc::clone(&shared_cb);
            ctx.window
                .interaction
                .on_event(track, EventPhase::Bubble, move |ev, _| {
                    if let RoutedEvent::KeyDown {
                        key, repeat: false, ..
                    } = ev.event
                    {
                        let next = match key {
                            KeyCode::ArrowRight => Some((current + 1) % count),
                            KeyCode::ArrowLeft => Some((current + count - 1) % count),
                            KeyCode::Home => Some(0),
                            KeyCode::End => Some(count - 1),
                            _ => None,
                        };
                        if let Some(n) = next {
                            (cb.borrow_mut())(n);
                            return Propagation::Stop;
                        }
                    }
                    Propagation::Continue
                });
        }
        (track, nodes)
    }
}
