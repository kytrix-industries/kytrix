use crate::{
    layout::Axis,
    popup::{InitialFocus, RestoreFocus},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FocusScopeSpec {
    pub roving: Option<Axis>,
    pub trap: bool,
    pub initial: InitialFocus,
    pub restore: RestoreFocus,
}
