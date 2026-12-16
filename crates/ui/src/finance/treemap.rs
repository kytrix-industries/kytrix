use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::OnceLock,
};

use smallvec::SmallVec;
use smol_str::{SmolStr, format_smolstr};

use crate::{
    app::Window,
    color::Color,
    interaction::{EventPhase, Propagation, RoutedEvent},
    kit::context::{UiContext, ls},
    math::{LogicalEdges, LogicalRect, LogicalSize, nn_f32, px},
    style::{Cursor, FontFamilyRole, LayoutStyle, VisualStyle},
    text::shaper::{TextContent, TextOverflow, TextStyle, TextWrap, UnitGlyphMetrics},
    theme::Theme,
    tree::{FocusPolicy, NodeId},
};

pub const TREEMAP_GUTTER: f32 = 2.0;
pub const MIN_TITLE_FS: f32 = 10.0;
pub const MAX_TITLE_FS: f32 = 26.0;
pub const MIN_SUBTITLE_FS: f32 = 9.0;
pub const MAX_SUBTITLE_FS: f32 = 16.0;
pub const TILE_PAD_X: f32 = 4.0;
pub const TILE_PAD_Y: f32 = 3.0;
pub const TILE_LINE_GAP: f32 = 1.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TreemapTone {
    Up,
    Down,
    Flat,
}

