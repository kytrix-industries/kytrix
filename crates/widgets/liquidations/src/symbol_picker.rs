use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
};

use ahash::AHashMap;
use i18n::{Translate, t};
use nucleo::{
    Config as MatcherConfig, Matcher, Utf32Str,
    pattern::{CaseMatching, Normalization, Pattern},
};
use smol_str::SmolStr;
use ui::{
    app::Window,
    color::Color,
    controls::{
        button::{Button, ButtonHandle, ButtonTone, IconButton, IconButtonStyle, IconTintColors},
        feedback::{Badge, BadgeHandle, BadgeTone},
        input::{SearchInput, SearchInputHandle},
        navigation::{ScrollArea, ScrollAreaHandle},
        overlay::{ModalHandle, ModalPreset, ModalShell},
    },
    event::KeyCode,
    interaction::{EventPhase, Propagation, RoutedEvent},
    kit::{
        context::UiContext,
        icon::{Icon, IconName},
        surface::{EmptyState, Separator},
    },
    math::{LogicalEdges, LogicalPoint, LogicalPx, px},
    style::{Cursor, LayoutStyle, NodeStateStyle, StateStyleTarget, VisualStyle},
    text::shaper::{TextOverflow, TextWrap},
    theme::{ControlSize, IconSize, TextRole, Theme, blend_over},
    tree::{FocusPolicy, NodeId},
};
use widget::services::LanguageState;

