use ui::{
    app::Window,
    headless::{DomDumpNode, RgbaImage, dump_dom_nodes},
    math::LogicalRect,
    tree::NodeId,
};

pub fn dom_nodes(window: &Window) -> Vec<DomDumpNode> {
    dump_dom_nodes(window)
}

pub fn visible_texts(window: &Window) -> Vec<String> {
    dump_dom_nodes(window)
        .into_iter()
        .filter(|n| n.visible)
        .filter_map(|n| n.text)
        .filter(|t| !t.is_empty())
        .collect()
}

pub fn find_node_by_text(window: &Window, needle: &str) -> Option<DomDumpNode> {
    dump_dom_nodes(window)
        .into_iter()
        .find(|n| n.visible && n.text.as_deref().is_some_and(|t| t.contains(needle)))
}

pub fn find_node_by_a11y(
    window: &Window,
    role: accesskit::Role,
    label_needle: &str,
) -> Option<DomDumpNode> {
    dump_dom_nodes(window).into_iter().find(|n| {
        n.visible
            && n.a11y_role == Some(role)
            && n.a11y_label
                .as_deref()
                .is_some_and(|l| l.contains(label_needle))
    })
}

pub fn assert_contains_text(window: &Window, needle: &str) {
    let texts = visible_texts(window);
    assert!(
        texts.iter().any(|t| t.contains(needle)),
        "expected visible DOM text containing {needle:?}, got: {texts:?}"
    );
}

pub fn assert_not_contains_text(window: &Window, needle: &str) {
    let texts = visible_texts(window);
    assert!(
        !texts.iter().any(|t| t.contains(needle)),
        "did not expect visible DOM text containing {needle:?}, got: {texts:?}"
    );
}

pub fn assert_non_zero_area(window: &Window, node: NodeId) {
    let geom = window
        .node_geometry(node)
        .expect("node must have computed geometry");
    assert!(
        geom.world_rect.size.width.value() > 0.5 && geom.world_rect.size.height.value() > 0.5,
        "expected non-zero area for {node:?}, got {:?}",
        geom.world_rect
    );
}

pub fn assert_contained_within(window: &Window, child: NodeId, container: NodeId, tolerance: f32) {
    let cg = window.node_geometry(child).expect("child geometry");
    let pg = window.node_geometry(container).expect("container geometry");
    let cr = cg.world_rect;
    let pr = pg.world_rect;
    assert!(
        cr.origin.x.value() + tolerance >= pr.origin.x.value()
            && cr.origin.y.value() + tolerance >= pr.origin.y.value()
            && cr.origin.x.value() + cr.size.width.value()
                <= pr.origin.x.value() + pr.size.width.value() + tolerance
            && cr.origin.y.value() + cr.size.height.value()
                <= pr.origin.y.value() + pr.size.height.value() + tolerance,
        "child {child:?} rect {:?} escapes container {container:?} rect {:?}",
        cr,
        pr
    );
}

pub fn assert_no_visible_text_overlap(window: &Window) {
    let all_nodes = dump_dom_nodes(window);
    let node_map: ahash::AHashMap<NodeId, (Option<NodeId>, i32)> = all_nodes
        .iter()
        .map(|n| (n.id, (n.parent, n.z_index)))
        .collect();
    let texts: Vec<(DomDumpNode, [f32; 4])> = all_nodes
        .into_iter()
        .filter(|n| {
            n.visible
                && n.kind == "Text"
                && n.width > 1.0
                && n.height > 1.0
                && n.text.as_deref().is_some_and(|t| !t.trim().is_empty())
        })
        .filter_map(|n| clipped_text_rect(window, &n).map(|r| (n, r)))
        .collect();

    for i in 0..texts.len() {
        for j in (i + 1)..texts.len() {
            let (a, ar) = &texts[i];
            let (b, br) = &texts[j];
            if a.z_index != b.z_index {
                continue;
            }
            if has_higher_z_ancestor(&node_map, a.id) != has_higher_z_ancestor(&node_map, b.id) {
                continue;
            }
            let ox = ar[2].min(br[2]) - ar[0].max(br[0]);
            let oy = ar[3].min(br[3]) - ar[1].max(br[1]);
            assert!(
                ox <= 1.5 || oy <= 1.5,
                "overlapping visible texts: {:?} ({:.1},{:.1} {:.1}x{:.1}) vs {:?} ({:.1},{:.1} {:.1}x{:.1})",
                a.text,
                ar[0],
                ar[1],
                ar[2] - ar[0],
                ar[3] - ar[1],
                b.text,
                br[0],
                br[1],
                br[2] - br[0],
                br[3] - br[1]
            );
        }
    }
}

