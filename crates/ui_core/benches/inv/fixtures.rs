use smol_str::SmolStr;
use ui_core::{
    math::{LogicalRect, LogicalSize, px},
    node::{builder::NodeBuilder, id::NodeId, tree::NodeTree},
    paint::{color::Color, style::PaintSpec, style_builder::StyleBuilder},
    text::TextStylePatch,
};

pub const INV_COLUMNS: usize = 8;
pub const INV_CELL_WIDTH: f32 = 96.0;
pub const INV_CELL_HEIGHT: f32 = 32.0;
pub const INV_CELL_SIZE: LogicalSize = LogicalSize::new(px(90.0), px(28.0));
pub const TEXT_SHARE: usize = 3;
pub const DEFAULT_PAINTED_SHARE: usize = 5;
pub const SHARE_TOTAL: usize = 10;

pub fn cell(index: usize) -> LogicalRect {
    let x = (index % INV_COLUMNS) as f32 * INV_CELL_WIDTH;
    let y = (index / INV_COLUMNS) as f32 * INV_CELL_HEIGHT;
    LogicalRect::new(px(x), px(y), INV_CELL_SIZE.width, INV_CELL_SIZE.height)
}

pub fn painted_leaf() -> PaintSpec {
    PaintSpec {
        background: Color::from_rgba8([0x00, 0x91, 0xFF, 0xFF]),
        corner_radius: [px(4.0); 4],
        ..PaintSpec::default()
    }
}

pub fn mount_containers(tree: &mut NodeTree, root: NodeId, count: usize) {
    for _ in 0..count {
        NodeBuilder::boxed()
            .build(tree, root)
            .expect("container mounts");
    }
}

pub fn mount_boxes(tree: &mut NodeTree, root: NodeId, count: usize) {
    for index in 0..count {
        NodeBuilder::boxed()
            .layout_override(cell(index))
            .paint(painted_leaf())
            .build(tree, root)
            .expect("box mounts");
    }
}

pub fn mount_mixed(tree: &mut NodeTree, root: NodeId, count: usize) -> Option<NodeId> {
    let text_count = count * TEXT_SHARE / SHARE_TOTAL;
    let painted_count = count * DEFAULT_PAINTED_SHARE / SHARE_TOTAL;
    let mut first_text = None;
    for index in 0..count {
        if index < text_count {
            let node = NodeBuilder::text(
                SmolStr::new_static("Kytrix benchmark 0123"),
                TextStylePatch::new(px(13.0)),
            )
            .layout_override(cell(index))
            .build(tree, root)
            .expect("text node mounts");
            if first_text.is_none() {
                first_text = Some(node);
            }
        } else if index < text_count + painted_count {
            NodeBuilder::boxed()
                .layout_override(cell(index))
                .paint(painted_leaf())
                .build(tree, root)
                .expect("painted leaf mounts");
        } else {
            NodeBuilder::boxed()
                .style(
                    StyleBuilder::new()
                        .size(INV_CELL_SIZE.width, INV_CELL_SIZE.height)
                        .build(),
                )
                .paint(painted_leaf())
                .build(tree, root)
                .expect("styled leaf mounts");
        }
    }
    first_text
}

pub fn mount_containers_10k(tree: &mut NodeTree, root: NodeId) {
    mount_containers(tree, root, 10_000);
}

pub fn mount_boxes_10k(tree: &mut NodeTree, root: NodeId) {
    mount_boxes(tree, root, 10_000);
}

pub fn mount_mixed_10k(tree: &mut NodeTree, root: NodeId) -> Option<NodeId> {
    mount_mixed(tree, root, 10_000)
}

pub fn mount_mixed_50k(tree: &mut NodeTree, root: NodeId) -> Option<NodeId> {
    mount_mixed(tree, root, 50_000)
}