const MODAL_WIDTH_PX: f32 = 760.0;
const MODAL_MIN_HEIGHT_PX: f32 = 300.0;
const MODAL_MAX_HEIGHT_PX: f32 = 520.0;
const MODAL_VIEWPORT_MARGIN_PX: f32 = 24.0;
const ROW_GAP_PX: f32 = 2.0;
const POOL_OVERSCAN: usize = 2;
const MAX_POOL_SLOTS: usize = 24;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SymbolPickerSide {
    Selected,
    Available,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SymbolPickerEntry {
    pub symbol: SmolStr,
    pub available: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SymbolPickerAction {
    Confirm,
    Cancel,
    Dismissed,
}

pub struct SymbolPickerModel {
    entries: Vec<SymbolPickerEntry>,
    available_count: usize,
    in_selected: Vec<bool>,
    online_selected_count: usize,
    selected_rev: Vec<usize>,
    left_query: SmolStr,
    right_query: SmolStr,
    left_visible: Vec<usize>,
    right_visible: Vec<usize>,
    left_scores: Vec<u32>,
    right_scores: Vec<u32>,
    left_highlighted: Option<usize>,
    right_highlighted: Option<usize>,
    matcher: Matcher,
    utf32_buf: Vec<char>,
    scored_scratch: Vec<(u32, usize)>,
}

impl SymbolPickerModel {
    pub fn new(available_sorted: Vec<SmolStr>, initial_selected: &[SmolStr]) -> Self {
        let mut model = Self {
            entries: Vec::new(),
            available_count: 0,
            in_selected: Vec::new(),
            online_selected_count: 0,
            selected_rev: Vec::new(),
            left_query: SmolStr::new_static(""),
            right_query: SmolStr::new_static(""),
            left_visible: Vec::new(),
            right_visible: Vec::new(),
            left_scores: Vec::new(),
            right_scores: Vec::new(),
            left_highlighted: None,
            right_highlighted: None,
            matcher: Matcher::new(MatcherConfig::DEFAULT),
            utf32_buf: Vec::with_capacity(64),
            scored_scratch: Vec::new(),
        };
        model.reset_catalog(available_sorted, initial_selected);
        model.rebuild_left_visible();
        model.rebuild_right_visible();
        model
    }

    pub fn available_count(&self) -> usize {
        self.available_count
    }

    pub fn entry(&self, id: usize) -> Option<&SymbolPickerEntry> {
        self.entries.get(id)
    }

    pub fn query(&self, side: SymbolPickerSide) -> &str {
        match side {
            SymbolPickerSide::Selected => self.left_query.as_str(),
            SymbolPickerSide::Available => self.right_query.as_str(),
        }
    }

    pub fn visible_ids(&self, side: SymbolPickerSide) -> &[usize] {
        match side {
            SymbolPickerSide::Selected => &self.left_visible,
            SymbolPickerSide::Available => &self.right_visible,
        }
    }

    pub fn highlighted(&self, side: SymbolPickerSide) -> Option<usize> {
        match side {
            SymbolPickerSide::Selected => self.left_highlighted,
            SymbolPickerSide::Available => self.right_highlighted,
        }
    }

    pub fn total_selected_count(&self) -> usize {
        self.selected_rev.len()
    }

    pub fn total_available_count(&self) -> usize {
        self.available_count
            .saturating_sub(self.online_selected_count)
    }

    pub fn can_add_right_matches(&self) -> bool {
        !self.right_query.trim().is_empty() && !self.right_visible.is_empty()
    }

    pub fn draft_selected(&self) -> Vec<SmolStr> {
        self.selected_rev
            .iter()
            .rev()
            .map(|&id| self.entries[id].symbol.clone())
            .collect()
    }

    pub fn set_query(&mut self, side: SymbolPickerSide, query: &str) -> bool {
        match side {
            SymbolPickerSide::Selected => {
                if self.left_query == query {
                    return false;
                }
                self.left_query = SmolStr::new(query);
                self.left_highlighted = None;
                self.rebuild_left_visible();
                true
            }
            SymbolPickerSide::Available => {
                if self.right_query == query {
                    return false;
                }
                self.right_query = SmolStr::new(query);
                self.right_highlighted = None;
                self.rebuild_right_visible();
                true
            }
        }
    }

    pub fn add_right_visible(&mut self, vis_idx: usize) -> bool {
        if vis_idx >= self.right_visible.len() {
            return false;
        }
        let id = self.right_visible.remove(vis_idx);
        if !self.right_scores.is_empty() {
            self.right_scores.remove(vis_idx);
        }
        self.in_selected[id] = true;
        self.online_selected_count += 1;
        self.selected_rev.push(id);

        let trimmed = self.left_query.trim();
        if trimmed.is_empty() {
            self.left_visible.insert(0, id);
        } else {
            let pat = Pattern::parse(trimmed, CaseMatching::Ignore, Normalization::Smart);
            let hay = Utf32Str::new(self.entries[id].symbol.as_str(), &mut self.utf32_buf);
            if let Some(score) = pat.score(hay, &mut self.matcher) {
                let pos = self.left_scores.partition_point(|&s| s > score);
                self.left_visible.insert(pos, id);
                self.left_scores.insert(pos, score);
            }
        }

        self.left_highlighted = None;
        self.right_highlighted = None;
        true
    }

    pub fn remove_left_visible(&mut self, vis_idx: usize) -> bool {
        if vis_idx >= self.left_visible.len() {
            return false;
        }
        let id = self.left_visible.remove(vis_idx);
        if !self.left_scores.is_empty() {
            self.left_scores.remove(vis_idx);
        }
        if let Some(pos) = self.selected_rev.iter().rposition(|&x| x == id) {
            self.selected_rev.remove(pos);
        }
        self.in_selected[id] = false;

        if id < self.available_count {
            self.online_selected_count -= 1;
            let trimmed = self.right_query.trim();
            if trimmed.is_empty() {
                let pos = self.right_visible.partition_point(|&x| x < id);
                self.right_visible.insert(pos, id);
            } else {
                let pat = Pattern::parse(trimmed, CaseMatching::Ignore, Normalization::Smart);
                let hay = Utf32Str::new(self.entries[id].symbol.as_str(), &mut self.utf32_buf);
                if let Some(score) = pat.score(hay, &mut self.matcher) {
                    let mut lo = 0usize;
                    let mut hi = self.right_visible.len();
                    while lo < hi {
                        let mid = lo + (hi - lo) / 2;
                        let mid_score = self.right_scores[mid];
                        let mid_id = self.right_visible[mid];
                        if mid_score > score || (mid_score == score && mid_id < id) {
                            lo = mid + 1;
                        } else {
                            hi = mid;
                        }
                    }
                    self.right_visible.insert(lo, id);
                    self.right_scores.insert(lo, score);
                }
            }
        }

        self.left_highlighted = None;
        self.right_highlighted = None;
        true
    }

    pub fn add_all_right_matches(&mut self) -> bool {
        if !self.can_add_right_matches() {
            return false;
        }
        for &id in self.right_visible.iter().rev() {
            self.in_selected[id] = true;
            self.online_selected_count += 1;
            self.selected_rev.push(id);
        }
        self.right_visible.clear();
        self.right_scores.clear();
        self.rebuild_left_visible();
        self.left_highlighted = None;
        self.right_highlighted = None;
        true
    }

    pub fn clear_selected(&mut self) -> bool {
        if self.selected_rev.is_empty() {
            return false;
        }
        for &id in &self.selected_rev {
            self.in_selected[id] = false;
        }
        self.selected_rev.clear();
        self.online_selected_count = 0;
        self.left_visible.clear();
        self.left_scores.clear();
        self.rebuild_right_visible();
        self.left_highlighted = None;
        self.right_highlighted = None;
        true
    }

    pub fn move_highlight(&mut self, side: SymbolPickerSide, delta: isize) -> Option<usize> {
        let len = self.visible_ids(side).len();
        let target = match side {
            SymbolPickerSide::Selected => &mut self.left_highlighted,
            SymbolPickerSide::Available => &mut self.right_highlighted,
        };
        if len == 0 {
            *target = None;
            return None;
        }
        let next = match *target {
            None => {
                if delta > 0 {
                    Some(0)
                } else if delta < 0 {
                    Some(len - 1)
                } else {
                    None
                }
            }
            Some(cur) => {
                let cur = cur.min(len - 1);
                let step = delta.rem_euclid(len as isize) as usize;
                Some((cur + step) % len)
            }
        };
        *target = next;
        next
    }

    pub fn activate_highlighted(&mut self, side: SymbolPickerSide) -> bool {
        match self.highlighted(side) {
            None => false,
            Some(idx) => match side {
                SymbolPickerSide::Selected => self.remove_left_visible(idx),
                SymbolPickerSide::Available => self.add_right_visible(idx),
            },
        }
    }

    pub fn reconcile_available(&mut self, mut next_available_sorted: Vec<SmolStr>) -> bool {
        normalize_available(&mut next_available_sorted);
        let unchanged = next_available_sorted.len() == self.available_count
            && next_available_sorted
                .iter()
                .zip(&self.entries[..self.available_count])
                .all(|(next_sym, entry)| next_sym == &entry.symbol);
        if unchanged {
            return false;
        }
        let selected_snapshot = self.draft_selected();
        self.reset_catalog(next_available_sorted, &selected_snapshot);
        self.rebuild_left_visible();
        self.rebuild_right_visible();
        self.left_highlighted = None;
        self.right_highlighted = None;
        true
    }

    fn reset_catalog(&mut self, mut available_sorted: Vec<SmolStr>, initial_selected: &[SmolStr]) {
        normalize_available(&mut available_sorted);
        self.entries.clear();
        self.available_count = available_sorted.len();
        for symbol in available_sorted {
            self.entries.push(SymbolPickerEntry {
                symbol,
                available: true,
            });
        }
        self.in_selected.clear();
        self.in_selected.resize(self.available_count, false);
        self.online_selected_count = 0;
        self.selected_rev.clear();

        let mut offline_ids: AHashMap<SmolStr, usize> = AHashMap::new();
        let mut selected_order = Vec::with_capacity(initial_selected.len());
        for raw in initial_selected {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Ok(id) = self.entries[..self.available_count]
                .binary_search_by(|e| e.symbol.as_str().cmp(trimmed))
            {
                if !self.in_selected[id] {
                    self.in_selected[id] = true;
                    self.online_selected_count += 1;
                    selected_order.push(id);
                }
            } else {
                let sym = if trimmed.len() == raw.len() {
                    raw.clone()
                } else {
                    SmolStr::new(trimmed)
                };
                if !offline_ids.contains_key(&sym) {
                    let id = self.entries.len();
                    offline_ids.insert(sym.clone(), id);
                    self.entries.push(SymbolPickerEntry {
                        symbol: sym,
                        available: false,
                    });
                    self.in_selected.push(true);
                    selected_order.push(id);
                }
            }
        }
        self.selected_rev.extend(selected_order.into_iter().rev());
    }

    fn rebuild_left_visible(&mut self) {
        self.left_visible.clear();
        self.left_scores.clear();
        let trimmed = self.left_query.trim();
        if trimmed.is_empty() {
            self.left_visible
                .extend(self.selected_rev.iter().rev().copied());
            return;
        }
        let pat = Pattern::parse(trimmed, CaseMatching::Ignore, Normalization::Smart);
        self.scored_scratch.clear();
        for (rank, &id) in self.selected_rev.iter().rev().enumerate() {
            let hay = Utf32Str::new(self.entries[id].symbol.as_str(), &mut self.utf32_buf);
            if let Some(score) = pat.score(hay, &mut self.matcher) {
                self.scored_scratch.push((score, rank));
            }
        }
        self.scored_scratch
            .sort_unstable_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        let total_sel = self.selected_rev.len();
        self.left_visible.reserve(self.scored_scratch.len());
        self.left_scores.reserve(self.scored_scratch.len());
        for &(score, rank) in &self.scored_scratch {
            let id = self.selected_rev[total_sel - 1 - rank];
            self.left_visible.push(id);
            self.left_scores.push(score);
        }
    }

    fn rebuild_right_visible(&mut self) {
        self.right_visible.clear();
        self.right_scores.clear();
        let trimmed = self.right_query.trim();
        if trimmed.is_empty() {
            for id in 0..self.available_count {
                if !self.in_selected[id] {
                    self.right_visible.push(id);
                }
            }
            return;
        }
        let pat = Pattern::parse(trimmed, CaseMatching::Ignore, Normalization::Smart);
        self.scored_scratch.clear();
        for id in 0..self.available_count {
            if self.in_selected[id] {
                continue;
            }
            let hay = Utf32Str::new(self.entries[id].symbol.as_str(), &mut self.utf32_buf);
            if let Some(score) = pat.score(hay, &mut self.matcher) {
                self.scored_scratch.push((score, id));
            }
        }
        self.scored_scratch
            .sort_unstable_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        self.right_visible.reserve(self.scored_scratch.len());
        self.right_scores.reserve(self.scored_scratch.len());
        for &(score, id) in &self.scored_scratch {
            self.right_visible.push(id);
            self.right_scores.push(score);
        }
    }
}

fn normalize_available(symbols: &mut Vec<SmolStr>) {
    symbols.retain_mut(|sym| {
        let trimmed = sym.trim();
        if trimmed.is_empty() {
            return false;
        }
        if trimmed.len() != sym.len() {
            *sym = SmolStr::new(trimmed);
        }
        true
    });
    symbols.sort_unstable();
    symbols.dedup();
}

fn is_activate(ev: &RoutedEvent) -> bool {
    matches!(
        ev,
        RoutedEvent::Click { .. }
            | RoutedEvent::KeyDown {
                key: KeyCode::Enter | KeyCode::Space,
                repeat: false,
                ..
            }
    )
}

fn total_height_for(total_items: usize, row_h: f32) -> f32 {
    if total_items == 0 {
        0.0
    } else {
        total_items as f32 * row_h + (total_items - 1) as f32 * ROW_GAP_PX
    }
}

fn slot_row_layout(top_px: f32, row_h: f32, pad_x: LogicalPx) -> LayoutStyle {
    LayoutStyle::default()
        .row()
        .absolute()
        .inset_xy(px(0.0), px(top_px))
        .width_percent(1.0)
        .height(px(row_h))
        .padding(LogicalEdges::xy(pad_x, px(0.0)))
        .align_center()
        .gap(px(6.0), px(0.0))
        .overflow_hidden()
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
        .with_rest(StateStyleTarget {
            fill: Some(rest_bg),
            ..Default::default()
        })
        .with_hover(StateStyleTarget {
            fill: Some(hover_bg),
            ..Default::default()
        })
        .with_pressed(StateStyleTarget {
            fill: Some(press_bg),
            ..Default::default()
        })
        .with_focus_ring(theme.focus_ring())
        .with_durations(m.hover_duration_s, m.press_duration_s)
}

fn ensure_row_visible(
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

fn reset_scroll_top(window: &mut Window, vp: NodeId) {
    if window.scroll_offset(vp).y.0 > 0.0 {
        if window.scroll_viewport(vp).height.0 > 0.0 {
            let _ = window.set_scroll_offset(vp, LogicalPoint::ZERO);
        } else {
            window.restore_scroll_offset(vp, LogicalPoint::ZERO);
        }
    }
}

fn clamp_scroll_to_total(window: &mut Window, vp: NodeId, fallback_vp_h: f32, total_h: f32) {
    let cur_y = window.scroll_offset(vp).y.0;
    let real_vp_h = window.scroll_viewport(vp).height.0;
    let has_layout = real_vp_h > 0.0;
    let vp_h = if has_layout {
        real_vp_h
    } else {
        fallback_vp_h.min(total_h)
    };
    let max_y = (total_h - vp_h).max(0.0);
    if cur_y > max_y + 0.25 {
        if has_layout && max_y <= (window.scroll_content_size(vp).height.0 - real_vp_h).max(0.0) {
            let _ = window.set_scroll_offset(vp, LogicalPoint::new(px(0.0), px(max_y)));
        } else {
            window.restore_scroll_offset(vp, LogicalPoint::new(px(0.0), px(max_y)));
        }
    }
}

struct PickerRowSlot {
    row: NodeId,
    label: NodeId,
    offline_badge: Option<(BadgeHandle, LayoutStyle)>,
    remove_btn: Option<NodeId>,
    bound_vis_idx: Rc<Cell<Option<usize>>>,
    bound_entry_id: Cell<Option<usize>>,
    vis_visible: Cell<bool>,
    vis_highlighted: Cell<bool>,
    vis_offline: Cell<bool>,
}

struct VirtualSymbolPane {
    header_title: NodeId,
    header_action_btn: ButtonHandle,
    header_action_layout: LayoutStyle,
    header_action_visible: bool,
    last_header_count: usize,
    search: SearchInputHandle,
    _scroll_area: ScrollAreaHandle,
    vp: NodeId,
    items_col: NodeId,
    empty_node: NodeId,
    empty_layout: LayoutStyle,
    slots: Vec<PickerRowSlot>,
    row_h: f32,
    list_h: f32,
    pad_x: LogicalPx,
    vis_col_height: Option<f32>,
    vis_empty_visible: bool,
}

struct PickerModalInner {
    model: SymbolPickerModel,
    left: VirtualSymbolPane,
    right: VirtualSymbolPane,
    left_query_dirty: bool,
    right_query_dirty: bool,
    theme: Arc<Theme>,
    tr: Translate,
    closed: bool,
    actions: Vec<SymbolPickerAction>,
}

pub struct SymbolPickerModal {
    modal: ModalHandle,
    inner: Rc<RefCell<PickerModalInner>>,
    left_search_node: NodeId,
    right_search_node: NodeId,
    left_items_col: NodeId,
    right_items_col: NodeId,
    left_viewport: NodeId,
    right_viewport: NodeId,
    clear_btn_node: NodeId,
    add_matches_btn_node: NodeId,
    cancel_btn_node: NodeId,
    confirm_btn_node: NodeId,
}

impl SymbolPickerModal {
    pub fn mount(
        ctx: &mut UiContext<'_>,
        lang: &LanguageState,
        available_sorted: Vec<SmolStr>,
        initial_selected: &[SmolStr],
    ) -> Self {
        let model = SymbolPickerModel::new(available_sorted, initial_selected);
        let vp_size = ctx.window.viewport();
        let modal_h = if vp_size.height.0 > 0.0 {
            (vp_size.height.0 - MODAL_VIEWPORT_MARGIN_PX)
                .clamp(MODAL_MIN_HEIGHT_PX, MODAL_MAX_HEIGHT_PX)
        } else {
            MODAL_MAX_HEIGHT_PX
        };
        let sp = ctx.theme.spacing;
        let ch = ctx.theme.chrome;
        let body_h = (modal_h - ch.modal_header.0 - ch.modal_footer.0 - 2.0).max(160.0);
        let list_h = (body_h
            - sp.md.0 * 2.0
            - ControlSize::Xs.height().0
            - sp.sm.0
            - ControlSize::Sm.height().0
            - sp.sm.0)
            .max(120.0);

        let inner_cell: Rc<Cell<Option<Rc<RefCell<PickerModalInner>>>>> = Rc::new(Cell::new(None));
        let dismiss_cell = Rc::clone(&inner_cell);
        let modal = ModalShell::new(lang.text("widget.liquidations.symbol_picker_title"))
            .preset(ModalPreset::SplitPicker)
            .width(px(MODAL_WIDTH_PX))
            .max_height(px(modal_h))
            .dismissible(true)
            .show_close_button(true)
            .show_footer(true)
            .mount(
                ctx,
                Some(Box::new(move |_, _| {
                    if let Some(rc) = dismiss_cell.take() {
                        let mut guard = rc.borrow_mut();
                        if !guard.closed {
                            guard.closed = true;
                            guard.actions.push(SymbolPickerAction::Dismissed);
                        }
                    }
                })),
            );

        let _ = ctx.window.set_layout_style(
            modal.panel(),
            LayoutStyle::default()
                .column()
                .size(px(MODAL_WIDTH_PX), px(modal_h))
                .overflow_hidden(),
        );
        let _ = ctx.window.set_layout_style(
            modal.body(),
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .flex_grow(1.0)
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
        );

        let body = modal.body();
        let footer = modal.footer().expect("symbol picker footer");

        let left_pane = mount_pane(
            ctx,
            body,
            lang,
            SymbolPickerSide::Selected,
            model.total_selected_count(),
            list_h,
            false,
        );
        Separator::vertical().mount(ctx, body);
        let right_pane = mount_pane(
            ctx,
            body,
            lang,
            SymbolPickerSide::Available,
            model.total_available_count(),
            list_h,
            true,
        );

        let cancel_flag = Rc::new(Cell::new(false));
        let cf = Rc::clone(&cancel_flag);
        let cancel_btn = Button::new(lang.text("widget.liquidations.symbol_picker_cancel"))
            .tone(ButtonTone::Default)
            .size(ControlSize::Sm)
            .mount_with(ctx, footer, move || {
                cf.set(true);
            });

        let confirm_flag = Rc::new(Cell::new(false));
        let kf = Rc::clone(&confirm_flag);
        let confirm_btn = Button::new(lang.text("widget.liquidations.symbol_picker_confirm"))
            .tone(ButtonTone::Primary)
            .size(ControlSize::Sm)
            .mount_with(ctx, footer, move || {
                kf.set(true);
            });

        let left_search_node = left_pane.search.text_node();
        let right_search_node = right_pane.search.text_node();
        let left_search_clear = left_pane.search.clear_button();
        let right_search_clear = right_pane.search.clear_button();
        let left_items_col = left_pane.items_col;
        let right_items_col = right_pane.items_col;
        let left_viewport = left_pane.vp;
        let right_viewport = right_pane.vp;
        let clear_btn_node = left_pane.header_action_btn.root();
        let add_matches_btn_node = right_pane.header_action_btn.root();
        let cancel_btn_node = cancel_btn.root();
        let confirm_btn_node = confirm_btn.root();

        let inner = Rc::new(RefCell::new(PickerModalInner {
            model,
            left: left_pane,
            right: right_pane,
            left_query_dirty: false,
            right_query_dirty: false,
            theme: Arc::clone(&ctx.theme),
            tr: lang.translate().clone(),
            closed: false,
            actions: Vec::with_capacity(4),
        }));
        inner_cell.set(Some(Rc::clone(&inner)));

        wire_pane_interactions(
            ctx,
            &inner,
            SymbolPickerSide::Selected,
            left_viewport,
            left_search_node,
            left_search_clear,
            clear_btn_node,
        );
        wire_pane_interactions(
            ctx,
            &inner,
            SymbolPickerSide::Available,
            right_viewport,
            right_search_node,
            right_search_clear,
            add_matches_btn_node,
        );

        let inner_panel = Rc::clone(&inner);
        ctx.window
            .on_event(modal.panel(), EventPhase::Bubble, move |_, win| {
                sync_pending_queries(&inner_panel, win);
                Propagation::Continue
            });

        let pid = modal.id();
        let inner_cancel = Rc::clone(&inner);
        ctx.window
            .on_event(cancel_btn_node, EventPhase::Target, move |_, win| {
                if cancel_flag.replace(false) {
                    {
                        let mut guard = inner_cancel.borrow_mut();
                        if !guard.closed {
                            guard.closed = true;
                            guard.actions.push(SymbolPickerAction::Cancel);
                        }
                    }
                    win.dismiss_overlay(pid);
                }
                Propagation::Continue
            });

        let inner_confirm = Rc::clone(&inner);
        ctx.window
            .on_event(confirm_btn_node, EventPhase::Target, move |_, win| {
                if confirm_flag.replace(false) {
                    {
                        let mut guard = inner_confirm.borrow_mut();
                        if !guard.closed {
                            guard.closed = true;
                            guard.actions.push(SymbolPickerAction::Confirm);
                        }
                    }
                    win.dismiss_overlay(pid);
                }
                Propagation::Continue
            });

        sync_both_panes(&inner, ctx.window);

        Self {
            modal,
            inner,
            left_search_node,
            right_search_node,
            left_items_col,
            right_items_col,
            left_viewport,
            right_viewport,
            clear_btn_node,
            add_matches_btn_node,
            cancel_btn_node,
            confirm_btn_node,
        }
    }

    pub const fn modal_root(&self) -> NodeId {
        self.modal.panel()
    }

    pub const fn left_search_node(&self) -> NodeId {
        self.left_search_node
    }

    pub const fn right_search_node(&self) -> NodeId {
        self.right_search_node
    }

    pub const fn left_items_col(&self) -> NodeId {
        self.left_items_col
    }

    pub const fn right_items_col(&self) -> NodeId {
        self.right_items_col
    }

    pub const fn left_viewport(&self) -> NodeId {
        self.left_viewport
    }

    pub const fn right_viewport(&self) -> NodeId {
        self.right_viewport
    }

    pub const fn clear_btn_node(&self) -> NodeId {
        self.clear_btn_node
    }

    pub const fn add_matches_btn_node(&self) -> NodeId {
        self.add_matches_btn_node
    }

    pub const fn cancel_btn_node(&self) -> NodeId {
        self.cancel_btn_node
    }

    pub const fn confirm_btn_node(&self) -> NodeId {
        self.confirm_btn_node
    }

    pub fn left_highlighted(&self) -> Option<usize> {
        self.inner
            .borrow()
            .model
            .highlighted(SymbolPickerSide::Selected)
    }

    pub fn right_highlighted(&self) -> Option<usize> {
        self.inner
            .borrow()
            .model
            .highlighted(SymbolPickerSide::Available)
    }

    pub fn left_count(&self) -> usize {
        self.inner
            .borrow()
            .model
            .visible_ids(SymbolPickerSide::Selected)
            .len()
    }

    pub fn right_count(&self) -> usize {
        self.inner
            .borrow()
            .model
            .visible_ids(SymbolPickerSide::Available)
            .len()
    }

    pub fn total_selected_count(&self) -> usize {
        self.inner.borrow().model.total_selected_count()
    }

    pub fn total_available_count(&self) -> usize {
        self.inner.borrow().model.total_available_count()
    }

    pub fn draft_selected(&self) -> Vec<SmolStr> {
        self.inner.borrow().model.draft_selected()
    }

    pub fn sync_pending(&mut self, window: &mut Window) {
        sync_pending_queries(&self.inner, window);
    }

    pub fn take_actions(&mut self) -> Vec<SymbolPickerAction> {
        std::mem::take(&mut self.inner.borrow_mut().actions)
    }

    pub fn reconcile_available(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        lang: &LanguageState,
        next_available_sorted: Vec<SmolStr>,
    ) -> bool {
        sync_pending_queries(&self.inner, window);
        let (changed, left_vp, left_list_h, left_total_h, right_vp, right_list_h, right_total_h) = {
            let mut guard = self.inner.borrow_mut();
            guard.theme = Arc::new(theme.clone());
            guard.tr = lang.translate().clone();
            let changed = guard.model.reconcile_available(next_available_sorted);
            if !changed {
                return false;
            }
            for slot in &guard.left.slots {
                slot.bound_entry_id.set(None);
            }
            for slot in &guard.right.slots {
                slot.bound_entry_id.set(None);
            }
            let lt = total_height_for(
                guard.model.visible_ids(SymbolPickerSide::Selected).len(),
                guard.left.row_h,
            );
            let rt = total_height_for(
                guard.model.visible_ids(SymbolPickerSide::Available).len(),
                guard.right.row_h,
            );
            (
                true,
                guard.left.vp,
                guard.left.list_h,
                lt,
                guard.right.vp,
                guard.right.list_h,
                rt,
            )
        };
        if changed {
            clamp_scroll_to_total(window, left_vp, left_list_h, left_total_h);
            clamp_scroll_to_total(window, right_vp, right_list_h, right_total_h);
            sync_both_panes(&self.inner, window);
        }
        changed
    }

    pub fn dismiss(&mut self, window: &mut Window) -> bool {
        self.modal.dismiss(window)
    }

    pub fn close_immediately(&mut self, window: &mut Window) {
        self.inner.borrow_mut().closed = true;
        let _ = window.close_overlay_immediately(self.modal.id());
    }
}

fn mount_pane(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    lang: &LanguageState,
    side: SymbolPickerSide,
    initial_count: usize,
    list_h: f32,
    focus_search: bool,
) -> VirtualSymbolPane {
    let p = ctx.theme.palette;
    let sp = ctx.theme.spacing;
    let pane = ctx.mount_box(
        parent,
        LayoutStyle::default()
            .column()
            .flex_grow(1.0)
            .flex_basis(px(0.0))
            .height_percent(1.0)
            .min_size(px(0.0), px(0.0))
            .padding(LogicalEdges::all(sp.md))
            .gap(px(0.0), sp.sm)
            .overflow_hidden(),
        VisualStyle::default(),
    );

    let header_row = ctx.mount_box(
        pane,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .height(ControlSize::Xs.height())
            .align_center()
            .justify_between()
            .gap(sp.xs, px(0.0))
            .flex_shrink(0.0),
        VisualStyle::default(),
    );
    let title_text = match side {
        SymbolPickerSide::Selected => t!(
            lang.translate(),
            "widget.liquidations.symbol_picker_selected",
            count = initial_count
        ),
        SymbolPickerSide::Available => t!(
            lang.translate(),
            "widget.liquidations.symbol_picker_available",
            count = initial_count
        ),
    };
    let mut title_style = ctx
        .theme
        .text_style(TextRole::SectionTitle, p.text_primary)
        .tabular();
    (
        title_style.wrap,
        title_style.overflow,
        title_style.max_lines,
    ) = (TextWrap::NoWrap, TextOverflow::Ellipsis, Some(1));
    let header_title = ctx.mount_text_styled(
        header_row,
        title_text,
        title_style,
        LayoutStyle::default()
            .flex_grow(1.0)
            .flex_shrink(1.0)
            .min_width(px(0.0))
            .overflow_hidden(),
    );

    let action_label = match side {
        SymbolPickerSide::Selected => lang.text("widget.liquidations.symbol_picker_clear"),
        SymbolPickerSide::Available => lang.text("widget.liquidations.symbol_picker_add_matches"),
    };
    let header_action_btn = Button::new(action_label)
        .tone(ButtonTone::Ghost)
        .size(ControlSize::Xs)
        .mount(ctx, header_row);
    let header_action_layout = ctx
        .window
        .layout_style(header_action_btn.root())
        .expect("header action button layout");
    let header_action_visible = match side {
        SymbolPickerSide::Selected => initial_count > 0,
        SymbolPickerSide::Available => false,
    };
    if !header_action_visible {
        ctx.set_layout_style(
            header_action_btn.root(),
            LayoutStyle::default().display_none(),
        );
    }

    let placeholder = match side {
        SymbolPickerSide::Selected => {
            lang.text("widget.liquidations.symbol_picker_search_selected")
        }
        SymbolPickerSide::Available => {
            lang.text("widget.liquidations.symbol_picker_search_available")
        }
    };
    let search = SearchInput::new("")
        .placeholder(placeholder.clone())
        .size(ControlSize::Sm)
        .focused(focus_search)
        .a11y_label(placeholder)
        .mount(ctx, pane);

    let scroll_area = ScrollArea::new()
        .layout(
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .flex_grow(1.0)
                .min_size(px(0.0), px(0.0)),
        )
        .mount(ctx, pane);
    let vp = scroll_area.viewport();

    let items_col = ctx.mount_box(
        vp,
        LayoutStyle::default()
            .relative()
            .width_percent(1.0)
            .height(px(0.0))
            .flex_shrink(0.0),
        VisualStyle::default(),
    );

    let empty_title = match side {
        SymbolPickerSide::Selected => lang.text("widget.liquidations.symbol_picker_empty_selected"),
        SymbolPickerSide::Available => {
            lang.text("widget.liquidations.symbol_picker_empty_available")
        }
    };
    let empty_icon = match side {
        SymbolPickerSide::Selected => IconName::Info,
        SymbolPickerSide::Available => IconName::Search,
    };
    let empty_node = EmptyState::new(empty_title)
        .icon(Some(empty_icon))
        .mount(ctx, vp);
    let empty_layout = ctx
        .window
        .layout_style(empty_node)
        .expect("empty state layout");
    ctx.set_layout_style(empty_node, LayoutStyle::default().display_none());

    let row_h = ctx.theme.chrome.row_height.0;
    let stride = row_h + ROW_GAP_PX;
    let pool_len =
        ((list_h / stride).ceil().max(1.0) as usize + 2 * POOL_OVERSCAN).min(MAX_POOL_SLOTS);
    let mut slots = Vec::with_capacity(pool_len);
    for _ in 0..pool_len {
        let row = ctx.mount_box(
            items_col,
            LayoutStyle::default().display_none(),
            VisualStyle::default()
                .with_background(Color::TRANSPARENT)
                .with_radius(ctx.theme.radius.base),
        );
        ctx.set_a11y(
            row,
            accesskit::Role::ListBoxOption,
            SmolStr::new_static(""),
            None,
        );
        ctx.set_focusable(row, FocusPolicy::PointerOnly);
        ctx.set_cursor(row, Cursor::Pointer);
        ctx.window
            .set_state_style(row, row_state_style(&ctx.theme, Color::TRANSPARENT));

        let mut lbl_style = ctx.theme.text_style(TextRole::ControlLabel, p.text_primary);
        (lbl_style.wrap, lbl_style.overflow, lbl_style.max_lines) =
            (TextWrap::NoWrap, TextOverflow::Ellipsis, Some(1));
        let label = ctx.mount_text_styled(
            row,
            SmolStr::new_static(""),
            lbl_style,
            LayoutStyle::default()
                .flex_grow(1.0)
                .flex_shrink(1.0)
                .min_width(px(0.0)),
        );
        ctx.window.set_pointer_transparent(label, true);

        let offline_badge = match side {
            SymbolPickerSide::Selected => {
                let badge = Badge::new(lang.text("widget.liquidations.symbol_offline"))
                    .tone(BadgeTone::Warning)
                    .mount(ctx, row);
                let badge_lay = ctx
                    .window
                    .layout_style(badge.root())
                    .expect("offline badge layout");
                ctx.set_layout_style(badge.root(), LayoutStyle::default().display_none());
                ctx.window.set_pointer_transparent(badge.root(), true);
                ctx.set_a11y_hidden(badge.root(), true);
                let remove_btn = IconButton::new(
                    IconName::Close,
                    lang.text("widget.liquidations.symbol_picker_clear"),
                )
                .size(ControlSize::Xs)
                .style(IconButtonStyle::TintOnly)
                .icon_size(IconSize::Xs.px())
                .tint_colors(IconTintColors::muted(&ctx.theme))
                .mount(ctx, row);
                ctx.set_focusable(remove_btn.root(), FocusPolicy::None);
                Some((badge, badge_lay, remove_btn.root()))
            }
            SymbolPickerSide::Available => {
                let plus_ic = Icon::new(IconName::Plus)
                    .icon_size(IconSize::Xs)
                    .color(p.text_muted)
                    .mount(ctx, row);
                ctx.window.set_pointer_transparent(plus_ic, true);
                None
            }
        };

        let bound_vis_idx = Rc::new(Cell::new(None));
        let (offline_pair, remove_btn) = match offline_badge {
            Some((b, l, r)) => (Some((b, l)), Some(r)),
            None => (None, None),
        };
        slots.push(PickerRowSlot {
            row,
            label,
            offline_badge: offline_pair,
            remove_btn,
            bound_vis_idx,
            bound_entry_id: Cell::new(None),
            vis_visible: Cell::new(false),
            vis_highlighted: Cell::new(false),
            vis_offline: Cell::new(false),
        });
    }

    VirtualSymbolPane {
        header_title,
        header_action_btn,
        header_action_layout,
        header_action_visible,
        last_header_count: initial_count,
        search,
        _scroll_area: scroll_area,
        vp,
        items_col,
        empty_node,
        empty_layout,
        slots,
        row_h,
        list_h,
        pad_x: sp.sm,
        vis_col_height: None,
        vis_empty_visible: false,
    }
}

fn wire_pane_interactions(
    ctx: &mut UiContext<'_>,
    inner: &Rc<RefCell<PickerModalInner>>,
    side: SymbolPickerSide,
    vp: NodeId,
    search_text_node: NodeId,
    search_clear_btn: NodeId,
    header_action_btn: NodeId,
) {
    let inner_scroll = Rc::clone(inner);
    ctx.window.on_scroll_change(vp, move |state, win| {
        let sy = state.offset.y.0;
        let vp_h = state.viewport.height.0;
        let mut guard = inner_scroll.borrow_mut();
        sync_pane_inner(&mut guard, win, side, Some((sy, vp_h)));
    });

    let inner_lay = Rc::clone(inner);
    ctx.window.on_layout_change(vp, move |_, win| {
        sync_pane(&inner_lay, win, side);
    });

    let inner_ed = Rc::clone(inner);
    ctx.window.on_editor_change(search_text_node, move |next| {
        let mut guard = inner_ed.borrow_mut();
        if guard.model.set_query(side, next) {
            match side {
                SymbolPickerSide::Selected => guard.left_query_dirty = true,
                SymbolPickerSide::Available => guard.right_query_dirty = true,
            }
        }
    });

    let inner_clear = Rc::clone(inner);
    ctx.window
        .on_event(search_clear_btn, EventPhase::Target, move |_, win| {
            sync_query_if_dirty(&inner_clear, win, side);
            Propagation::Continue
        });

    let inner_key = Rc::clone(inner);
    ctx.window
        .on_event(search_text_node, EventPhase::Target, move |ev, win| {
            sync_query_if_dirty(&inner_key, win, side);
            let RoutedEvent::KeyDown { key, repeat, .. } = ev.event else {
                return Propagation::Continue;
            };
            match key {
                KeyCode::ArrowDown => {
                    let nav = {
                        let mut guard = inner_key.borrow_mut();
                        let next = guard.model.move_highlight(side, 1);
                        let pane = pane_ref(&guard, side);
                        let total_h =
                            total_height_for(guard.model.visible_ids(side).len(), pane.row_h);
                        next.map(|hi| (pane.vp, hi, pane.row_h, pane.list_h, total_h))
                    };
                    if let Some((vp_id, hi, row_h, list_h, total_h)) = nav {
                        ensure_row_visible(win, vp_id, hi, row_h, list_h, total_h);
                    }
                    sync_pane(&inner_key, win, side);
                    Propagation::Stop
                }
                KeyCode::ArrowUp => {
                    let nav = {
                        let mut guard = inner_key.borrow_mut();
                        let next = guard.model.move_highlight(side, -1);
                        let pane = pane_ref(&guard, side);
                        let total_h =
                            total_height_for(guard.model.visible_ids(side).len(), pane.row_h);
                        next.map(|hi| (pane.vp, hi, pane.row_h, pane.list_h, total_h))
                    };
                    if let Some((vp_id, hi, row_h, list_h, total_h)) = nav {
                        ensure_row_visible(win, vp_id, hi, row_h, list_h, total_h);
                    }
                    sync_pane(&inner_key, win, side);
                    Propagation::Stop
                }
                KeyCode::Enter if !repeat => {
                    let activated = {
                        let mut guard = inner_key.borrow_mut();
                        guard.model.activate_highlighted(side)
                    };
                    if activated {
                        clamp_and_sync_both(&inner_key, win);
                    }
                    Propagation::Stop
                }
                _ => Propagation::Continue,
            }
        });

    let inner_hdr = Rc::clone(inner);
    ctx.window
        .on_event(header_action_btn, EventPhase::Target, move |ev, win| {
            if !is_activate(&ev.event) {
                return Propagation::Continue;
            }
            let changed = {
                let mut guard = inner_hdr.borrow_mut();
                match side {
                    SymbolPickerSide::Selected => guard.model.clear_selected(),
                    SymbolPickerSide::Available => guard.model.add_all_right_matches(),
                }
            };
            if changed {
                clamp_and_sync_both(&inner_hdr, win);
            }
            Propagation::Stop
        });

    struct SlotBinding {
        row: NodeId,
        remove_btn: Option<NodeId>,
        vis_idx: Rc<Cell<Option<usize>>>,
    }

    let slot_bindings: Vec<SlotBinding> = {
        let guard = inner.borrow();
        let pane = pane_ref(&guard, side);
        pane.slots
            .iter()
            .map(|s| SlotBinding {
                row: s.row,
                remove_btn: s.remove_btn,
                vis_idx: Rc::clone(&s.bound_vis_idx),
            })
            .collect()
    };

    for binding in slot_bindings {
        let (row_node, remove_node, vis_cell) = (binding.row, binding.remove_btn, binding.vis_idx);
        let inner_row = Rc::clone(inner);
        let cell_row = Rc::clone(&vis_cell);
        ctx.window
            .on_event(row_node, EventPhase::Target, move |ev, win| {
                if !is_activate(&ev.event) {
                    return Propagation::Continue;
                }
                let Some(vis_idx) = cell_row.get() else {
                    return Propagation::Continue;
                };
                let changed = {
                    let mut guard = inner_row.borrow_mut();
                    match side {
                        SymbolPickerSide::Selected => guard.model.remove_left_visible(vis_idx),
                        SymbolPickerSide::Available => guard.model.add_right_visible(vis_idx),
                    }
                };
                if changed {
                    clamp_and_sync_both(&inner_row, win);
                }
                Propagation::Stop
            });

        if let Some(rm_node) = remove_node {
            let inner_rm = Rc::clone(inner);
            let cell_rm = Rc::clone(&vis_cell);
            ctx.window
                .on_event(rm_node, EventPhase::Target, move |ev, win| {
                    if !is_activate(&ev.event) {
                        return Propagation::Continue;
                    }
                    if let Some(vis_idx) = cell_rm.get() {
                        let changed = inner_rm.borrow_mut().model.remove_left_visible(vis_idx);
                        if changed {
                            clamp_and_sync_both(&inner_rm, win);
                        }
                    }
                    Propagation::Stop
                });
        }
    }
}

fn pane_ref(inner: &PickerModalInner, side: SymbolPickerSide) -> &VirtualSymbolPane {
    match side {
        SymbolPickerSide::Selected => &inner.left,
        SymbolPickerSide::Available => &inner.right,
    }
}

fn sync_pending_queries(inner: &Rc<RefCell<PickerModalInner>>, window: &mut Window) {
    sync_query_if_dirty(inner, window, SymbolPickerSide::Selected);
    sync_query_if_dirty(inner, window, SymbolPickerSide::Available);
}

fn sync_query_if_dirty(
    inner: &Rc<RefCell<PickerModalInner>>,
    window: &mut Window,
    side: SymbolPickerSide,
) {
    let reset_vp = {
        let mut guard = inner.borrow_mut();
        let dirty = match side {
            SymbolPickerSide::Selected => &mut guard.left_query_dirty,
            SymbolPickerSide::Available => &mut guard.right_query_dirty,
        };
        if !*dirty {
            None
        } else {
            *dirty = false;
            Some(pane_ref(&guard, side).vp)
        }
    };
    if let Some(vp) = reset_vp {
        reset_scroll_top(window, vp);
        sync_pane(inner, window, side);
    }
}

fn clamp_and_sync_both(inner: &Rc<RefCell<PickerModalInner>>, window: &mut Window) {
    let (left_vp, left_list_h, left_total_h, right_vp, right_list_h, right_total_h) = {
        let guard = inner.borrow();
        (
            guard.left.vp,
            guard.left.list_h,
            total_height_for(
                guard.model.visible_ids(SymbolPickerSide::Selected).len(),
                guard.left.row_h,
            ),
            guard.right.vp,
            guard.right.list_h,
            total_height_for(
                guard.model.visible_ids(SymbolPickerSide::Available).len(),
                guard.right.row_h,
            ),
        )
    };
    clamp_scroll_to_total(window, left_vp, left_list_h, left_total_h);
    clamp_scroll_to_total(window, right_vp, right_list_h, right_total_h);
    sync_both_panes(inner, window);
}

fn sync_both_panes(inner: &Rc<RefCell<PickerModalInner>>, window: &mut Window) {
    sync_pane(inner, window, SymbolPickerSide::Selected);
    sync_pane(inner, window, SymbolPickerSide::Available);
}

fn sync_pane(inner: &Rc<RefCell<PickerModalInner>>, window: &mut Window, side: SymbolPickerSide) {
    let mut guard = inner.borrow_mut();
    sync_pane_inner(&mut guard, window, side, None);
}

fn sync_pane_inner(
    guard: &mut PickerModalInner,
    window: &mut Window,
    side: SymbolPickerSide,
    scroll_override: Option<(f32, f32)>,
) {
    let theme = Arc::clone(&guard.theme);
    let tr = guard.tr.clone();
    let p = theme.palette;
    let total_count = match side {
        SymbolPickerSide::Selected => guard.model.total_selected_count(),
        SymbolPickerSide::Available => guard.model.total_available_count(),
    };
    let action_should_show = match side {
        SymbolPickerSide::Selected => total_count > 0,
        SymbolPickerSide::Available => guard.model.can_add_right_matches(),
    };
    let highlighted = guard.model.highlighted(side);
    let can_split_borrow = &mut *guard;
    let model = &can_split_borrow.model;
    let pane = match side {
        SymbolPickerSide::Selected => &mut can_split_borrow.left,
        SymbolPickerSide::Available => &mut can_split_borrow.right,
    };

    if pane.last_header_count != total_count {
        pane.last_header_count = total_count;
        let next_title = match side {
            SymbolPickerSide::Selected => t!(
                &tr,
                "widget.liquidations.symbol_picker_selected",
                count = total_count
            ),
            SymbolPickerSide::Available => t!(
                &tr,
                "widget.liquidations.symbol_picker_available",
                count = total_count
            ),
        };
        let _ = window.set_text_paint_only(pane.header_title, next_title);
    }

    if pane.header_action_visible != action_should_show {
        pane.header_action_visible = action_should_show;
        let lay = if action_should_show {
            pane.header_action_layout.clone()
        } else {
            LayoutStyle::default().display_none()
        };
        let _ = window.set_layout_style(pane.header_action_btn.root(), lay);
    }

    let visible = model.visible_ids(side);
    let total_items = visible.len();

    if total_items == 0 {
        if pane.vis_col_height.take().is_some() {
            let _ = window.set_layout_style(pane.items_col, LayoutStyle::default().display_none());
        }
        if !pane.vis_empty_visible {
            let _ = window.set_layout_style(pane.empty_node, pane.empty_layout.clone());
            pane.vis_empty_visible = true;
        }
        for slot in &pane.slots {
            if slot.vis_visible.get() {
                let _ = window.set_layout_style(slot.row, LayoutStyle::default().display_none());
                slot.vis_visible.set(false);
                slot.bound_vis_idx.set(None);
                slot.bound_entry_id.set(None);
            }
        }
        return;
    }

    if pane.vis_empty_visible {
        let _ = window.set_layout_style(pane.empty_node, LayoutStyle::default().display_none());
        pane.vis_empty_visible = false;
    }

    let total_h = total_height_for(total_items, pane.row_h);
    if pane.vis_col_height != Some(total_h) {
        let _ = window.set_layout_style(
            pane.items_col,
            LayoutStyle::default()
                .relative()
                .width_percent(1.0)
                .height(px(total_h))
                .flex_shrink(0.0),
        );
        pane.vis_col_height = Some(total_h);
    }

    let (scroll_y, raw_vp_h) = match scroll_override {
        Some(pair) => pair,
        None => (
            window.scroll_offset(pane.vp).y.0,
            window.scroll_viewport(pane.vp).height.0,
        ),
    };
    let eff_vp_h = if raw_vp_h > 0.0 {
        raw_vp_h
    } else {
        total_h.min(pane.list_h)
    };
    let max_scroll = (total_h - eff_vp_h).max(0.0);
    let sy = scroll_y.clamp(0.0, max_scroll);
    let stride = pane.row_h + ROW_GAP_PX;
    let first = ((sy / stride).floor().max(0.0) as usize).min(total_items - 1);
    let last = (((sy + eff_vp_h) / stride).floor().max(0.0) as usize)
        .min(total_items - 1)
        .max(first);
    let pool_len = pane.slots.len();
    let start = first.saturating_sub(POOL_OVERSCAN);
    let end = (last + 1 + POOL_OVERSCAN)
        .min(total_items)
        .min(start + pool_len);
    let start_mod = start % pool_len;

    for (slot_idx, slot) in pane.slots.iter().enumerate() {
        let offset = (slot_idx + pool_len - start_mod) % pool_len;
        let vis_idx = start + offset;
        if vis_idx >= end {
            if slot.vis_visible.get() {
                let _ = window.set_layout_style(slot.row, LayoutStyle::default().display_none());
                slot.vis_visible.set(false);
                slot.bound_vis_idx.set(None);
                slot.bound_entry_id.set(None);
            }
            continue;
        }

        let entry_id = visible[vis_idx];
        let entry = model.entry(entry_id).expect("valid picker entry id");
        let is_hi = highlighted == Some(vis_idx);
        let is_offline = !entry.available;

        if !slot.vis_visible.get() || slot.bound_vis_idx.get() != Some(vis_idx) {
            let top_px = vis_idx as f32 * stride;
            let _ =
                window.set_layout_style(slot.row, slot_row_layout(top_px, pane.row_h, pane.pad_x));
            slot.vis_visible.set(true);
            slot.bound_vis_idx.set(Some(vis_idx));
        }

        if slot.bound_entry_id.get() != Some(entry_id) {
            slot.bound_entry_id.set(Some(entry_id));
            window.set_a11y_label(slot.row, entry.symbol.clone());
            let _ = window.set_text_paint_only(slot.label, entry.symbol.clone());
        }

        if let Some((badge, badge_lay)) = &slot.offline_badge
            && slot.vis_offline.get() != is_offline
        {
            slot.vis_offline.set(is_offline);
            let lay = if is_offline {
                badge_lay.clone()
            } else {
                LayoutStyle::default().display_none()
            };
            let _ = window.set_layout_style(badge.root(), lay);
        }

        if slot.vis_highlighted.get() != is_hi {
            slot.vis_highlighted.set(is_hi);
            let bg = if is_hi {
                p.accent_soft
            } else {
                Color::TRANSPARENT
            };
            let _ = window.set_visual_style(
                slot.row,
                VisualStyle::default()
                    .with_background(bg)
                    .with_radius(theme.radius.base),
            );
            window.set_state_style(slot.row, row_state_style(&theme, bg));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sym(s: &str) -> SmolStr {
        SmolStr::new(s)
    }

    fn visible_symbols(model: &SymbolPickerModel, side: SymbolPickerSide) -> Vec<SmolStr> {
        model
            .visible_ids(side)
            .iter()
            .map(|&id| model.entry(id).expect("entry").symbol.clone())
            .collect()
    }

    #[test]
    fn model_initialization_ordering_and_mutual_exclusion() {
        let available = vec![
            sym("SOL/USDT:USDT"),
            sym("BTC/USDT:USDT"),
            sym("ETH/USDT:USDT"),
            sym("BTC/USDT:USDT"),
        ];
        let selected = vec![
            sym(" ETH/USDT:USDT "),
            sym("   "),
            sym("OFFLINE/USDT:USDT"),
            sym("ETH/USDT:USDT"),
        ];
        let model = SymbolPickerModel::new(available, &selected);

        assert_eq!(model.available_count(), 3);
        assert_eq!(model.total_selected_count(), 2);
        assert_eq!(model.total_available_count(), 2);
        assert_eq!(model.highlighted(SymbolPickerSide::Selected), None);
        assert_eq!(model.highlighted(SymbolPickerSide::Available), None);
        assert_eq!(
            model.draft_selected(),
            vec![sym("ETH/USDT:USDT"), sym("OFFLINE/USDT:USDT")]
        );
        assert_eq!(
            visible_symbols(&model, SymbolPickerSide::Selected),
            vec![sym("ETH/USDT:USDT"), sym("OFFLINE/USDT:USDT")]
        );
        assert_eq!(
            visible_symbols(&model, SymbolPickerSide::Available),
            vec![sym("BTC/USDT:USDT"), sym("SOL/USDT:USDT")]
        );
        let offline_id = model.visible_ids(SymbolPickerSide::Selected)[1];
        assert!(!model.entry(offline_id).expect("offline entry").available);
    }

    #[test]
    fn model_add_remove_incremental_ordering_and_clear() {
        let available = vec![
            sym("ADA/USDT:USDT"),
            sym("BTC/USDT:USDT"),
            sym("ETH/USDT:USDT"),
            sym("SOL/USDT:USDT"),
        ];
        let mut model = SymbolPickerModel::new(available, &[]);

        assert!(model.add_right_visible(2));
        assert!(model.add_right_visible(1));
        assert_eq!(
            model.draft_selected(),
            vec![sym("BTC/USDT:USDT"), sym("ETH/USDT:USDT")]
        );
        assert_eq!(
            visible_symbols(&model, SymbolPickerSide::Available),
            vec![sym("ADA/USDT:USDT"), sym("SOL/USDT:USDT")]
        );

        assert!(model.remove_left_visible(1));
        assert_eq!(model.draft_selected(), vec![sym("BTC/USDT:USDT")]);
        assert_eq!(
            visible_symbols(&model, SymbolPickerSide::Available),
            vec![
                sym("ADA/USDT:USDT"),
                sym("ETH/USDT:USDT"),
                sym("SOL/USDT:USDT")
            ]
        );

        assert!(model.clear_selected());
        assert_eq!(model.total_selected_count(), 0);
        assert_eq!(model.total_available_count(), 4);
        assert!(!model.clear_selected());
    }

    #[test]
    fn model_nucleo_search_incremental_and_add_all_matches() {
        let available = vec![
            sym("BTC/USDC:USDC"),
            sym("BTC/USDT:USDT"),
            sym("ETH/USDC:USDC"),
            sym("ETH/USDT:USDT"),
            sym("SOL/USDT:USDT"),
        ];
        let mut model = SymbolPickerModel::new(available, &[sym("ETH/USDT:USDT")]);

        assert!(!model.can_add_right_matches());
        assert!(model.set_query(SymbolPickerSide::Available, "btcus"));
        assert!(model.can_add_right_matches());
        let right = visible_symbols(&model, SymbolPickerSide::Available);
        assert_eq!(right, vec![sym("BTC/USDC:USDC"), sym("BTC/USDT:USDT")]);

        assert!(model.set_query(SymbolPickerSide::Available, "btc usdt"));
        assert_eq!(
            visible_symbols(&model, SymbolPickerSide::Available),
            vec![sym("BTC/USDT:USDT")]
        );

        assert!(model.add_all_right_matches());
        assert!(!model.can_add_right_matches());
        assert_eq!(
            model.draft_selected(),
            vec![sym("BTC/USDT:USDT"), sym("ETH/USDT:USDT")]
        );

        assert!(model.set_query(SymbolPickerSide::Available, "btc"));
        assert_eq!(
            visible_symbols(&model, SymbolPickerSide::Available),
            vec![sym("BTC/USDC:USDC")]
        );
        assert!(model.remove_left_visible(0));
        assert_eq!(
            visible_symbols(&model, SymbolPickerSide::Available),
            vec![sym("BTC/USDC:USDC"), sym("BTC/USDT:USDT")]
        );
    }

    #[test]
    fn model_left_query_incremental_add_preserves_score_and_newest_tiebreak() {
        let available = vec![
            sym("BTC/USDC:USDC"),
            sym("BTC/USDT:USDT"),
            sym("SOL/USDT:USDT"),
        ];
        let mut model = SymbolPickerModel::new(available, &[sym("BTC/USDC:USDC")]);
        assert!(model.set_query(SymbolPickerSide::Selected, "btc"));
        assert!(model.add_right_visible(0));
        let left = visible_symbols(&model, SymbolPickerSide::Selected);
        assert_eq!(left, vec![sym("BTC/USDT:USDT"), sym("BTC/USDC:USDC")]);
    }

    #[test]
    fn model_silent_highlight_and_keyboard_navigation() {
        let available = vec![
            sym("AAA/USDT:USDT"),
            sym("BBB/USDT:USDT"),
            sym("CCC/USDT:USDT"),
        ];
        let mut model = SymbolPickerModel::new(available, &[]);

        assert!(!model.activate_highlighted(SymbolPickerSide::Available));
        assert_eq!(model.total_selected_count(), 0);

        assert_eq!(
            model.move_highlight(SymbolPickerSide::Available, 1),
            Some(0)
        );
        assert_eq!(
            model.move_highlight(SymbolPickerSide::Available, -1),
            Some(2)
        );
        assert_eq!(
            model.move_highlight(SymbolPickerSide::Available, 1),
            Some(0)
        );
        assert!(model.activate_highlighted(SymbolPickerSide::Available));
        assert_eq!(model.draft_selected(), vec![sym("AAA/USDT:USDT")]);
        assert_eq!(model.highlighted(SymbolPickerSide::Available), None);
        assert_eq!(model.highlighted(SymbolPickerSide::Selected), None);
    }

    #[test]
    fn model_reconcile_available_preserves_draft_queries_and_flips_offline() {
        let available = vec![sym("BTC/USDT:USDT"), sym("ETH/USDT:USDT")];
        let mut model =
            SymbolPickerModel::new(available, &[sym("ETH/USDT:USDT"), sym("SOL/USDT:USDT")]);
        assert!(model.set_query(SymbolPickerSide::Selected, "s"));
        assert!(model.set_query(SymbolPickerSide::Available, "b"));

        assert!(!model.reconcile_available(vec![sym("ETH/USDT:USDT"), sym("BTC/USDT:USDT")]));

        let next = vec![sym("BTC/USDT:USDT"), sym("SOL/USDT:USDT")];
        assert!(model.reconcile_available(next));
        assert_eq!(model.query(SymbolPickerSide::Selected), "s");
        assert_eq!(model.query(SymbolPickerSide::Available), "b");
        assert_eq!(
            model.draft_selected(),
            vec![sym("ETH/USDT:USDT"), sym("SOL/USDT:USDT")]
        );
        let eth_id = model
            .selected_rev
            .iter()
            .copied()
            .find(|&id| model.entry(id).expect("entry").symbol == "ETH/USDT:USDT")
            .expect("eth present");
        let sol_id = model
            .selected_rev
            .iter()
            .copied()
            .find(|&id| model.entry(id).expect("entry").symbol == "SOL/USDT:USDT")
            .expect("sol present");
        assert!(!model.entry(eth_id).expect("eth").available);
        assert!(model.entry(sol_id).expect("sol").available);
    }
}
