use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
};

use smallvec::SmallVec;
use smol_str::{SmolStr, format_smolstr};
use taffy::style::LengthPercentageAuto;

use crate::{
    app::Window,
    color::Color,
    controls::{input::SearchInput, navigation::ScrollArea},
    event::KeyCode,
    interaction::{
        DispatchedEvent, EventPhase, PopupAlign, PopupId, PopupKind, PopupPlacement, PopupSide,
        Propagation, RoutedEvent,
    },
    kit::{
        context::{UiContext, border_vis, ls, row_bar},
        icon::{Icon, IconName},
        interactive::{OverlayDirection, OverlayTransition, is_activate, st_b, st_bg},
        surface::EmptyState,
    },
    math::{LogicalEdges, LogicalPoint, LogicalPx, px},
    resources::{ImageContent, ImageFit},
    style::{Cursor, InheritValue, InheritedPatch, LayoutStyle, NodeStateStyle, VisualStyle},
    text::shaper::{TextOverflow, TextWrap},
    theme::{ControlSize, IconSize, OverlaySurfaceRole, SurfaceRole, TextRole, Theme, blend_over},
    tree::{FocusPolicy, NodeId},
};

const ROW_GAP_PX: f32 = 2.0;
const POOL_OVERSCAN: usize = 2;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SelectTone {
    #[default]
    Default,
    Ghost,
}

widget_struct! {
    #[derive(Clone, Debug)]
    pub struct SelectOption {
        meta: Option<SmolStr> = None,
        trigger_label: Option<SmolStr> = None,
        icon: Option<IconName> = None,
    }
    new(id: impl Into<SmolStr> => id: SmolStr = id.into(), label: impl Into<SmolStr> => label: SmolStr = label.into())
    setters {
        into_some meta: SmolStr;
        into_some trigger_label: SmolStr;
        const_some icon: IconName;
    }
}

impl SelectOption {
    fn trigger_text(&self) -> SmolStr {
        self.trigger_label
            .clone()
            .unwrap_or_else(|| self.label.clone())
    }

    fn trigger_str(&self) -> &str {
        self.trigger_label.as_deref().unwrap_or(self.label.as_str())
    }
}

struct MultiSelection {
    indices: Vec<usize>,
    bits: Vec<u64>,
    option_count: usize,
}

impl MultiSelection {
    fn new(option_count: usize, incoming: Vec<usize>) -> Self {
        let mut sel = Self {
            indices: Vec::new(),
            bits: vec![0; option_count.div_ceil(64)],
            option_count,
        };
        let _ = sel.set(incoming);
        sel
    }

    fn len(&self) -> usize {
        self.indices.len()
    }

    fn is_empty(&self) -> bool {
        self.indices.is_empty()
    }

    fn first(&self) -> Option<usize> {
        self.indices.first().copied()
    }

    fn as_slice(&self) -> &[usize] {
        &self.indices
    }

    fn to_vec(&self) -> Vec<usize> {
        self.indices.clone()
    }

    fn contains(&self, idx: usize) -> bool {
        idx < self.option_count && ((self.bits[idx >> 6] >> (idx & 63)) & 1) != 0
    }

    fn toggle(&mut self, idx: usize) -> Option<bool> {
        if idx >= self.option_count {
            return None;
        }
        let word = idx >> 6;
        let mask = 1u64 << (idx & 63);
        let was_sel = (self.bits[word] & mask) != 0;
        self.bits[word] ^= mask;
        let pos = self.indices.partition_point(|&x| x < idx);
        if was_sel {
            self.indices.remove(pos);
            Some(false)
        } else {
            self.indices.insert(pos, idx);
            Some(true)
        }
    }

    fn set(&mut self, mut incoming: Vec<usize>) -> bool {
        incoming.retain(|&i| i < self.option_count);
        incoming.sort_unstable();
        incoming.dedup();
        if incoming == self.indices {
            return false;
        }
        for &old in &self.indices {
            self.bits[old >> 6] &= !(1u64 << (old & 63));
        }
        for &new_idx in &incoming {
            self.bits[new_idx >> 6] |= 1u64 << (new_idx & 63);
        }
        self.indices = incoming;
        true
    }

    fn select_all(&mut self) -> bool {
        if self.indices.len() == self.option_count {
            return false;
        }
        self.indices.clear();
        self.indices.extend(0..self.option_count);
        self.bits.fill(u64::MAX);
        true
    }

    fn clear(&mut self) -> bool {
        if self.indices.is_empty() {
            return false;
        }
        for &old in &self.indices {
            self.bits[old >> 6] &= !(1u64 << (old & 63));
        }
        self.indices.clear();
        true
    }

    fn reset_options(&mut self, option_count: usize, incoming: Vec<usize>) {
        self.option_count = option_count;
        self.bits.resize(option_count.div_ceil(64), 0);
        self.bits.fill(0);
        self.indices.clear();
        let _ = self.set(incoming);
    }
}

fn fold_query_ascii(query: &str, out: &mut SmallVec<[u8; 64]>) {
    out.clear();
    out.extend(query.trim().bytes().map(|b| b.to_ascii_lowercase()));
}

fn contains_ascii_icase(haystack: &[u8], needle_lower: &[u8]) -> bool {
    haystack
        .windows(needle_lower.len())
        .any(|w| w.eq_ignore_ascii_case(needle_lower))
}

fn filter_option_indices_into(
    options: &[SelectOption],
    query: &str,
    needle_buf: &mut SmallVec<[u8; 64]>,
    out: &mut Vec<usize>,
) {
    out.clear();
    fold_query_ascii(query, needle_buf);
    if needle_buf.is_empty() {
        out.extend(0..options.len());
        return;
    }
    for (i, opt) in options.iter().enumerate() {
        if contains_ascii_icase(opt.label.as_bytes(), needle_buf)
            || opt
                .meta
                .as_ref()
                .is_some_and(|m| contains_ascii_icase(m.as_bytes(), needle_buf))
        {
            out.push(i);
        }
    }
}

const fn chevron_for(side: PopupSide, open: bool) -> IconName {
    if matches!(side, PopupSide::Top) != open {
        IconName::ChevronUp
    } else {
        IconName::ChevronDown
    }
}

const fn overlay_dir(side: PopupSide) -> OverlayDirection {
    match side {
        PopupSide::Top => OverlayDirection::FromBottom,
        _ => OverlayDirection::FromTop,
    }
}

fn apply_trigger_style(
    window: &mut Window,
    trigger: NodeId,
    theme: &Theme,
    tone: SelectTone,
    open: bool,
    disabled: bool,
) {
    let (p, m) = (theme.palette, theme.motion);
    let mut vis = match tone {
        SelectTone::Default => {
            let border = if open { p.accent } else { p.border_default };
            theme
                .surface_visual(SurfaceRole::InputWell)
                .with_border(px(1.0), border)
        }
        SelectTone::Ghost => {
            let bg = if open {
                p.accent_soft
            } else {
                Color::TRANSPARENT
            };
            VisualStyle::default()
                .with_background(bg)
                .with_radius(theme.radius.base)
        }
    };
    if disabled {
        vis = vis.with_opacity(0.45);
    }
    let _ = window.set_visual_style(trigger, vis);
    window.set_focus_policy(
        trigger,
        if disabled {
            FocusPolicy::None
        } else {
            FocusPolicy::TabStop
        },
    );
    let _ = window.merge_inherited_patch(
        trigger,
        InheritedPatch {
            cursor: InheritValue::Value(if disabled {
                Cursor::NotAllowed
            } else {
                Cursor::Pointer
            }),
            enabled: InheritValue::Value(!disabled),
            pointer_events: InheritValue::Value(!disabled),
            ..Default::default()
        },
    );
    if disabled {
        window.set_state_style(trigger, NodeStateStyle::default());
        return;
    }
    match tone {
        SelectTone::Default => {
            let border = if open {
                (p.accent, p.accent, p.accent)
            } else {
                (
                    p.border_default,
                    p.text_muted.with_opacity(0.48),
                    p.accent_border,
                )
            };
            window.set_state_style(
                trigger,
                NodeStateStyle::default()
                    .with_rest(st_b(p.input_well, border.0))
                    .with_hover(st_b(blend_over(p.hover_veil, p.input_well), border.1))
                    .with_pressed(st_b(blend_over(p.active_veil, p.input_well), border.2))
                    .with_focused(st_b(p.input_well, p.accent))
                    .with_focus_ring(theme.focus_ring())
                    .with_durations(m.hover_duration_s, m.press_duration_s),
            );
        }
        SelectTone::Ghost => {
            let rest = if open {
                p.accent_soft
            } else {
                Color::TRANSPARENT
            };
            let hover = if open {
                blend_over(p.hover_veil, p.accent_soft)
            } else {
                p.hover_veil
            };
            let pressed = if open {
                blend_over(p.active_veil, p.accent_soft)
            } else {
                p.active_veil
            };
            window.set_state_style(
                trigger,
                NodeStateStyle::default()
                    .with_rest(st_bg(rest))
                    .with_hover(st_bg(hover))
                    .with_pressed(st_bg(pressed))
                    .with_focus_ring(theme.focus_ring())
                    .with_durations(m.hover_duration_s, m.press_duration_s),
            );
        }
    }
}

fn sync_trigger_chevron(
    window: &mut Window,
    chevron: NodeId,
    side: PopupSide,
    open: bool,
    theme: &Theme,
) {
    let icon = chevron_for(side, open);
    let img = Icon::new(icon)
        .icon_size(IconSize::Xs)
        .rasterize(window.scale());
    window.set_image(
        chevron,
        ImageContent::new(icon.resource_id(), img)
            .with_fit(ImageFit::Contain)
            .with_tint(theme.palette.text_muted),
    );
}

fn sync_trigger_display(
    window: &mut Window,
    trigger: NodeId,
    label_node: Option<NodeId>,
    trigger_icon_node: Option<NodeId>,
    options: &[SelectOption],
    selected: Option<usize>,
    placeholder: &SmolStr,
    theme: &Theme,
) {
    let p = theme.palette;
    let sel_opt = selected.and_then(|i| options.get(i));
    let sel = sel_opt.map(SelectOption::trigger_text);
    let cur = sel.clone().unwrap_or_else(|| placeholder.clone());
    let fg = if sel.is_some() {
        p.text_primary
    } else {
        p.text_muted
    };
    if let Some(ln) = label_node
        && let Some(mut c) = window.text_content(ln).cloned()
    {
        (c.text, c.version) = (cur.clone(), c.version.wrapping_add(1));
        c.style_override.as_mut().expect("trigger text style").color = fg;
        window.set_text_content(ln, c);
    }
    if let Some(in_node) = trigger_icon_node
        && let Some(ic_name) = sel_opt.and_then(|o| o.icon)
    {
        Icon::new(ic_name)
            .icon_size(IconSize::Sm)
            .update_node(window, in_node, fg);
    }
    window.set_a11y_value(trigger, sel);
    window.set_a11y_label(trigger, cur);
}

enum SelectionRef<'a> {
    Single(Option<usize>),
    Multi(&'a MultiSelection),
}

impl SelectionRef<'_> {
    fn contains(&self, opt_idx: usize) -> bool {
        match self {
            Self::Single(sel) => *sel == Some(opt_idx),
            Self::Multi(sel) => sel.contains(opt_idx),
        }
    }
}

fn row_bg(theme: &Theme, is_sel: bool, is_hi: bool) -> Color {
    let p = theme.palette;
    match (is_sel, is_hi) {
        (true, true) => blend_over(p.hover_veil, p.accent_soft),
        (true, false) => p.accent_soft,
        (false, true) => p.hover_veil,
        (false, false) => Color::TRANSPARENT,
    }
}

fn row_state_style(theme: &Theme, rest_bg: Color) -> NodeStateStyle {
    let (p, m) = (theme.palette, theme.motion);
    let hover_bg = if rest_bg.is_transparent() {
        p.hover_veil
    } else {
        blend_over(p.hover_veil, rest_bg)
    };
    let press_bg = if rest_bg.is_transparent() {
        p.active_veil
    } else {
        blend_over(p.active_veil, rest_bg)
    };
    NodeStateStyle::default()
        .with_rest(st_bg(rest_bg))
        .with_hover(st_bg(hover_bg))
        .with_pressed(st_bg(press_bg))
        .with_focus_ring(theme.focus_ring())
        .with_durations(m.hover_duration_s, m.press_duration_s)
}

fn slot_row_layout(
    top_px: f32,
    row_h: LogicalPx,
    pad_x: LogicalPx,
    right_inset: LogicalPx,
) -> LayoutStyle {
    let mut lay = ls()
        .row()
        .absolute()
        .height(row_h)
        .padding(LogicalEdges::xy(pad_x, px(0.0)))
        .align_center()
        .gap(px(6.0), px(0.0))
        .overflow_hidden();
    lay.taffy.inset.left = LengthPercentageAuto::length(0.0);
    lay.taffy.inset.right = LengthPercentageAuto::length(right_inset.0);
    lay.taffy.inset.top = LengthPercentageAuto::length(top_px);
    lay
}

fn total_height_for(total_items: usize, row_h: f32) -> f32 {
    if total_items == 0 {
        0.0
    } else {
        total_items as f32 * row_h + (total_items - 1) as f32 * ROW_GAP_PX
    }
}

