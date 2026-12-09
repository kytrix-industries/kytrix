use crate::{
    math::{LogicalPoint, LogicalRect, ScaleFactor},
    tree::{DomTree, NodeId},
};

pub fn snap_subtree_edges(
    tree: &mut DomTree,
    root: NodeId,
    parent_world_origin: LogicalPoint,
    scale: ScaleFactor,
) -> usize {
    let mut updated = 0usize;
    let mut stack = vec![(root, parent_world_origin)];
    while let Some((node, origin)) = stack.pop() {
        let Some(mut geom) = tree.geometry(node) else {
            continue;
        };
        let world_origin = origin + geom.local_rect.origin;
        let world_rect = LogicalRect::from_origin_size(world_origin, geom.local_rect.size);
        let (phys_rect, dev_rect) = scale.snap_rect(world_rect);
        if geom.world_rect != world_rect || geom.device_rect != dev_rect {
            geom.world_rect = world_rect;
            geom.physical_rect = phys_rect;
            geom.device_rect = dev_rect;
            tree.set_geometry(node, geom);
            updated += 1;
        }
        let mut child = tree.last_child(node);
        while let Some(c) = child {
            stack.push((c, world_origin));
            child = tree.prev_sibling(c);
        }
    }
    updated
}
