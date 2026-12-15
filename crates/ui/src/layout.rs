use std::rc::Rc;

use smallvec::SmallVec;
use smol_str::SmolStr;
use taffy::{
    AvailableSpace, Cache, CacheTree, Dimension, ExpandedDimension, ExpandedLengthPercentage,
    ExpandedLengthPercentageAuto, Layout, LayoutContainingBlock, LayoutFlexboxContainer,
    LayoutInput, LayoutOutput, LayoutPartialTree, LengthPercentage, LengthPercentageAuto,
    NodeId as TaffyNodeId, RunMode, Size, TraversePartialTree, TraverseTree, compute_cached_layout,
    compute_flexbox_layout, compute_hidden_layout, compute_leaf_layout, compute_oof_layout,
    compute_root_layout,
    style::{AlignItems, Display, FlexDirection, JustifyContent},
};

use crate::{
    app::LayoutReport,
    math::{
        LogicalEdges, LogicalRect, LogicalSize, ScaleFactor, fin_f32, nn_f32, px,
        scale_logical_length, snap_box_edges, snap_hairline_px,
    },
    style::{Clip, LayoutStyle},
    tree::{DirtyFlags, DomTree, LayoutGeometry, NodeId, NodeKind, ScrollStore},
};

#[inline]
fn clean_dpr(dpr: f32) -> f32 {
    ScaleFactor::new(dpr).value()
}

pub fn scale_taffy_style(style: &taffy::Style<SmolStr>, dpr: f32) -> taffy::Style<SmolStr> {
    let mut out = style.clone();
    let s = clean_dpr(dpr);
    if (s - 1.0).abs() <= 1e-4 {
        return out;
    }
    let lp = |v: LengthPercentage, f: fn(f32, f32) -> f32| match v.expand() {
        ExpandedLengthPercentage::Length(x) => LengthPercentage::length(f(x, s)),
        ExpandedLengthPercentage::Percent(p) => LengthPercentage::percent(p),
    };
    let lpa = |v: LengthPercentageAuto| match v.expand() {
        ExpandedLengthPercentageAuto::Length(x) => {
            LengthPercentageAuto::length(scale_logical_length(x, s))
        }
        _ => v,
    };
    let dim = |v: Dimension| match v.expand() {
        ExpandedDimension::Length(x) => Dimension::length(scale_logical_length(x, s)),
        ExpandedDimension::FitContentPx(x) => Dimension::fit_content_px(scale_logical_length(x, s)),
        _ => v,
    };
    out.scrollbar_width = scale_logical_length(style.scrollbar_width, s);
    out.size = style.size.map(dim);
    out.min_size = style.min_size.map(lpa);
    out.max_size = style.max_size.map(lpa);
    out.margin = style.margin.map(lpa);
    out.padding = style.padding.map(|v| lp(v, scale_logical_length));
    out.border = style.border.map(|v| lp(v, snap_hairline_px));
    out.inset = style.inset.map(lpa);
    out.gap = style.gap.map(|v| lp(v, scale_logical_length));
    out.flex_basis = dim(style.flex_basis);
    out
}

fn is_pure_circle(tree: &DomTree, node: NodeId, w: f32, h: f32, dpr: f32) -> bool {
    w.is_finite()
        && h.is_finite()
        && w > 0.5
        && h > 0.5
        && (w - h).abs() <= 0.75
        && tree.visual_style(node).is_some_and(|v| {
            v.border.width.0 <= 0.0
                && v.corner_radius
                    .to_array()
                    .iter()
                    .all(|&r| r * dpr >= w.min(h) * 0.45)
        })
}

pub fn snap_centered_icon_px(container_px: u32, desired_px: f32) -> u32 {
    let cap = container_px.max(1);
    let d = fin_f32(desired_px, 1.0).clamp(1.0, cap as f32);
    let raw = (d.round() as u32).clamp(1, cap);
    if ((cap ^ raw) & 1) == 0 {
        return raw;
    }
    if d >= raw as f32 || raw <= 1 {
        raw + 1
    } else {
        raw - 1
    }
}

fn is_fixed_small_indicator(st: &LayoutStyle) -> bool {
    match (st.taffy.size.width.expand(), st.taffy.size.height.expand()) {
        (ExpandedDimension::Length(w), ExpandedDimension::Length(h)) => {
            w.is_finite()
                && h.is_finite()
                && w > 0.5
                && h > 0.5
                && (w - h).abs() <= 0.05
                && w <= 24.0
        }
        _ => false,
    }
}