#[derive(Clone, Debug)]
pub struct TreemapItem {
    pub id: SmolStr,
    pub title: SmolStr,
    pub subtitle: SmolStr,
    pub weight: f64,
    pub tone: TreemapTone,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TreemapLayoutRect {
    pub index: usize,
    pub rect: LogicalRect,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TreemapFittedTile {
    pub index: usize,
    pub rect: LogicalRect,
    pub title_font_size: f32,
    pub subtitle_font_size: Option<f32>,
}

fn squarify_worst(row_sum: f64, a_max: f64, a_min: f64, s: f64) -> f64 {
    let s2 = s * s;
    let sum2 = row_sum * row_sum;
    ((s2 * a_max) / sum2.max(f64::MIN_POSITIVE)).max(sum2 / (s2 * a_min).max(f64::MIN_POSITIVE))
}

#[allow(clippy::too_many_arguments)]
fn push_treemap_tile(
    index: usize,
    tx: f64,
    ty: f64,
    tw: f64,
    th: f64,
    bounds: LogicalRect,
    gutter: f32,
    out: &mut Vec<TreemapLayoutRect>,
) {
    let bx0 = bounds.origin.x.0;
    let by0 = bounds.origin.y.0;
    let bx1 = bounds.right().0;
    let by1 = bounds.bottom().0;
    let x0 = (tx as f32).clamp(bx0, bx1);
    let x1 = ((tx + tw) as f32).clamp(x0, bx1);
    let y0 = (ty as f32).clamp(by0, by1);
    let y1 = ((ty + th) as f32).clamp(y0, by1);
    let bw = (x1 - x0).max(0.0);
    let bh = (y1 - y0).max(0.0);
    let (gx, gy) = (
        gutter.min((bw - 1.0).max(0.0)),
        gutter.min((bh - 1.0).max(0.0)),
    );
    out.push(TreemapLayoutRect {
        index,
        rect: LogicalRect::new(
            px(x0 + gx * 0.5),
            px(y0 + gy * 0.5),
            px((bw - gx).max(0.0)),
            px((bh - gy).max(0.0)),
        ),
    });
}

pub fn compute_treemap_layout_into(
    weights: &[f64],
    bounds: LogicalRect,
    gutter: f32,
    out: &mut Vec<TreemapLayoutRect>,
) {
    out.clear();
    if !(bounds.is_finite() && bounds.size.width.0 > 1.0 && bounds.size.height.0 > 1.0) {
        return;
    }
    let mut max_w = 0.0f64;
    let mut count = 0usize;
    for &w in weights {
        if w.is_finite() && w > 0.0 {
            if w > max_w {
                max_w = w;
            }
            count += 1;
        }
    }
    if max_w <= 0.0 || count == 0 {
        return;
    }
    let mut items: SmallVec<[(usize, f64); 32]> = SmallVec::with_capacity(count);
    let mut total_weight = 0.0f64;
    for (idx, &w) in weights.iter().enumerate() {
        if w.is_finite() && w > 0.0 {
            let wn = (w / max_w).max(1e-15);
            items.push((idx, wn));
            total_weight += wn;
        }
    }
    if !items.is_sorted_by(|a, b| b.1.total_cmp(&a.1).is_le()) {
        items.sort_unstable_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    }
    out.reserve(items.len());
    let g = nn_f32(gutter);
    let mut rx = f64::from(bounds.origin.x.0);
    let mut ry = f64::from(bounds.origin.y.0);
    let mut rw = f64::from(bounds.size.width.0);
    let mut rh = f64::from(bounds.size.height.0);
    let mut rem_weight = total_weight;
    let mut start = 0usize;
    let n = items.len();
    while start < n {
        if rw <= 0.0 || rh <= 0.0 || rem_weight <= 0.0 {
            for &(idx, _) in &items[start..] {
                push_treemap_tile(idx, rx, ry, 0.0, 0.0, bounds, g, out);
            }
            break;
        }
        let scale = (rw * rh) / rem_weight;
        let s = rw.min(rh);
        let w0 = items[start].1;
        let a0 = w0 * scale;
        let mut row_w_sum = w0;
        let mut row_a_sum = a0;
        let row_a_max = a0;
        let mut row_a_min = a0;
        let mut cur_worst = squarify_worst(row_a_sum, row_a_max, row_a_min, s);
        let mut end = start + 1;
        while end < n {
            let wi = items[end].1;
            let ai = wi * scale;
            let next_sum = row_a_sum + ai;
            let next_min = row_a_min.min(ai);
            let next_max = row_a_max.max(ai);
            let next_worst = squarify_worst(next_sum, next_max, next_min, s);
            if next_worst <= cur_worst {
                row_w_sum += wi;
                row_a_sum = next_sum;
                row_a_min = next_min;
                cur_worst = next_worst;
                end += 1;
            } else {
                break;
            }
        }
        let is_last_row = end == n;
        let row_frac = if is_last_row {
            1.0
        } else {
            (row_w_sum / rem_weight).clamp(0.0, 1.0)
        };
        if rw >= rh {
            let strip_w = if is_last_row { rw } else { rw * row_frac };
            let row_end_y = ry + rh;
            let mut cy = ry;
            for (pos, &(orig_idx, wk)) in items[start..end].iter().enumerate() {
                let tile_h = if start + pos + 1 == end {
                    (row_end_y - cy).max(0.0)
                } else {
                    (rh * (wk / row_w_sum)).clamp(0.0, (row_end_y - cy).max(0.0))
                };
                push_treemap_tile(orig_idx, rx, cy, strip_w, tile_h, bounds, g, out);
                cy += tile_h;
            }
            rx += strip_w;
            rw = (rw - strip_w).max(0.0);
        } else {
            let strip_h = if is_last_row { rh } else { rh * row_frac };
            let row_end_x = rx + rw;
            let mut cx = rx;
            for (pos, &(orig_idx, wk)) in items[start..end].iter().enumerate() {
                let tile_w = if start + pos + 1 == end {
                    (row_end_x - cx).max(0.0)
                } else {
                    (rw * (wk / row_w_sum)).clamp(0.0, (row_end_x - cx).max(0.0))
                };
                push_treemap_tile(orig_idx, cx, ry, tile_w, strip_h, bounds, g, out);
                cx += tile_w;
            }
            ry += strip_h;
            rh = (rh - strip_h).max(0.0);
        }
        start = end;
        rem_weight = (rem_weight - row_w_sum).max(0.0);
        if start < n && rem_weight <= 0.0 {
            rem_weight = items[start..].iter().map(|i| i.1).sum();
        }
    }
}

pub fn compute_treemap_layout(
    weights: &[f64],
    bounds: LogicalRect,
    gutter: f32,
) -> Vec<TreemapLayoutRect> {
    let mut out = Vec::new();
    compute_treemap_layout_into(weights, bounds, gutter, &mut out);
    out
}

fn title_metrics() -> &'static UnitGlyphMetrics {
    static METRICS: OnceLock<UnitGlyphMetrics> = OnceLock::new();
    METRICS.get_or_init(|| {
        let mut st = TextStyle::default()
            .with_family_role(FontFamilyRole::Sans)
            .with_weight(700)
            .with_wrap(TextWrap::NoWrap);
        st.line_height = 1.15;
        UnitGlyphMetrics::from_style(&st)
    })
}

fn subtitle_metrics() -> &'static UnitGlyphMetrics {
    static METRICS: OnceLock<UnitGlyphMetrics> = OnceLock::new();
    METRICS.get_or_init(|| {
        let mut st = TextStyle::default()
            .with_family_role(FontFamilyRole::Sans)
            .with_weight(500)
            .with_tabular_nums(true)
            .with_wrap(TextWrap::NoWrap);
        st.line_height = 1.15;
        UnitGlyphMetrics::from_style(&st)
    })
}

