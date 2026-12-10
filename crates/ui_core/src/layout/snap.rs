use smol_str::SmolStr;
use taffy::{
    Dimension, ExpandedDimension, ExpandedLengthPercentage, ExpandedLengthPercentageAuto,
    ExpandedMaxTrackSizingFunction, ExpandedMinTrackSizingFunction, GridTemplateComponent,
    GridTemplateRepetition, LengthPercentage, LengthPercentageAuto, MaxTrackSizingFunction,
    MinTrackSizingFunction, Rect as TaffyRect, Size, TrackSizingFunction,
};

use crate::{
    math::{
        DeviceRect, LogicalPoint, LogicalRect, PhysicalPoint, PhysicalRect, ScaleFactor, dp, phys,
        px,
    },
    tree::{DomTree, NodeId},
};

pub fn snap_hairline_px(logical_px: f32, dpr: f32) -> f32 {
    if !logical_px.is_finite() || logical_px <= 0.0 {
        return 0.0;
    }
    let s = dpr.max(1.0);
    if (s - 1.0).abs() <= 1e-4 {
        logical_px
    } else if logical_px <= 1.05 {
        (logical_px * s).floor().max(1.0)
    } else {
        (logical_px * s).round().max(1.0)
    }
}

pub fn scale_logical_length(logical_px: f32, dpr: f32) -> f32 {
    if !logical_px.is_finite() || logical_px == 0.0 {
        return 0.0;
    }
    let s = dpr.max(1.0);
    if (s - 1.0).abs() <= 1e-4 {
        return logical_px;
    }
    if logical_px > 0.0 && logical_px <= 1.05 {
        (logical_px * s).floor().max(1.0)
    } else {
        (logical_px * s).round()
    }
}

fn scale_lp(v: LengthPercentage, dpr: f32) -> LengthPercentage {
    match v.expand() {
        ExpandedLengthPercentage::Length(x) => {
            LengthPercentage::length(scale_logical_length(x, dpr))
        }
        ExpandedLengthPercentage::Percent(p) => LengthPercentage::percent(p),
        ExpandedLengthPercentage::Calc(_) => v,
    }
}

fn scale_lpa(v: LengthPercentageAuto, dpr: f32) -> LengthPercentageAuto {
    match v.expand() {
        ExpandedLengthPercentageAuto::Length(x) => {
            LengthPercentageAuto::length(scale_logical_length(x, dpr))
        }
        ExpandedLengthPercentageAuto::Percent(p) => LengthPercentageAuto::percent(p),
        ExpandedLengthPercentageAuto::Auto => LengthPercentageAuto::auto(),
        ExpandedLengthPercentageAuto::Calc(_) => v,
    }
}

fn scale_dim(v: Dimension, dpr: f32) -> Dimension {
    match v.expand() {
        ExpandedDimension::Length(x) => Dimension::length(scale_logical_length(x, dpr)),
        ExpandedDimension::FitContentPx(x) => {
            Dimension::fit_content_px(scale_logical_length(x, dpr))
        }
        ExpandedDimension::Percent(_)
        | ExpandedDimension::Auto
        | ExpandedDimension::MinContent
        | ExpandedDimension::MaxContent
        | ExpandedDimension::FitContentPercent(_)
        | ExpandedDimension::FitContent
        | ExpandedDimension::Stretch
        | ExpandedDimension::Content
        | ExpandedDimension::FitContentCalc(_)
        | ExpandedDimension::Calc(_) => v,
    }
}

fn scale_border_lp(v: LengthPercentage, dpr: f32) -> LengthPercentage {
    match v.expand() {
        ExpandedLengthPercentage::Length(x) => LengthPercentage::length(snap_hairline_px(x, dpr)),
        ExpandedLengthPercentage::Percent(p) => LengthPercentage::percent(p),
        ExpandedLengthPercentage::Calc(_) => v,
    }
}

fn scale_rect_lp(r: TaffyRect<LengthPercentage>, dpr: f32) -> TaffyRect<LengthPercentage> {
    TaffyRect {
        left: scale_lp(r.left, dpr),
        right: scale_lp(r.right, dpr),
        top: scale_lp(r.top, dpr),
        bottom: scale_lp(r.bottom, dpr),
    }
}

fn scale_rect_lpa(r: TaffyRect<LengthPercentageAuto>, dpr: f32) -> TaffyRect<LengthPercentageAuto> {
    TaffyRect {
        left: scale_lpa(r.left, dpr),
        right: scale_lpa(r.right, dpr),
        top: scale_lpa(r.top, dpr),
        bottom: scale_lpa(r.bottom, dpr),
    }
}