fn initial_scroll_y(total_items: usize, init_hi: usize, row_h: f32, list_max_h: f32) -> f32 {
    let stride = row_h + ROW_GAP_PX;
    let total_h = total_height_for(total_items, row_h);
    let eff_vp_h = total_h.min(list_max_h);
    let max_scroll = (total_h - eff_vp_h).max(0.0);
    let row_bot = init_hi as f32 * stride + row_h;
    if row_bot > eff_vp_h {
        (row_bot - eff_vp_h).clamp(0.0, max_scroll)
    } else {
        0.0
    }
}

fn ensure_vis_row_visible(
    window: &mut Window,
    vp: NodeId,
    vis_idx: usize,
    row_h: f32,
    fallback_vp_h: f32,
    total_h: f32,
) {
    let stride = row_h + ROW_GAP_PX;
    let row_top = vis_idx as f32 * stride;
    let row_bot = row_top + row_h;
    let cur_y = window.scroll_offset(vp).y.0;
    let real_vp_h = window.scroll_viewport(vp).height.0;
    let has_layout = real_vp_h > 0.0;
    let vp_h = if has_layout {
        real_vp_h
    } else {
        fallback_vp_h.min(total_h)
    };
    let max_y = (total_h - vp_h).max(0.0);
    let next_y = if row_top < cur_y {
        row_top
    } else if row_bot > cur_y + vp_h {
        row_bot - vp_h
    } else {
        cur_y
    }
    .clamp(0.0, max_y);
    if (next_y - cur_y).abs() > 0.25 {
        let max_known_y = (window.scroll_content_size(vp).height.0 - real_vp_h).max(0.0);
        if has_layout && next_y <= max_known_y {
            let _ = window.set_scroll_offset(vp, LogicalPoint::new(px(0.0), px(next_y)));
        } else {
            window.restore_scroll_offset(vp, LogicalPoint::new(px(0.0), px(next_y)));
        }
    }
}

struct OptionRowSlot {
    row: NodeId,
    check_icon: NodeId,
    opt_icon: Option<NodeId>,
    label: NodeId,
    meta: Option<NodeId>,
    bound_vis_idx: Cell<Option<usize>>,
    bound_opt_idx: Rc<Cell<Option<usize>>>,
    vis_selected: Cell<bool>,
    vis_highlighted: Cell<bool>,
    vis_visible: Cell<bool>,
    vis_icon_visible: Cell<bool>,
    vis_icon_name: Cell<Option<IconName>>,
    vis_icon_selected: Cell<bool>,
    vis_meta_visible: Cell<bool>,
}

struct OptionListPool {
    items_col: NodeId,
    empty_node: Option<(NodeId, LayoutStyle)>,
    slots: Vec<OptionRowSlot>,
    row_h: f32,
    list_max_h: f32,
    pad_x: LogicalPx,
    right_inset: LogicalPx,
    vis_col_height: Option<f32>,
    vis_empty_visible: bool,
}

impl OptionListPool {
    fn mount(
        ctx: &mut UiContext<'_>,
        vp: NodeId,
        options: &[SelectOption],
        list_max_h: f32,
        empty_label: Option<SmolStr>,
        on_activate: Rc<dyn Fn(usize, &mut Window)>,
    ) -> Self {
        let p = ctx.theme.palette;
        let sp = ctx.theme.spacing;
        let row_h = ctx.theme.chrome.row_height.0;
        let stride = row_h + ROW_GAP_PX;
        let pool_len = ((list_max_h / stride).ceil().max(1.0) as usize + 2 * POOL_OVERSCAN)
            .min(options.len().max(1));

        let items_col = ctx.mount_box_plain(
            vp,
            ls().relative()
                .width_percent(1.0)
                .height(px(0.0))
                .flex_shrink(0.0),
        );
        let empty_node = empty_label.map(|lbl| {
            let en = EmptyState::new(lbl)
                .icon(Some(IconName::Search))
                .mount(ctx, vp);
            let lay = ctx.window.layout_style(en).expect("empty state layout");
            ctx.set_layout_style(en, ls().display_none());
            (en, lay)
        });

        let first_icon = options.iter().find_map(|o| o.icon);
        let has_any_meta = options.iter().any(|o| o.meta.is_some());
        let mut slots = Vec::with_capacity(pool_len);
        for _ in 0..pool_len {
            let row = ctx.mount_box(
                items_col,
                ls().display_none(),
                VisualStyle::default()
                    .with_background(Color::TRANSPARENT)
                    .with_radius(ctx.theme.radius.base),
            );
            ctx.configure_interactive(
                row,
                accesskit::Role::ListBoxOption,
                SmolStr::new_static(""),
                None,
                false,
                Cursor::Pointer,
            );
            ctx.set_a11y_selected(row, Some(false));
            ctx.window
                .set_state_style(row, row_state_style(&ctx.theme, Color::TRANSPARENT));

            let check_slot = ctx.mount_box(
                row,
                ls().row()
                    .size(px(14.0), px(14.0))
                    .flex_shrink(0.0)
                    .align_center()
                    .justify_center(),
                VisualStyle::default(),
            );
            ctx.set_pointer_transparent(check_slot);
            let check_icon = ctx.icon(check_slot, IconName::Check, IconSize::Xs.px().0, p.accent);
            ctx.set_pointer_transparent(check_icon);
            ctx.set_visual_style(check_icon, VisualStyle::default().with_opacity(0.0));

            let opt_icon = first_icon.map(|icon_name| {
                let icon_node = ctx.icon(row, icon_name, IconSize::Sm.px().0, p.text_secondary);
                ctx.set_pointer_transparent(icon_node);
                ctx.set_layout_style(icon_node, ls().display_none());
                icon_node
            });

            let label = ctx.mount_ellipsis(
                row,
                SmolStr::new_static(""),
                TextRole::ControlLabel,
                p.text_primary,
            );

            let meta = has_any_meta.then(|| {
                let mut ms = ctx.theme.text_style(TextRole::Meta, p.text_muted);
                (ms.wrap, ms.max_lines) = (TextWrap::NoWrap, Some(1));
                let mn =
                    ctx.mount_text_styled(row, SmolStr::new_static(""), ms, ls().display_none());
                ctx.set_pointer_transparent(mn);
                mn
            });

            let bound_opt_idx = Rc::new(Cell::new(None));
            let opt_cell = Rc::clone(&bound_opt_idx);
            let act = Rc::clone(&on_activate);
            ctx.window
                .on_event(row, EventPhase::Target, move |ev, win| {
                    if is_activate(&ev.event) {
                        act(opt_cell.get().expect("bound option slot"), win);
                        Propagation::Stop
                    } else {
                        Propagation::Continue
                    }
                });

            slots.push(OptionRowSlot {
                row,
                check_icon,
                opt_icon,
                label,
                meta,
                bound_vis_idx: Cell::new(None),
                bound_opt_idx,
                vis_selected: Cell::new(false),
                vis_highlighted: Cell::new(false),
                vis_visible: Cell::new(false),
                vis_icon_visible: Cell::new(false),
                vis_icon_name: Cell::new(first_icon),
                vis_icon_selected: Cell::new(false),
                vis_meta_visible: Cell::new(false),
            });
        }

        Self {
            items_col,
            empty_node,
            slots,
            row_h,
            list_max_h,
            pad_x: sp.sm,
            right_inset: sp.sm,
            vis_col_height: None,
            vis_empty_visible: false,
        }
    }

    fn slot_row_for_vis(&self, vis_idx: usize) -> NodeId {
        self.slots[vis_idx % self.slots.len()].row
    }

    fn sync(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        options: &[SelectOption],
        visible_indices: Option<&[usize]>,
        selection: SelectionRef<'_>,
        highlighted: Option<usize>,
        scroll_y: f32,
        raw_vp_h: f32,
        focus_fallback: Option<NodeId>,
    ) -> bool {
        let p = theme.palette;
        let total_items = visible_indices.map_or(options.len(), <[usize]>::len);
        let mut need_focus_fallback = false;
        let focused_now = window.focused_node();

        if total_items == 0 {
            if self.vis_col_height.take().is_some() {
                let _ = window.set_layout_style(self.items_col, ls().display_none());
            }
            if let Some((en, empty_lay)) = &self.empty_node
                && !self.vis_empty_visible
            {
                let _ = window.set_layout_style(*en, empty_lay.clone());
                self.vis_empty_visible = true;
            }
            for slot in &self.slots {
                if slot.vis_visible.get() {
                    let _ = window.set_layout_style(slot.row, ls().display_none());
                    slot.vis_visible.set(false);
                    slot.bound_vis_idx.set(None);
                    slot.bound_opt_idx.set(None);
                }
            }
            return false;
        }

        if let Some((en, _)) = &self.empty_node
            && self.vis_empty_visible
        {
            let _ = window.set_layout_style(*en, ls().display_none());
            self.vis_empty_visible = false;
        }

        let total_h = total_height_for(total_items, self.row_h);
        if self.vis_col_height != Some(total_h) {
            let _ = window.set_layout_style(
                self.items_col,
                ls().relative()
                    .width_percent(1.0)
                    .height(px(total_h))
                    .flex_shrink(0.0),
            );
            self.vis_col_height = Some(total_h);
        }

        let eff_vp_h = if raw_vp_h > 0.0 {
            raw_vp_h.min(self.list_max_h)
        } else {
            total_h.min(self.list_max_h)
        };
        let max_scroll = (total_h - eff_vp_h).max(0.0);
        let sy = scroll_y.clamp(0.0, max_scroll);
        let stride = self.row_h + ROW_GAP_PX;
        let first = ((sy / stride).floor().max(0.0) as usize).min(total_items - 1);
        let last = (((sy + eff_vp_h) / stride).floor().max(0.0) as usize)
            .min(total_items - 1)
            .max(first);
        let pool_len = self.slots.len();
        let start = first.saturating_sub(POOL_OVERSCAN);
        let end = (last + 1 + POOL_OVERSCAN)
            .min(total_items)
            .min(start + pool_len);
        let start_mod = start % pool_len;

        for (slot_idx, slot) in self.slots.iter().enumerate() {
            let offset = (slot_idx + pool_len - start_mod) % pool_len;
            let vis_idx = start + offset;
            if vis_idx >= end {
                if slot.vis_visible.get() {
                    if focus_fallback.is_some() && focused_now == Some(slot.row) {
                        need_focus_fallback = true;
                    }
                    let _ = window.set_layout_style(slot.row, ls().display_none());
                    slot.vis_visible.set(false);
                    slot.bound_vis_idx.set(None);
                    slot.bound_opt_idx.set(None);
                }
                continue;
            }

            let opt_idx = visible_indices.map_or(vis_idx, |v| v[vis_idx]);
            let opt = &options[opt_idx];
            let is_sel = selection.contains(opt_idx);
            let is_hi = highlighted == Some(vis_idx);

            if focus_fallback.is_some()
                && focused_now == Some(slot.row)
                && slot.bound_opt_idx.get() != Some(opt_idx)
            {
                need_focus_fallback = true;
            }

            if !slot.vis_visible.get() || slot.bound_vis_idx.get() != Some(vis_idx) {
                let top_px = vis_idx as f32 * stride;
                let _ = window.set_layout_style(
                    slot.row,
                    slot_row_layout(top_px, px(self.row_h), self.pad_x, self.right_inset),
                );
                slot.vis_visible.set(true);
                slot.bound_vis_idx.set(Some(vis_idx));
            }

            let opt_changed = slot.bound_opt_idx.get() != Some(opt_idx);
            if opt_changed {
                slot.bound_opt_idx.set(Some(opt_idx));
                window.set_a11y_label(slot.row, opt.label.clone());
                let _ = window.set_text_paint_only(slot.label, opt.label.clone());
                if let Some(meta_node) = slot.meta {
                    match &opt.meta {
                        Some(m) => {
                            if !slot.vis_meta_visible.get() {
                                let _ = window.set_layout_style(meta_node, ls().flex_shrink(0.0));
                                slot.vis_meta_visible.set(true);
                            }
                            let _ = window.set_text(meta_node, m.clone());
                        }
                        None => {
                            if slot.vis_meta_visible.get() {
                                let _ = window.set_layout_style(meta_node, ls().display_none());
                                slot.vis_meta_visible.set(false);
                            }
                        }
                    }
                }
            }

            if let Some(icon_node) = slot.opt_icon {
                match opt.icon {
                    Some(icon_name) => {
                        if !slot.vis_icon_visible.get() {
                            let sz = IconSize::Sm.px();
                            let _ = window
                                .set_layout_style(icon_node, ls().size(sz, sz).flex_shrink(0.0));
                            slot.vis_icon_visible.set(true);
                        }
                        if slot.vis_icon_name.get() != Some(icon_name)
                            || slot.vis_icon_selected.get() != is_sel
                        {
                            let tint = if is_sel { p.accent } else { p.text_secondary };
                            Icon::new(icon_name)
                                .icon_size(IconSize::Sm)
                                .color(tint)
                                .update_node(window, icon_node, tint);
                            slot.vis_icon_name.set(Some(icon_name));
                            slot.vis_icon_selected.set(is_sel);
                        }
                    }
                    None => {
                        if slot.vis_icon_visible.get() {
                            let _ = window.set_layout_style(icon_node, ls().display_none());
                            slot.vis_icon_visible.set(false);
                        }
                    }
                }
            }

            let sel_changed = slot.vis_selected.get() != is_sel;
            let hi_changed = slot.vis_highlighted.get() != is_hi;
            if sel_changed || hi_changed {
                let bg = row_bg(theme, is_sel, is_hi);
                let _ = window.set_visual_style(
                    slot.row,
                    VisualStyle::default()
                        .with_background(bg)
                        .with_radius(theme.radius.base),
                );
                window.set_state_style(slot.row, row_state_style(theme, bg));
                if sel_changed {
                    window.set_a11y_selected(slot.row, Some(is_sel));
                    let _ = window.set_visual_style(
                        slot.check_icon,
                        VisualStyle::default().with_opacity(if is_sel { 1.0 } else { 0.0 }),
                    );
                    window
                        .set_text_color(slot.label, if is_sel { p.accent } else { p.text_primary });
                    slot.vis_selected.set(is_sel);
                }
                slot.vis_highlighted.set(is_hi);
            }
        }

        need_focus_fallback
    }
}