pub fn fit_treemap_top_k(
    items: &[TreemapItem],
    bounds: LogicalRect,
    gutter: f32,
    max_tiles: usize,
    scratch: &mut Vec<TreemapLayoutRect>,
    out: &mut Vec<TreemapFittedTile>,
) {
    out.clear();
    if !(bounds.is_finite() && bounds.size.width.0 > 1.0 && bounds.size.height.0 > 1.0) {
        return;
    }
    let limit = items
        .iter()
        .take(max_tiles)
        .take_while(|i| i.weight.is_finite() && i.weight > 0.0)
        .count();
    if limit == 0 {
        return;
    }
    let t_metrics = title_metrics();
    let s_metrics = subtitle_metrics();
    let mut weights: SmallVec<[f64; 32]> = SmallVec::with_capacity(limit);
    let mut unit_title_w: SmallVec<[f32; 32]> = SmallVec::with_capacity(limit);
    for item in &items[..limit] {
        weights.push(item.weight);
        unit_title_w.push(t_metrics.measure_unit_width(&item.title));
    }
    let total_area = (bounds.size.width.0 * bounds.size.height.0).max(1.0);
    let title_lh = t_metrics.line_height_per_px();
    for k in (1..=limit).rev() {
        compute_treemap_layout_into(&weights[..k], bounds, gutter, scratch);
        let all_fit = scratch.iter().all(|lr| {
            let avail_w = lr.rect.size.width.0 - 2.0 * (TILE_PAD_X + 1.5);
            let avail_h = lr.rect.size.height.0 - 2.0 * (TILE_PAD_Y + 1.5);
            if avail_w <= 0.0 || avail_h <= 0.0 {
                return false;
            }
            let (req_w, req_h) = t_metrics.measure_size(unit_title_w[lr.index], MIN_TITLE_FS);
            avail_w >= req_w && avail_h >= req_h
        });
        if !all_fit {
            continue;
        }
        out.reserve(k);
        for lr in scratch.iter() {
            let idx = lr.index;
            let r = lr.rect;
            let avail_w = r.size.width.0 - 2.0 * (TILE_PAD_X + 1.5);
            let avail_h = r.size.height.0 - 2.0 * (TILE_PAD_Y + 1.5);
            let area_fs = ((r.size.width.0 * r.size.height.0 / total_area).sqrt() * 44.0)
                .clamp(MIN_TITLE_FS, MAX_TITLE_FS);
            let fit_fs =
                ((avail_w - 0.5) / unit_title_w[idx].max(1e-4)).min((avail_h - 0.5) / title_lh);
            let title_fs = area_fs
                .min(fit_fs)
                .floor()
                .clamp(MIN_TITLE_FS, MAX_TITLE_FS);
            let sub_cand = (title_fs * 0.72)
                .floor()
                .clamp(MIN_SUBTITLE_FS, MAX_SUBTITLE_FS);
            let item = &items[idx];
            let subtitle_font_size = if !item.subtitle.is_empty() {
                let unit_sub_w = s_metrics.measure_unit_width(&item.subtitle);
                let (sub_w, sub_h) = s_metrics.measure_size(unit_sub_w, sub_cand);
                let (_, title_h) = t_metrics.measure_size(unit_title_w[idx], title_fs);
                (avail_w >= sub_w && avail_h >= title_h + sub_h + TILE_LINE_GAP).then_some(sub_cand)
            } else {
                None
            };
            out.push(TreemapFittedTile {
                index: idx,
                rect: r,
                title_font_size: title_fs,
                subtitle_font_size,
            });
        }
        return;
    }
}