fn scale_min_track(v: MinTrackSizingFunction, dpr: f32) -> MinTrackSizingFunction {
    match v.expand() {
        ExpandedMinTrackSizingFunction::Length(x) => {
            MinTrackSizingFunction::length(scale_logical_length(x, dpr))
        }
        ExpandedMinTrackSizingFunction::Percent(_)
        | ExpandedMinTrackSizingFunction::Auto
        | ExpandedMinTrackSizingFunction::MinContent
        | ExpandedMinTrackSizingFunction::MaxContent
        | ExpandedMinTrackSizingFunction::Calc(_) => v,
    }
}

fn scale_max_track(v: MaxTrackSizingFunction, dpr: f32) -> MaxTrackSizingFunction {
    match v.expand() {
        ExpandedMaxTrackSizingFunction::Length(x) => {
            MaxTrackSizingFunction::length(scale_logical_length(x, dpr))
        }
        ExpandedMaxTrackSizingFunction::FitContentPx(x) => {
            MaxTrackSizingFunction::fit_content_px(scale_logical_length(x, dpr))
        }
        ExpandedMaxTrackSizingFunction::Percent(_)
        | ExpandedMaxTrackSizingFunction::Auto
        | ExpandedMaxTrackSizingFunction::MinContent
        | ExpandedMaxTrackSizingFunction::MaxContent
        | ExpandedMaxTrackSizingFunction::FitContentPercent(_)
        | ExpandedMaxTrackSizingFunction::FitContentCalc(_)
        | ExpandedMaxTrackSizingFunction::Fr(_)
        | ExpandedMaxTrackSizingFunction::Calc(_) => v,
    }
}

fn scale_track(track: TrackSizingFunction, dpr: f32) -> TrackSizingFunction {
    TrackSizingFunction {
        min: scale_min_track(track.min, dpr),
        max: scale_max_track(track.max, dpr),
    }
}

fn scale_grid_template(
    tracks: &[GridTemplateComponent<SmolStr>],
    dpr: f32,
) -> Vec<GridTemplateComponent<SmolStr>> {
    tracks
        .iter()
        .map(|comp| match comp {
            GridTemplateComponent::Single(t) => GridTemplateComponent::Single(scale_track(*t, dpr)),
            GridTemplateComponent::Repeat(rep) => {
                GridTemplateComponent::Repeat(GridTemplateRepetition {
                    count: rep.count,
                    tracks: rep.tracks.iter().map(|t| scale_track(*t, dpr)).collect(),
                    line_names: rep.line_names.clone(),
                })
            }
        })
        .collect()
}

pub fn scale_taffy_style(style: &taffy::Style<SmolStr>, dpr: f32) -> taffy::Style<SmolStr> {
    let mut out = style.clone();
    let s = dpr.max(1.0);
    if (s - 1.0).abs() <= 1e-4 {
        return out;
    }
    out.scrollbar_width = scale_logical_length(style.scrollbar_width, s);
    out.size = Size {
        width: scale_dim(style.size.width, s),
        height: scale_dim(style.size.height, s),
    };
    out.min_size = Size {
        width: scale_lpa(style.min_size.width, s),
        height: scale_lpa(style.min_size.height, s),
    };
    out.max_size = Size {
        width: scale_lpa(style.max_size.width, s),
        height: scale_lpa(style.max_size.height, s),
    };
    out.margin = scale_rect_lpa(style.margin, s);
    out.padding = scale_rect_lp(style.padding, s);
    out.border = TaffyRect {
        left: scale_border_lp(style.border.left, s),
        right: scale_border_lp(style.border.right, s),
        top: scale_border_lp(style.border.top, s),
        bottom: scale_border_lp(style.border.bottom, s),
    };
    out.inset = scale_rect_lpa(style.inset, s);
    out.gap = Size {
        width: scale_lp(style.gap.width, s),
        height: scale_lp(style.gap.height, s),
    };
    out.flex_basis = scale_dim(style.flex_basis, s);
    if !style.grid_template_rows.is_empty() {
        out.grid_template_rows = scale_grid_template(&style.grid_template_rows, s);
    }
    if !style.grid_template_columns.is_empty() {
        out.grid_template_columns = scale_grid_template(&style.grid_template_columns, s);
    }
    if !style.grid_auto_rows.is_empty() {
        out.grid_auto_rows = style
            .grid_auto_rows
            .iter()
            .map(|t| scale_track(*t, s))
            .collect();
    }
    if !style.grid_auto_columns.is_empty() {
        out.grid_auto_columns = style
            .grid_auto_columns
            .iter()
            .map(|t| scale_track(*t, s))
            .collect();
    }
    out
}