fn snap_parity_box(
    tree: &DomTree,
    node: NodeId,
    l: Layout,
    p_snap: [f32; 4],
) -> Option<([f32; 4], [i32; 4])> {
    let is_image = matches!(tree.kind(node), Some(NodeKind::Image(_)));
    let st = tree.layout_style(node);
    let eligible_row_item = is_image
        || st
            .as_ref()
            .is_some_and(|s| s.parity_align || is_fixed_small_indicator(s));
    if !is_image && !eligible_row_item {
        return None;
    }
    let (w, h) = (l.size.width, l.size.height);
    if !(w.is_finite() && h.is_finite() && w > 0.5 && h > 0.5) {
        return None;
    }
    let (pw, ph) = (p_snap[2], p_snap[3]);
    if !(pw.is_finite() && ph.is_finite() && pw >= 1.0 && ph >= 1.0) {
        return None;
    }
    let parent_centered_single = tree.parent(node).is_some_and(|p| {
        tree.children(p)
            .filter(|&c| {
                tree.layout_style(c)
                    .is_none_or(|cs| cs.taffy.display != Display::None)
            })
            .count()
            == 1
            && tree.layout_style(p).is_some_and(|pst| {
                let align = st
                    .as_ref()
                    .and_then(|s| s.taffy.align_self)
                    .unwrap_or(pst.taffy.align_items);
                pst.taffy.justify_content == JustifyContent::CENTER && align == AlignItems::CENTER
            })
    });
    let sym_center =
        (l.location.x * 2.0 + w - pw).abs() <= 1.5 && (l.location.y * 2.0 + h - ph).abs() <= 1.5;
    if parent_centered_single && sym_center && w <= pw + 0.5 && h <= ph + 0.5 {
        let (pw_u, ph_u) = (pw.round().max(1.0) as u32, ph.round().max(1.0) as u32);
        let (sw, sh) = if (w - h).abs() <= 0.5 {
            let sz = if ((pw_u ^ ph_u) & 1) == 0 {
                snap_centered_icon_px(pw_u.min(ph_u), w)
            } else {
                (w.round() as u32).clamp(1, pw_u.min(ph_u))
            };
            (sz, sz)
        } else {
            (
                snap_centered_icon_px(pw_u, w),
                snap_centered_icon_px(ph_u, h),
            )
        };
        let ox = p_snap[0].round() as i32 + ((pw_u.saturating_sub(sw)) / 2) as i32;
        let oy = p_snap[1].round() as i32 + ((ph_u.saturating_sub(sh)) / 2) as i32;
        let (sw_i, sh_i) = (sw as i32, sh as i32);
        return Some((
            [ox as f32, oy as f32, sw as f32, sh as f32],
            [ox, oy, ox.saturating_add(sw_i), oy.saturating_add(sh_i)],
        ));
    }
    if eligible_row_item
        && let Some(p) = tree.parent(node)
        && let Some(pst) = tree.layout_style(p)
        && pst.taffy.display == Display::Flex
        && matches!(
            pst.taffy.flex_direction,
            FlexDirection::Row | FlexDirection::RowReverse
        )
    {
        let row_centered = st
            .as_ref()
            .and_then(|s| s.taffy.align_self)
            .unwrap_or(pst.taffy.align_items)
            == AlignItems::CENTER;
        let sym_y = (l.location.y * 2.0 + h - ph).abs() <= 1.5;
        if row_centered && sym_y && h <= ph + 0.5 {
            let ph_u = ph.round().max(1.0) as u32;
            let sh = snap_centered_icon_px(ph_u, h);
            let sw = if (w - h).abs() <= 0.5 {
                sh
            } else {
                w.round().max(1.0) as u32
            };
            let ox = (p_snap[0] + fin_f32(l.location.x, 0.0)).round() as i32;
            let oy = p_snap[1].round() as i32 + ((ph_u.saturating_sub(sh)) / 2) as i32;
            let (sw_i, sh_i) = (sw as i32, sh as i32);
            return Some((
                [ox as f32, oy as f32, sw as f32, sh as f32],
                [ox, oy, ox.saturating_add(sw_i), oy.saturating_add(sh_i)],
            ));
        }
    }
    if is_image {
        let is_inset = l.location.x > 0.0 || l.location.y > 0.0 || w + 0.5 < pw || h + 0.5 < ph;
        if is_inset {
            let ix = (p_snap[0] + fin_f32(l.location.x, 0.0)).round() as i32;
            let iy = (p_snap[1] + fin_f32(l.location.y, 0.0)).round() as i32;
            let iw = w.round().max(1.0) as i32;
            let ih = h.round().max(1.0) as i32;
            return Some((
                [ix as f32, iy as f32, iw as f32, ih as f32],
                [ix, iy, ix.saturating_add(iw), iy.saturating_add(ih)],
            ));
        }
    }
    None
}

