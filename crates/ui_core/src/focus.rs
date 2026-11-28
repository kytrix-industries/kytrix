use self::record::FocusOrigin;
use crate::node::id::NodeId;

pub(crate) mod apply;
pub mod behavior;
#[cfg(feature = "test-support")]
pub mod diagnostics;
pub(crate) mod modality;
pub mod record;
pub(crate) mod repair;
pub(crate) mod reveal;
pub mod scope;
pub(crate) mod traversal;
pub mod visible;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FocusState {
    pub node: Option<NodeId>,
    pub origin: FocusOrigin,
    pub visible: bool,
}
