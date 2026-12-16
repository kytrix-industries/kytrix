use std::{
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
    },
};

use smol_str::SmolStr;

use crate::{
    animation::{AnimationHandle, Easing, PropertyKind, RepeatMode},
    app::{LocalLayer, Window},
    chart::ChartContent,
    color::Color,
    interaction::{OverlayLayer, PopupDismissHandler, PopupId, PopupKind, PopupPlacement},
    kit::icon::{Icon, IconName},
    math::{LogicalEdges, LogicalPx, px},
    resources::ImageContent,
    style::{Cursor, InheritValue, InheritedPatch, LayoutStyle, NodeStateStyle, VisualStyle},
    text::shaper::{TextContent, TextOverflow, TextSpan, TextStyle, TextWrap},
    theme::{OverlaySurfaceRole, SurfaceRole, TextRole, Theme},
    tooltip::TooltipContent,
    tree::{ChartNodeId, FocusPolicy, ImageNodeId, NodeId, NodeKind, TextNodeId},
};

static NEXT_KIND_ID: AtomicU32 = AtomicU32::new(1);
fn next_kind_id() -> u32 {
    NEXT_KIND_ID.fetch_add(1, Ordering::Relaxed)
}

pub(crate) fn ls() -> LayoutStyle {
    LayoutStyle::default()
}
pub(crate) fn row_bar(h: LogicalPx, pad_x: LogicalPx, gap: f32) -> LayoutStyle {
    ls().row()
        .width_percent(1.0)
        .height(h)
        .padding(LogicalEdges::xy(pad_x, px(0.0)))
        .align_center()
        .gap(px(gap), px(0.0))
}
pub(crate) fn fill_col() -> LayoutStyle {
    ls().column()
        .fill()
        .min_size(px(0.0), px(0.0))
        .overflow_hidden()
}
pub(crate) fn row_c(gap: f32) -> LayoutStyle {
    ls().row().align_center().gap(px(gap), px(0.0))
}
pub(crate) fn row_w(gap: f32) -> LayoutStyle {
    ls().row().width_percent(1.0).gap(px(gap), px(0.0))
}
pub(crate) fn col_w(gap: f32) -> LayoutStyle {
    ls().column().width_percent(1.0).gap(px(0.0), px(gap))
}
pub(crate) fn col_g(gap: f32) -> LayoutStyle {
    ls().column().gap(px(0.0), px(gap))
}
pub(crate) fn bg_vis(bg: Color, r: LogicalPx) -> VisualStyle {
    VisualStyle::default().with_background(bg).with_radius(r)
}
pub(crate) fn border_vis(bg: Color, r: LogicalPx, bc: Color) -> VisualStyle {
    bg_vis(bg, r).with_border(px(1.0), bc)
}

pub struct UiContext<'a> {
    pub window: &'a mut Window,
    pub theme: Arc<Theme>,
}

impl<'a> UiContext<'a> {
    pub fn new(window: &'a mut Window, theme: Arc<Theme>) -> Self {
        window.set_clear_color(theme.palette.canvas);
        window.set_reduce_motion(theme.config.reduce_motion);
        window.set_tooltip_style(theme.tooltip_style());
        Self { window, theme }
    }
    pub fn root(&self) -> NodeId {
        self.window.root()
    }
    pub fn portal_root(&self) -> NodeId {
        self.window.portal_root()
    }
    pub fn theme(&self) -> &Theme {
        &self.theme
    }
    pub fn alloc_text_id() -> TextNodeId {
        TextNodeId(next_kind_id())
    }

    fn create(
        &mut self,
        parent: NodeId,
        kind: NodeKind,
        layout: Rc<LayoutStyle>,
        visual: Arc<VisualStyle>,
    ) -> NodeId {
        self.window
            .create_node(parent, kind, layout, visual)
            .expect("mount requires live non-leaf parent")
    }