fn snap_physical_box(circle: bool, o: [f32; 2], w: f32, h: f32) -> ([f32; 4], [i32; 4]) {
    let (x0, y0, pw, ph) = (fin_f32(o[0], 0.0), fin_f32(o[1], 0.0), nn_f32(w), nn_f32(h));
    let (phys, dev) = snap_box_edges(
        f64::from(x0),
        f64::from(y0),
        f64::from(x0) + f64::from(pw),
        f64::from(y0) + f64::from(ph),
    );
    (if circle { [x0, y0, pw, ph] } else { phys }, dev)
}

#[derive(Clone)]
struct LayoutSlot {
    cache: Cache,
    taffy_layout: Layout,
    last_input: Option<LayoutInput>,
    hoisted: Vec<TaffyNodeId>,
    scaled_style: taffy::Style<SmolStr>,
    scaled_style_version: u64,
    scaled_dpr: f32,
    dirty_gen: u64,
    last_p_unr: [f32; 2],
    last_p_snap: [f32; 4],
    last_hidden: bool,
    last_overflow_hidden: bool,
}

impl LayoutSlot {
    fn invalidate(&mut self, epoch: u64) {
        self.cache.clear();
        self.dirty_gen = epoch;
    }
}

impl Default for LayoutSlot {
    fn default() -> Self {
        Self {
            cache: Cache::new(),
            taffy_layout: Layout::new(),
            last_input: None,
            hoisted: Vec::new(),
            scaled_style: taffy::Style::default(),
            scaled_style_version: 0,
            scaled_dpr: 0.0,
            dirty_gen: 0,
            last_p_unr: [f32::NAN; 2],
            last_p_snap: [f32::NAN; 4],
            last_hidden: false,
            last_overflow_hidden: false,
        }
    }
}

fn axis_is_definite_boundary(
    dim: Dimension,
    min_dim: LengthPercentageAuto,
    known: Option<f32>,
) -> bool {
    match dim.expand() {
        ExpandedDimension::Length(_) => true,
        ExpandedDimension::Percent(_) => {
            known.is_some() && matches!(min_dim.expand(), ExpandedLengthPercentageAuto::Length(_))
        }
        _ => false,
    }
}

fn is_boundary(tree: &DomTree, scroll: &ScrollStore, s: &LayoutSlot, n: NodeId) -> bool {
    let Some(inp) = s.last_input else {
        return false;
    };
    s.hoisted.is_empty()
        && s.taffy_layout.size.width > 0.0
        && s.taffy_layout.size.height > 0.0
        && scroll.get(n).is_none()
        && tree.layout_style(n).is_some_and(|st| {
            st.clip != Clip::None
                && st.taffy.display == Display::Flex
                && !st.taffy.position.is_out_of_flow()
                && axis_is_definite_boundary(
                    st.taffy.size.width,
                    st.taffy.min_size.width,
                    inp.known_dimensions.width,
                )
                && axis_is_definite_boundary(
                    st.taffy.size.height,
                    st.taffy.min_size.height,
                    inp.known_dimensions.height,
                )
        })
}

pub struct LayoutStore {
    slots: Vec<LayoutSlot>,
    scratch: Vec<NodeId>,
    last_viewport: LogicalSize,
    last_scale: ScaleFactor,
    epoch: u64,
}

impl Default for LayoutStore {
    fn default() -> Self {
        Self::new()
    }
}

