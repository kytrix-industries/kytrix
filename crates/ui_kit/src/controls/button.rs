use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
};

use smol_str::SmolStr;
use ui_core::{
    animation::{Easing, PropertyKind, RepeatMode},
    app::Window,
    color::{Color, ColorSpace},
    math::{LogicalEdges, px},
    style::{Cursor, GradientKind, GradientStyle, LayoutStyle, VisualStyle},
    tree::{DirtyFlags, NodeId},
};

use crate::{
    kit::{
        context::{UiContext, bg_vis, border_vis, mono_ts, row_c},
        icon::IconName,
        interactive::{
            attach_button_motion, build_button_state_style, wire_click_handler, wire_roving_keys,
        },
        surface::ContentBox,
    },
    theme::{ControlSize, SurfaceRole, Theme},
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

fn resolve_visual(theme: &Theme, tone: ButtonTone, active: bool) -> (VisualStyle, Color) {
    let (p, r) = (&theme.palette, theme.radius.control);
    let b = |bg, bc| border_vis(bg, r, bc);
    match tone {
        ButtonTone::Primary => (
            b(p.accent, p.accent_cta_border)
                .with_gradient(GradientStyle {
                    kind: GradientKind::Vertical,
                    start: p.accent_top,
                    end: p.accent_bottom,
                })
                .with_shadow(p.control_shadow),
            p.on_accent,
        ),
        ButtonTone::Default => (theme.surface_visual(SurfaceRole::Control), p.text_primary),
        ButtonTone::Secondary => (b(p.control_subtle, p.content_border), p.text_primary),
        ButtonTone::Ghost if active => (b(p.accent_soft, p.accent_border), p.accent),
        ButtonTone::Ghost => (bg_vis(Color::TRANSPARENT, r), p.text_secondary),
        ButtonTone::Buy => (b(p.market_up_soft, p.market_up_border), p.market_up),
        ButtonTone::Sell => (b(p.market_down_soft, p.market_down_border), p.market_down),
        ButtonTone::Danger => (b(p.danger_soft, p.danger.with_opacity(0.42)), p.danger),
    }
}

fn rest_border_of(vis: &VisualStyle) -> Option<Color> {
    vis.rim.map(|r| r.bottom_hairline).or_else(|| {
        (vis.border.width.0 > 0.0 && !vis.border.color.is_transparent()).then_some(vis.border.color)
    })
}

fn mount_shell(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    layout: LayoutStyle,
    label: SmolStr,
    tone: ButtonTone,
    active: bool,
    disabled: bool,
    on_click: Option<Box<dyn FnMut()>>,
) -> (NodeId, Color) {
    let (mut vis, fg) = resolve_visual(&ctx.theme, tone, active);
    let (rest_bg, has_rim, rest_b) = (vis.background, vis.rim.is_some(), rest_border_of(&vis));
    if disabled {
        vis.shadow = None;
        vis = vis.with_opacity(0.50);
    }
    let node = ctx.mount_box(parent, layout, vis);
    ctx.configure_interactive(
        node,
        accesskit::Role::Button,
        label,
        None,
        disabled,
        Cursor::Pointer,
    );
    attach_button_motion(ctx, node, rest_bg, rest_b, has_rim, disabled);
    if let Some(cb) = on_click {
        wire_click_handler(ctx, node, disabled, cb);
    }
    (node, fg)
}

widget_struct! {
    #[derive(Default)]
    pub struct Button {
        tone: ButtonTone = ButtonTone::Default,
        size: ControlSize = ControlSize::Sm,
        leading_icon: Option<IconName> = None,
        trailing_icon: Option<IconName> = None,
        active: bool = false,
        disabled: bool = false,
        full_width: bool = false,
        tabular: bool = false,
    }
    new(label: impl Into<SmolStr> => label: SmolStr = label.into())
    setters {
        const tone: ButtonTone;
        const size: ControlSize;
        const_some leading_icon: IconName;
        const_some trailing_icon: IconName;
        const active: bool;
        const disabled: bool;
        const full_width: bool;
        const tabular: bool;
    }
}

impl Button {
    mount_opt!(box NodeId, FnMut());

    fn mount_boxed_with_label(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        on_click: Option<Box<dyn FnMut()>>,
    ) -> (NodeId, NodeId) {
        let d = ctx.theme.density;
        let font_sz = d.control_font_size(self.size);
        let mut layout = row_c(5.0)
            .height(d.control_height(self.size))
            .padding(LogicalEdges::xy(d.control_pad_x(self.size), px(0.0)))
            .justify_center();
        if self.full_width {
            layout = layout.width_percent(1.0);
        }
        let (node, fg) = mount_shell(
            ctx,
            parent,
            layout,
            self.label.clone(),
            self.tone,
            self.active,
            self.disabled,
            on_click,
        );
        let icon_sz = (font_sz.0 + 1.0).clamp(11.0, 15.0);
        if let Some(ic) = self.leading_icon {
            ctx.icon(node, ic, icon_sz, fg);
        }
        let w = if matches!(
            self.tone,
            ButtonTone::Primary | ButtonTone::Buy | ButtonTone::Sell
        ) {
            600
        } else {
            500
        };
        let lbl = ctx.text_plain(
            node,
            self.label.clone(),
            mono_ts(font_sz, w, fg, self.tabular),
        );
        if let Some(ic) = self.trailing_icon {
            ctx.icon(node, ic, icon_sz, fg);
        }
        (node, lbl)
    }

    fn mount_boxed(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        on_click: Option<Box<dyn FnMut()>>,
    ) -> NodeId {
        self.mount_boxed_with_label(ctx, parent, on_click).0
    }
}

widget_struct! {
    pub struct IconButton {
        tone: ButtonTone = ButtonTone::Ghost,
        size: ControlSize = ControlSize::Sm,
        active: bool = false,
        disabled: bool = false,
    }
    new(icon: IconName => icon: IconName = icon, a11y_label: impl Into<SmolStr> => label: SmolStr = a11y_label.into())
    setters {
        const tone: ButtonTone;
        const size: ControlSize;
        const active: bool;
        const disabled: bool;
    }
}

impl IconButton {
    pub fn mount_with(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        on_click: impl FnMut() + 'static,
    ) -> NodeId {
        let dim = ctx.theme.density.control_height(self.size);
        let (node, fg) = mount_shell(
            ctx,
            parent,
            row_c(0.0).size(dim, dim).justify_center(),
            self.label.clone(),
            self.tone,
            self.active,
            self.disabled,
            Some(Box::new(on_click)),
        );
        ctx.icon(node, self.icon, (dim.0 * 0.56).clamp(11.0, 16.0), fg);
        node
    }
}

widget_struct! {
    #[derive(Clone, Debug)]
    pub struct SegmentedOption {}
    new(id: impl Into<SmolStr> => id: SmolStr = id.into(), label: impl Into<SmolStr> => label: SmolStr = label.into())
    setters {}
}

fn apply_segment_button(
    window: &mut Window,
    theme: &Theme,
    btn: NodeId,
    label: NodeId,
    size: ControlSize,
    selected: bool,
) {
    if !window.tree.is_alive(btn) {
        return;
    }
    let tone = if selected {
        ButtonTone::Default
    } else {
        ButtonTone::Ghost
    };
    let (vis, fg) = resolve_visual(theme, tone, selected);
    let (rest_bg, has_rim, rest_b) = (vis.background, vis.rim.is_some(), rest_border_of(&vis));
    let _ = window.tree.set_visual_style(btn, Arc::new(vis));
    let st = build_button_state_style(theme, rest_bg, rest_b, has_rim);
    window.set_state_style(btn, st);
    let cur = window.timeline.node_motion(btn);
    window.timeline.start_color(
        Some(btn),
        PropertyKind::Fill,
        cur.fill.unwrap_or(rest_bg),
        rest_bg,
        ColorSpace::Oklab,
        theme.motion.hover_duration_s,
        Easing::EaseOut,
        RepeatMode::Once,
        0.0,
    );
    if let Some(mut c) = window.texts.get(label).cloned() {
        let font_sz = theme.density.control_font_size(size);
        c.style_override = Some(mono_ts(font_sz, 500, fg, true));
        c.version = c.version.wrapping_add(1);
        window.texts.set(label, c);
        window.tree.mark_dirty(label, DirtyFlags::PAINT);
    }
}

#[derive(Clone, Debug)]
pub struct SegmentedControlHandle {
    root: NodeId,
    buttons: Vec<NodeId>,
    labels: Vec<NodeId>,
    size: ControlSize,
    selected: Rc<Cell<usize>>,
}

impl SegmentedControlHandle {
    pub const fn root(&self) -> NodeId {
        self.root
    }
    pub fn buttons(&self) -> &[NodeId] {
        &self.buttons
    }
    pub fn selected(&self) -> usize {
        self.selected.get()
    }

    pub fn set_selected(&mut self, window: &mut Window, selected: usize, theme: &Theme) -> bool {
        if self.buttons.is_empty() || !window.tree.is_alive(self.root) {
            return false;
        }
        let next = selected.min(self.buttons.len() - 1);
        let prev = self.selected.get();
        if prev == next {
            return false;
        }
        self.selected.set(next);
        if prev < self.buttons.len() {
            apply_segment_button(
                window,
                theme,
                self.buttons[prev],
                self.labels[prev],
                self.size,
                false,
            );
        }
        apply_segment_button(
            window,
            theme,
            self.buttons[next],
            self.labels[next],
            self.size,
            true,
        );
        true
    }
}

widget_struct! {
    pub struct SegmentedControl { size: ControlSize = ControlSize::Xs }
    new(options: Vec<SegmentedOption> => options: Vec<SegmentedOption> = options, selected: usize => selected: usize = selected)
    setters { const size: ControlSize; }
}

impl SegmentedControl {
    mount_opt!(rc SegmentedControlHandle, FnMut(usize));

    fn mount_boxed(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        shared: Option<Rc<RefCell<dyn FnMut(usize)>>>,
    ) -> SegmentedControlHandle {
        let track = ContentBox::new()
            .layout(row_c(2.0).padding(LogicalEdges::all(px(2.0))))
            .mount(ctx, parent);
        ctx.set_a11y(
            track,
            accesskit::Role::RadioGroup,
            "segmented control",
            None,
        );
        let sel_idx = if self.options.is_empty() {
            0
        } else {
            self.selected.min(self.options.len() - 1)
        };
        let mut buttons = Vec::with_capacity(self.options.len());
        let mut labels = Vec::with_capacity(self.options.len());
        for (idx, opt) in self.options.iter().enumerate() {
            let is_sel = idx == sel_idx;
            let b = Button::new(opt.label.clone())
                .tone(if is_sel {
                    ButtonTone::Default
                } else {
                    ButtonTone::Ghost
                })
                .size(self.size)
                .active(is_sel)
                .tabular(true);
            let cb = shared.as_ref().map(|cb| {
                let cb = Rc::clone(cb);
                Box::new(move || (cb.borrow_mut())(idx)) as Box<dyn FnMut()>
            });
            let (btn, lbl) = b.mount_boxed_with_label(ctx, track, cb);
            buttons.push(btn);
            labels.push(lbl);
        }
        let selected = Rc::new(Cell::new(sel_idx));
        if let Some(cb) = shared {
            wire_roving_keys(ctx, track, self.options.len(), Rc::clone(&selected), cb);
        }
        SegmentedControlHandle {
            root: track,
            buttons,
            labels,
            size: self.size,
            selected,
        }
    }
}