struct SelectOpenState {
    list: NodeId,
    pid: PopupId,
    vp: NodeId,
    pool: OptionListPool,
    highlighted: Option<usize>,
}

struct SelectState {
    options: Arc<[SelectOption]>,
    selected: Option<usize>,
    disabled: bool,
    open: Option<SelectOpenState>,
}

struct SelectRt {
    placeholder: SmolStr,
    tone: SelectTone,
    min_w: f32,
    max_h: f32,
    popup_side: PopupSide,
    popup_align: PopupAlign,
    anim: bool,
    theme: Arc<Theme>,
    trigger: NodeId,
    trigger_icon_node: Option<NodeId>,
    label_node: Option<NodeId>,
    chevron_node: NodeId,
    on_select: Option<Rc<RefCell<dyn FnMut(usize)>>>,
    state: RefCell<SelectState>,
}

#[derive(Clone)]
pub struct SelectHandle {
    rt: Rc<SelectRt>,
}

impl SelectHandle {
    pub fn root(&self) -> NodeId {
        self.rt.trigger
    }

    pub fn selected(&self) -> Option<usize> {
        self.rt.state.borrow().selected
    }

    pub fn is_open(&self) -> bool {
        self.rt.state.borrow().open.is_some()
    }

    pub fn set_selected(
        &mut self,
        window: &mut Window,
        selected: Option<usize>,
        theme: &Theme,
    ) -> bool {
        if !window.is_alive(self.rt.trigger) {
            return false;
        }
        let (next, vp_info) = {
            let mut st = self.rt.state.borrow_mut();
            let clamped = selected.filter(|&i| i < st.options.len());
            if st.selected == clamped {
                return false;
            }
            st.selected = clamped;
            sync_trigger_display(
                window,
                self.rt.trigger,
                self.rt.label_node,
                self.rt.trigger_icon_node,
                &st.options,
                clamped,
                &self.rt.placeholder,
                theme,
            );
            let vp = st.open.as_ref().map(|o| o.vp);
            (clamped, vp)
        };
        if let Some(vp) = vp_info {
            let (sy, vp_h) = (
                window.scroll_offset(vp).y.0,
                window.scroll_viewport(vp).height.0,
            );
            let mut st = self.rt.state.borrow_mut();
            let options = Arc::clone(&st.options);
            let open = st.open.as_mut().expect("open select");
            open.pool.sync(
                window,
                theme,
                &options,
                None,
                SelectionRef::Single(next),
                open.highlighted,
                sy,
                vp_h,
                None,
            );
        }
        true
    }

    pub fn set_options(
        &mut self,
        window: &mut Window,
        options: Vec<SelectOption>,
        selected: Option<usize>,
        theme: &Theme,
    ) {
        if !window.is_alive(self.rt.trigger) {
            return;
        }
        if self.is_open() {
            let _ = self.close(window);
        }
        let mut st = self.rt.state.borrow_mut();
        st.options = Arc::from(options);
        st.selected = selected.filter(|&i| i < st.options.len());
        sync_trigger_display(
            window,
            self.rt.trigger,
            self.rt.label_node,
            self.rt.trigger_icon_node,
            &st.options,
            st.selected,
            &self.rt.placeholder,
            theme,
        );
    }

    pub fn set_disabled(&mut self, window: &mut Window, disabled: bool, theme: &Theme) -> bool {
        if !window.is_alive(self.rt.trigger) {
            return false;
        }
        let prev = {
            let mut st = self.rt.state.borrow_mut();
            if st.disabled == disabled {
                return false;
            }
            st.disabled = disabled;
            st.open.as_ref().map(|o| o.pid)
        };
        if disabled && let Some(pid) = prev {
            window.dismiss_overlay(pid);
        }
        let open = self.rt.state.borrow().open.is_some();
        apply_trigger_style(window, self.rt.trigger, theme, self.rt.tone, open, disabled);
        true
    }

    pub fn open(&mut self, window: &mut Window, kbd: bool) -> bool {
        try_open_select_popup(&self.rt, window, kbd)
    }

    pub fn close(&mut self, window: &mut Window) -> bool {
        let pid = self.rt.state.borrow().open.as_ref().map(|o| o.pid);
        match pid {
            Some(id) => window.dismiss_overlay(id),
            None => false,
        }
    }
}

widget_struct! {
    pub struct Select {
        placeholder: SmolStr = SmolStr::new_static("Select..."),
        size: ControlSize = ControlSize::Sm,
        tone: SelectTone = SelectTone::Default,
        width: LogicalPx = px(140.0),
        fit_content: bool = false,
        popup_min_width: LogicalPx = px(0.0),
        max_popup_height: LogicalPx = px(280.0),
        popup_side: PopupSide = PopupSide::Bottom,
        popup_align: PopupAlign = PopupAlign::Start,
        leading_icon: Option<IconName> = None,
        icon_only_trigger: bool = false,
        tooltip: Option<SmolStr> = None,
        disabled: bool = false,
        animate_enter: bool = true,
    }
    new(options: Vec<SelectOption> => options: Vec<SelectOption> = options, selected: Option<usize> => selected: Option<usize> = selected)
    setters {
        const disabled: bool;
        into placeholder: SmolStr;
        const size: ControlSize;
        const tone: SelectTone;
        const width: LogicalPx;
        const fit_content: bool;
        const popup_min_width: LogicalPx;
        const max_popup_height: LogicalPx;
        const popup_side: PopupSide;
        const popup_align: PopupAlign;
        const_some leading_icon: IconName;
        const icon_only_trigger: bool;
        into_some tooltip: SmolStr;
        const animate_enter: bool;
    }
}

impl Select {
    mount_opt!(rc SelectHandle, FnMut(usize));

    fn mount_boxed(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        on_select: Option<Rc<RefCell<dyn FnMut(usize)>>>,
    ) -> SelectHandle {
        let p = ctx.theme.palette;
        let trigger_h = self.size.height();
        let trigger_layout = if self.fit_content {
            let (pad_x, gap_x) = if self.icon_only_trigger {
                (px(6.0), px(4.0))
            } else {
                (self.size.pad_x(), ctx.theme.spacing.xs)
            };
            ls().row()
                .height(trigger_h)
                .flex_shrink(0.0)
                .padding(LogicalEdges::xy(pad_x, px(0.0)))
                .align_center()
                .gap(gap_x, px(0.0))
                .overflow_hidden()
        } else {
            row_bar(trigger_h, px(8.0), 6.0)
                .width(self.width)
                .justify_between()
                .overflow_hidden()
        };
        let trigger = ctx.mount_box(parent, trigger_layout, VisualStyle::default());
        if let Some(tip) = &self.tooltip {
            ctx.window.set_tooltip(trigger, Some(tip.clone()));
        }
        let sel_opt = self.selected.and_then(|i| self.options.get(i));
        let sel = sel_opt.map(SelectOption::trigger_text);
        let cur = sel.clone().unwrap_or_else(|| self.placeholder.clone());
        let fg = if sel.is_some() {
            p.text_primary
        } else {
            p.text_muted
        };
        ctx.configure_interactive(
            trigger,
            accesskit::Role::ComboBox,
            cur.clone(),
            sel,
            self.disabled,
            Cursor::Pointer,
        );
        ctx.set_a11y_expanded(trigger, Some(false));
        apply_trigger_style(
            ctx.window,
            trigger,
            &ctx.theme,
            self.tone,
            false,
            self.disabled,
        );
        let (trigger_icon_node, label_node) = if self.icon_only_trigger {
            let icon = sel_opt
                .and_then(|o| o.icon)
                .or(self.leading_icon)
                .unwrap_or(IconName::Activity);
            let icon_node = ctx.icon(trigger, icon, self.size.icon_size().px().0, fg);
            ctx.set_pointer_transparent(icon_node);
            (Some(icon_node), None)
        } else {
            if let Some(icon) = self.leading_icon {
                let lead = ctx.icon(trigger, icon, self.size.icon_size().px().0, p.text_muted);
                ctx.set_pointer_transparent(lead);
            }
            let mut label_ts = ctx.theme.text_style(self.size.text_role(), fg);
            label_ts.wrap = TextWrap::NoWrap;
            label_ts.overflow = TextOverflow::Ellipsis;
            label_ts.max_lines = Some(1);
            let label_layout = if self.fit_content {
                ls().flex_shrink(0.0)
            } else {
                ls().flex_grow(1.0).flex_shrink(1.0).min_width(px(0.0))
            };
            let label_node = ctx.mount_text_styled(trigger, cur, label_ts, label_layout);
            ctx.set_pointer_transparent(label_node);
            (None, Some(label_node))
        };
        let chevron_icon = chevron_for(self.popup_side, false);
        let chevron_node = ctx.icon(trigger, chevron_icon, IconSize::Xs.px().0, p.text_muted);
        ctx.set_pointer_transparent(chevron_node);
        let min_w = if self.fit_content {
            self.popup_min_width.0
        } else {
            self.width.0.max(self.popup_min_width.0)
        };
        let options: Arc<[SelectOption]> = Arc::from(self.options.clone());
        let selected = self.selected.filter(|&i| i < options.len());
        let rt = Rc::new(SelectRt {
            placeholder: self.placeholder.clone(),
            tone: self.tone,
            min_w,
            max_h: self.max_popup_height.0,
            popup_side: self.popup_side,
            popup_align: self.popup_align,
            anim: self.animate_enter,
            theme: Arc::clone(&ctx.theme),
            trigger,
            trigger_icon_node,
            label_node,
            chevron_node,
            on_select,
            state: RefCell::new(SelectState {
                options,
                selected,
                disabled: self.disabled,
                open: None,
            }),
        });
        let rt_click = Rc::clone(&rt);
        ctx.window
            .on_event(trigger, EventPhase::Target, move |ev, win| {
                if !is_activate(&ev.event) {
                    return Propagation::Continue;
                }
                let _ = try_open_select_popup(
                    &rt_click,
                    win,
                    matches!(ev.event, RoutedEvent::KeyDown { .. }),
                );
                Propagation::Stop
            });
        SelectHandle { rt }
    }
}

fn sync_select_open(win: &mut Window, rt: &SelectRt, open: bool) {
    win.set_a11y_expanded(rt.trigger, Some(open));
    let disabled = rt.state.borrow().disabled;
    apply_trigger_style(win, rt.trigger, &rt.theme, rt.tone, open, disabled);
    sync_trigger_chevron(win, rt.chevron_node, rt.popup_side, open, &rt.theme);
    win.mark_scene_dirty();
}

fn set_select_highlight(rt: &Rc<SelectRt>, win: &mut Window, next: usize, focus_kbd: bool) {
    let (vp, row_h, list_max_h, total_h) = {
        let mut st = rt.state.borrow_mut();
        let count = st.options.len();
        let open = st.open.as_mut().expect("open select");
        open.highlighted = Some(next);
        (
            open.vp,
            open.pool.row_h,
            open.pool.list_max_h,
            total_height_for(count, open.pool.row_h),
        )
    };
    ensure_vis_row_visible(win, vp, next, row_h, list_max_h, total_h);
    let (sy, vp_h) = (win.scroll_offset(vp).y.0, win.scroll_viewport(vp).height.0);
    let focus_row = {
        let mut st = rt.state.borrow_mut();
        let options = Arc::clone(&st.options);
        let sel = st.selected;
        let open = st.open.as_mut().expect("open select");
        open.pool.sync(
            win,
            &rt.theme,
            &options,
            None,
            SelectionRef::Single(sel),
            Some(next),
            sy,
            vp_h,
            Some(open.list),
        );
        open.pool.slot_row_for_vis(next)
    };
    let _ = win.focus_node(focus_row, focus_kbd);
}