impl LayoutStore {
    pub fn new() -> Self {
        Self {
            slots: Vec::with_capacity(256),
            scratch: Vec::with_capacity(64),
            last_viewport: LogicalSize::ZERO,
            last_scale: ScaleFactor::ONE,
            epoch: 0,
        }
    }
    pub fn remove_node(&mut self, node: NodeId) {
        if let Some(s) = self.slots.get_mut(node.index() as usize) {
            *s = LayoutSlot::default();
        }
    }
    pub(crate) fn sync_silent_location(
        &mut self,
        tree: &DomTree,
        node: NodeId,
        x: f32,
        y: f32,
        dpr: f32,
    ) {
        if let Some(s) = self.slots.get_mut(node.index() as usize) {
            s.taffy_layout.location = taffy::Point { x, y };
            if (dpr - 1.0).abs() > 1e-4 {
                let st = tree.layout_style(node).expect("live layout node");
                s.scaled_style = scale_taffy_style(&st.taffy, dpr);
                s.scaled_style_version = tree.layout_style_version(node);
                s.scaled_dpr = dpr;
            }
        }
    }
    pub(crate) fn shift_descendant_parent_origins(&mut self, node: NodeId, dx: f32, dy: f32) {
        if let Some(s) = self.slots.get_mut(node.index() as usize) {
            s.last_p_unr[0] += dx;
            s.last_p_unr[1] += dy;
            s.last_p_snap[0] += dx;
            s.last_p_snap[1] += dy;
        }
    }
    fn clear_subtree(&mut self, tree: &DomTree, root: NodeId) {
        self.scratch.clear();
        self.scratch.push(root);
        while let Some(n) = self.scratch.pop() {
            self.slots[n.index() as usize].invalidate(self.epoch);
            self.scratch.extend_from_slice(tree.children_slice(n));
        }
    }
    fn sync_scaled(&mut self, tree: &DomTree, roots: &[NodeId], full: bool, dpr: f32) {
        if (dpr - 1.0).abs() <= 1e-4 {
            return;
        }
        self.scratch.clear();
        if full {
            self.scratch.push(tree.root());
        } else {
            self.scratch.extend_from_slice(roots);
        }
        while let Some(n) = self.scratch.pop() {
            let ver = tree.layout_style_version(n);
            let mut updated = false;
            if let Some(st) = tree.layout_style(n)
                && let Some(s) = self.slots.get_mut(n.index() as usize)
                && (s.scaled_style_version != ver || (s.scaled_dpr - dpr).abs() > 1e-4)
            {
                s.scaled_style = scale_taffy_style(&st.taffy, dpr);
                (s.scaled_style_version, s.scaled_dpr) = (ver, dpr);
                updated = true;
            }
            if full {
                self.scratch.extend_from_slice(tree.children_slice(n));
            } else {
                for &c in tree.children_slice(n) {
                    let need_child = updated
                        || self.slots.get(c.index() as usize).is_some_and(|s| {
                            s.scaled_style_version != tree.layout_style_version(c)
                                || (s.scaled_dpr - dpr).abs() > 1e-4
                        });
                    if need_child {
                        self.scratch.push(c);
                    }
                }
            }
        }
    }

    pub fn compute<F>(
        &mut self,
        tree: &mut DomTree,
        scroll: &mut ScrollStore,
        vp: LogicalSize,
        scale: ScaleFactor,
        mut measure: F,
    ) -> LayoutReport
    where
        F: FnMut(
            &DomTree,
            NodeId,
            NodeKind,
            Size<Option<f32>>,
            Size<AvailableSpace>,
        ) -> LogicalSize,
    {
        self.compute_inner(tree, scroll, vp, scale, &mut measure)
    }

