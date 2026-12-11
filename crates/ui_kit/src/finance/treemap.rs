use std::{cell::RefCell, rc::Rc};

use smol_str::{SmolStr, format_smolstr};
use ui_core::{
    color::Color,
    interaction::{EventPhase, Propagation, RoutedEvent},
    math::{LogicalRect, LogicalSize, px},
    style::{Cursor, VisualStyle},
    text::shaper::TextStyle,
    tree::NodeId,
};

use crate::{
    kit::context::{UiContext, ls},
    theme::clamp_f64,
};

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

pub fn compute_treemap_layout(
    weights: &[f64],
    bounds: LogicalRect,
    gutter: f32,
) -> Vec<TreemapLayoutRect> {
    if !(bounds.size.width.0 > 1.0 && bounds.size.height.0 > 1.0) {
        return Vec::new();
    }
    let max_w = weights
        .iter()
        .copied()
        .filter(|w| w.is_finite() && *w > 0.0)
        .fold(0.0f64, f64::max);
    if max_w <= 0.0 {
        return Vec::new();
    }
    let inv_max = 1.0 / max_w;
    let (mut indices, mut prefix, mut run) = (
        Vec::with_capacity(weights.len()),
        Vec::with_capacity(weights.len() + 1),
        0.0f64,
    );
    prefix.push(0.0);
    for (i, &w) in weights.iter().enumerate() {
        if w.is_finite() && w > 0.0 {
            indices.push(i);
            run += w * inv_max;
            prefix.push(run);
        }
    }
    let mut out = Vec::with_capacity(indices.len());
    split_recursive(
        &indices,
        &prefix,
        0,
        indices.len(),
        bounds,
        gutter.max(0.0),
        &mut out,
    );
    out
}

fn split_recursive(
    indices: &[usize],
    prefix: &[f64],
    start: usize,
    end: usize,
    b: LogicalRect,
    gutter: f32,
    out: &mut Vec<TreemapLayoutRect>,
) {
    let (x, y, w, h) = (b.origin.x.0, b.origin.y.0, b.size.width.0, b.size.height.0);
    if end - start == 1 {
        let (bw, bh) = (w.max(0.0), h.max(0.0));
        let (gx, gy) = (
            gutter.min((bw - 1.0).max(0.0)),
            gutter.min((bh - 1.0).max(0.0)),
        );
        out.push(TreemapLayoutRect {
            index: indices[start],
            rect: LogicalRect::new(
                px(x + gx * 0.5),
                px(y + gy * 0.5),
                px((bw - gx).max(0.0)),
                px((bh - gy).max(0.0)),
            ),
        });
        return;
    }
    let base = prefix[start];
    let total = (prefix[end] - base).max(1e-12);
    let half = base + total * 0.5;
    let (mut lo, mut len) = (start + 1, end - start - 1);
    while len > 1 {
        let mid = lo + len / 2;
        if prefix[mid] < half {
            lo = mid;
        }
        len -= len / 2;
    }
    let split = (lo + usize::from(prefix[lo] < half)).min(end - 1);
    let frac = clamp_f64((prefix[split] - base) / total, 0.05, 0.95) as f32;
    let (ra, rb) = if w >= h {
        let wa = w * frac;
        (
            LogicalRect::new(px(x), px(y), px(wa), px(h)),
            LogicalRect::new(px(x + wa), px(y), px((w - wa).max(0.0)), px(h)),
        )
    } else {
        let ha = h * frac;
        (
            LogicalRect::new(px(x), px(y), px(w), px(ha)),
            LogicalRect::new(px(x), px(y + ha), px(w), px((h - ha).max(0.0))),
        )
    };
    split_recursive(indices, prefix, start, split, ra, gutter, out);
    split_recursive(indices, prefix, split, end, rb, gutter, out);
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
        let weights: Vec<f64> = self.items.iter().map(|i| i.weight).collect();
        let rects = compute_treemap_layout(
            &weights,
            LogicalRect::new(px(0.0), px(0.0), self.size.width, self.size.height),
            2.0,
        );
        let total_area = (self.size.width.0 * self.size.height.0).max(1.0);
        let root = ctx.mount_box_plain(
            parent,
            ls().relative()
                .size(self.size.width, self.size.height)
                .overflow_hidden(),
        );
        ctx.set_a11y(root, accesskit::Role::Group, "treemap", None);
        let p = ctx.theme.palette;
        for lr in &rects {
            let item = &self.items[lr.index];
            let hov = self.hovered == Some(lr.index);
            let a = if hov { 0.88 } else { 0.72 };
            let (bg, fg) = match item.tone {
                TreemapTone::Up => (p.market_up.with_opacity(a), Color::hex(0x06140F)),
                TreemapTone::Down => (p.market_down.with_opacity(a), Color::hex(0x1B070A)),
                TreemapTone::Flat => (if hov { p.control } else { p.content }, p.text_primary),
            };
            let r = lr.rect;
            let tile = ctx.mount_box(
                root,
                ls().column()
                    .absolute()
                    .inset_xy(r.origin.x, r.origin.y)
                    .size(r.size.width, r.size.height)
                    .align_center()
                    .justify_center()
                    .overflow_hidden(),
                VisualStyle::default()
                    .with_background(bg)
                    .with_border(
                        px(if hov { 1.5 } else { 1.0 }),
                        if hov { p.text_primary } else { p.divider },
                    )
                    .with_radius(px((r.size.width.0.min(r.size.height.0) * 0.2).min(4.0))),
            );
            ctx.set_cursor(tile, Cursor::Pointer);
            ctx.set_a11y(
                tile,
                accesskit::Role::Button,
                format_smolstr!("{} {}", item.title, item.subtitle),
                None,
            );
            if let Some(cb) = &on_hover {
                let (idx, cb) = (lr.index, Rc::clone(cb));
                ctx.window
                    .interaction
                    .on_event(tile, EventPhase::Target, move |ev, _| {
                        match ev.event {
                            RoutedEvent::PointerEnter { .. } => (cb.borrow_mut())(Some(idx)),
                            RoutedEvent::PointerLeave => (cb.borrow_mut())(None),
                            _ => {}
                        }
                        Propagation::Continue
                    });
            }
            let fs = ((r.size.width.0 * r.size.height.0).max(1.0) / total_area)
                .sqrt()
                .mul_add(44.0, 0.0)
                .clamp(10.0, 26.0);
            if r.size.width.0 >= 34.0 && r.size.height.0 >= 24.0 {
                ctx.text_plain(
                    tile,
                    item.title.clone(),
                    TextStyle::default()
                        .with_size(px(fs))
                        .with_weight(700)
                        .with_color(fg),
                );
                if r.size.height.0 >= fs * 2.2 {
                    let sub = TextStyle::default()
                        .with_size(px((fs * 0.72).max(9.5)))
                        .with_weight(500)
                        .with_color(fg.with_opacity(0.86))
                        .with_tabular_nums(true);
                    ctx.text_plain(tile, item.subtitle.clone(), sub);
                }
            }
        }
        (root, rects)
    }
}