fn handle_select_list_key(
    rt: &Rc<SelectRt>,
    ev: &DispatchedEvent,
    win: &mut Window,
) -> Propagation {
    let RoutedEvent::KeyDown {
        key, repeat: false, ..
    } = ev.event
    else {
        return Propagation::Continue;
    };
    let (count, cur) = {
        let st = rt.state.borrow();
        let open = st.open.as_ref().expect("open select");
        let cnt = st.options.len();
        let hi = open.highlighted.expect("select highlight").min(cnt - 1);
        (cnt, hi)
    };
    match key {
        KeyCode::ArrowDown => {
            set_select_highlight(rt, win, (cur + 1) % count, true);
            Propagation::Stop
        }
        KeyCode::ArrowUp => {
            set_select_highlight(rt, win, (cur + count - 1) % count, true);
            Propagation::Stop
        }
        KeyCode::Home => {
            set_select_highlight(rt, win, 0, true);
            Propagation::Stop
        }
        KeyCode::End => {
            set_select_highlight(rt, win, count - 1, true);
            Propagation::Stop
        }
        KeyCode::Space | KeyCode::Enter => {
            commit_select_option(rt, win, cur);
            Propagation::Stop
        }
        _ => Propagation::Continue,
    }
}

fn commit_select_option(rt: &Rc<SelectRt>, window: &mut Window, idx: usize) {
    rt.state.borrow_mut().selected = Some(idx);
    {
        let st = rt.state.borrow();
        sync_trigger_display(
            window,
            rt.trigger,
            rt.label_node,
            rt.trigger_icon_node,
            &st.options,
            Some(idx),
            &rt.placeholder,
            &rt.theme,
        );
    }
    let pid = rt.state.borrow().open.as_ref().expect("open select").pid;
    window.dismiss_overlay(pid);
    if let Some(cb) = &rt.on_select {
        (cb.borrow_mut())(idx);
    }
}

fn try_open_select_popup(rt: &Rc<SelectRt>, window: &mut Window, from_kb: bool) -> bool {
    let (options, selected) = {
        let st = rt.state.borrow();
        if !window.is_alive(rt.trigger) || st.disabled || st.open.is_some() || st.options.is_empty()
        {
            return false;
        }
        (Arc::clone(&st.options), st.selected)
    };
    let anchor = window.node_screen_rect(rt.trigger);
    let popup_w = rt.min_w.max(anchor.size.width.0);
    let vp_max_h = (window.viewport().height.0 - 16.0).max(80.0);
    let max_h = rt.max_h.min(vp_max_h).max(80.0);
    let list_max_h = (max_h - 8.0).max(40.0);
    let row_h = rt.theme.chrome.row_height.0;
    let init_hi = selected.unwrap_or(0).min(options.len() - 1);
    let init_scroll_y = initial_scroll_y(options.len(), init_hi, row_h, list_max_h);
    let vis = rt
        .theme
        .overlay_surface_visual(OverlaySurfaceRole::GlassFloating);
    let lay = ls()
        .column()
        .absolute()
        .inset_xy(
            anchor.origin.x,
            px(anchor.origin.y.0 + anchor.size.height.0 + 4.0),
        )
        .width(px(popup_w))
        .max_size(px(popup_w), px(max_h))
        .padding(LogicalEdges::all(rt.theme.spacing.xs))
        .overflow_hidden();
    let rt_dis = Rc::clone(rt);
    let (pid, list, vp, pool) = {
        let mut ctx = UiContext::new(window, Arc::clone(&rt.theme));
        let (pid, list) = ctx.open_floating_overlay(
            Some(rt.trigger),
            Some(rt.trigger),
            PopupKind::Popover,
            Some(PopupPlacement {
                anchor,
                side: rt.popup_side,
                align: rt.popup_align,
                offset: 4.0,
                margin: 6.0,
            }),
            true,
            lay,
            vis,
            Some(Box::new(move |_, win| {
                let open = rt_dis.state.borrow_mut().open.take().expect("open select");
                OverlayTransition::animate_exit_and_remove(
                    win,
                    open.list,
                    &rt_dis.theme,
                    overlay_dir(rt_dis.popup_side),
                );
                sync_select_open(win, &rt_dis, false);
            })),
        );
        let (_, vp) = ScrollArea::new()
            .always_visible(true)
            .layout(
                ls().column()
                    .width_percent(1.0)
                    .max_size(px(popup_w), px(list_max_h)),
            )
            .mount(&mut ctx, list);
        if rt.anim {
            OverlayTransition::animate_enter(&mut ctx, list, overlay_dir(rt.popup_side));
        }
        ctx.set_a11y(list, accesskit::Role::ListBox, "options", None);
        ctx.set_focusable(list, FocusPolicy::PointerOnly);

        let rt_pick = Rc::clone(rt);
        let pool = OptionListPool::mount(
            &mut ctx,
            vp,
            &options,
            list_max_h,
            None,
            Rc::new(move |opt_idx, win| {
                commit_select_option(&rt_pick, win, opt_idx);
            }),
        );

        let rt_scroll = Rc::clone(rt);
        ctx.window.on_scroll_change(vp, move |state, win| {
            let (sy, vp_h) = (state.offset.y.0, state.viewport.height.0);
            let fallback = {
                let mut st = rt_scroll.state.borrow_mut();
                let opts = Arc::clone(&st.options);
                let sel = st.selected;
                let Some(open) = st.open.as_mut() else {
                    return;
                };
                if open.pool.sync(
                    win,
                    &rt_scroll.theme,
                    &opts,
                    None,
                    SelectionRef::Single(sel),
                    open.highlighted,
                    sy,
                    vp_h,
                    Some(open.list),
                ) {
                    Some(open.list)
                } else {
                    None
                }
            };
            if let Some(fb) = fallback {
                let _ = win.focus_node(fb, false);
            }
        });

        for phase in [EventPhase::Target, EventPhase::Bubble] {
            let rt_key = Rc::clone(rt);
            ctx.window.on_event(list, phase, move |ev, win| {
                handle_select_list_key(&rt_key, ev, win)
            });
        }
        (pid, list, vp, pool)
    };
    rt.state.borrow_mut().open = Some(SelectOpenState {
        list,
        pid,
        vp,
        pool,
        highlighted: Some(init_hi),
    });
    window.restore_scroll_offset(vp, LogicalPoint::new(px(0.0), px(init_scroll_y)));
    let focus_row = rt
        .state
        .borrow()
        .open
        .as_ref()
        .expect("open select")
        .pool
        .slot_row_for_vis(init_hi);
    let _ = window.focus_node(focus_row, from_kb);
    sync_select_open(window, rt, true);
    true
}

struct ComboboxOpenState {
    panel: NodeId,
    pid: PopupId,
    vp: NodeId,
    search_text_node: NodeId,
    pool: OptionListPool,
    filtered_indices: Vec<usize>,
    needle_buf: SmallVec<[u8; 64]>,
    last_query: String,
    highlighted: Option<usize>,
}

struct ComboboxState {
    options: Arc<[SelectOption]>,
    selected: Option<usize>,
    disabled: bool,
    open: Option<ComboboxOpenState>,
}

struct ComboboxRt {
    placeholder: SmolStr,
    search_placeholder: SmolStr,
    empty_label: SmolStr,
    tone: SelectTone,
    min_w: f32,
    max_h: f32,
    popup_side: PopupSide,
    popup_align: PopupAlign,
    anim: bool,
    theme: Arc<Theme>,
    trigger: NodeId,
    trigger_icon_node: Option<NodeId>,
    label_node: Option<NodeId>,
    chevron_node: NodeId,
    on_select: Option<Rc<RefCell<dyn FnMut(usize)>>>,
    state: RefCell<ComboboxState>,
}

#[derive(Clone)]
pub struct ComboboxHandle {
    rt: Rc<ComboboxRt>,
}

impl ComboboxHandle {
    pub fn root(&self) -> NodeId {
        self.rt.trigger
    }

    pub fn selected(&self) -> Option<usize> {
        self.rt.state.borrow().selected
    }

    pub fn is_open(&self) -> bool {
        self.rt.state.borrow().open.is_some()
    }

    pub fn set_selected(
        &mut self,
        window: &mut Window,
        selected: Option<usize>,
        theme: &Theme,
    ) -> bool {
        if !window.is_alive(self.rt.trigger) {
            return false;
        }
        let (next, vp_info) = {
            let mut st = self.rt.state.borrow_mut();
            let clamped = selected.filter(|&i| i < st.options.len());
            if st.selected == clamped {
                return false;
            }
            st.selected = clamped;
            sync_trigger_display(
                window,
                self.rt.trigger,
                self.rt.label_node,
                self.rt.trigger_icon_node,
                &st.options,
                clamped,
                &self.rt.placeholder,
                theme,
            );
            let vp = st.open.as_ref().map(|o| o.vp);
            (clamped, vp)
        };
        if let Some(vp) = vp_info {
            let (sy, vp_h) = (
                window.scroll_offset(vp).y.0,
                window.scroll_viewport(vp).height.0,
            );
            let mut st = self.rt.state.borrow_mut();
            let options = Arc::clone(&st.options);
            let open = st.open.as_mut().expect("open combobox");
            open.pool.sync(
                window,
                theme,
                &options,
                Some(&open.filtered_indices),
                SelectionRef::Single(next),
                open.highlighted,
                sy,
                vp_h,
                None,
            );
        }
        true
    }

    pub fn set_options(
        &mut self,
        window: &mut Window,
        options: Vec<SelectOption>,
        selected: Option<usize>,
        theme: &Theme,
    ) {
        if !window.is_alive(self.rt.trigger) {
            return;
        }
        if self.is_open() {
            let _ = self.close(window);
        }
        let mut st = self.rt.state.borrow_mut();
        st.options = Arc::from(options);
        st.selected = selected.filter(|&i| i < st.options.len());
        sync_trigger_display(
            window,
            self.rt.trigger,
            self.rt.label_node,
            self.rt.trigger_icon_node,
            &st.options,
            st.selected,
            &self.rt.placeholder,
            theme,
        );
    }

    pub fn set_disabled(&mut self, window: &mut Window, disabled: bool, theme: &Theme) -> bool {
        if !window.is_alive(self.rt.trigger) {
            return false;
        }
        let pid = {
            let mut st = self.rt.state.borrow_mut();
            if st.disabled == disabled {
                return false;
            }
            st.disabled = disabled;
            st.open.as_ref().map(|o| o.pid)
        };
        if disabled && let Some(id) = pid {
            window.dismiss_overlay(id);
        }
        let open = self.rt.state.borrow().open.is_some();
        apply_trigger_style(window, self.rt.trigger, theme, self.rt.tone, open, disabled);
        true
    }

    pub fn open(&mut self, window: &mut Window, _kbd: bool) -> bool {
        try_open_combobox_popup(&self.rt, window)
    }

    pub fn close(&mut self, window: &mut Window) -> bool {
        let pid = self.rt.state.borrow().open.as_ref().map(|o| o.pid);
        match pid {
            Some(id) => window.dismiss_overlay(id),
            None => false,
        }
    }
}

widget_struct! {
    pub struct Combobox {
        placeholder: SmolStr = SmolStr::new_static("Select..."),
        search_placeholder: SmolStr = SmolStr::new_static("Filter options..."),
        empty_label: SmolStr = SmolStr::new_static("No matching options"),
        size: ControlSize = ControlSize::Sm,
        tone: SelectTone = SelectTone::Default,
        width: LogicalPx = px(200.0),
        popup_min_width: LogicalPx = px(240.0),
        max_popup_height: LogicalPx = px(320.0),
        popup_side: PopupSide = PopupSide::Bottom,
        popup_align: PopupAlign = PopupAlign::Start,
        leading_icon: Option<IconName> = None,
        tooltip: Option<SmolStr> = None,
        disabled: bool = false,
        animate_enter: bool = true,
    }
    new(options: Vec<SelectOption> => options: Vec<SelectOption> = options, selected: Option<usize> => selected: Option<usize> = selected)
    setters {
        const disabled: bool;
        into placeholder: SmolStr;
        into search_placeholder: SmolStr;
        into empty_label: SmolStr;
        const size: ControlSize;
        const tone: SelectTone;
        const width: LogicalPx;
        const popup_min_width: LogicalPx;
        const max_popup_height: LogicalPx;
        const popup_side: PopupSide;
        const popup_align: PopupAlign;
        const_some leading_icon: IconName;
        into_some tooltip: SmolStr;
        const animate_enter: bool;
    }
}

impl Combobox {
    mount_opt!(rc ComboboxHandle, FnMut(usize));

