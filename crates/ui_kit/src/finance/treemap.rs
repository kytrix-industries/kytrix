use std::{cell::RefCell, rc::Rc};

use smol_str::SmolStr;
use ui_core::{
    color::Color,
    interaction::{EventPhase, Propagation, RoutedEvent},
    math::{LogicalRect, LogicalSize, px},
    style::{Cursor, LayoutStyle, VisualStyle},
    text::TextStyle,
    tree::NodeId,
};

use crate::kit::UiContext;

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
    let items: Vec<(usize, f64)> = weights
        .iter()
        .copied()
        .enumerate()
        .filter(|(_, w)| w.is_finite() && *w > 0.0)
        .collect();
    if items.is_empty() || bounds.size.width.value() <= 1.0 || bounds.size.height.value() <= 1.0 {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(items.len());
    split_recursive(&items, bounds, gutter, &mut out);
    out
}

fn split_recursive(
    items: &[(usize, f64)],
    bounds: LogicalRect,
    gutter: f32,
    out: &mut Vec<TreemapLayoutRect>,
) {
    if items.is_empty() {
        return;
    }
    if items.len() == 1 {
        let inset = gutter * 0.5;
        let x = bounds.origin.x.value() + inset;
        let y = bounds.origin.y.value() + inset;
        let w = (bounds.size.width.value() - gutter).max(1.0);
        let h = (bounds.size.height.value() - gutter).max(1.0);
        out.push(TreemapLayoutRect {
            index: items[0].0,
            rect: LogicalRect::new(px(x), px(y), px(w), px(h)),
        });
        return;
    }
    let total: f64 = items.iter().map(|(_, w)| *w).sum();
    let half = total * 0.5;
    let mut acc = 0.0;
    let mut split_idx = 1usize;
    for (i, &(_, w)) in items.iter().enumerate() {
        acc += w;
        if acc >= half {
            split_idx = (i + 1).min(items.len() - 1);
            break;
        }
    }
    let left_weight: f64 = items[..split_idx].iter().map(|(_, w)| *w).sum();
    let frac = (left_weight / total.max(1e-9)).clamp(0.05, 0.95) as f32;

    let x = bounds.origin.x.value();
    let y = bounds.origin.y.value();
    let w = bounds.size.width.value();
    let h = bounds.size.height.value();
    let (r_a, r_b) = if w >= h {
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
    split_recursive(&items[..split_idx], r_a, gutter, out);
    split_recursive(&items[split_idx..], r_b, gutter, out);
}

pub type TreemapHoverCallback = Rc<RefCell<dyn FnMut(Option<usize>)>>;

pub struct TreemapView<'a> {
    pub items: &'a [TreemapItem],
    pub size: LogicalSize,
    pub hovered: Option<usize>,
}

impl<'a> TreemapView<'a> {
    pub const fn new(items: &'a [TreemapItem], size: LogicalSize) -> Self {
        Self {
            items,
            size,
            hovered: None,
        }
    }

    pub const fn hovered(mut self, idx: Option<usize>) -> Self {
        self.hovered = idx;
        self
    }

    pub fn mount(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        on_hover: Option<TreemapHoverCallback>,
    ) -> (NodeId, Vec<TreemapLayoutRect>) {
        let bounds = LogicalRect::new(px(0.0), px(0.0), self.size.width, self.size.height);
        let weights: Vec<f64> = self.items.iter().map(|i| i.weight).collect();
        let rects = compute_treemap_layout(&weights, bounds, 2.0);
        let total_area = (self.size.width.value() * self.size.height.value()).max(1.0);

        let root = ctx.mount_box(
            parent,
            LayoutStyle::default()
                .relative()
                .size(self.size.width, self.size.height)
                .overflow_hidden(),
            VisualStyle::default(),
        );
        ctx.set_a11y(
            root,
            accesskit::Role::Group,
            SmolStr::new_static("treemap"),
            None,
        );

        for layout_rect in &rects {
            let item = &self.items[layout_rect.index];
            let is_hovered = self.hovered == Some(layout_rect.index);
            let (bg, fg) = match item.tone {
                TreemapTone::Up => (
                    ctx.theme
                        .palette
                        .market_up
                        .with_opacity(if is_hovered { 0.88 } else { 0.72 }),
                    Color::hex(0x06140F),
                ),
                TreemapTone::Down => (
                    ctx.theme.palette.market_down.with_opacity(if is_hovered {
                        0.88
                    } else {
                        0.72
                    }),
                    Color::hex(0x1B070A),
                ),
                TreemapTone::Flat => (
                    if is_hovered {
                        ctx.theme.palette.glass_raised
                    } else {
                        ctx.theme.palette.sunken
                    },
                    ctx.theme.palette.text_primary,
                ),
            };
            let r = layout_rect.rect;
            let radius = px((r.size.width.value().min(r.size.height.value()) * 0.2).min(4.0));
            let tile = ctx.mount_box(
                root,
                LayoutStyle::default()
                    .column()
                    .absolute()
                    .inset_xy(r.origin.x, r.origin.y)
                    .size(r.size.width, r.size.height)
                    .align_center()
                    .justify_center()
                    .overflow_hidden(),
                VisualStyle::default()
                    .with_background(bg)
                    .with_border(
                        px(if is_hovered { 1.5 } else { 1.0 }),
                        if is_hovered {
                            ctx.theme.palette.text_primary
                        } else {
                            ctx.theme.palette.divider
                        },
                    )
                    .with_radius(radius),
            );
            ctx.set_cursor(tile, Cursor::Pointer);
            ctx.set_a11y(
                tile,
                accesskit::Role::Button,
                SmolStr::new(format!("{} {}", item.title, item.subtitle)),
                None,
            );

            if let Some(cb) = &on_hover {
                let idx = layout_rect.index;
                let cb_enter = Rc::clone(cb);
                ctx.window
                    .interaction
                    .on_event(tile, EventPhase::Target, move |ev| match ev.event {
                        RoutedEvent::PointerEnter { .. } => {
                            (cb_enter.borrow_mut())(Some(idx));
                            Propagation::Continue
                        }
                        RoutedEvent::PointerLeave => {
                            (cb_enter.borrow_mut())(None);
                            Propagation::Continue
                        }
                        _ => Propagation::Continue,
                    });
            }

            let tile_area = (r.size.width.value() * r.size.height.value()).max(1.0);
            let font_sz = ((tile_area / total_area).sqrt() * 44.0).clamp(10.0, 26.0);
            if r.size.width.value() >= 34.0 && r.size.height.value() >= 24.0 {
                let title_style = TextStyle::default()
                    .with_size(px(font_sz))
                    .with_weight(700)
                    .with_color(fg);
                ctx.mount_text_styled(
                    tile,
                    item.title.clone(),
                    title_style,
                    LayoutStyle::default(),
                );
                if r.size.height.value() >= font_sz * 2.2 {
                    let mut sub_style = TextStyle::default()
                        .with_size(px((font_sz * 0.72).max(9.5)))
                        .with_weight(500)
                        .with_color(fg.with_opacity(0.86));
                    sub_style.tabular_nums = true;
                    ctx.mount_text_styled(
                        tile,
                        item.subtitle.clone(),
                        sub_style,
                        LayoutStyle::default(),
                    );
                }
            }
        }

        (root, rects)
    }
}