    fn compute_inner(
        &mut self,
        tree: &mut DomTree,
        scroll: &mut ScrollStore,
        vp: LogicalSize,
        scale: ScaleFactor,
        measure: LeafMeasure<'_>,
    ) -> LayoutReport {
        if self.slots.len() < tree.slots_len() {
            self.slots
                .resize_with(tree.slots_len(), LayoutSlot::default);
        }
        let dpr = clean_dpr(scale.value());
        let vp_chg = self.last_viewport != vp || self.last_scale != scale;
        if vp_chg {
            (self.last_viewport, self.last_scale) = (vp, scale);
            tree.mark_dirty(tree.root(), DirtyFlags::LAYOUT);
        }
        if !tree.dirty.layout_dirty {
            return LayoutReport::default();
        }
        self.epoch = self.epoch.wrapping_add(1).max(1);
        let (raw, root_id) = (tree.drain_dirty(true), tree.root());
        let full = vp_chg || raw.contains(&root_id);
        let mut sub_roots: Vec<NodeId> = Vec::new();
        let mut use_root = full;
        if full {
            self.slots.iter_mut().for_each(|s| s.invalidate(self.epoch));
        } else {
            use_root = raw.iter().any(|&n| {
                tree.layout_style(n)
                    .is_some_and(|s| s.taffy.position.is_out_of_flow())
            });
            for &n in &raw {
                if !tree.is_alive(n) {
                    continue;
                }
                let prev = self.slots[n.index() as usize].taffy_layout.size;
                if prev.width <= 0.0 || prev.height <= 0.0 {
                    self.clear_subtree(tree, n);
                }
                let mut cur = Some(n);
                while let Some(c) = cur {
                    let s = &mut self.slots[c.index() as usize];
                    s.invalidate(self.epoch);
                    if !use_root && c != n && c != root_id && is_boundary(tree, scroll, s, c) {
                        if !sub_roots.contains(&c) {
                            sub_roots.push(c);
                        }
                        break;
                    }
                    use_root |= c == root_id;
                    cur = (c != root_id).then(|| tree.parent(c)).flatten();
                }
            }
            let dropped: Vec<NodeId> = if use_root {
                std::mem::take(&mut sub_roots)
            } else if sub_roots.len() > 1 {
                let all = sub_roots.clone();
                sub_roots.retain(|&b| !all.iter().any(|&a| a != b && tree.is_ancestor(a, b)));
                all.into_iter().filter(|b| !sub_roots.contains(b)).collect()
            } else {
                Vec::new()
            };
            for b in dropped {
                let mut c = b;
                loop {
                    let p = tree.parent(c).expect("boundary has parent");
                    let s = &mut self.slots[p.index() as usize];
                    if s.dirty_gen == self.epoch {
                        break;
                    }
                    s.invalidate(self.epoch);
                    c = p;
                }
            }
        }
        self.sync_scaled(tree, &raw, full, dpr);
        let def_s = LayoutStyle::default_rc();
        let avail = Size {
            width: AvailableSpace::Definite((vp.width.0 * dpr).round().max(0.0)),
            height: AvailableSpace::Definite((vp.height.0 * dpr).round().max(0.0)),
        };
        let mut ad = TaffyAdapter {
            tree,
            slots: &mut self.slots,
            measure,
            def_s: &def_s,
            dpr,
            epoch: self.epoch,
            hits: 0,
            misses: 0,
        };
        use_root |= sub_roots.is_empty();
        if use_root {
            compute_root_layout(&mut ad, root_id.to_taffy(), avail);
        } else {
            for &b in &sub_roots {
                let inp = ad.slots[b.index() as usize]
                    .last_input
                    .expect("boundary input");
                ad.compute_child_layout(b.to_taffy(), inp);
            }
        }
        let (cache_hits, cache_misses) = (ad.hits, ad.misses);
        let seeds: Vec<_> = if use_root {
            vec![(root_id, [0.0; 2], [0.0; 4], false, false)]
        } else {
            sub_roots
                .iter()
                .map(|&b| {
                    let s = &self.slots[b.index() as usize];
                    (
                        b,
                        s.last_p_unr,
                        s.last_p_snap,
                        s.last_hidden,
                        s.last_overflow_hidden,
                    )
                })
                .collect()
        };
        LayoutReport {
            roots_computed: seeds.len(),
            nodes_snapped: self.write_back(tree, scroll, &seeds, dpr, use_root && full),
            cache_hits,
            cache_misses,
        }
    }