    fn mount_boxed(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        on_select: Option<Rc<RefCell<dyn FnMut(usize)>>>,
    ) -> ComboboxHandle {
        let p = ctx.theme.palette;
        let trigger = ctx.mount_box(
            parent,
            row_bar(self.size.height(), px(8.0), 6.0)
                .width(self.width)
                .justify_between()
                .overflow_hidden(),
            VisualStyle::default(),
        );
        if let Some(tip) = &self.tooltip {
            ctx.window.set_tooltip(trigger, Some(tip.clone()));
        }
        let sel_opt = self.selected.and_then(|i| self.options.get(i));
        let sel = sel_opt.map(SelectOption::trigger_text);
        let cur = sel.clone().unwrap_or_else(|| self.placeholder.clone());
        let fg = if sel.is_some() {
            p.text_primary
        } else {
            p.text_muted
        };
        ctx.configure_interactive(
            trigger,
            accesskit::Role::ComboBox,
            cur.clone(),
            sel,
            self.disabled,
            Cursor::Pointer,
        );
        ctx.set_a11y_expanded(trigger, Some(false));
        apply_trigger_style(
            ctx.window,
            trigger,
            &ctx.theme,
            self.tone,
            false,
            self.disabled,
        );
        let trigger_icon_node = self.leading_icon.map(|icon| {
            let lead = ctx.icon(trigger, icon, self.size.icon_size().px().0, p.text_muted);
            ctx.set_pointer_transparent(lead);
            lead
        });
        let mut label_ts = ctx.theme.text_style(self.size.text_role(), fg);
        label_ts.wrap = TextWrap::NoWrap;
        label_ts.overflow = TextOverflow::Ellipsis;
        label_ts.max_lines = Some(1);
        let label_node = ctx.mount_text_styled(
            trigger,
            cur,
            label_ts,
            ls().flex_grow(1.0).flex_shrink(1.0).min_width(px(0.0)),
        );
        ctx.set_pointer_transparent(label_node);
        let chevron_icon = chevron_for(self.popup_side, false);
        let chevron_node = ctx.icon(trigger, chevron_icon, IconSize::Xs.px().0, p.text_muted);
        ctx.set_pointer_transparent(chevron_node);
        let options: Arc<[SelectOption]> = Arc::from(self.options.clone());
        let selected = self.selected.filter(|&i| i < options.len());
        let rt = Rc::new(ComboboxRt {
            placeholder: self.placeholder.clone(),
            search_placeholder: self.search_placeholder.clone(),
            empty_label: self.empty_label.clone(),
            tone: self.tone,
            min_w: self.width.0.max(self.popup_min_width.0),
            max_h: self.max_popup_height.0,
            popup_side: self.popup_side,
            popup_align: self.popup_align,
            anim: self.animate_enter,
            theme: Arc::clone(&ctx.theme),
            trigger,
            trigger_icon_node,
            label_node: Some(label_node),
            chevron_node,
            on_select,
            state: RefCell::new(ComboboxState {
                options,
                selected,
                disabled: self.disabled,
                open: None,
            }),
        });
        let rt_click = Rc::clone(&rt);
        ctx.window
            .on_event(trigger, EventPhase::Target, move |ev, win| {
                if !is_activate(&ev.event) {
                    return Propagation::Continue;
                }
                let _ = try_open_combobox_popup(&rt_click, win);
                Propagation::Stop
            });
        ComboboxHandle { rt }
    }
}

fn sync_combo_open(win: &mut Window, rt: &ComboboxRt, open: bool) {
    win.set_a11y_expanded(rt.trigger, Some(open));
    let disabled = rt.state.borrow().disabled;
    apply_trigger_style(win, rt.trigger, &rt.theme, rt.tone, open, disabled);
    sync_trigger_chevron(win, rt.chevron_node, rt.popup_side, open, &rt.theme);
    win.mark_scene_dirty();
}

fn set_combobox_highlight(rt: &Rc<ComboboxRt>, win: &mut Window, next: usize) {
    let (vp, row_h, list_max_h, total_h) = {
        let mut st = rt.state.borrow_mut();
        let open = st.open.as_mut().expect("open combobox");
        let count = open.filtered_indices.len();
        open.highlighted = Some(next);
        (
            open.vp,
            open.pool.row_h,
            open.pool.list_max_h,
            total_height_for(count, open.pool.row_h),
        )
    };
    ensure_vis_row_visible(win, vp, next, row_h, list_max_h, total_h);
    let (sy, vp_h) = (win.scroll_offset(vp).y.0, win.scroll_viewport(vp).height.0);
    let mut st = rt.state.borrow_mut();
    let options = Arc::clone(&st.options);
    let sel = st.selected;
    let open = st.open.as_mut().expect("open combobox");
    open.pool.sync(
        win,
        &rt.theme,
        &options,
        Some(&open.filtered_indices),
        SelectionRef::Single(sel),
        Some(next),
        sy,
        vp_h,
        None,
    );
}

fn commit_combobox_option(rt: &Rc<ComboboxRt>, window: &mut Window, idx: usize) {
    rt.state.borrow_mut().selected = Some(idx);
    {
        let st = rt.state.borrow();
        sync_trigger_display(
            window,
            rt.trigger,
            rt.label_node,
            rt.trigger_icon_node,
            &st.options,
            Some(idx),
            &rt.placeholder,
            &rt.theme,
        );
    }
    let pid = rt.state.borrow().open.as_ref().expect("open combobox").pid;
    window.dismiss_overlay(pid);
    if let Some(cb) = &rt.on_select {
        (cb.borrow_mut())(idx);
    }
}

fn sync_combobox_query(rt: &Rc<ComboboxRt>, win: &mut Window) {
    let changed = {
        let mut st = rt.state.borrow_mut();
        let options = Arc::clone(&st.options);
        let selected = st.selected;
        let Some(open) = st.open.as_mut() else {
            return;
        };
        let cur_q = win
            .editor(open.search_text_node)
            .map_or("", |e| e.buffer.as_str());
        if open.last_query == cur_q {
            return;
        }
        open.last_query.clear();
        open.last_query.push_str(cur_q);
        filter_option_indices_into(
            &options,
            &open.last_query,
            &mut open.needle_buf,
            &mut open.filtered_indices,
        );
        let new_hi = selected
            .and_then(|s| open.filtered_indices.iter().position(|&idx| idx == s))
            .or_else(|| (!open.filtered_indices.is_empty()).then_some(0));
        open.highlighted = new_hi;
        let count = open.filtered_indices.len();
        (
            open.vp,
            open.pool.row_h,
            open.pool.list_max_h,
            total_height_for(count, open.pool.row_h),
            new_hi,
        )
    };
    let (vp, row_h, list_max_h, total_h, new_hi) = changed;
    if win.scroll_offset(vp).y.0 > 0.0 {
        if win.scroll_viewport(vp).height.0 > 0.0 {
            let _ = win.set_scroll_offset(vp, LogicalPoint::ZERO);
        } else {
            win.restore_scroll_offset(vp, LogicalPoint::ZERO);
        }
    }
    if let Some(hi) = new_hi {
        ensure_vis_row_visible(win, vp, hi, row_h, list_max_h, total_h);
    }
    let (sy, vp_h) = (win.scroll_offset(vp).y.0, win.scroll_viewport(vp).height.0);
    let mut st = rt.state.borrow_mut();
    let options = Arc::clone(&st.options);
    let sel = st.selected;
    let open = st.open.as_mut().expect("open combobox");
    open.pool.sync(
        win,
        &rt.theme,
        &options,
        Some(&open.filtered_indices),
        SelectionRef::Single(sel),
        open.highlighted,
        sy,
        vp_h,
        None,
    );
}

fn try_open_combobox_popup(rt: &Rc<ComboboxRt>, window: &mut Window) -> bool {
    let (options, selected) = {
        let st = rt.state.borrow();
        if !window.is_alive(rt.trigger) || st.disabled || st.open.is_some() || st.options.is_empty()
        {
            return false;
        }
        (Arc::clone(&st.options), st.selected)
    };
    let anchor = window.node_screen_rect(rt.trigger);
    let popup_w = rt.min_w.max(anchor.size.width.0);
    let vp_max_h = (window.viewport().height.0 - 16.0).max(120.0);
    let max_h = rt.max_h.min(vp_max_h).max(120.0);
    let list_max_h = (max_h - 44.0).max(60.0);
    let row_h = rt.theme.chrome.row_height.0;
    let filtered_indices: Vec<usize> = (0..options.len()).collect();
    let init_hi = selected.unwrap_or(0);
    let init_scroll_y = initial_scroll_y(filtered_indices.len(), init_hi, row_h, list_max_h);
    let vis = rt
        .theme
        .overlay_surface_visual(OverlaySurfaceRole::GlassFloating);
    let lay = ls()
        .column()
        .absolute()
        .inset_xy(
            anchor.origin.x,
            px(anchor.origin.y.0 + anchor.size.height.0 + 4.0),
        )
        .width(px(popup_w))
        .max_size(px(popup_w), px(max_h))
        .padding(LogicalEdges::all(rt.theme.spacing.xs))
        .gap(px(0.0), rt.theme.spacing.xs)
        .overflow_hidden();
    let rt_dis = Rc::clone(rt);
    let (pid, panel, vp, st_node, pool) = {
        let mut ctx = UiContext::new(window, Arc::clone(&rt.theme));
        let (pid, panel) = ctx.open_floating_overlay(
            Some(rt.trigger),
            Some(rt.trigger),
            PopupKind::Popover,
            Some(PopupPlacement {
                anchor,
                side: rt.popup_side,
                align: rt.popup_align,
                offset: 4.0,
                margin: 6.0,
            }),
            true,
            lay,
            vis,
            Some(Box::new(move |_, win| {
                let open = rt_dis
                    .state
                    .borrow_mut()
                    .open
                    .take()
                    .expect("open combobox");
                OverlayTransition::animate_exit_and_remove(
                    win,
                    open.panel,
                    &rt_dis.theme,
                    overlay_dir(rt_dis.popup_side),
                );
                sync_combo_open(win, &rt_dis, false);
            })),
        );
        if rt.anim {
            OverlayTransition::animate_enter(&mut ctx, panel, overlay_dir(rt.popup_side));
        }
        ctx.set_a11y(panel, accesskit::Role::ListBox, "searchable options", None);
        let search_handle = SearchInput::new("")
            .placeholder(rt.search_placeholder.clone())
            .size(ControlSize::Sm)
            .mount(&mut ctx, panel);
        let (_, vp) = ScrollArea::new()
            .always_visible(true)
            .layout(
                ls().column()
                    .width_percent(1.0)
                    .max_size(px(popup_w), px(list_max_h)),
            )
            .mount(&mut ctx, panel);

        let rt_pick = Rc::clone(rt);
        let pool = OptionListPool::mount(
            &mut ctx,
            vp,
            &options,
            list_max_h,
            Some(rt.empty_label.clone()),
            Rc::new(move |opt_idx, win| {
                commit_combobox_option(&rt_pick, win, opt_idx);
            }),
        );

        let rt_scroll = Rc::clone(rt);
        ctx.window.on_scroll_change(vp, move |state, win| {
            let (sy, vp_h) = (state.offset.y.0, state.viewport.height.0);
            let mut st = rt_scroll.state.borrow_mut();
            let opts = Arc::clone(&st.options);
            let sel = st.selected;
            let open = st.open.as_mut().expect("open combobox");
            open.pool.sync(
                win,
                &rt_scroll.theme,
                &opts,
                Some(&open.filtered_indices),
                SelectionRef::Single(sel),
                open.highlighted,
                sy,
                vp_h,
                None,
            );
        });

        let st_node = search_handle.text_node();
        let clear_node = search_handle.clear_button();
        let rt_panel = Rc::clone(rt);
        ctx.window
            .on_event(panel, EventPhase::Bubble, move |_, win| {
                sync_combobox_query(&rt_panel, win);
                Propagation::Continue
            });
        let rt_clear = Rc::clone(rt);
        ctx.window
            .on_event(clear_node, EventPhase::Target, move |_, win| {
                sync_combobox_query(&rt_clear, win);
                Propagation::Continue
            });
        let rt_key = Rc::clone(rt);
        ctx.window
            .on_event(st_node, EventPhase::Target, move |ev, win| {
                sync_combobox_query(&rt_key, win);
                let RoutedEvent::KeyDown { key, .. } = ev.event else {
                    return Propagation::Continue;
                };
                let (count, hi, commit_idx) = {
                    let st = rt_key.state.borrow();
                    let Some(open) = st.open.as_ref() else {
                        return Propagation::Continue;
                    };
                    let cnt = open.filtered_indices.len();
                    let h = open.highlighted.unwrap_or(0);
                    let real = open.filtered_indices.get(h).copied();
                    (cnt, h, real)
                };
                match key {
                    KeyCode::ArrowDown if count > 0 => {
                        set_combobox_highlight(&rt_key, win, (hi + 1) % count);
                        Propagation::Stop
                    }
                    KeyCode::ArrowUp if count > 0 => {
                        set_combobox_highlight(&rt_key, win, (hi + count - 1) % count);
                        Propagation::Stop
                    }
                    KeyCode::Enter => {
                        if let Some(idx) = commit_idx {
                            commit_combobox_option(&rt_key, win, idx);
                        }
                        Propagation::Stop
                    }
                    _ => Propagation::Continue,
                }
            });
        (pid, panel, vp, st_node, pool)
    };
    rt.state.borrow_mut().open = Some(ComboboxOpenState {
        panel,
        pid,
        vp,
        search_text_node: st_node,
        pool,
        filtered_indices,
        needle_buf: SmallVec::new(),
        last_query: String::new(),
        highlighted: Some(init_hi),
    });
    window.restore_scroll_offset(vp, LogicalPoint::new(px(0.0), px(init_scroll_y)));
    let _ = window.focus_node(st_node, false);
    sync_combo_open(window, rt, true);
    true
}

#[derive(Clone, Copy)]
struct MultiTriggerNodes {
    trigger: NodeId,
    label_node: NodeId,
    count_badge: NodeId,
    count_badge_text: NodeId,
    clear_btn: Option<NodeId>,
    chevron_node: NodeId,
}