fn clipped_text_rect(window: &Window, node: &DomDumpNode) -> Option<[f32; 4]> {
    let mut x0 = node.x;
    let mut y0 = node.y;
    let mut x1 = node.x + node.width;
    let mut y1 = node.y + node.height;
    let mut cur = window.parent(node.id);
    while let Some(anc) = cur {
        if let Some(ls) = window.layout_style(anc)
            && !matches!(ls.clip, ui::style::Clip::None)
            && let Some(geom) = window.node_geometry(anc)
        {
            let r = geom.world_rect;
            x0 = x0.max(r.origin.x.value());
            y0 = y0.max(r.origin.y.value());
            x1 = x1.min(r.origin.x.value() + r.size.width.value());
            y1 = y1.min(r.origin.y.value() + r.size.height.value());
        }
        cur = window.parent(anc);
    }
    ((x1 - x0) > 1.0 && (y1 - y0) > 1.0).then_some([x0, y0, x1, y1])
}

fn has_higher_z_ancestor(
    node_map: &ahash::AHashMap<NodeId, (Option<NodeId>, i32)>,
    mut node: NodeId,
) -> i32 {
    let mut best = 0i32;
    while let Some(&(parent, z)) = node_map.get(&node) {
        if z > best {
            best = z;
        }
        let Some(p) = parent else {
            break;
        };
        node = p;
    }
    best
}

pub fn assert_has_a11y_role(window: &Window, role: accesskit::Role, label_needle: &str) {
    assert!(
        find_node_by_a11y(window, role, label_needle).is_some(),
        "expected visible a11y node with role {role:?} containing {label_needle:?}"
    );
}

pub fn assert_not_blank(img: &RgbaImage) {
    assert!(img.width > 0 && img.height > 0);
    let first = img.pixel_at(0, 0);
    let mut distinct = 0usize;
    let step_x = (img.width / 64).max(1);
    let step_y = (img.height / 64).max(1);
    let mut y = 0;
    while y < img.height {
        let mut x = 0;
        while x < img.width {
            if img.pixel_at(x, y) != first {
                distinct += 1;
            }
            x += step_x;
        }
        y += step_y;
    }
    assert!(
        distinct > 8,
        "rendered frame appears blank/uniform (only {distinct} distinct sampled pixels)"
    );
}

pub fn assert_region_non_uniform(img: &RgbaImage, rect: LogicalRect) {
    let x0 = (rect.origin.x.value().floor().max(0.0) as u32).min(img.width.saturating_sub(1));
    let y0 = (rect.origin.y.value().floor().max(0.0) as u32).min(img.height.saturating_sub(1));
    let x1 = ((rect.origin.x.value() + rect.size.width.value())
        .ceil()
        .max(0.0) as u32)
        .min(img.width);
    let y1 = ((rect.origin.y.value() + rect.size.height.value())
        .ceil()
        .max(0.0) as u32)
        .min(img.height);
    assert!(x1 > x0 && y1 > y0, "empty region {:?}", rect);
    let first = img.pixel_at(x0, y0);
    let mut changed = 0usize;
    for y in (y0..y1).step_by(2) {
        for x in (x0..x1).step_by(2) {
            if img.pixel_at(x, y) != first {
                changed += 1;
            }
        }
    }
    assert!(
        changed > 4,
        "region {:?} is visually uniform ({changed} differing pixels)",
        rect
    );
}

pub fn region_diff_ratio(a: &RgbaImage, b: &RgbaImage, rect: LogicalRect, tol: u8) -> f32 {
    assert_eq!((a.width, a.height), (b.width, b.height));
    let x0 = (rect.origin.x.value().floor().max(0.0) as u32).min(a.width);
    let y0 = (rect.origin.y.value().floor().max(0.0) as u32).min(a.height);
    let x1 = ((rect.origin.x.value() + rect.size.width.value())
        .ceil()
        .max(0.0) as u32)
        .min(a.width);
    let y1 = ((rect.origin.y.value() + rect.size.height.value())
        .ceil()
        .max(0.0) as u32)
        .min(a.height);
    let mut total = 0usize;
    let mut diff = 0usize;
    for y in y0..y1 {
        for x in x0..x1 {
            total += 1;
            let pa = a.pixel_at(x, y);
            let pb = b.pixel_at(x, y);
            let m = pa[0]
                .abs_diff(pb[0])
                .max(pa[1].abs_diff(pb[1]))
                .max(pa[2].abs_diff(pb[2]))
                .max(pa[3].abs_diff(pb[3]));
            if m > tol {
                diff += 1;
            }
        }
    }
    if total == 0 {
        0.0
    } else {
        diff as f32 / total as f32
    }
}

pub fn assert_region_changed(a: &RgbaImage, b: &RgbaImage, rect: LogicalRect, min_ratio: f32) {
    let ratio = region_diff_ratio(a, b, rect, 2);
    assert!(
        ratio >= min_ratio,
        "expected region {:?} pixel diff >= {:.4}, got {:.4}",
        rect,
        min_ratio,
        ratio
    );
}
