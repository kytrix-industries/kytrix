use accesskit::{Action, ActionData, ActionRequest};

use crate::{
    a11y::project::from_a11y_id,
    interaction::InteractionEngine,
    math::px,
    text::TextStore,
    tree::{DomTree, NodeId, scroll::ScrollStore},
};

#[derive(Clone, Debug, PartialEq)]
pub enum A11yActionEffect {
    None,
    Focused(NodeId),
    Clicked(NodeId),
    ValueChanged(NodeId, String),
    Scrolled(NodeId),
}

pub fn handle_a11y_action(
    request: &ActionRequest,
    tree: &DomTree,
    texts: &mut TextStore,
    scroll: &mut ScrollStore,
    interaction: &mut InteractionEngine,
) -> A11yActionEffect {
    let Some(node) = from_a11y_id(request.target_node, tree) else {
        return A11yActionEffect::None;
    };
    match request.action {
        Action::Focus => {
            if interaction.focus.focus(tree, node, true) {
                A11yActionEffect::Focused(node)
            } else {
                A11yActionEffect::None
            }
        }
        Action::Click => A11yActionEffect::Clicked(node),
        Action::SetValue => {
            if let Some(ActionData::Value(val)) = &request.data {
                let s = val.to_string();
                texts.set_plain(node, s.as_str());
                A11yActionEffect::ValueChanged(node, s)
            } else {
                A11yActionEffect::None
            }
        }
        Action::ScrollDown => scroll_node(scroll, node, 0.0, 48.0),
        Action::ScrollUp => scroll_node(scroll, node, 0.0, -48.0),
        Action::ScrollLeft => scroll_node(scroll, node, -48.0, 0.0),
        Action::ScrollRight => scroll_node(scroll, node, 48.0, 0.0),
        _ => A11yActionEffect::None,
    }
}

fn scroll_node(scroll: &mut ScrollStore, node: NodeId, dx: f32, dy: f32) -> A11yActionEffect {
    if let Some(st) = scroll.get_mut(node) {
        st.apply_delta(crate::math::LogicalPoint::new(px(dx), px(dy)));
        A11yActionEffect::Scrolled(node)
    } else {
        A11yActionEffect::None
    }
}