    fn write_back(
        &mut self,
        tree: &mut DomTree,
        scroll: &mut ScrollStore,
        seeds: &[(NodeId, [f32; 2], [f32; 4], bool, bool)],
        dpr: f32,
        full: bool,
    ) -> usize {
        let (mut updated, mut stack) = (0usize, seeds.to_vec());
        while let Some((node, p_unr, p_snap, anc_hidden, anc_ov_hidden)) = stack.pop() {
            let idx = node.index() as usize;
            let s = &mut self.slots[idx];
            if !full
                && s.dirty_gen != self.epoch
                && s.last_p_unr == p_unr
                && s.last_p_snap == p_snap
                && s.last_hidden == anc_hidden
                && s.last_overflow_hidden == anc_ov_hidden
            {
                continue;
            }
            (
                s.last_p_unr,
                s.last_p_snap,
                s.last_hidden,
                s.last_overflow_hidden,
            ) = (p_unr, p_snap, anc_hidden, anc_ov_hidden);
            let l = s.taffy_layout;
            let layout_style = tree.layout_style(node);
            let hidden =
                anc_hidden || layout_style.is_some_and(|st| st.taffy.display == Display::None);
            let hide_ov_kids = !hidden && layout_style.is_some_and(|st| st.hide_overflow_children);
            let is_col = layout_style.is_some_and(|st| {
                matches!(
                    st.taffy.flex_direction,
                    FlexDirection::Column | FlexDirection::ColumnReverse
                )
            });
            let unr = [p_unr[0] + l.location.x, p_unr[1] + l.location.y];
            let (phys, dev) = if let Some(snapped) = snap_parity_box(tree, node, l, p_snap) {
                snapped
            } else {
                let circle = is_pure_circle(tree, node, l.size.width, l.size.height, dpr);
                let orig = if circle {
                    [p_snap[0] + l.location.x, p_snap[1] + l.location.y]
                } else {
                    unr
                };
                snap_physical_box(circle, orig, l.size.width, l.size.height)
            };
            let inv = 1.0 / dpr;
            let lr = |r: [f32; 4]| {
                LogicalRect::new(
                    px(r[0] * inv),
                    px(r[1] * inv),
                    px(r[2] * inv),
                    px(r[3] * inv),
                )
            };
            let ov = l.scrollable_overflow_rect;
            let prev_geom = tree.geometry(node);
            let geom = LayoutGeometry {
                local_rect: lr([l.location.x, l.location.y, l.size.width, l.size.height]),
                world_rect: lr(phys),
                physical_rect: phys,
                device_rect: dev,
                content_size: LogicalSize::new(
                    px(ov.right().max(l.size.width).max(0.0) * inv),
                    px(ov.bottom().max(l.size.height).max(0.0) * inv),
                ),
                border: LogicalEdges::new(
                    px(l.border.left * inv),
                    px(l.border.top * inv),
                    px(l.border.right * inv),
                    px(l.border.bottom * inv),
                ),
                overflow_hidden: anc_ov_hidden,
            };
            updated += usize::from(geom != prev_geom.unwrap_or_default());
            tree.set_geometry(node, geom);
            tree.clear_dirty_flag(node, DirtyFlags::LAYOUT);
            if prev_geom.is_some_and(|prev| prev.overflow_hidden != geom.overflow_hidden) {
                tree.mark_dirty(node, DirtyFlags::PAINT | DirtyFlags::A11Y);
            }
            if let Some(sc) = scroll.get_mut(node) {
                let prev_vp = sc.viewport;
                let prev_ct = sc.content;
                let prev_off = sc.offset;
                sc.viewport = geom.local_rect.size;
                sc.content = LogicalSize::new(
                    geom.content_size.width.max(geom.local_rect.size.width),
                    geom.content_size.height.max(geom.local_rect.size.height),
                );
                let clamped = sc.clamp();
                if clamped
                    || sc.viewport != prev_vp
                    || sc.content != prev_ct
                    || sc.offset != prev_off
                {
                    scroll.mark_mutated(node);
                }
            }
            let sn = phys;
            if !hidden {
                stack.extend(
                    self.slots[idx]
                        .hoisted
                        .iter()
                        .rev()
                        .filter_map(|&hid| tree.node_id_from_index(u64::from(hid) as u32))
                        .map(|c| (c, unr, sn, false, anc_ov_hidden)),
                );
            }
            let children = tree.children_slice(node);
            if hide_ov_kids {
                let inner_limit = if is_col {
                    (l.size.height - l.padding.bottom - l.border.bottom).max(0.0)
                } else {
                    (l.size.width - l.padding.right - l.border.right).max(0.0)
                };
                let mut child_ov: SmallVec<[bool; 16]> = SmallVec::with_capacity(children.len());
                let mut tail_clipped = anc_ov_hidden;
                for &c in children {
                    let st = tree.layout_style(c);
                    let is_display_none = st.is_some_and(|s| s.is_display_none());
                    let is_oof = st.is_some_and(|s| s.taffy.position.is_out_of_flow());
                    if is_display_none || is_oof {
                        child_ov.push(anc_ov_hidden);
                        continue;
                    }
                    if !tail_clipped {
                        let cl = self.slots[c.index() as usize].taffy_layout;
                        let end_edge = if is_col {
                            cl.location.y + cl.size.height
                        } else {
                            cl.location.x + cl.size.width
                        };
                        if end_edge > inner_limit + 0.5 {
                            tail_clipped = true;
                        }
                    }
                    child_ov.push(tail_clipped);
                }
                for (&c, &ov_flag) in children.iter().zip(child_ov.iter()).rev() {
                    let oof = !hidden
                        && tree.layout_style(c).is_some_and(|st| {
                            st.taffy.position.is_out_of_flow() && st.taffy.display != Display::None
                        });
                    if !oof {
                        stack.push((c, unr, sn, hidden, ov_flag));
                    }
                }
            } else {
                for &c in children.iter().rev() {
                    let oof = !hidden
                        && tree.layout_style(c).is_some_and(|st| {
                            st.taffy.position.is_out_of_flow() && st.taffy.display != Display::None
                        });
                    if !oof {
                        stack.push((c, unr, sn, hidden, anc_ov_hidden));
                    }
                }
            }
        }
        updated
    }
}