    pub fn mount_box(&mut self, parent: NodeId, layout: LayoutStyle, vis: VisualStyle) -> NodeId {
        self.create(parent, NodeKind::Box, Rc::new(layout), Arc::new(vis))
    }
    pub(crate) fn mount_box_rc(
        &mut self,
        parent: NodeId,
        layout: Rc<LayoutStyle>,
        visual: Arc<VisualStyle>,
    ) -> NodeId {
        self.create(parent, NodeKind::Box, layout, visual)
    }
    pub(crate) fn mount_box_plain(&mut self, parent: NodeId, layout: LayoutStyle) -> NodeId {
        self.create(
            parent,
            NodeKind::Box,
            Rc::new(layout),
            VisualStyle::default_arc(),
        )
    }
    pub(crate) fn box_bg(
        &mut self,
        parent: NodeId,
        layout: LayoutStyle,
        bg: Color,
        radius: LogicalPx,
    ) -> NodeId {
        self.mount_box(parent, layout, bg_vis(bg, radius))
    }
    pub(crate) fn box_bordered(
        &mut self,
        parent: NodeId,
        layout: LayoutStyle,
        bg: Color,
        radius: LogicalPx,
        border: Color,
    ) -> NodeId {
        self.mount_box(parent, layout, border_vis(bg, radius, border))
    }
    pub(crate) fn text_plain(
        &mut self,
        parent: NodeId,
        text: impl Into<SmolStr>,
        style: TextStyle,
    ) -> NodeId {
        self.mount_text_styled(parent, text, style, ls())
    }
    pub(crate) fn icon(&mut self, parent: NodeId, name: IconName, sz: f32, color: Color) -> NodeId {
        Icon::new(name)
            .size(px(sz))
            .color(color)
            .mount(self, parent)
    }
    pub(crate) fn text(
        &mut self,
        parent: NodeId,
        s: impl Into<SmolStr>,
        role: TextRole,
        color: Color,
    ) -> NodeId {
        self.mount_text(parent, s, role, color, LayoutStyle::default())
    }
    pub(crate) fn mount_ellipsis(
        &mut self,
        parent: NodeId,
        text: SmolStr,
        role: TextRole,
        color: Color,
    ) -> NodeId {
        let mut st = self.theme.text_style(role, color);
        (st.wrap, st.overflow, st.max_lines) = (TextWrap::NoWrap, TextOverflow::Ellipsis, Some(1));
        let n = self.mount_text_styled(
            parent,
            text,
            st,
            LayoutStyle::default()
                .flex_grow(1.0)
                .flex_shrink(1.0)
                .min_width(px(0.0)),
        );
        self.set_pointer_transparent(n);
        n
    }
    pub fn mount_surface(&mut self, parent: NodeId, role: SurfaceRole, lay: LayoutStyle) -> NodeId {
        let vis = self.theme.surface_visual_arc(role);
        self.create(parent, NodeKind::Box, Rc::new(lay), vis)
    }
    pub(crate) fn mount_overlay_surface(
        &mut self,
        parent: NodeId,
        role: OverlaySurfaceRole,
        lay: LayoutStyle,
    ) -> NodeId {
        let vis = self.theme.overlay_surface_visual_arc(role);
        self.create(parent, NodeKind::Box, Rc::new(lay), vis)
    }
    pub fn mount_in_portal(
        &mut self,
        layer: OverlayLayer,
        lay: LayoutStyle,
        vis: VisualStyle,
    ) -> NodeId {
        self.window.mount_in_portal(layer, lay, vis)
    }
    #[allow(clippy::too_many_arguments)]
    pub fn open_floating_overlay(
        &mut self,
        owner: Option<NodeId>,
        anchor_node: Option<NodeId>,
        kind: PopupKind,
        placement: Option<PopupPlacement>,
        trap_focus: bool,
        layout: LayoutStyle,
        visual: VisualStyle,
        on_dismiss: Option<PopupDismissHandler>,
    ) -> (PopupId, NodeId) {
        self.window.open_floating_overlay(
            owner,
            anchor_node,
            kind,
            placement,
            trap_focus,
            layout,
            visual,
            on_dismiss,
        )
    }
    pub fn open_modal_overlay(
        &mut self,
        dismissible: bool,
        scrim_color: Color,
        panel_layout: LayoutStyle,
        panel_visual: VisualStyle,
        on_dismiss: Option<PopupDismissHandler>,
    ) -> (PopupId, NodeId, NodeId) {
        self.window.open_modal_overlay(
            dismissible,
            scrim_color,
            panel_layout,
            panel_visual,
            on_dismiss,
        )
    }
    pub fn mount_text(
        &mut self,
        parent: NodeId,
        text: impl Into<SmolStr>,
        role: TextRole,
        color: Color,
        layout: LayoutStyle,
    ) -> NodeId {
        let style = self.theme.text_style(role, color);
        self.mount_text_styled(parent, text, style, layout)
    }
    pub fn mount_text_styled(
        &mut self,
        parent: NodeId,
        text: impl Into<SmolStr>,
        style: TextStyle,
        layout: LayoutStyle,
    ) -> NodeId {
        self.mount_rich_text(parent, text.into(), Vec::new(), style, layout)
    }
    pub(crate) fn mount_rich_text(
        &mut self,
        parent: NodeId,
        text: SmolStr,
        spans: Vec<TextSpan>,
        style: TextStyle,
        layout: LayoutStyle,
    ) -> NodeId {
        let node = self.create(
            parent,
            NodeKind::Text(Self::alloc_text_id()),
            Rc::new(layout),
            VisualStyle::default_arc(),
        );
        self.window.set_text_content(
            node,
            TextContent {
                text,
                spans,
                style_override: Some(style),
                version: 1,
            },
        );
        node
    }
    pub fn mount_chart(
        &mut self,
        parent: NodeId,
        content: ChartContent,
        lay: LayoutStyle,
    ) -> NodeId {
        let node = self.create(
            parent,
            NodeKind::Chart(ChartNodeId(next_kind_id())),
            Rc::new(lay),
            VisualStyle::default_arc(),
        );
        self.window.set_chart(node, content);
        node
    }
    pub fn mount_image(
        &mut self,
        parent: NodeId,
        content: ImageContent,
        layout: LayoutStyle,
        radius: LogicalPx,
    ) -> NodeId {
        let vis = if radius.0 > 0.0 {
            Arc::new(VisualStyle::default().with_radius(radius))
        } else {
            VisualStyle::default_arc()
        };
        let node = self.create(
            parent,
            NodeKind::Image(ImageNodeId(next_kind_id())),
            Rc::new(layout),
            vis,
        );
        self.window.set_image(node, content);
        node
    }
    pub fn mount_brand_loader(&mut self, parent: NodeId, layout: LayoutStyle) -> NodeId {
        self.create(
            parent,
            NodeKind::BrandLoader,
            Rc::new(layout),
            VisualStyle::default_arc(),
        )
    }