fn make_title_style(fs: f32, color: Color) -> TextStyle {
    let mut st = TextStyle::default()
        .with_family_role(FontFamilyRole::Sans)
        .with_size(px(fs))
        .with_weight(700)
        .with_color(color)
        .with_wrap(TextWrap::NoWrap)
        .with_overflow(TextOverflow::Clip)
        .with_max_lines(Some(1));
    st.line_height = 1.15;
    st
}

fn make_subtitle_style(fs: f32, color: Color) -> TextStyle {
    let mut st = TextStyle::default()
        .with_family_role(FontFamilyRole::Sans)
        .with_size(px(fs))
        .with_weight(500)
        .with_color(color)
        .with_tabular_nums(true)
        .with_wrap(TextWrap::NoWrap)
        .with_overflow(TextOverflow::Clip)
        .with_max_lines(Some(1));
    st.line_height = 1.15;
    st
}

fn tile_visual_parts(
    theme: &Theme,
    tone: TreemapTone,
    hovered: bool,
    rect: LogicalRect,
) -> (Color, Color, f32, Color, f32) {
    let p = theme.palette;
    let a = if hovered { 0.88 } else { 0.72 };
    let (bg, fg) = match tone {
        TreemapTone::Up => (p.market_up.with_opacity(a), Color::hex(0x06140F)),
        TreemapTone::Down => (p.market_down.with_opacity(a), Color::hex(0x1B070A)),
        TreemapTone::Flat => (
            if hovered { p.control } else { p.section_card },
            p.text_primary,
        ),
    };
    let border_w = if hovered { 1.5 } else { 1.0 };
    let border_color = if hovered { p.text_primary } else { p.divider };
    let radius = (rect.size.width.0.min(rect.size.height.0) * 0.2).min(4.0);
    (bg, fg, border_w, border_color, radius)
}

fn tile_layout(rect: LogicalRect) -> LayoutStyle {
    ls().column()
        .absolute()
        .inset_xy(rect.origin.x, rect.origin.y)
        .size(rect.size.width, rect.size.height)
        .padding(LogicalEdges::xy(px(TILE_PAD_X), px(TILE_PAD_Y)))
        .gap(px(0.0), px(TILE_LINE_GAP))
        .align_center()
        .justify_center()
        .overflow_hidden()
}

fn tile_visual(bg: Color, border_w: f32, border_color: Color, radius: f32) -> VisualStyle {
    VisualStyle::default()
        .with_background(bg)
        .with_border(px(border_w), border_color)
        .with_radius(px(radius))
}