type LeafMeasure<'a> = &'a mut dyn FnMut(
    &DomTree,
    NodeId,
    NodeKind,
    Size<Option<f32>>,
    Size<AvailableSpace>,
) -> LogicalSize;

struct TaffyAdapter<'a> {
    tree: &'a DomTree,
    slots: &'a mut [LayoutSlot],
    measure: LeafMeasure<'a>,
    def_s: &'a Rc<LayoutStyle>,
    dpr: f32,
    epoch: u64,
    hits: usize,
    misses: usize,
}

impl TaffyAdapter<'_> {
    fn nid(&self, id: TaffyNodeId) -> Option<NodeId> {
        self.tree.node_id_from_index(u64::from(id) as u32)
    }
    fn st(&self, id: TaffyNodeId) -> &taffy::Style<SmolStr> {
        if (self.dpr - 1.0).abs() <= 1e-4 {
            return self
                .nid(id)
                .and_then(|n| self.tree.layout_style(n))
                .map_or(&self.def_s.taffy, |s| &s.taffy);
        }
        self.slots
            .get(u64::from(id) as usize)
            .filter(|s| s.scaled_style_version != 0)
            .map_or(&self.def_s.taffy, |s| &s.scaled_style)
    }
}

impl TraversePartialTree for TaffyAdapter<'_> {
    type ChildIter<'a>
        = std::iter::Map<std::slice::Iter<'a, NodeId>, fn(&NodeId) -> TaffyNodeId>
    where
        Self: 'a;
    fn child_ids(&self, parent: TaffyNodeId) -> Self::ChildIter<'_> {
        self.nid(parent)
            .map_or(&[][..], |n| self.tree.children_slice(n))
            .iter()
            .map(|n| n.to_taffy())
    }
    fn child_count(&self, parent: TaffyNodeId) -> usize {
        self.nid(parent).map_or(0, |n| self.tree.child_count(n))
    }
    fn get_child_id(&self, parent: TaffyNodeId, idx: usize) -> TaffyNodeId {
        self.nid(parent)
            .and_then(|n| self.tree.children_slice(n).get(idx).copied())
            .map_or(TaffyNodeId::new(0), NodeId::to_taffy)
    }
}
impl TraverseTree for TaffyAdapter<'_> {}

impl CacheTree for TaffyAdapter<'_> {
    fn cache_get(&self, id: TaffyNodeId, input: &LayoutInput) -> Option<LayoutOutput> {
        self.slots[u64::from(id) as usize].cache.get(input)
    }
    fn cache_store(&mut self, id: TaffyNodeId, input: &LayoutInput, out: LayoutOutput) {
        self.slots[u64::from(id) as usize].cache.store(input, out);
    }
    fn cache_clear(&mut self, id: TaffyNodeId) {
        self.slots[u64::from(id) as usize].cache.clear();
    }
}

