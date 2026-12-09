use taffy::{AvailableSpace, Size};

use crate::{
    math::{LogicalSize, px},
    tree::{ChartNodeId, ImageNodeId, NodeId, NodeKind, TextNodeId},
};

pub trait LeafMeasurer {
    fn measure_text(
        &mut self,
        node: NodeId,
        text_id: TextNodeId,
        known: Size<Option<f32>>,
        available: Size<AvailableSpace>,
    ) -> LogicalSize;

    fn measure_image(
        &mut self,
        node: NodeId,
        image_id: ImageNodeId,
        known: Size<Option<f32>>,
        available: Size<AvailableSpace>,
    ) -> LogicalSize;

    fn measure_chart(
        &mut self,
        node: NodeId,
        chart_id: ChartNodeId,
        known: Size<Option<f32>>,
        available: Size<AvailableSpace>,
    ) -> LogicalSize {
        let _ = (node, chart_id, available);
        LogicalSize::new(
            px(known.width.unwrap_or(0.0)),
            px(known.height.unwrap_or(0.0)),
        )
    }
}

pub struct NoopMeasurer;

impl LeafMeasurer for NoopMeasurer {
    fn measure_text(
        &mut self,
        _node: NodeId,
        _text_id: TextNodeId,
        known: Size<Option<f32>>,
        _available: Size<AvailableSpace>,
    ) -> LogicalSize {
        LogicalSize::new(
            px(known.width.unwrap_or(0.0)),
            px(known.height.unwrap_or(0.0)),
        )
    }

    fn measure_image(
        &mut self,
        _node: NodeId,
        _image_id: ImageNodeId,
        known: Size<Option<f32>>,
        _available: Size<AvailableSpace>,
    ) -> LogicalSize {
        LogicalSize::new(
            px(known.width.unwrap_or(0.0)),
            px(known.height.unwrap_or(0.0)),
        )
    }
}

pub fn dispatch_leaf_measure<M: LeafMeasurer>(
    measurer: &mut M,
    node: NodeId,
    kind: NodeKind,
    known: Size<Option<f32>>,
    available: Size<AvailableSpace>,
) -> Size<f32> {
    let measured = match kind {
        NodeKind::Box => LogicalSize::new(
            px(known.width.unwrap_or(0.0)),
            px(known.height.unwrap_or(0.0)),
        ),
        NodeKind::Text(tid) => measurer.measure_text(node, tid, known, available),
        NodeKind::Image(iid) => measurer.measure_image(node, iid, known, available),
        NodeKind::Chart(cid) => measurer.measure_chart(node, cid, known, available),
    };
    Size {
        width: measured.width.value().max(0.0),
        height: measured.height.value().max(0.0),
    }
}