struct TreemapSlot {
    tile_node: NodeId,
    title_node: NodeId,
    subtitle_node: NodeId,
    bound_index: Rc<Cell<Option<usize>>>,
    hidden: bool,
    rect: LogicalRect,
    bg: Color,
    border_color: Color,
    radius: f32,
    title: SmolStr,
    title_fs: f32,
    title_color: Color,
    subtitle: SmolStr,
    subtitle_fs: Option<f32>,
    subtitle_color: Color,
    a11y_label: SmolStr,
}

pub struct TreemapPool {
    root: NodeId,
    slots: Vec<TreemapSlot>,
    layout_scratch: Vec<TreemapLayoutRect>,
    fitted: Vec<TreemapFittedTile>,
    last_size: LogicalSize,
    hovered_index: Option<usize>,
    visible_count: usize,
    on_hover: Option<TreemapHoverCallback>,
}

impl TreemapPool {
    pub fn mount(
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        on_hover: Option<TreemapHoverCallback>,
    ) -> Self {
        let root = ctx.mount_box_plain(parent, ls().relative().fill().overflow_hidden());
        ctx.set_a11y(root, accesskit::Role::Group, "treemap", None);
        Self {
            root,
            slots: Vec::new(),
            layout_scratch: Vec::new(),
            fitted: Vec::new(),
            last_size: LogicalSize::ZERO,
            hovered_index: None,
            visible_count: 0,
            on_hover,
        }
    }

    pub const fn root(&self) -> NodeId {
        self.root
    }

    pub fn fitted(&self) -> &[TreemapFittedTile] {
        &self.fitted
    }