impl LayoutPartialTree for TaffyAdapter<'_> {
    type CoreContainerStyle<'a>
        = &'a taffy::Style<SmolStr>
    where
        Self: 'a;
    type CustomIdent = SmolStr;
    fn get_core_container_style(&self, id: TaffyNodeId) -> Self::CoreContainerStyle<'_> {
        self.st(id)
    }
    fn set_unrounded_layout(&mut self, id: TaffyNodeId, layout: &Layout) {
        if let Some(s) = self.slots.get_mut(u64::from(id) as usize)
            && s.taffy_layout != *layout
        {
            (s.taffy_layout, s.dirty_gen) = (*layout, self.epoch);
        }
    }
    fn compute_child_layout(&mut self, node_id: TaffyNodeId, inputs: LayoutInput) -> LayoutOutput {
        if inputs.run_mode == RunMode::PerformLayout
            && let Some(s) = self.slots.get_mut(u64::from(node_id) as usize)
        {
            s.last_input = Some(inputs);
        }
        if let Some(hit) = self.cache_get(node_id, &inputs) {
            self.hits += 1;
            return hit;
        }
        self.misses += 1;
        compute_cached_layout(self, node_id, inputs, |ad, id, inputs| {
            let Some(dom_id) = (inputs.run_mode != RunMode::PerformHiddenLayout)
                .then(|| ad.nid(id))
                .flatten()
            else {
                return compute_hidden_layout(ad, id);
            };
            let kind = ad.tree.kind(dom_id).unwrap_or(NodeKind::Box);
            let has_ch = matches!(kind, NodeKind::Box) && ad.tree.child_count(dom_id) > 0;
            let mut out = match ad.st(id).display {
                Display::None => return compute_hidden_layout(ad, id),
                Display::Flex if has_ch => compute_flexbox_layout(ad, id, inputs),
                _ => {
                    ad.clear_hoisted_children(id);
                    let dpr = ad.dpr;
                    let unit = (dpr - 1.0).abs() <= 1e-4;
                    let st = if unit {
                        ad.tree
                            .layout_style(dom_id)
                            .map_or(&ad.def_s.taffy, |s| &s.taffy)
                    } else {
                        ad.slots
                            .get(u64::from(id) as usize)
                            .filter(|s| s.scaled_style_version != 0)
                            .map_or(&ad.def_s.taffy, |s| &s.scaled_style)
                    };
                    compute_leaf_layout(
                        inputs,
                        st,
                        |_, _| 0.0,
                        |known, avail| {
                            let lk = if unit {
                                known
                            } else {
                                known.map(|o| o.map(|v| v / dpr))
                            };
                            let la = if unit {
                                avail
                            } else {
                                avail.map(|a| match a {
                                    AvailableSpace::Definite(v) => {
                                        AvailableSpace::Definite(v / dpr)
                                    }
                                    o => o,
                                })
                            };
                            let m = if matches!(kind, NodeKind::Box) {
                                LogicalSize::new(
                                    px(lk.width.unwrap_or(0.0)),
                                    px(lk.height.unwrap_or(0.0)),
                                )
                            } else {
                                (ad.measure)(ad.tree, dom_id, kind, lk, la)
                            };
                            let (w, h) = (nn_f32(m.width.0), nn_f32(m.height.0));
                            if unit && !matches!(kind, NodeKind::Text(_)) {
                                Size {
                                    width: w,
                                    height: h,
                                }
                            } else {
                                Size {
                                    width: known.width.unwrap_or((w * dpr).ceil()),
                                    height: known.height.unwrap_or((h * dpr).ceil()),
                                }
                            }
                        },
                    )
                }
            };
            if inputs.run_mode == RunMode::PerformLayout {
                compute_oof_layout(ad, id, &mut out);
            }
            out
        })
    }
}

impl LayoutFlexboxContainer for TaffyAdapter<'_> {
    type FlexboxContainerStyle<'a>
        = &'a taffy::Style<SmolStr>
    where
        Self: 'a;
    type FlexboxItemStyle<'a>
        = &'a taffy::Style<SmolStr>
    where
        Self: 'a;
    fn get_flexbox_container_style(&self, id: TaffyNodeId) -> Self::FlexboxContainerStyle<'_> {
        self.st(id)
    }
    fn get_flexbox_child_style(&self, id: TaffyNodeId) -> Self::FlexboxItemStyle<'_> {
        self.st(id)
    }
}

impl LayoutContainingBlock for TaffyAdapter<'_> {
    type OofItemStyle<'a>
        = &'a taffy::Style<SmolStr>
    where
        Self: 'a;
    fn get_oof_item_style(&self, id: TaffyNodeId) -> Self::OofItemStyle<'_> {
        self.st(id)
    }
    fn clear_hoisted_children(&mut self, id: TaffyNodeId) {
        if let Some(s) = self.slots.get_mut(u64::from(id) as usize)
            && !s.hoisted.is_empty()
        {
            s.hoisted.clear();
            s.dirty_gen = self.epoch;
        }
    }
    fn add_hoisted_children(&mut self, id: TaffyNodeId, hoisted: &[TaffyNodeId]) {
        if !hoisted.is_empty()
            && let Some(s) = self.slots.get_mut(u64::from(id) as usize)
        {
            s.hoisted.extend_from_slice(hoisted);
            s.dirty_gen = self.epoch;
        }
    }
}