#[derive(Clone, Copy)]
struct MultiTriggerCache {
    valid: bool,
    first_opt: Option<usize>,
    extra_count: usize,
    clear_visible: bool,
    has_selection: bool,
}

struct MultiSearchSpec {
    search_placeholder: SmolStr,
    empty_label: SmolStr,
}

struct MultiOpenState {
    root_panel: NodeId,
    pid: PopupId,
    vp: NodeId,
    search_text_node: Option<NodeId>,
    pool: OptionListPool,
    filtered_indices: Vec<usize>,
    needle_buf: SmallVec<[u8; 64]>,
    last_query: String,
    highlighted: Option<usize>,
}

struct MultiState {
    options: Arc<[SelectOption]>,
    selection: MultiSelection,
    disabled: bool,
    trigger_cache: MultiTriggerCache,
    open: Option<MultiOpenState>,
}

struct MultiRt {
    placeholder: SmolStr,
    search: Option<MultiSearchSpec>,
    tone: SelectTone,
    fit_content: bool,
    min_w: f32,
    max_h: f32,
    popup_side: PopupSide,
    popup_align: PopupAlign,
    anim: bool,
    theme: Arc<Theme>,
    nodes: MultiTriggerNodes,
    on_change: Option<Rc<RefCell<dyn FnMut(&[usize])>>>,
    state: RefCell<MultiState>,
}

const MULTI_BADGE_HEIGHT_PX: f32 = 16.0;
const MULTI_CLEAR_DIM_PX: f32 = 16.0;

fn count_badge_layout(theme: &Theme) -> LayoutStyle {
    ls().row()
        .height(px(MULTI_BADGE_HEIGHT_PX))
        .padding(LogicalEdges::xy(theme.spacing.xs, px(0.0)))
        .align_center()
        .justify_center()
        .flex_shrink(0.0)
}

fn clear_btn_layout() -> LayoutStyle {
    ls().row()
        .size(px(MULTI_CLEAR_DIM_PX), px(MULTI_CLEAR_DIM_PX))
        .align_center()
        .justify_center()
        .flex_shrink(0.0)
}

fn join_selected_values(options: &[SelectOption], indices: &[usize]) -> Option<SmolStr> {
    match indices {
        [] => None,
        [only] => Some(options[*only].trigger_text()),
        many => {
            let mut buf = String::new();
            for (pos, &idx) in many.iter().enumerate() {
                if pos > 0 {
                    buf.push_str(", ");
                }
                buf.push_str(options[idx].trigger_str());
            }
            Some(SmolStr::from(buf))
        }
    }
}

fn sync_multi_trigger_state(window: &mut Window, rt: &MultiRt, st: &mut MultiState, theme: &Theme) {
    let p = theme.palette;
    let indices = st.selection.as_slice();
    let len = st.selection.len();
    let first_opt = indices.first().copied();
    let extra_count = len.saturating_sub(1);
    let has_selection = !st.selection.is_empty();
    let clear_visible = rt.nodes.clear_btn.is_some() && !st.disabled && has_selection;

    let label_text = first_opt
        .map(|i| st.options[i].trigger_text())
        .unwrap_or_else(|| rt.placeholder.clone());
    let fg = if has_selection {
        p.text_primary
    } else {
        p.text_muted
    };

    let cache = st.trigger_cache;
    if !cache.valid || cache.first_opt != first_opt || cache.has_selection != has_selection {
        let mut c = window
            .text_content(rt.nodes.label_node)
            .cloned()
            .expect("multi trigger label");
        c.text = label_text.clone();
        c.version = c.version.wrapping_add(1);
        c.style_override
            .as_mut()
            .expect("multi trigger text style")
            .color = fg;
        if rt.fit_content {
            window.set_text_content(rt.nodes.label_node, c);
        } else {
            window.set_text_content_paint_only(rt.nodes.label_node, c);
        }
    }

    if cache.extra_count != extra_count {
        let was_vis = cache.extra_count > 0;
        if extra_count > 0 {
            let badge_txt = format_smolstr!("+{extra_count}");
            if !was_vis {
                let _ = window.set_layout_style(rt.nodes.count_badge, count_badge_layout(theme));
                let _ = window.set_text(rt.nodes.count_badge_text, badge_txt);
            } else if cache.extra_count.ilog10() == extra_count.ilog10() {
                let _ = window.set_text_paint_only(rt.nodes.count_badge_text, badge_txt);
            } else {
                let _ = window.set_text(rt.nodes.count_badge_text, badge_txt);
            }
        } else {
            let _ = window.set_layout_style(rt.nodes.count_badge, ls().display_none());
        }
    }

    if let Some(clear_btn) = rt.nodes.clear_btn
        && cache.clear_visible != clear_visible
    {
        let lay = if clear_visible {
            clear_btn_layout()
        } else {
            ls().display_none()
        };
        let _ = window.set_layout_style(clear_btn, lay);
    }

    let a11y_label = if extra_count > 0 {
        format_smolstr!("{} +{}", label_text, extra_count)
    } else {
        label_text
    };
    let a11y_value = join_selected_values(&st.options, indices);
    window.set_a11y_value(rt.nodes.trigger, a11y_value);
    window.set_a11y_label(rt.nodes.trigger, a11y_label);

    st.trigger_cache = MultiTriggerCache {
        valid: true,
        first_opt,
        extra_count,
        clear_visible,
        has_selection,
    };
}

fn sync_multi_open_pool(window: &mut Window, rt: &MultiRt, theme: &Theme) {
    let vp_opt = rt.state.borrow().open.as_ref().map(|o| o.vp);
    let Some(vp) = vp_opt else {
        return;
    };
    let (sy, vp_h) = (
        window.scroll_offset(vp).y.0,
        window.scroll_viewport(vp).height.0,
    );
    let mut st = rt.state.borrow_mut();
    let options = Arc::clone(&st.options);
    let selection = MultiSelection::new(0, Vec::new());
    let sel_moved = std::mem::replace(&mut st.selection, selection);
    let is_search = rt.search.is_some();
    let open = st.open.as_mut().expect("open multi");
    let visible_indices = if is_search {
        Some(open.filtered_indices.as_slice())
    } else {
        None
    };
    open.pool.sync(
        window,
        theme,
        &options,
        visible_indices,
        SelectionRef::Multi(&sel_moved),
        open.highlighted,
        sy,
        vp_h,
        None,
    );
    st.selection = sel_moved;
}

fn sync_multi_open(win: &mut Window, rt: &MultiRt, open: bool) {
    win.set_a11y_expanded(rt.nodes.trigger, Some(open));
    let disabled = rt.state.borrow().disabled;
    apply_trigger_style(win, rt.nodes.trigger, &rt.theme, rt.tone, open, disabled);
    sync_trigger_chevron(win, rt.nodes.chevron_node, rt.popup_side, open, &rt.theme);
    win.mark_scene_dirty();
}

fn fire_multi_on_change(rt: &Rc<MultiRt>) {
    let Some(cb) = &rt.on_change else {
        return;
    };
    let snapshot: SmallVec<[usize; 16]> = rt
        .state
        .borrow()
        .selection
        .as_slice()
        .iter()
        .copied()
        .collect();
    (cb.borrow_mut())(snapshot.as_slice());
}

fn toggle_multi_from_ui(
    rt: &Rc<MultiRt>,
    window: &mut Window,
    opt_idx: usize,
    refocus_search: bool,
) {
    let search_node = {
        let mut st = rt.state.borrow_mut();
        let _ = st.selection.toggle(opt_idx);
        sync_multi_trigger_state(window, rt, &mut st, &rt.theme);
        if refocus_search {
            st.open.as_ref().and_then(|o| o.search_text_node)
        } else {
            None
        }
    };
    sync_multi_open_pool(window, rt, &rt.theme);
    if let Some(sn) = search_node {
        let _ = window.focus_node(sn, false);
    }
    fire_multi_on_change(rt);
}

fn clear_multi_from_ui(rt: &Rc<MultiRt>, window: &mut Window) {
    let _ = rt.clear(window, &rt.theme);
    fire_multi_on_change(rt);
}

fn set_multi_highlight(rt: &Rc<MultiRt>, win: &mut Window, next: usize, focus_row: bool) {
    let (vp, row_h, list_max_h, total_h) = {
        let mut st = rt.state.borrow_mut();
        let opt_len = st.options.len();
        let is_search = rt.search.is_some();
        let open = st.open.as_mut().expect("open multi");
        let count = if is_search {
            open.filtered_indices.len()
        } else {
            opt_len
        };
        open.highlighted = Some(next);
        (
            open.vp,
            open.pool.row_h,
            open.pool.list_max_h,
            total_height_for(count, open.pool.row_h),
        )
    };
    ensure_vis_row_visible(win, vp, next, row_h, list_max_h, total_h);
    sync_multi_open_pool(win, rt, &rt.theme);
    if focus_row {
        let row_node = rt
            .state
            .borrow()
            .open
            .as_ref()
            .expect("open multi")
            .pool
            .slot_row_for_vis(next);
        let _ = win.focus_node(row_node, true);
    }
}

fn handle_multi_list_key(rt: &Rc<MultiRt>, ev: &DispatchedEvent, win: &mut Window) -> Propagation {
    let RoutedEvent::KeyDown {
        key, repeat: false, ..
    } = ev.event
    else {
        return Propagation::Continue;
    };
    let (count, cur) = {
        let st = rt.state.borrow();
        let open = st.open.as_ref().expect("open multi");
        let cnt = st.options.len();
        let hi = open.highlighted.expect("multi highlight").min(cnt - 1);
        (cnt, hi)
    };
    match key {
        KeyCode::ArrowDown => {
            set_multi_highlight(rt, win, (cur + 1) % count, true);
            Propagation::Stop
        }
        KeyCode::ArrowUp => {
            set_multi_highlight(rt, win, (cur + count - 1) % count, true);
            Propagation::Stop
        }
        KeyCode::Home => {
            set_multi_highlight(rt, win, 0, true);
            Propagation::Stop
        }
        KeyCode::End => {
            set_multi_highlight(rt, win, count - 1, true);
            Propagation::Stop
        }
        KeyCode::Space | KeyCode::Enter => {
            toggle_multi_from_ui(rt, win, cur, false);
            Propagation::Stop
        }
        _ => Propagation::Continue,
    }
}

fn sync_multi_query(rt: &Rc<MultiRt>, win: &mut Window) {
    let changed = {
        let mut st = rt.state.borrow_mut();
        let options = Arc::clone(&st.options);
        let sel_moved = std::mem::replace(&mut st.selection, MultiSelection::new(0, Vec::new()));
        let open = st.open.as_mut().expect("open multi");
        let st_node = open.search_text_node.expect("search node");
        let cur_q = win.editor(st_node).map_or("", |e| e.buffer.as_str());
        let out = if open.last_query == cur_q {
            None
        } else {
            open.last_query.clear();
            open.last_query.push_str(cur_q);
            filter_option_indices_into(
                &options,
                &open.last_query,
                &mut open.needle_buf,
                &mut open.filtered_indices,
            );
            let new_hi = open
                .filtered_indices
                .iter()
                .position(|&idx| sel_moved.contains(idx))
                .or_else(|| (!open.filtered_indices.is_empty()).then_some(0));
            open.highlighted = new_hi;
            let count = open.filtered_indices.len();
            Some((
                open.vp,
                open.pool.row_h,
                open.pool.list_max_h,
                total_height_for(count, open.pool.row_h),
                new_hi,
            ))
        };
        st.selection = sel_moved;
        out
    };
    let Some((vp, row_h, list_max_h, total_h, new_hi)) = changed else {
        return;
    };
    if win.scroll_offset(vp).y.0 > 0.0 {
        if win.scroll_viewport(vp).height.0 > 0.0 {
            let _ = win.set_scroll_offset(vp, LogicalPoint::ZERO);
        } else {
            win.restore_scroll_offset(vp, LogicalPoint::ZERO);
        }
    }
    if let Some(hi) = new_hi {
        ensure_vis_row_visible(win, vp, hi, row_h, list_max_h, total_h);
    }
    sync_multi_open_pool(win, rt, &rt.theme);
}

