pub mod transform;
pub mod view;

use std::{cell::RefCell, rc::Rc};

use smol_str::SmolStr;
pub use transform::{CLOSE_DURATION_S, GalleryOverlay, OPEN_DURATION_S};
use ui_core::{math::LogicalRect, tree::NodeId};

use crate::{
    descriptor::WidgetCategory,
    identity::{PaneId, WidgetId},
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GalleryPhase {
    #[default]
    Closed,
    Opening,
    Open,
    Closing,
}

impl GalleryPhase {
    pub const fn is_active(self) -> bool {
        !matches!(self, Self::Closed)
    }

    pub const fn is_animating(self) -> bool {
        matches!(self, Self::Opening | Self::Closing)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct GalleryStateSnapshot {
    pub phase: GalleryPhase,
    pub pane_id: Option<PaneId>,
    pub query: SmolStr,
    pub category_filter: Option<WidgetCategory>,
    pub progress: f32,
    pub morph_rect: Option<LogicalRect>,
    pub pane_layer_opacity: f32,
    pub gallery_layer_opacity: f32,
    pub visible_widget_count: usize,
    pub total_widget_count: usize,
}

#[derive(Clone, Debug)]
pub(crate) enum GalleryAction {
    SearchChanged(SmolStr),
    ClearSearch,
    SelectCategory(Option<WidgetCategory>),
    HoverNode { node: NodeId, entered: bool },
    PickWidget(WidgetId),
    Cancel,
}

pub(crate) type GalleryActionQueue = Rc<RefCell<Vec<GalleryAction>>>;