    fn patch_inh(&mut self, node: NodeId, patch: InheritedPatch) {
        let _ = self.window.merge_inherited_patch(node, patch);
    }
    pub fn set_a11y(
        &mut self,
        node: NodeId,
        role: accesskit::Role,
        label: impl Into<SmolStr>,
        value: Option<SmolStr>,
    ) {
        self.window.set_a11y(node, role, label, value);
    }
    pub fn set_a11y_toggled(&mut self, node: NodeId, toggled: Option<accesskit::Toggled>) {
        self.window.set_a11y_toggled(node, toggled);
    }
    pub fn set_a11y_expanded(&mut self, node: NodeId, expanded: Option<bool>) {
        self.window.set_a11y_expanded(node, expanded);
    }
    pub fn set_a11y_selected(&mut self, node: NodeId, selected: Option<bool>) {
        self.window.set_a11y_selected(node, selected);
    }
    pub fn set_a11y_multiselectable(&mut self, node: NodeId, multiselectable: bool) {
        self.window.set_a11y_multiselectable(node, multiselectable);
    }
    pub fn set_a11y_modal(&mut self, node: NodeId, modal: bool) {
        self.window.set_a11y_modal(node, modal);
    }
    pub fn set_a11y_numeric(&mut self, node: NodeId, numeric: Option<(f64, f64, f64)>) {
        self.window.set_a11y_numeric(node, numeric);
    }
    pub fn set_a11y_hidden(&mut self, node: NodeId, hidden: bool) {
        self.window.set_a11y_hidden(node, hidden);
    }
    pub fn set_focusable(&mut self, node: NodeId, policy: FocusPolicy) {
        self.window.set_focus_policy(node, policy);
    }
    pub(crate) fn set_pointer_transparent(&mut self, node: NodeId) {
        self.window.set_pointer_transparent(node, true);
    }
    pub fn set_local_layer(&mut self, node: NodeId, layer: LocalLayer) {
        self.window.set_local_layer(node, layer);
    }
    pub fn clear_children(&mut self, parent: NodeId) {
        self.window.clear_children(parent);
    }
    pub fn remove_node(&mut self, node: NodeId) {
        self.window.remove_node(node);
    }
    pub fn set_layout_style(&mut self, node: NodeId, layout: LayoutStyle) {
        let _ = self.window.set_layout_style(node, layout);
    }
    pub fn set_visual_style(&mut self, node: NodeId, visual: VisualStyle) {
        let _ = self.window.set_visual_style(node, visual);
    }
    pub fn set_text(&mut self, node: NodeId, text: impl Into<SmolStr>) {
        self.window.set_text(node, text);
    }
    pub fn enable_scroll(&mut self, node: NodeId, axes: crate::tree::ScrollAxes) {
        self.window.enable_scroll(node, axes);
    }
    pub fn set_cursor(&mut self, node: NodeId, cursor: Cursor) {
        self.patch_inh(
            node,
            InheritedPatch {
                cursor: InheritValue::Value(cursor),
                ..Default::default()
            },
        );
    }
    pub fn set_tooltip(&mut self, node: NodeId, text: impl Into<SmolStr>) {
        self.window.set_tooltip(node, Some(text.into()));
    }
    pub fn set_tooltip_content(&mut self, node: NodeId, content: TooltipContent) {
        self.window.set_tooltip_content(node, Some(content));
    }
    pub fn set_dynamic_tooltip(
        &mut self,
        node: NodeId,
        builder: impl Fn() -> Option<TooltipContent> + 'static,
    ) {
        self.window.set_dynamic_tooltip(node, builder);
    }
    pub fn set_enabled(&mut self, node: NodeId, enabled: bool) {
        self.patch_inh(
            node,
            InheritedPatch {
                enabled: InheritValue::Value(enabled),
                pointer_events: InheritValue::Value(enabled),
                ..Default::default()
            },
        );
    }
    pub(crate) fn configure_interactive(
        &mut self,
        node: NodeId,
        role: accesskit::Role,
        label: SmolStr,
        value: Option<SmolStr>,
        disabled: bool,
        cursor: Cursor,
    ) {
        self.set_a11y(node, role, label, value);
        self.set_focusable(
            node,
            if disabled {
                FocusPolicy::None
            } else {
                FocusPolicy::TabStop
            },
        );
        self.patch_inh(
            node,
            InheritedPatch {
                cursor: InheritValue::Value(if disabled { Cursor::NotAllowed } else { cursor }),
                enabled: InheritValue::Value(!disabled),
                pointer_events: InheritValue::Value(!disabled),
                ..Default::default()
            },
        );
    }
    pub(crate) fn set_state(&mut self, node: NodeId, st: NodeStateStyle) {
        let m = self.theme.motion;
        self.window.set_state_style(
            node,
            st.with_durations(m.hover_duration_s, m.press_duration_s),
        );
    }
    pub(crate) fn set_focus_ring_only(&mut self, node: NodeId) {
        let ring = self.theme.focus_ring();
        self.set_state(node, NodeStateStyle::default().with_focus_ring(ring));
    }
    pub fn trigger_tick_flash(&mut self, node: NodeId, positive: bool) -> AnimationHandle {
        let peak = self.theme.market_color(positive).with_opacity(0.28);
        self.animate_fill(node, peak, Color::TRANSPARENT, 0.42)
    }
    pub fn animate_fill(
        &mut self,
        node: NodeId,
        from: Color,
        to: Color,
        duration_s: f64,
    ) -> AnimationHandle {
        self.window.animate_color(
            Some(node),
            PropertyKind::Fill,
            from,
            to,
            duration_s,
            Easing::EaseOut,
            RepeatMode::Once,
            0.0,
        )
    }
}