    pub fn sync(
        &mut self,
        ctx: &mut UiContext<'_>,
        items: &[TreemapItem],
        size: LogicalSize,
        max_tiles: usize,
        hovered: Option<usize>,
    ) -> &[TreemapFittedTile] {
        fit_treemap_top_k(
            items,
            LogicalRect::new(px(0.0), px(0.0), size.width, size.height),
            TREEMAP_GUTTER,
            max_tiles,
            &mut self.layout_scratch,
            &mut self.fitted,
        );
        self.last_size = size;
        self.hovered_index = hovered;
        self.visible_count = self.fitted.len();
        for (slot_idx, &ft) in self.fitted.iter().enumerate() {
            let item = &items[ft.index];
            let hov = hovered == Some(ft.index);
            let (bg, fg, border_w, border_color, radius) =
                tile_visual_parts(ctx.theme.as_ref(), item.tone, hov, ft.rect);
            let sub_fg = fg.with_opacity(0.86);
            let a11y_label = format_smolstr!("{} {}", item.title, item.subtitle);
            if slot_idx < self.slots.len() {
                let slot = &mut self.slots[slot_idx];
                slot.bound_index.set(Some(ft.index));
                if slot.hidden || slot.rect != ft.rect {
                    ctx.set_layout_style(slot.tile_node, tile_layout(ft.rect));
                    slot.rect = ft.rect;
                    slot.hidden = false;
                }
                if slot.bg != bg
                    || slot.border_color != border_color
                    || (slot.radius - radius).abs() > 1e-4
                {
                    ctx.set_visual_style(
                        slot.tile_node,
                        tile_visual(bg, border_w, border_color, radius),
                    );
                    slot.bg = bg;
                    slot.border_color = border_color;
                    slot.radius = radius;
                }
                if slot.a11y_label != a11y_label {
                    ctx.window
                        .set_a11y_label(slot.tile_node, a11y_label.clone());
                    slot.a11y_label = a11y_label;
                }
                if slot.title != item.title || (slot.title_fs - ft.title_font_size).abs() > 1e-4 {
                    ctx.window.set_text_content(
                        slot.title_node,
                        TextContent::styled(
                            item.title.clone(),
                            make_title_style(ft.title_font_size, fg),
                        ),
                    );
                    slot.title = item.title.clone();
                    slot.title_fs = ft.title_font_size;
                    slot.title_color = fg;
                } else if slot.title_color != fg {
                    ctx.window.set_text_color(slot.title_node, fg);
                    slot.title_color = fg;
                }
                match ft.subtitle_font_size {
                    Some(sub_fs) => {
                        if slot.subtitle_fs.is_none() {
                            ctx.set_layout_style(slot.subtitle_node, ls());
                        }
                        if slot.subtitle != item.subtitle || slot.subtitle_fs != Some(sub_fs) {
                            ctx.window.set_text_content(
                                slot.subtitle_node,
                                TextContent::styled(
                                    item.subtitle.clone(),
                                    make_subtitle_style(sub_fs, sub_fg),
                                ),
                            );
                            slot.subtitle = item.subtitle.clone();
                            slot.subtitle_fs = Some(sub_fs);
                            slot.subtitle_color = sub_fg;
                        } else if slot.subtitle_color != sub_fg {
                            ctx.window.set_text_color(slot.subtitle_node, sub_fg);
                            slot.subtitle_color = sub_fg;
                        }
                    }
                    None => {
                        if slot.subtitle_fs.is_some() {
                            ctx.set_layout_style(slot.subtitle_node, ls().display_none());
                            slot.subtitle_fs = None;
                        }
                    }
                }
            } else {
                let tile_node = ctx.mount_box(
                    self.root,
                    tile_layout(ft.rect),
                    tile_visual(bg, border_w, border_color, radius),
                );
                ctx.set_cursor(tile_node, Cursor::Default);
                ctx.set_focusable(tile_node, FocusPolicy::None);
                ctx.set_a11y(tile_node, accesskit::Role::Button, a11y_label.clone(), None);
                let bound_index = Rc::new(Cell::new(Some(ft.index)));
                if let Some(cb) = &self.on_hover {
                    let (bi, cb) = (Rc::clone(&bound_index), Rc::clone(cb));
                    ctx.window
                        .on_event(tile_node, EventPhase::Target, move |ev, _| {
                            match ev.event {
                                RoutedEvent::PointerEnter { .. } => (cb.borrow_mut())(bi.get()),
                                RoutedEvent::PointerLeave => (cb.borrow_mut())(None),
                                _ => {}
                            }
                            Propagation::Continue
                        });
                }
                let title_node = ctx.text_plain(
                    tile_node,
                    item.title.clone(),
                    make_title_style(ft.title_font_size, fg),
                );
                ctx.set_pointer_transparent(title_node);
                let subtitle_node = if let Some(sub_fs) = ft.subtitle_font_size {
                    ctx.text_plain(
                        tile_node,
                        item.subtitle.clone(),
                        make_subtitle_style(sub_fs, sub_fg),
                    )
                } else {
                    ctx.mount_text_styled(
                        tile_node,
                        item.subtitle.clone(),
                        make_subtitle_style(MIN_SUBTITLE_FS, sub_fg),
                        ls().display_none(),
                    )
                };
                ctx.set_pointer_transparent(subtitle_node);
                self.slots.push(TreemapSlot {
                    tile_node,
                    title_node,
                    subtitle_node,
                    bound_index,
                    hidden: false,
                    rect: ft.rect,
                    bg,
                    border_color,
                    radius,
                    title: item.title.clone(),
                    title_fs: ft.title_font_size,
                    title_color: fg,
                    subtitle: item.subtitle.clone(),
                    subtitle_fs: ft.subtitle_font_size,
                    subtitle_color: sub_fg,
                    a11y_label,
                });
            }
        }
        for slot in &mut self.slots[self.fitted.len()..] {
            slot.bound_index.set(None);
            if !slot.hidden {
                ctx.set_layout_style(slot.tile_node, ls().display_none());
                slot.hidden = true;
            }
        }
        &self.fitted
    }

