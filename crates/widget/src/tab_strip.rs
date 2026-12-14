use std::{cell::RefCell, rc::Rc};

use ahash::AHashMap;
use smol_str::SmolStr;
use ui::{
    animation::PropertyKind,
    app::Window,
    chart::{ChartContent, ChartLayer, DiscInstance},
    color::Color,
    controls::button::{
        IconButton, IconButtonNodes, IconButtonStyle, IconTintColors, icon_tint_state_style,
    },
    event::{KeyCode, PointerButton},
    interaction::{EventPhase, Propagation, RoutedEvent},
    kit::{
        context::UiContext,
        icon::{Icon, IconName},
        interactive::wire_click_handler,
    },
    math::{LogicalEdges, LogicalPoint, LogicalRect, px},
    style::{Cursor, LayoutStyle, VisualStyle},
    text::shaper::{TextContent, TextOverflow, TextWrap},
    theme::{ControlSize, TextRole, Theme},
    tree::{FocusPolicy, NodeId, ScrollAxes},
};

use crate::{
    contract::{DetachDragRequest, DetachDragSink, DetachPreview},
    identity::{PaneId, TabId},
    pane::drag::DRAG_THRESHOLD_PX,
};

const TAB_HEIGHT_PX: f32 = 22.0;
const TAB_MAX_WIDTH_PX: f32 = 180.0;
const TAB_LEADING_ICON_PX: f32 = 12.0;
const TAB_INLINE_ACTION_ICON_PX: f32 = 11.0;
const TAB_CLOSE_ICON_PX: f32 = 10.0;
const REORDER_INDICATOR_WIDTH_PX: f32 = 2.0;
const REORDER_INDICATOR_HEIGHT_PX: f32 = 18.0;
const REORDER_INDICATOR_Z_INDEX: i32 = 10;
const DETACH_BAND_MARGIN_PX: f32 = 18.0;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TabInlineAction {
    pub icon: IconName,
    pub tooltip: SmolStr,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PaneTabItem {
    pub id: TabId,
    pub label: SmolStr,
    pub leading_icon: Option<IconName>,
    pub accented: bool,
    pub show_dot: bool,
    pub active: bool,
    pub closable: bool,
    pub inline_action: Option<TabInlineAction>,
}

impl PaneTabItem {
    fn to_detach_preview(&self) -> DetachPreview {
        DetachPreview {
            label: self.label.clone(),
            leading_icon: self.leading_icon,
            accented: self.accented,
            show_dot: self.show_dot,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PaneTabStripConfig {
    pub show_add_button: bool,
    pub add_button_disabled: bool,
    pub add_button_tooltip: SmolStr,
    pub allow_reorder: bool,
    pub allow_detach: bool,
    pub allow_single_detach: bool,
}

impl Default for PaneTabStripConfig {
    fn default() -> Self {
        Self {
            show_add_button: true,
            add_button_disabled: false,
            add_button_tooltip: SmolStr::new_static(""),
            allow_reorder: true,
            allow_detach: true,
            allow_single_detach: true,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum TabStripEvent {
    Click(TabId),
    Close(TabId),
    InlineAction(TabId),
    AddClicked,
    ContextMenu {
        tab_id: TabId,
        anchor_rect: LogicalRect,
        pointer_pos: LogicalPoint,
    },
    Reorder {
        tab_id: TabId,
        from_index: usize,
        to_index: usize,
    },
}

struct InlineActionDom {
    button: NodeId,
    icon: NodeId,
    visible: bool,
    icon_name: IconName,
    tooltip: SmolStr,
}

struct TabSlotDom {
    id: TabId,
    pill: NodeId,
    row: NodeId,
    dot: Option<NodeId>,
    dot_visible: bool,
    leading_icon: Option<NodeId>,
    leading_icon_visible: bool,
    label: NodeId,
    inline_action: Option<InlineActionDom>,
    close_btn: NodeId,
    close_icon: NodeId,
    underline: NodeId,
    cached: PaneTabItem,
}

#[derive(Clone)]
struct CachedTabMeta {
    id: TabId,
    pill: NodeId,
    closable: bool,
    preview: DetachPreview,
}

enum StripDragState {
    Pending {
        tab_id: TabId,
        pill: NodeId,
        start_pos: LogicalPoint,
    },
    Reordering {
        tab_id: TabId,
        pill: NodeId,
        from_index: usize,
        target_index: usize,
        start_pos: LogicalPoint,
        cached_bounds: Vec<(f32, f32, f32)>,
        strip_origin_x: f32,
    },
}

struct StripRuntimeState {
    pane_id: PaneId,
    strip_root: NodeId,
    reorder_indicator: NodeId,
    detach_sink: DetachDragSink,
    config: PaneTabStripConfig,
    tabs: Vec<CachedTabMeta>,
    events: Vec<TabStripEvent>,
    drag: Option<StripDragState>,
}

impl StripRuntimeState {
    fn tab_index(&self, tab_id: &TabId) -> Option<usize> {
        self.tabs.iter().position(|t| &t.id == tab_id)
    }

    fn tab_meta(&self, tab_id: &TabId) -> Option<&CachedTabMeta> {
        self.tabs.iter().find(|t| &t.id == tab_id)
    }

    fn can_detach_current(&self) -> bool {
        if !self.config.allow_detach {
            return false;
        }
        self.tabs.len() > 1 || (self.tabs.len() == 1 && self.config.allow_single_detach)
    }

    fn cancel_drag(&mut self, win: &mut Window) {
        if let Some(drag) = self.drag.take() {
            match drag {
                StripDragState::Pending { pill, .. } => {
                    win.release_pointer(pill);
                }
                StripDragState::Reordering { pill, .. } => {
                    win.release_pointer(pill);
                    win.set_motion_scalar(self.reorder_indicator, PropertyKind::Opacity, 0.0);
                }
            }
        }
    }
}

pub struct PaneTabStrip {
    strip_root: NodeId,
    scroll_box: NodeId,
    tabs_row: NodeId,
    add_btn: IconButtonNodes,
    reorder_indicator: NodeId,
    slots: Vec<TabSlotDom>,
    last_config: PaneTabStripConfig,
    runtime: Rc<RefCell<StripRuntimeState>>,
}

impl PaneTabStrip {
    pub fn mount(
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        pane_id: PaneId,
        detach_sink: DetachDragSink,
        config: PaneTabStripConfig,
    ) -> Self {
        let strip_root = ctx.mount_box(
            parent,
            LayoutStyle::default()
                .row()
                .flex_grow(1.0)
                .min_width(px(0.0))
                .height_percent(1.0)
                .align_center()
                .relative()
                .overflow_hidden(),
            VisualStyle::default(),
        );
        let scroll_box = ctx.mount_box(
            strip_root,
            LayoutStyle::default()
                .row()
                .flex_grow(1.0)
                .min_width(px(0.0))
                .height_percent(1.0)
                .align_center()
                .gap(px(3.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );
        ctx.enable_scroll(scroll_box, ScrollAxes::Horizontal);

        let tabs_row = ctx.mount_box(
            scroll_box,
            LayoutStyle::default()
                .row()
                .height_percent(1.0)
                .align_center()
                .gap(px(3.0), px(0.0))
                .flex_shrink(0.0),
            VisualStyle::default(),
        );
        ctx.set_a11y(
            tabs_row,
            accesskit::Role::TabList,
            SmolStr::new_static(""),
            None,
        );

        let indicator_top =
            ((ctx.theme.density.header_height.0 - REORDER_INDICATOR_HEIGHT_PX) * 0.5).max(2.0);
        let reorder_indicator = ctx.mount_box(
            strip_root,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(0.0), px(indicator_top))
                .size(px(REORDER_INDICATOR_WIDTH_PX), px(REORDER_INDICATOR_HEIGHT_PX)),
            VisualStyle::default()
                .with_background(ctx.theme.palette.accent)
                .with_radius(px(1.0)),
        );
        ctx.set_z_index(reorder_indicator, REORDER_INDICATOR_Z_INDEX);
        ctx.window.set_pointer_transparent(reorder_indicator, true);
        ctx.window
            .set_motion_scalar(reorder_indicator, PropertyKind::Opacity, 0.0);
        ctx.window
            .set_motion_scalar(reorder_indicator, PropertyKind::TranslateX, 0.0);

        let runtime = Rc::new(RefCell::new(StripRuntimeState {
            pane_id,
            strip_root,
            reorder_indicator,
            detach_sink,
            config: config.clone(),
            tabs: Vec::new(),
            events: Vec::new(),
            drag: None,
        }));

        let rt_add = Rc::clone(&runtime);
        let add_btn = make_add_button_spec(&config).mount_with_nodes(ctx, scroll_box, move || {
            let mut st = rt_add.borrow_mut();
            if !st.config.add_button_disabled {
                st.events.push(TabStripEvent::AddClicked);
            }
        });
        if !config.show_add_button {
            ctx.set_layout_style(add_btn.button, LayoutStyle::default().display_none());
        }

        Self {
            strip_root,
            scroll_box,
            tabs_row,
            add_btn,
            reorder_indicator,
            slots: Vec::new(),
            last_config: config,
            runtime,
        }
    }

    pub const fn root(&self) -> NodeId {
        self.strip_root
    }

    pub const fn scroll_box(&self) -> NodeId {
        self.scroll_box
    }

    pub const fn tabs_row(&self) -> NodeId {
        self.tabs_row
    }

    pub const fn add_button_node(&self) -> NodeId {
        self.add_btn.button
    }

    pub const fn reorder_indicator_node(&self) -> NodeId {
        self.reorder_indicator
    }

    pub fn tab_count(&self) -> usize {
        self.slots.len()
    }

    pub fn tab_node(&self, tab_id: &TabId) -> Option<NodeId> {
        self.slots
            .iter()
            .find(|s| &s.id == tab_id)
            .map(|s| s.pill)
    }

    pub fn tab_node_at(&self, index: usize) -> Option<NodeId> {
        self.slots.get(index).map(|s| s.pill)
    }

    pub fn tab_close_button(&self, tab_id: &TabId) -> Option<NodeId> {
        self.slots
            .iter()
            .find(|s| &s.id == tab_id && s.cached.closable)
            .map(|s| s.close_btn)
    }

    pub fn tab_inline_action_button(&self, tab_id: &TabId) -> Option<NodeId> {
        self.slots.iter().find_map(|s| {
            (&s.id == tab_id)
                .then(|| {
                    s.inline_action
                        .as_ref()
                        .filter(|a| a.visible)
                        .map(|a| a.button)
                })
                .flatten()
        })
    }

    pub fn is_reordering(&self) -> bool {
        matches!(
            self.runtime.borrow().drag,
            Some(StripDragState::Reordering { .. })
        )
    }

    pub fn insertion_index_at(&self, window: &Window, pos: LogicalPoint) -> Option<usize> {
        let strip_rect = window.node_geometry(self.strip_root)?.world_rect;
        if pos.y.value() < strip_rect.origin.y.value() - DETACH_BAND_MARGIN_PX
            || pos.y.value()
                > strip_rect.origin.y.value() + strip_rect.size.height.value() + DETACH_BAND_MARGIN_PX
        {
            return None;
        }
        let x = pos.x.value();
        let mut idx = 0usize;
        for slot in &self.slots {
            if let Some(geom) = window.node_geometry(slot.pill) {
                let mid = geom.world_rect.origin.x.value() + geom.world_rect.size.width.value() * 0.5;
                if x >= mid {
                    idx += 1;
                }
            }
        }
        Some(idx)
    }

    pub fn drain_events(&self) -> Vec<TabStripEvent> {
        std::mem::take(&mut self.runtime.borrow_mut().events)
    }

    pub fn unmount(&mut self, window: &mut Window) {
        self.runtime.borrow_mut().cancel_drag(window);
        self.slots.clear();
        self.runtime.borrow_mut().tabs.clear();
        self.runtime.borrow_mut().events.clear();
        window.remove_node(self.strip_root);
    }

    pub fn sync(
        &mut self,
        ctx: &mut UiContext<'_>,
        items: &[PaneTabItem],
        config: &PaneTabStripConfig,
        force_theme: bool,
    ) {
        let config_changed = &self.last_config != config;
        if config_changed || force_theme {
            self.sync_add_button(ctx, config);
            self.last_config = config.clone();
        }
        if force_theme {
            let indicator_top =
                ((ctx.theme.density.header_height.0 - REORDER_INDICATOR_HEIGHT_PX) * 0.5).max(2.0);
            ctx.set_layout_style(
                self.reorder_indicator,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(0.0), px(indicator_top))
                    .size(px(REORDER_INDICATOR_WIDTH_PX), px(REORDER_INDICATOR_HEIGHT_PX)),
            );
            ctx.set_visual_style(
                self.reorder_indicator,
                VisualStyle::default()
                    .with_background(ctx.theme.palette.accent)
                    .with_radius(px(1.0)),
            );
        }

        let same_order = self.slots.len() == items.len()
            && self
                .slots
                .iter()
                .zip(items.iter())
                .all(|(s, item)| s.id == item.id);

        if same_order {
            let mut any_meta_changed = config_changed;
            for (slot, item) in self.slots.iter_mut().zip(items.iter()) {
                if !force_theme && &slot.cached == item {
                    continue;
                }
                if slot.cached.closable != item.closable
                    || slot.cached.label != item.label
                    || slot.cached.leading_icon != item.leading_icon
                    || slot.cached.accented != item.accented
                    || slot.cached.show_dot != item.show_dot
                {
                    any_meta_changed = true;
                }
                update_tab_slot_in_place(ctx, slot, item, force_theme, &self.runtime);
            }
            if any_meta_changed {
                let mut rt = self.runtime.borrow_mut();
                rt.config = config.clone();
                if rt.tabs.len() == self.slots.len() {
                    for (meta, slot) in rt.tabs.iter_mut().zip(self.slots.iter()) {
                        meta.closable = slot.cached.closable;
                        meta.preview = slot.cached.to_detach_preview();
                    }
                } else {
                    rt.tabs = self
                        .slots
                        .iter()
                        .map(|s| CachedTabMeta {
                            id: s.id.clone(),
                            pill: s.pill,
                            closable: s.cached.closable,
                            preview: s.cached.to_detach_preview(),
                        })
                        .collect();
                }
            }
            return;
        }

        let mut existing: AHashMap<TabId, TabSlotDom> = AHashMap::with_capacity(self.slots.len());
        for slot in self.slots.drain(..) {
            existing.insert(slot.id.clone(), slot);
        }

        let mut next_slots = Vec::with_capacity(items.len());
        for item in items {
            if let Some(mut slot) = existing.remove(&item.id) {
                if force_theme || &slot.cached != item {
                    update_tab_slot_in_place(ctx, &mut slot, item, force_theme, &self.runtime);
                }
                next_slots.push(slot);
            } else {
                let slot = mount_tab_slot(ctx, self.tabs_row, item, &self.runtime);
                next_slots.push(slot);
            }
        }

        for (_, removed) in existing {
            ctx.window.remove_node(removed.pill);
        }

        for (target_idx, slot) in next_slots.iter().enumerate() {
            let _ = ctx
                .window
                .reorder_child(self.tabs_row, slot.pill, target_idx);
        }

        self.slots = next_slots;
        let mut rt = self.runtime.borrow_mut();
        rt.config = config.clone();
        rt.tabs.clear();
        rt.tabs.extend(self.slots.iter().map(|s| CachedTabMeta {
            id: s.id.clone(),
            pill: s.pill,
            closable: s.cached.closable,
            preview: s.cached.to_detach_preview(),
        }));
    }

    fn sync_add_button(&mut self, ctx: &mut UiContext<'_>, config: &PaneTabStripConfig) {
        let dim = ctx.theme.density.control_height(ControlSize::Xs);
        if config.show_add_button != self.last_config.show_add_button {
            ctx.set_layout_style(
                self.add_btn.button,
                if config.show_add_button {
                    IconButton::button_layout(dim)
                } else {
                    LayoutStyle::default().display_none()
                },
            );
        }
        make_add_button_spec(config).apply_in_place(ctx.window, &ctx.theme, self.add_btn);
        ctx.set_enabled(self.add_btn.button, !config.add_button_disabled);
        ctx.set_cursor(
            self.add_btn.button,
            if config.add_button_disabled {
                Cursor::NotAllowed
            } else {
                Cursor::Pointer
            },
        );
    }
}

fn make_add_button_spec(config: &PaneTabStripConfig) -> IconButton {
    let tip = config.add_button_tooltip.clone();
    IconButton::new(IconName::Plus, tip.clone())
        .size(ControlSize::Xs)
        .style(IconButtonStyle::TintOnly)
        .disabled(config.add_button_disabled)
        .tooltip(tip)
}

fn resolve_pill_colors(theme: &Theme, active: bool, accented: bool) -> (VisualStyle, Color) {
    let p = theme.palette;
    if active {
        (
            VisualStyle::default()
                .with_background(p.control)
                .with_radius(theme.radius.control),
            if accented { p.accent } else { p.text_primary },
        )
    } else {
        (
            VisualStyle::default().with_radius(theme.radius.control),
            if accented {
                p.accent.with_opacity(0.75)
            } else {
                p.text_muted
            },
        )
    }
}

fn tab_label_text_style(theme: &Theme, fg: Color) -> ui::text::shaper::TextStyle {
    let mut ts = theme.text_style(TextRole::Label, fg);
    ts.font_size = px(11.0);
    ts.tabular_nums = true;
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Ellipsis;
    ts.max_lines = Some(1);
    ts
}

fn small_btn_layout(visible: bool) -> LayoutStyle {
    if visible {
        LayoutStyle::default()
            .row()
            .size(px(14.0), px(14.0))
            .align_center()
            .justify_center()
            .flex_shrink(0.0)
    } else {
        LayoutStyle::default().display_none()
    }
}

fn dot_layout(visible: bool) -> LayoutStyle {
    if visible {
        LayoutStyle::default()
            .size(px(5.0), px(5.0))
            .flex_shrink(0.0)
    } else {
        LayoutStyle::default().display_none()
    }
}

fn leading_icon_layout(visible: bool) -> LayoutStyle {
    if visible {
        LayoutStyle::default()
            .size(px(TAB_LEADING_ICON_PX), px(TAB_LEADING_ICON_PX))
            .flex_shrink(0.0)
    } else {
        LayoutStyle::default().display_none()
    }
}

fn make_dot_chart(accent: Color) -> ChartContent {
    let mut chart = ChartContent::default();
    chart.layers.push(ChartLayer::Discs(vec![DiscInstance::new(
        LogicalPoint::new(px(2.5), px(2.5)),
        2.0,
        accent,
    )]));
    chart
}

fn mount_tab_slot(
    ctx: &mut UiContext<'_>,
    tabs_row: NodeId,
    item: &PaneTabItem,
    runtime: &Rc<RefCell<StripRuntimeState>>,
) -> TabSlotDom {
    let (pill_vis, fg) = resolve_pill_colors(&ctx.theme, item.active, item.accented);
    let tab_h = px(TAB_HEIGHT_PX);
    let pill = ctx.mount_box(
        tabs_row,
        LayoutStyle::default()
            .column()
            .height(tab_h)
            .max_size(px(TAB_MAX_WIDTH_PX), tab_h)
            .flex_shrink(0.0)
            .justify_between()
            .overflow_hidden(),
        pill_vis,
    );
    ctx.set_a11y(pill, accesskit::Role::Tab, item.label.clone(), None);
    ctx.window.set_a11y_selected(pill, Some(item.active));
    ctx.set_focusable(pill, FocusPolicy::TabStop);
    ctx.set_cursor(pill, Cursor::Pointer);

    let row = ctx.mount_box(
        pill,
        LayoutStyle::default()
            .row()
            .flex_grow(1.0)
            .min_width(px(0.0))
            .padding(LogicalEdges::xy(px(6.0), px(0.0)))
            .align_center()
            .gap(px(4.0), px(0.0))
            .overflow_hidden(),
        VisualStyle::default(),
    );
    ctx.window.set_pointer_transparent(row, true);

    let (dot, dot_visible) = if item.show_dot {
        let node = ctx.mount_chart(
            row,
            make_dot_chart(ctx.theme.palette.accent),
            dot_layout(true),
        );
        ctx.window.set_pointer_transparent(node, true);
        (Some(node), true)
    } else {
        (None, false)
    };

    let (leading_icon, leading_icon_visible) = if let Some(icon_name) = item.leading_icon {
        let node = Icon::new(icon_name)
            .size(px(TAB_LEADING_ICON_PX))
            .color(fg)
            .mount(ctx, row);
        ctx.window.set_pointer_transparent(node, true);
        (Some(node), true)
    } else {
        (None, false)
    };

    let ts = tab_label_text_style(&ctx.theme, fg);
    let label = ctx.mount_text_styled(
        row,
        item.label.clone(),
        ts,
        LayoutStyle::default().flex_shrink(1.0).min_width(px(0.0)),
    );
    ctx.window.set_pointer_transparent(label, true);

    let inline_action = item
        .inline_action
        .as_ref()
        .map(|act| mount_inline_action(ctx, row, &item.id, act, runtime));

    let close_btn = ctx.mount_box(
        row,
        small_btn_layout(item.closable),
        VisualStyle::default().with_radius(ctx.theme.radius.micro),
    );
    ctx.set_cursor(close_btn, Cursor::Pointer);
    let close_colors = IconTintColors::muted(&ctx.theme);
    let close_icon = Icon::new(IconName::Close)
        .size(px(TAB_CLOSE_ICON_PX))
        .color(close_colors.rest)
        .mount(ctx, close_btn);
    ctx.window.set_pointer_transparent(close_icon, true);
    ctx.window.set_state_style(
        close_icon,
        icon_tint_state_style(&ctx.theme, close_btn, close_colors),
    );
    ctx.window
        .on_event(close_btn, EventPhase::Target, move |ev, _| {
            if matches!(ev.event, RoutedEvent::PointerDown { .. }) {
                Propagation::Stop
            } else {
                Propagation::Continue
            }
        });
    let rt_close = Rc::clone(runtime);
    let tid_close = item.id.clone();
    wire_click_handler(ctx, close_btn, false, move || {
        let mut st = rt_close.borrow_mut();
        if st.tab_meta(&tid_close).is_some_and(|m| m.closable) {
            st.events.push(TabStripEvent::Close(tid_close.clone()));
        }
    });

    let underline = ctx.mount_box(
        pill,
        LayoutStyle::default()
            .width_percent(1.0)
            .height(px(1.5))
            .flex_shrink(0.0),
        VisualStyle::default().with_background(if item.active {
            ctx.theme.palette.accent
        } else {
            Color::TRANSPARENT
        }),
    );
    ctx.window.set_pointer_transparent(underline, true);

    wire_tab_pill_events(ctx.window, pill, item.id.clone(), Rc::clone(runtime));

    TabSlotDom {
        id: item.id.clone(),
        pill,
        row,
        dot,
        dot_visible,
        leading_icon,
        leading_icon_visible,
        label,
        inline_action,
        close_btn,
        close_icon,
        underline,
        cached: item.clone(),
    }
}

fn mount_inline_action(
    ctx: &mut UiContext<'_>,
    row: NodeId,
    tab_id: &TabId,
    action: &TabInlineAction,
    runtime: &Rc<RefCell<StripRuntimeState>>,
) -> InlineActionDom {
    let button = ctx.mount_box(
        row,
        small_btn_layout(true),
        VisualStyle::default().with_radius(ctx.theme.radius.micro),
    );
    ctx.set_cursor(button, Cursor::Pointer);
    ctx.set_a11y(
        button,
        accesskit::Role::Button,
        action.tooltip.clone(),
        None,
    );
    ctx.set_tooltip(button, action.tooltip.clone());
    let colors = IconTintColors::muted(&ctx.theme);
    let icon = Icon::new(action.icon)
        .size(px(TAB_INLINE_ACTION_ICON_PX))
        .color(colors.rest)
        .mount(ctx, button);
    ctx.window.set_pointer_transparent(icon, true);
    ctx.window
        .set_state_style(icon, icon_tint_state_style(&ctx.theme, button, colors));
    ctx.window
        .on_event(button, EventPhase::Target, move |ev, _| {
            if matches!(ev.event, RoutedEvent::PointerDown { .. }) {
                Propagation::Stop
            } else {
                Propagation::Continue
            }
        });
    let rt = Rc::clone(runtime);
    let tid = tab_id.clone();
    wire_click_handler(ctx, button, false, move || {
        rt.borrow_mut()
            .events
            .push(TabStripEvent::InlineAction(tid.clone()));
    });
    InlineActionDom {
        button,
        icon,
        visible: true,
        icon_name: action.icon,
        tooltip: action.tooltip.clone(),
    }
}

fn reorder_row_children(window: &mut Window, slot: &TabSlotDom) {
    let mut idx = 0usize;
    if let Some(dot) = slot.dot {
        let _ = window.reorder_child(slot.row, dot, idx);
        idx += 1;
    }
    if let Some(icon) = slot.leading_icon {
        let _ = window.reorder_child(slot.row, icon, idx);
        idx += 1;
    }
    let _ = window.reorder_child(slot.row, slot.label, idx);
    idx += 1;
    if let Some(action) = &slot.inline_action {
        let _ = window.reorder_child(slot.row, action.button, idx);
        idx += 1;
    }
    let _ = window.reorder_child(slot.row, slot.close_btn, idx);
}

fn update_tab_slot_in_place(
    ctx: &mut UiContext<'_>,
    slot: &mut TabSlotDom,
    next: &PaneTabItem,
    force_theme: bool,
    runtime: &Rc<RefCell<StripRuntimeState>>,
) {
    let prev = &slot.cached;
    let active_changed = prev.active != next.active;
    let accented_changed = prev.accented != next.accented;
    let (pill_vis, fg) = resolve_pill_colors(&ctx.theme, next.active, next.accented);

    if force_theme || active_changed {
        ctx.set_visual_style(slot.pill, pill_vis);
        ctx.set_visual_style(
            slot.underline,
            VisualStyle::default().with_background(if next.active {
                ctx.theme.palette.accent
            } else {
                Color::TRANSPARENT
            }),
        );
    }
    if active_changed {
        ctx.window.set_a11y_selected(slot.pill, Some(next.active));
    }

    let mut row_order_changed = false;

    if next.show_dot {
        if let Some(dot_node) = slot.dot {
            if !slot.dot_visible {
                ctx.set_layout_style(dot_node, dot_layout(true));
                slot.dot_visible = true;
            }
            if force_theme {
                ctx.window
                    .set_chart(dot_node, make_dot_chart(ctx.theme.palette.accent));
            }
        } else {
            let dot_node = ctx.mount_chart(
                slot.row,
                make_dot_chart(ctx.theme.palette.accent),
                dot_layout(true),
            );
            ctx.window.set_pointer_transparent(dot_node, true);
            slot.dot = Some(dot_node);
            slot.dot_visible = true;
            row_order_changed = true;
        }
    } else if let Some(dot_node) = slot.dot
        && slot.dot_visible
    {
        ctx.set_layout_style(dot_node, dot_layout(false));
        slot.dot_visible = false;
    }

    if let Some(icon_name) = next.leading_icon {
        if let Some(icon_node) = slot.leading_icon {
            if !slot.leading_icon_visible {
                ctx.set_layout_style(icon_node, leading_icon_layout(true));
                slot.leading_icon_visible = true;
            }
            if force_theme
                || prev.leading_icon != next.leading_icon
                || active_changed
                || accented_changed
            {
                Icon::new(icon_name)
                    .size(px(TAB_LEADING_ICON_PX))
                    .color(fg)
                    .update_node(ctx.window, icon_node, fg);
            }
        } else {
            let icon_node = Icon::new(icon_name)
                .size(px(TAB_LEADING_ICON_PX))
                .color(fg)
                .mount(ctx, slot.row);
            ctx.window.set_pointer_transparent(icon_node, true);
            slot.leading_icon = Some(icon_node);
            slot.leading_icon_visible = true;
            row_order_changed = true;
        }
    } else if let Some(icon_node) = slot.leading_icon
        && slot.leading_icon_visible
    {
        ctx.set_layout_style(icon_node, leading_icon_layout(false));
        slot.leading_icon_visible = false;
    }

    if prev.label != next.label || force_theme {
        let ts = tab_label_text_style(&ctx.theme, fg);
        ctx.window.set_text_content(
            slot.label,
            TextContent::styled(next.label.clone(), ts),
        );
        if prev.label != next.label {
            ctx.window.set_a11y_label(slot.pill, next.label.clone());
        }
    } else if active_changed || accented_changed {
        ctx.window.set_text_color(slot.label, fg);
    }

    match &next.inline_action {
        Some(act) => {
            if let Some(dom) = slot.inline_action.as_mut() {
                if !dom.visible {
                    ctx.set_layout_style(dom.button, small_btn_layout(true));
                    dom.visible = true;
                }
                if force_theme || dom.icon_name != act.icon {
                    let colors = IconTintColors::muted(&ctx.theme);
                    Icon::new(act.icon)
                        .size(px(TAB_INLINE_ACTION_ICON_PX))
                        .color(colors.rest)
                        .update_node(ctx.window, dom.icon, colors.rest);
                    ctx.window.set_state_style(
                        dom.icon,
                        icon_tint_state_style(&ctx.theme, dom.button, colors),
                    );
                    dom.icon_name = act.icon;
                }
                if force_theme {
                    ctx.set_visual_style(
                        dom.button,
                        VisualStyle::default().with_radius(ctx.theme.radius.micro),
                    );
                }
                if dom.tooltip != act.tooltip {
                    ctx.window.set_a11y_label(dom.button, act.tooltip.clone());
                    ctx.window
                        .set_tooltip(dom.button, Some(act.tooltip.clone()));
                    dom.tooltip = act.tooltip.clone();
                }
            } else {
                slot.inline_action =
                    Some(mount_inline_action(ctx, slot.row, &slot.id, act, runtime));
                row_order_changed = true;
            }
        }
        None => {
            if let Some(dom) = slot.inline_action.as_mut()
                && dom.visible
            {
                ctx.set_layout_style(dom.button, small_btn_layout(false));
                dom.visible = false;
            }
        }
    }

    if prev.closable != next.closable {
        ctx.set_layout_style(slot.close_btn, small_btn_layout(next.closable));
    }
    if force_theme {
        ctx.set_visual_style(
            slot.close_btn,
            VisualStyle::default().with_radius(ctx.theme.radius.micro),
        );
        let close_colors = IconTintColors::muted(&ctx.theme);
        Icon::new(IconName::Close)
            .size(px(TAB_CLOSE_ICON_PX))
            .color(close_colors.rest)
            .update_node(ctx.window, slot.close_icon, close_colors.rest);
        ctx.window.set_state_style(
            slot.close_icon,
            icon_tint_state_style(&ctx.theme, slot.close_btn, close_colors),
        );
    }

    if row_order_changed {
        reorder_row_children(ctx.window, slot);
    }

    slot.cached = next.clone();
}

fn is_inside_strip_band(window: &Window, strip_root: NodeId, pos: LogicalPoint) -> bool {
    let Some(rect) = window.node_geometry(strip_root).map(|g| g.world_rect) else {
        return true;
    };
    let x = pos.x.value();
    let y = pos.y.value();
    let rx = rect.origin.x.value();
    let ry = rect.origin.y.value();
    let rw = rect.size.width.value();
    let rh = rect.size.height.value();
    x >= rx - DETACH_BAND_MARGIN_PX
        && x <= rx + rw + DETACH_BAND_MARGIN_PX
        && y >= ry - DETACH_BAND_MARGIN_PX
        && y <= ry + rh + DETACH_BAND_MARGIN_PX
}

fn compute_reorder_target(
    cached_bounds: &[(f32, f32, f32)],
    from_index: usize,
    pointer_x: f32,
    strip_origin_x: f32,
) -> (usize, f32) {
    let n = cached_bounds.len();
    if n <= 1 {
        return (from_index, 0.0);
    }
    let mut ins_slot = 0usize;
    for &(_, mid, _) in cached_bounds {
        if pointer_x >= mid {
            ins_slot += 1;
        }
    }
    let to_index = if ins_slot == from_index || ins_slot == from_index + 1 {
        from_index
    } else if ins_slot < from_index {
        ins_slot
    } else {
        ins_slot - 1
    };
    let indicator_world_x = if ins_slot == 0 {
        cached_bounds[0].0 - 1.5
    } else if ins_slot >= n {
        cached_bounds[n - 1].2 + 1.5
    } else {
        (cached_bounds[ins_slot - 1].2 + cached_bounds[ins_slot].0) * 0.5 - 1.0
    };
    let local_x = (indicator_world_x - strip_origin_x).max(0.0);
    (to_index, local_x)
}

fn wire_tab_pill_events(
    window: &mut Window,
    pill: NodeId,
    tab_id: TabId,
    runtime: Rc<RefCell<StripRuntimeState>>,
) {
    window.on_event(pill, EventPhase::Target, move |ev, win| {
        match ev.event {
            RoutedEvent::PointerDown {
                position,
                button: PointerButton::Primary,
                ..
            } => {
                let mut st = runtime.borrow_mut();
                st.cancel_drag(win);
                st.drag = Some(StripDragState::Pending {
                    tab_id: tab_id.clone(),
                    pill,
                    start_pos: position,
                });
                win.capture_pointer(pill);
                Propagation::Continue
            }
            RoutedEvent::PointerDown {
                button: PointerButton::Middle,
                ..
            } => {
                let mut st = runtime.borrow_mut();
                if st.tab_meta(&tab_id).is_some_and(|m| m.closable) {
                    st.events.push(TabStripEvent::Close(tab_id.clone()));
                }
                Propagation::Stop
            }
            RoutedEvent::PointerDown {
                position,
                button: PointerButton::Secondary,
                ..
            } => {
                let anchor_rect = win.node_screen_rect(pill);
                runtime.borrow_mut().events.push(TabStripEvent::ContextMenu {
                    tab_id: tab_id.clone(),
                    anchor_rect,
                    pointer_pos: position,
                });
                Propagation::Stop
            }
            RoutedEvent::PointerMove { position, .. } => {
                let mut st = runtime.borrow_mut();
                let strip_root = st.strip_root;
                let indicator = st.reorder_indicator;
                let can_detach = st.can_detach_current();
                let allow_reorder = st.config.allow_reorder;
                let tab_count = st.tabs.len();
                let mut transition_to_detach: Option<(LogicalPoint, bool)> = None;
                let mut transition_to_reorder: Option<(LogicalPoint, usize)> = None;

                let mut pending_from_idx = None;
                if let Some(StripDragState::Pending {
                    tab_id: active_id,
                    start_pos,
                    ..
                }) = &st.drag
                    && active_id == &tab_id
                {
                    let start = *start_pos;
                    let dx = position.x.value() - start.x.value();
                    let dy = position.y.value() - start.y.value();
                    if dx * dx + dy * dy >= DRAG_THRESHOLD_PX * DRAG_THRESHOLD_PX {
                        let in_band = is_inside_strip_band(win, strip_root, position);
                        let multi_tab = tab_count > 1;
                        if allow_reorder && multi_tab && in_band {
                            pending_from_idx = Some(start);
                        } else if can_detach {
                            transition_to_detach = Some((start, multi_tab));
                        }
                    }
                } else if let Some(StripDragState::Reordering {
                    tab_id: active_id,
                    from_index,
                    target_index,
                    start_pos,
                    cached_bounds,
                    strip_origin_x,
                    ..
                }) = st.drag.as_mut()
                    && active_id == &tab_id
                {
                    let in_band = is_inside_strip_band(win, strip_root, position);
                    if !in_band && can_detach {
                        transition_to_detach = Some((*start_pos, tab_count > 1));
                    } else {
                        let (next_target, local_x) = compute_reorder_target(
                            cached_bounds,
                            *from_index,
                            position.x.value(),
                            *strip_origin_x,
                        );
                        *target_index = next_target;
                        win.set_motion_scalar(indicator, PropertyKind::TranslateX, local_x);
                        win.set_motion_scalar(indicator, PropertyKind::Opacity, 1.0);
                    }
                }
                if let Some(start) = pending_from_idx
                    && let Some(from_index) = st.tab_index(&tab_id)
                {
                    transition_to_reorder = Some((start, from_index));
                }

                if let Some((start_pos, from_index)) = transition_to_reorder {
                    let strip_origin_x = win
                        .node_geometry(st.strip_root)
                        .map_or(0.0, |g| g.world_rect.origin.x.value());
                    let cached_bounds: Vec<(f32, f32, f32)> = st
                        .tabs
                        .iter()
                        .map(|m| {
                            win.node_geometry(m.pill).map_or((0.0, 0.0, 0.0), |g| {
                                let l = g.world_rect.origin.x.value();
                                let w = g.world_rect.size.width.value();
                                (l, l + w * 0.5, l + w)
                            })
                        })
                        .collect();
                    let (target_index, local_x) = compute_reorder_target(
                        &cached_bounds,
                        from_index,
                        position.x.value(),
                        strip_origin_x,
                    );
                    let indicator = st.reorder_indicator;
                    win.set_motion_scalar(indicator, PropertyKind::TranslateX, local_x);
                    win.set_motion_scalar(indicator, PropertyKind::Opacity, 1.0);
                    win.capture_pointer_with_cursor(pill, Cursor::Grabbing);
                    st.drag = Some(StripDragState::Reordering {
                        tab_id: tab_id.clone(),
                        pill,
                        from_index,
                        target_index,
                        start_pos,
                        cached_bounds,
                        strip_origin_x,
                    });
                } else if let Some((start_pos, allow_split)) = transition_to_detach {
                    let indicator = st.reorder_indicator;
                    win.set_motion_scalar(indicator, PropertyKind::Opacity, 0.0);
                    win.release_pointer(pill);
                    st.drag = None;
                    if let Some(meta) = st.tab_meta(&tab_id) {
                        let req = DetachDragRequest {
                            token: SmolStr::new(tab_id.as_str()),
                            preview: meta.preview.clone(),
                            allow_split,
                            start_pos,
                            current_pos: position,
                        };
                        st.detach_sink
                            .borrow_mut()
                            .push((st.pane_id.clone(), req));
                    }
                }
                Propagation::Continue
            }
            RoutedEvent::PointerUp {
                position,
                button: PointerButton::Primary,
                ..
            } => {
                let mut st = runtime.borrow_mut();
                let matches_tab = match &st.drag {
                    Some(StripDragState::Pending { tab_id: id, .. })
                    | Some(StripDragState::Reordering { tab_id: id, .. }) => id == &tab_id,
                    None => false,
                };
                if !matches_tab {
                    return Propagation::Continue;
                }
                match st.drag.take() {
                    Some(StripDragState::Pending { pill, .. }) => {
                        win.release_pointer(pill);
                        let hit = win.node_geometry(pill).is_none_or(|g| {
                            let r = g.world_rect;
                            let x = position.x.value();
                            let y = position.y.value();
                            x >= r.origin.x.value()
                                && x <= r.origin.x.value() + r.size.width.value()
                                && y >= r.origin.y.value()
                                && y <= r.origin.y.value() + r.size.height.value()
                        });
                        if hit {
                            st.events.push(TabStripEvent::Click(tab_id.clone()));
                        }
                    }
                    Some(StripDragState::Reordering {
                        from_index,
                        target_index,
                        pill,
                        ..
                    }) => {
                        win.release_pointer(pill);
                        win.set_motion_scalar(st.reorder_indicator, PropertyKind::Opacity, 0.0);
                        if from_index != target_index {
                            st.events.push(TabStripEvent::Reorder {
                                tab_id: tab_id.clone(),
                                from_index,
                                to_index: target_index,
                            });
                        }
                    }
                    None => {}
                }
                Propagation::Continue
            }
            RoutedEvent::PointerCancel => {
                runtime.borrow_mut().cancel_drag(win);
                Propagation::Continue
            }
            RoutedEvent::KeyDown {
                key: KeyCode::Escape,
                ..
            } => {
                let mut st = runtime.borrow_mut();
                if st.drag.is_some() {
                    st.cancel_drag(win);
                    return Propagation::Stop;
                }
                Propagation::Continue
            }
            RoutedEvent::KeyDown {
                key: KeyCode::Enter | KeyCode::Space,
                ..
            } => {
                runtime
                    .borrow_mut()
                    .events
                    .push(TabStripEvent::Click(tab_id.clone()));
                Propagation::Stop
            }
            _ => Propagation::Continue,
        }
    });
}