fn try_open_multi_popup(rt: &Rc<MultiRt>, window: &mut Window, from_kb: bool) -> bool {
    let (options, init_first) = {
        let st = rt.state.borrow();
        if !window.is_alive(rt.nodes.trigger)
            || st.disabled
            || st.open.is_some()
            || st.options.is_empty()
        {
            return false;
        }
        (Arc::clone(&st.options), st.selection.first())
    };
    let anchor = window.node_screen_rect(rt.nodes.trigger);
    let popup_w = rt.min_w.max(anchor.size.width.0);
    let is_search = rt.search.is_some();
    let vp_min_h = if is_search { 120.0 } else { 80.0 };
    let vp_max_h = (window.viewport().height.0 - 16.0).max(vp_min_h);
    let max_h = rt.max_h.min(vp_max_h).max(vp_min_h);
    let list_max_h = if is_search {
        (max_h - 44.0).max(60.0)
    } else {
        (max_h - 8.0).max(40.0)
    };
    let row_h = rt.theme.chrome.row_height.0;
    let init_hi = init_first.unwrap_or(0).min(options.len() - 1);
    let init_scroll_y = initial_scroll_y(options.len(), init_hi, row_h, list_max_h);
    let vis = rt
        .theme
        .overlay_surface_visual(OverlaySurfaceRole::GlassFloating);
    let mut lay = ls()
        .column()
        .absolute()
        .inset_xy(
            anchor.origin.x,
            px(anchor.origin.y.0 + anchor.size.height.0 + 4.0),
        )
        .width(px(popup_w))
        .max_size(px(popup_w), px(max_h))
        .padding(LogicalEdges::all(rt.theme.spacing.xs))
        .overflow_hidden();
    if is_search {
        lay = lay.gap(px(0.0), rt.theme.spacing.xs);
    }
    let rt_dis = Rc::clone(rt);
    let (pid, root_panel, vp, search_text_node, pool) = {
        let mut ctx = UiContext::new(window, Arc::clone(&rt.theme));
        let (pid, root_panel) = ctx.open_floating_overlay(
            Some(rt.nodes.trigger),
            Some(rt.nodes.trigger),
            PopupKind::Popover,
            Some(PopupPlacement {
                anchor,
                side: rt.popup_side,
                align: rt.popup_align,
                offset: 4.0,
                margin: 6.0,
            }),
            true,
            lay,
            vis,
            Some(Box::new(move |_, win| {
                let open = rt_dis.state.borrow_mut().open.take().expect("open multi");
                OverlayTransition::animate_exit_and_remove(
                    win,
                    open.root_panel,
                    &rt_dis.theme,
                    overlay_dir(rt_dis.popup_side),
                );
                sync_multi_open(win, &rt_dis, false);
            })),
        );
        if rt.anim {
            OverlayTransition::animate_enter(&mut ctx, root_panel, overlay_dir(rt.popup_side));
        }

        let (a11y_lbl, empty_lbl, search_handle) = match &rt.search {
            Some(spec) => {
                let sh = SearchInput::new("")
                    .placeholder(spec.search_placeholder.clone())
                    .size(ControlSize::Sm)
                    .mount(&mut ctx, root_panel);
                (
                    "searchable options",
                    Some(spec.empty_label.clone()),
                    Some(sh),
                )
            }
            None => {
                ctx.set_focusable(root_panel, FocusPolicy::PointerOnly);
                ("options", None, None)
            }
        };
        ctx.set_a11y(root_panel, accesskit::Role::ListBox, a11y_lbl, None);
        ctx.set_a11y_multiselectable(root_panel, true);

        let (_, vp) = ScrollArea::new()
            .always_visible(true)
            .layout(
                ls().column()
                    .width_percent(1.0)
                    .max_size(px(popup_w), px(list_max_h)),
            )
            .mount(&mut ctx, root_panel);

        let rt_pick = Rc::clone(rt);
        let pool = OptionListPool::mount(
            &mut ctx,
            vp,
            &options,
            list_max_h,
            empty_lbl,
            Rc::new(move |opt_idx, win| {
                toggle_multi_from_ui(&rt_pick, win, opt_idx, is_search);
            }),
        );

        let rt_scroll = Rc::clone(rt);
        ctx.window.on_scroll_change(vp, move |state, win| {
            let (sy, vp_h) = (state.offset.y.0, state.viewport.height.0);
            let fallback = {
                let mut st = rt_scroll.state.borrow_mut();
                let opts = Arc::clone(&st.options);
                let sel_moved =
                    std::mem::replace(&mut st.selection, MultiSelection::new(0, Vec::new()));
                let open = st.open.as_mut().expect("open multi");
                let fb_node = if is_search {
                    None
                } else {
                    Some(open.root_panel)
                };
                let visible_indices = if is_search {
                    Some(open.filtered_indices.as_slice())
                } else {
                    None
                };
                let need_fb = open.pool.sync(
                    win,
                    &rt_scroll.theme,
                    &opts,
                    visible_indices,
                    SelectionRef::Multi(&sel_moved),
                    open.highlighted,
                    sy,
                    vp_h,
                    fb_node,
                );
                let fb = if need_fb { fb_node } else { None };
                st.selection = sel_moved;
                fb
            };
            if let Some(fb) = fallback {
                let _ = win.focus_node(fb, false);
            }
        });

        let search_text_node = if let Some(sh) = search_handle {
            let st_node = sh.text_node();
            let clear_node = sh.clear_button();
            let rt_panel = Rc::clone(rt);
            ctx.window
                .on_event(root_panel, EventPhase::Bubble, move |_, win| {
                    sync_multi_query(&rt_panel, win);
                    Propagation::Continue
                });
            let rt_clear = Rc::clone(rt);
            ctx.window
                .on_event(clear_node, EventPhase::Target, move |_, win| {
                    sync_multi_query(&rt_clear, win);
                    Propagation::Continue
                });
            let rt_key = Rc::clone(rt);
            ctx.window
                .on_event(st_node, EventPhase::Target, move |ev, win| {
                    sync_multi_query(&rt_key, win);
                    let RoutedEvent::KeyDown { key, repeat, .. } = ev.event else {
                        return Propagation::Continue;
                    };
                    let (count, hi, commit_idx) = {
                        let st = rt_key.state.borrow();
                        let open = st.open.as_ref().expect("open multi");
                        let cnt = open.filtered_indices.len();
                        let h = open.highlighted.unwrap_or(0);
                        let real = open.filtered_indices.get(h).copied();
                        (cnt, h, real)
                    };
                    match key {
                        KeyCode::ArrowDown if count > 0 => {
                            set_multi_highlight(&rt_key, win, (hi + 1) % count, false);
                            Propagation::Stop
                        }
                        KeyCode::ArrowUp if count > 0 => {
                            set_multi_highlight(&rt_key, win, (hi + count - 1) % count, false);
                            Propagation::Stop
                        }
                        KeyCode::Enter => {
                            if !repeat && let Some(idx) = commit_idx {
                                toggle_multi_from_ui(&rt_key, win, idx, false);
                            }
                            Propagation::Stop
                        }
                        _ => Propagation::Continue,
                    }
                });
            Some(st_node)
        } else {
            for phase in [EventPhase::Target, EventPhase::Bubble] {
                let rt_key = Rc::clone(rt);
                ctx.window.on_event(root_panel, phase, move |ev, win| {
                    handle_multi_list_key(&rt_key, ev, win)
                });
            }
            None
        };
        (pid, root_panel, vp, search_text_node, pool)
    };

    let filtered_indices = if is_search {
        (0..options.len()).collect()
    } else {
        Vec::new()
    };
    rt.state.borrow_mut().open = Some(MultiOpenState {
        root_panel,
        pid,
        vp,
        search_text_node,
        pool,
        filtered_indices,
        needle_buf: SmallVec::new(),
        last_query: String::new(),
        highlighted: Some(init_hi),
    });
    window.restore_scroll_offset(vp, LogicalPoint::new(px(0.0), px(init_scroll_y)));
    let focus_target = if let Some(sn) = search_text_node {
        (sn, false)
    } else {
        let row = rt
            .state
            .borrow()
            .open
            .as_ref()
            .expect("open multi")
            .pool
            .slot_row_for_vis(init_hi);
        (row, from_kb)
    };
    let _ = window.focus_node(focus_target.0, focus_target.1);
    sync_multi_open(window, rt, true);
    true
}

struct MultiMountConfig<'a> {
    options: &'a [SelectOption],
    selected: &'a [usize],
    placeholder: &'a SmolStr,
    search: Option<MultiSearchSpec>,
    size: ControlSize,
    tone: SelectTone,
    width: LogicalPx,
    fit_content: bool,
    popup_min_width: LogicalPx,
    max_popup_height: LogicalPx,
    popup_side: PopupSide,
    popup_align: PopupAlign,
    leading_icon: Option<IconName>,
    clearable: bool,
    tooltip: Option<&'a SmolStr>,
    disabled: bool,
    animate_enter: bool,
}

fn mount_multi_rt(
    cfg: MultiMountConfig<'_>,
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    on_change: Option<Rc<RefCell<dyn FnMut(&[usize])>>>,
) -> Rc<MultiRt> {
    let p = ctx.theme.palette;
    let trigger_h = cfg.size.height();
    let trigger_layout = if cfg.fit_content {
        ls().row()
            .height(trigger_h)
            .flex_shrink(0.0)
            .padding(LogicalEdges::xy(cfg.size.pad_x(), px(0.0)))
            .align_center()
            .gap(ctx.theme.spacing.xs, px(0.0))
            .overflow_hidden()
    } else {
        row_bar(trigger_h, px(8.0), 4.0)
            .width(cfg.width)
            .justify_between()
            .overflow_hidden()
    };
    let trigger = ctx.mount_box(parent, trigger_layout, VisualStyle::default());
    if let Some(tip) = cfg.tooltip {
        ctx.window.set_tooltip(trigger, Some(tip.clone()));
    }

    let options: Arc<[SelectOption]> = Arc::from(cfg.options.to_vec());
    let selection = MultiSelection::new(options.len(), cfg.selected.to_vec());
    let indices = selection.as_slice();
    let len = selection.len();
    let first_opt = indices.first().copied();
    let extra_count = len.saturating_sub(1);
    let has_selection = !selection.is_empty();
    let clear_visible = cfg.clearable && !cfg.disabled && has_selection;

    let label_text = first_opt
        .map(|i| options[i].trigger_text())
        .unwrap_or_else(|| cfg.placeholder.clone());
    let fg = if has_selection {
        p.text_primary
    } else {
        p.text_muted
    };
    let a11y_label = if extra_count > 0 {
        format_smolstr!("{} +{}", label_text, extra_count)
    } else {
        label_text.clone()
    };
    let a11y_value = join_selected_values(&options, indices);

    ctx.configure_interactive(
        trigger,
        accesskit::Role::ComboBox,
        a11y_label,
        a11y_value,
        cfg.disabled,
        Cursor::Pointer,
    );
    ctx.set_a11y_expanded(trigger, Some(false));
    apply_trigger_style(
        ctx.window,
        trigger,
        &ctx.theme,
        cfg.tone,
        false,
        cfg.disabled,
    );

    if let Some(icon) = cfg.leading_icon {
        let lead = ctx.icon(trigger, icon, cfg.size.icon_size().px().0, p.text_muted);
        ctx.set_pointer_transparent(lead);
    }

    let mut label_ts = ctx.theme.text_style(cfg.size.text_role(), fg);
    label_ts.wrap = TextWrap::NoWrap;
    label_ts.overflow = TextOverflow::Ellipsis;
    label_ts.max_lines = Some(1);
    let label_layout = if cfg.fit_content {
        ls().flex_shrink(0.0)
    } else {
        ls().flex_grow(1.0).flex_shrink(1.0).min_width(px(0.0))
    };
    let label_node = ctx.mount_text_styled(trigger, label_text, label_ts, label_layout);
    ctx.set_pointer_transparent(label_node);

    let badge_lay = if extra_count > 0 {
        count_badge_layout(&ctx.theme)
    } else {
        ls().display_none()
    };
    let count_badge = ctx.mount_box(
        trigger,
        badge_lay,
        border_vis(p.hover_veil, ctx.theme.radius.base, p.divider),
    );
    ctx.set_pointer_transparent(count_badge);
    let mut bts = ctx
        .theme
        .text_style(TextRole::CompactLabel, p.text_secondary)
        .tabular();
    (bts.wrap, bts.max_lines) = (TextWrap::NoWrap, Some(1));
    let init_badge_txt = if extra_count > 0 {
        format_smolstr!("+{extra_count}")
    } else {
        SmolStr::new_static("")
    };
    let count_badge_text = ctx.mount_text_styled(count_badge, init_badge_txt, bts, ls());
    ctx.set_pointer_transparent(count_badge_text);

    let clear_btn = cfg.clearable.then(|| {
        let btn = ctx.mount_box(
            trigger,
            if clear_visible {
                clear_btn_layout()
            } else {
                ls().display_none()
            },
            VisualStyle::default().with_radius(ctx.theme.radius.base),
        );
        ctx.configure_interactive(
            btn,
            accesskit::Role::Button,
            SmolStr::new_static("Clear selection"),
            None,
            false,
            Cursor::Pointer,
        );
        ctx.set_focusable(btn, FocusPolicy::None);
        ctx.set_state(
            btn,
            NodeStateStyle::default()
                .with_rest(st_bg(Color::TRANSPARENT))
                .with_hover(st_bg(p.hover_veil))
                .with_pressed(st_bg(p.active_veil)),
        );
        let ic = ctx.icon(btn, IconName::Close, IconSize::Xs.px().0, p.text_muted);
        ctx.set_pointer_transparent(ic);
        btn
    });

    let chevron_icon = chevron_for(cfg.popup_side, false);
    let chevron_node = ctx.icon(trigger, chevron_icon, IconSize::Xs.px().0, p.text_muted);
    ctx.set_pointer_transparent(chevron_node);

    let min_w = if cfg.fit_content {
        cfg.popup_min_width.0
    } else {
        cfg.width.0.max(cfg.popup_min_width.0)
    };

    let rt = Rc::new(MultiRt {
        placeholder: cfg.placeholder.clone(),
        search: cfg.search,
        tone: cfg.tone,
        fit_content: cfg.fit_content,
        min_w,
        max_h: cfg.max_popup_height.0,
        popup_side: cfg.popup_side,
        popup_align: cfg.popup_align,
        anim: cfg.animate_enter,
        theme: Arc::clone(&ctx.theme),
        nodes: MultiTriggerNodes {
            trigger,
            label_node,
            count_badge,
            count_badge_text,
            clear_btn,
            chevron_node,
        },
        on_change,
        state: RefCell::new(MultiState {
            options,
            selection,
            disabled: cfg.disabled,
            trigger_cache: MultiTriggerCache {
                valid: true,
                first_opt,
                extra_count,
                clear_visible,
                has_selection,
            },
            open: None,
        }),
    });

    if let Some(cbtn) = clear_btn {
        let rt_clr = Rc::clone(&rt);
        ctx.window
            .on_event(cbtn, EventPhase::Target, move |ev, win| {
                if !is_activate(&ev.event) {
                    return Propagation::Continue;
                }
                clear_multi_from_ui(&rt_clr, win);
                Propagation::Stop
            });
    }

    let rt_click = Rc::clone(&rt);
    ctx.window
        .on_event(trigger, EventPhase::Target, move |ev, win| {
            if !is_activate(&ev.event) {
                return Propagation::Continue;
            }
            let _ = try_open_multi_popup(
                &rt_click,
                win,
                matches!(ev.event, RoutedEvent::KeyDown { .. }),
            );
            Propagation::Stop
        });

    rt
}