pub(crate) fn is_pure_circle_node(
    tree: &DomTree,
    node: NodeId,
    phys_w: f32,
    phys_h: f32,
    dpr: f32,
) -> bool {
    if phys_w <= 0.5 || phys_h <= 0.5 || (phys_w - phys_h).abs() > 0.75 {
        return false;
    }
    let Some(vis) = tree.visual_style(node) else {
        return false;
    };
    if vis.border.width.value() > 0.0 || vis.rim.is_some() {
        return false;
    }
    let min_r = phys_w.min(phys_h) * 0.45;
    let r = vis.corner_radius;
    r.top_left.value() * dpr >= min_r
        && r.top_right.value() * dpr >= min_r
        && r.bottom_right.value() * dpr >= min_r
        && r.bottom_left.value() * dpr >= min_r
}

pub(crate) fn snap_physical_box(
    tree: &DomTree,
    node: NodeId,
    unrounded_origin: PhysicalPoint,
    phys_w: f32,
    phys_h: f32,
    dpr: f32,
) -> (PhysicalRect, DeviceRect) {
    let x0 = unrounded_origin.x.value();
    let y0 = unrounded_origin.y.value();
    if is_pure_circle_node(tree, node, phys_w, phys_h, dpr) {
        let phys_rect = PhysicalRect::new(phys(x0), phys(y0), phys(phys_w), phys(phys_h));
        let ix0 = x0.round() as i32;
        let iy0 = y0.round() as i32;
        let ix1 = (x0 + phys_w).round() as i32;
        let iy1 = (y0 + phys_h).round() as i32;
        return (
            phys_rect,
            DeviceRect::new(dp(ix0), dp(iy0), dp(ix1.max(ix0)), dp(iy1.max(iy0))),
        );
    }
    let rx0 = x0.round();
    let ry0 = y0.round();
    let rx1 = (x0 + phys_w).round().max(rx0);
    let ry1 = (y0 + phys_h).round().max(ry0);
    let ix0 = rx0 as i32;
    let iy0 = ry0 as i32;
    let ix1 = rx1 as i32;
    let iy1 = ry1 as i32;
    (
        PhysicalRect::new(phys(rx0), phys(ry0), phys(rx1 - rx0), phys(ry1 - ry0)),
        DeviceRect::new(dp(ix0), dp(iy0), dp(ix1), dp(iy1)),
    )
}

pub fn snap_subtree_edges(
    tree: &mut DomTree,
    root: NodeId,
    parent_world_origin: LogicalPoint,
    scale: ScaleFactor,
) -> usize {
    let dpr = scale.value().max(1.0);
    let mut updated = 0usize;
    let mut stack = vec![(
        root,
        PhysicalPoint::new(
            phys(parent_world_origin.x.value() * dpr),
            phys(parent_world_origin.y.value() * dpr),
        ),
    )];
    while let Some((node, parent_phys)) = stack.pop() {
        let Some(mut geom) = tree.geometry(node) else {
            continue;
        };
        let ux = parent_phys.x.value() + geom.local_rect.origin.x.value() * dpr;
        let uy = parent_phys.y.value() + geom.local_rect.origin.y.value() * dpr;
        let uw = geom.local_rect.size.width.value() * dpr;
        let uh = geom.local_rect.size.height.value() * dpr;
        let unrounded = PhysicalPoint::new(phys(ux), phys(uy));
        let (phys_rect, dev_rect) = snap_physical_box(tree, node, unrounded, uw, uh, dpr);
        let world_rect = LogicalRect::new(
            px(phys_rect.origin.x.value() / dpr),
            px(phys_rect.origin.y.value() / dpr),
            px(phys_rect.size.width.value() / dpr),
            px(phys_rect.size.height.value() / dpr),
        );
        if geom.world_rect != world_rect
            || geom.physical_rect != phys_rect
            || geom.device_rect != dev_rect
        {
            geom.world_rect = world_rect;
            geom.physical_rect = phys_rect;
            geom.device_rect = dev_rect;
            tree.set_geometry(node, geom);
            updated += 1;
        }
        let mut child = tree.last_child(node);
        while let Some(c) = child {
            stack.push((c, unrounded));
            child = tree.prev_sibling(c);
        }
    }
    updated
}