    pub fn set_hovered(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        items: &[TreemapItem],
        next_hovered: Option<usize>,
    ) {
        if self.hovered_index == next_hovered {
            return;
        }
        let prev = self.hovered_index;
        self.hovered_index = next_hovered;
        for slot_idx in 0..self.visible_count {
            let idx = self.fitted[slot_idx].index;
            if Some(idx) != prev && Some(idx) != next_hovered {
                continue;
            }
            let Some(item) = items.get(idx) else {
                continue;
            };
            let slot = &mut self.slots[slot_idx];
            let hov = next_hovered == Some(idx);
            let (bg, _, border_w, border_color, radius) =
                tile_visual_parts(theme, item.tone, hov, slot.rect);
            let _ = window.set_visual_style(
                slot.tile_node,
                tile_visual(bg, border_w, border_color, radius),
            );
            slot.bg = bg;
            slot.border_color = border_color;
            slot.radius = radius;
        }
    }

    pub fn set_visible(&mut self, window: &mut Window, visible: bool) {
        let style = if visible {
            ls().relative().fill().overflow_hidden()
        } else {
            ls().display_none()
        };
        let _ = window.set_layout_style(self.root, style);
    }
}

pub type TreemapHoverCallback = Rc<RefCell<dyn FnMut(Option<usize>)>>;

widget_struct! {
    pub struct TreemapView<'a> { hovered: Option<usize> = None }
    const new(items: &'a [TreemapItem] => items: &'a [TreemapItem] = items, size: LogicalSize => size: LogicalSize = size)
    setters { const hovered: Option<usize>; }
}

impl TreemapView<'_> {
    pub fn mount(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        on_hover: Option<TreemapHoverCallback>,
    ) -> (NodeId, Vec<TreemapLayoutRect>) {
        let mut scratch = Vec::new();
        let mut fitted = Vec::new();
        fit_treemap_top_k(
            self.items,
            LogicalRect::new(px(0.0), px(0.0), self.size.width, self.size.height),
            TREEMAP_GUTTER,
            self.items.len(),
            &mut scratch,
            &mut fitted,
        );
        let root = ctx.mount_box_plain(
            parent,
            ls().relative()
                .size(self.size.width, self.size.height)
                .overflow_hidden(),
        );
        ctx.set_a11y(root, accesskit::Role::Group, "treemap", None);
        for ft in &fitted {
            let item = &self.items[ft.index];
            let hov = self.hovered == Some(ft.index);
            let (bg, fg, border_w, border_color, radius) =
                tile_visual_parts(ctx.theme.as_ref(), item.tone, hov, ft.rect);
            let tile = ctx.mount_box(
                root,
                tile_layout(ft.rect),
                tile_visual(bg, border_w, border_color, radius),
            );
            ctx.set_cursor(tile, Cursor::Default);
            ctx.set_a11y(
                tile,
                accesskit::Role::Button,
                format_smolstr!("{} {}", item.title, item.subtitle),
                None,
            );
            if let Some(cb) = &on_hover {
                let (idx, cb) = (ft.index, Rc::clone(cb));
                ctx.window.on_event(tile, EventPhase::Target, move |ev, _| {
                    match ev.event {
                        RoutedEvent::PointerEnter { .. } => (cb.borrow_mut())(Some(idx)),
                        RoutedEvent::PointerLeave => (cb.borrow_mut())(None),
                        _ => {}
                    }
                    Propagation::Continue
                });
            }
            let title_node = ctx.text_plain(
                tile,
                item.title.clone(),
                make_title_style(ft.title_font_size, fg),
            );
            ctx.set_pointer_transparent(title_node);
            if let Some(sub_fs) = ft.subtitle_font_size {
                let sub_node = ctx.text_plain(
                    tile,
                    item.subtitle.clone(),
                    make_subtitle_style(sub_fs, fg.with_opacity(0.86)),
                );
                ctx.set_pointer_transparent(sub_node);
            }
        }
        let rects = fitted
            .into_iter()
            .map(|ft| TreemapLayoutRect {
                index: ft.index,
                rect: ft.rect,
            })
            .collect();
        (root, rects)
    }
}