impl MultiRt {
    fn root(&self) -> NodeId {
        self.nodes.trigger
    }

    fn selected(&self) -> Vec<usize> {
        self.state.borrow().selection.to_vec()
    }

    fn is_open(&self) -> bool {
        self.state.borrow().open.is_some()
    }

    fn set_selected(&self, window: &mut Window, selected: Vec<usize>, theme: &Theme) -> bool {
        if !window.is_alive(self.nodes.trigger) {
            return false;
        }
        {
            let mut st = self.state.borrow_mut();
            if !st.selection.set(selected) {
                return false;
            }
            sync_multi_trigger_state(window, self, &mut st, theme);
        }
        sync_multi_open_pool(window, self, theme);
        true
    }

    fn toggle(&self, window: &mut Window, idx: usize, theme: &Theme) -> bool {
        if !window.is_alive(self.nodes.trigger) {
            return false;
        }
        {
            let mut st = self.state.borrow_mut();
            if st.selection.toggle(idx).is_none() {
                return false;
            }
            sync_multi_trigger_state(window, self, &mut st, theme);
        }
        sync_multi_open_pool(window, self, theme);
        true
    }

    fn select_all(&self, window: &mut Window, theme: &Theme) -> bool {
        if !window.is_alive(self.nodes.trigger) {
            return false;
        }
        {
            let mut st = self.state.borrow_mut();
            if !st.selection.select_all() {
                return false;
            }
            sync_multi_trigger_state(window, self, &mut st, theme);
        }
        sync_multi_open_pool(window, self, theme);
        true
    }

    fn clear(&self, window: &mut Window, theme: &Theme) -> bool {
        if !window.is_alive(self.nodes.trigger) {
            return false;
        }
        {
            let mut st = self.state.borrow_mut();
            if !st.selection.clear() {
                return false;
            }
            sync_multi_trigger_state(window, self, &mut st, theme);
        }
        sync_multi_open_pool(window, self, theme);
        true
    }

    fn set_options(
        &self,
        window: &mut Window,
        options: Vec<SelectOption>,
        selected: Vec<usize>,
        theme: &Theme,
    ) {
        if !window.is_alive(self.nodes.trigger) {
            return;
        }
        let _ = self.close(window);
        let mut st = self.state.borrow_mut();
        st.options = Arc::from(options);
        let len = st.options.len();
        st.selection.reset_options(len, selected);
        st.trigger_cache.valid = false;
        sync_multi_trigger_state(window, self, &mut st, theme);
    }

    fn set_disabled(&self, window: &mut Window, disabled: bool, theme: &Theme) -> bool {
        if !window.is_alive(self.nodes.trigger) {
            return false;
        }
        let prev = {
            let mut st = self.state.borrow_mut();
            if st.disabled == disabled {
                return false;
            }
            st.disabled = disabled;
            st.open.as_ref().map(|o| o.pid)
        };
        if disabled && let Some(pid) = prev {
            window.dismiss_overlay(pid);
        }
        let open = {
            let mut st = self.state.borrow_mut();
            sync_multi_trigger_state(window, self, &mut st, theme);
            st.open.is_some()
        };
        apply_trigger_style(window, self.nodes.trigger, theme, self.tone, open, disabled);
        true
    }

    fn open(self: &Rc<Self>, window: &mut Window, kbd: bool) -> bool {
        try_open_multi_popup(self, window, kbd)
    }

    fn close(&self, window: &mut Window) -> bool {
        let pid = self.state.borrow().open.as_ref().map(|o| o.pid);
        match pid {
            Some(id) => window.dismiss_overlay(id),
            None => false,
        }
    }
}

#[derive(Clone)]
pub struct MultiSelectHandle {
    rt: Rc<MultiRt>,
}

impl MultiSelectHandle {
    pub fn root(&self) -> NodeId {
        self.rt.root()
    }

    pub fn selected(&self) -> Vec<usize> {
        self.rt.selected()
    }

    pub fn is_open(&self) -> bool {
        self.rt.is_open()
    }

    pub fn set_selected(
        &mut self,
        window: &mut Window,
        selected: Vec<usize>,
        theme: &Theme,
    ) -> bool {
        self.rt.set_selected(window, selected, theme)
    }

    pub fn toggle(&mut self, window: &mut Window, idx: usize, theme: &Theme) -> bool {
        self.rt.toggle(window, idx, theme)
    }

    pub fn select_all(&mut self, window: &mut Window, theme: &Theme) -> bool {
        self.rt.select_all(window, theme)
    }

    pub fn clear(&mut self, window: &mut Window, theme: &Theme) -> bool {
        self.rt.clear(window, theme)
    }

    pub fn set_options(
        &mut self,
        window: &mut Window,
        options: Vec<SelectOption>,
        selected: Vec<usize>,
        theme: &Theme,
    ) {
        self.rt.set_options(window, options, selected, theme);
    }

    pub fn set_disabled(&mut self, window: &mut Window, disabled: bool, theme: &Theme) -> bool {
        self.rt.set_disabled(window, disabled, theme)
    }

    pub fn open(&mut self, window: &mut Window, kbd: bool) -> bool {
        self.rt.open(window, kbd)
    }

    pub fn close(&mut self, window: &mut Window) -> bool {
        self.rt.close(window)
    }
}

widget_struct! {
    pub struct MultiSelect {
        placeholder: SmolStr = SmolStr::new_static("Select..."),
        size: ControlSize = ControlSize::Sm,
        tone: SelectTone = SelectTone::Default,
        width: LogicalPx = px(160.0),
        fit_content: bool = false,
        popup_min_width: LogicalPx = px(0.0),
        max_popup_height: LogicalPx = px(280.0),
        popup_side: PopupSide = PopupSide::Bottom,
        popup_align: PopupAlign = PopupAlign::Start,
        leading_icon: Option<IconName> = None,
        clearable: bool = false,
        tooltip: Option<SmolStr> = None,
        disabled: bool = false,
        animate_enter: bool = true,
    }
    new(options: Vec<SelectOption> => options: Vec<SelectOption> = options, selected: Vec<usize> => selected: Vec<usize> = selected)
    setters {
        const disabled: bool;
        into placeholder: SmolStr;
        const size: ControlSize;
        const tone: SelectTone;
        const width: LogicalPx;
        const fit_content: bool;
        const popup_min_width: LogicalPx;
        const max_popup_height: LogicalPx;
        const popup_side: PopupSide;
        const popup_align: PopupAlign;
        const_some leading_icon: IconName;
        const clearable: bool;
        into_some tooltip: SmolStr;
        const animate_enter: bool;
    }
}

impl MultiSelect {
    mount_opt!(rc MultiSelectHandle, FnMut(&[usize]));

    fn mount_boxed(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        on_change: Option<Rc<RefCell<dyn FnMut(&[usize])>>>,
    ) -> MultiSelectHandle {
        let rt = mount_multi_rt(
            MultiMountConfig {
                options: &self.options,
                selected: &self.selected,
                placeholder: &self.placeholder,
                search: None,
                size: self.size,
                tone: self.tone,
                width: self.width,
                fit_content: self.fit_content,
                popup_min_width: self.popup_min_width,
                max_popup_height: self.max_popup_height,
                popup_side: self.popup_side,
                popup_align: self.popup_align,
                leading_icon: self.leading_icon,
                clearable: self.clearable,
                tooltip: self.tooltip.as_ref(),
                disabled: self.disabled,
                animate_enter: self.animate_enter,
            },
            ctx,
            parent,
            on_change,
        );
        MultiSelectHandle { rt }
    }
}

#[derive(Clone)]
pub struct MultiComboboxHandle {
    rt: Rc<MultiRt>,
}

impl MultiComboboxHandle {
    pub fn root(&self) -> NodeId {
        self.rt.root()
    }

    pub fn selected(&self) -> Vec<usize> {
        self.rt.selected()
    }

    pub fn is_open(&self) -> bool {
        self.rt.is_open()
    }

    pub fn set_selected(
        &mut self,
        window: &mut Window,
        selected: Vec<usize>,
        theme: &Theme,
    ) -> bool {
        self.rt.set_selected(window, selected, theme)
    }

    pub fn toggle(&mut self, window: &mut Window, idx: usize, theme: &Theme) -> bool {
        self.rt.toggle(window, idx, theme)
    }

    pub fn select_all(&mut self, window: &mut Window, theme: &Theme) -> bool {
        self.rt.select_all(window, theme)
    }

    pub fn clear(&mut self, window: &mut Window, theme: &Theme) -> bool {
        self.rt.clear(window, theme)
    }

    pub fn set_options(
        &mut self,
        window: &mut Window,
        options: Vec<SelectOption>,
        selected: Vec<usize>,
        theme: &Theme,
    ) {
        self.rt.set_options(window, options, selected, theme);
    }

    pub fn set_disabled(&mut self, window: &mut Window, disabled: bool, theme: &Theme) -> bool {
        self.rt.set_disabled(window, disabled, theme)
    }

    pub fn open(&mut self, window: &mut Window, kbd: bool) -> bool {
        self.rt.open(window, kbd)
    }

    pub fn close(&mut self, window: &mut Window) -> bool {
        self.rt.close(window)
    }
}

widget_struct! {
    pub struct MultiCombobox {
        placeholder: SmolStr = SmolStr::new_static("Select..."),
        search_placeholder: SmolStr = SmolStr::new_static("Filter options..."),
        empty_label: SmolStr = SmolStr::new_static("No matching options"),
        size: ControlSize = ControlSize::Sm,
        tone: SelectTone = SelectTone::Default,
        width: LogicalPx = px(200.0),
        fit_content: bool = false,
        popup_min_width: LogicalPx = px(240.0),
        max_popup_height: LogicalPx = px(320.0),
        popup_side: PopupSide = PopupSide::Bottom,
        popup_align: PopupAlign = PopupAlign::Start,
        leading_icon: Option<IconName> = None,
        clearable: bool = false,
        tooltip: Option<SmolStr> = None,
        disabled: bool = false,
        animate_enter: bool = true,
    }
    new(options: Vec<SelectOption> => options: Vec<SelectOption> = options, selected: Vec<usize> => selected: Vec<usize> = selected)
    setters {
        const disabled: bool;
        into placeholder: SmolStr;
        into search_placeholder: SmolStr;
        into empty_label: SmolStr;
        const size: ControlSize;
        const tone: SelectTone;
        const width: LogicalPx;
        const fit_content: bool;
        const popup_min_width: LogicalPx;
        const max_popup_height: LogicalPx;
        const popup_side: PopupSide;
        const popup_align: PopupAlign;
        const_some leading_icon: IconName;
        const clearable: bool;
        into_some tooltip: SmolStr;
        const animate_enter: bool;
    }
}

impl MultiCombobox {
    mount_opt!(rc MultiComboboxHandle, FnMut(&[usize]));

    fn mount_boxed(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        on_change: Option<Rc<RefCell<dyn FnMut(&[usize])>>>,
    ) -> MultiComboboxHandle {
        let rt = mount_multi_rt(
            MultiMountConfig {
                options: &self.options,
                selected: &self.selected,
                placeholder: &self.placeholder,
                search: Some(MultiSearchSpec {
                    search_placeholder: self.search_placeholder.clone(),
                    empty_label: self.empty_label.clone(),
                }),
                size: self.size,
                tone: self.tone,
                width: self.width,
                fit_content: self.fit_content,
                popup_min_width: self.popup_min_width,
                max_popup_height: self.max_popup_height,
                popup_side: self.popup_side,
                popup_align: self.popup_align,
                leading_icon: self.leading_icon,
                clearable: self.clearable,
                tooltip: self.tooltip.as_ref(),
                disabled: self.disabled,
                animate_enter: self.animate_enter,
            },
            ctx,
            parent,
            on_change,
        );
        MultiComboboxHandle { rt }
    }
}
