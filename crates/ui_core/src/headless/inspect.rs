use crate::{
    app::Window,
    tree::{NodeId, NodeKind},
};

#[derive(Clone, Debug)]
pub struct DomDumpNode {
    pub id: NodeId,
    pub depth: usize,
    pub debug_id: Option<String>,
    pub kind: &'static str,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub text: Option<String>,
}

pub fn dump_dom_nodes(window: &Window) -> Vec<DomDumpNode> {
    let mut out = Vec::new();
    collect_node(window, window.tree.root(), 0, &mut out);
    out
}

pub fn format_dom_dump(window: &Window) -> String {
    let nodes = dump_dom_nodes(window);
    let mut out = String::new();
    for n in nodes {
        for _ in 0..n.depth {
            out.push_str("  ");
        }
        let id_tag = n
            .debug_id
            .as_deref()
            .map_or(String::new(), |d| format!("#{d}"));
        let text_tag = n
            .text
            .as_deref()
            .map_or(String::new(), |t| format!(" \"{t}\""));
        out.push_str(&format!(
            "{}{id_tag} [{:.1},{:.1} {:.1}x{:.1}]{text_tag}\n",
            n.kind, n.x, n.y, n.width, n.height
        ));
    }
    out
}

fn collect_node(window: &Window, node: NodeId, depth: usize, out: &mut Vec<DomDumpNode>) {
    let kind = match window.tree.kind(node).unwrap_or(NodeKind::Box) {
        NodeKind::Box => "Box",
        NodeKind::Text(_) => "Text",
        NodeKind::Image(_) => "Image",
        NodeKind::Chart(_) => "Chart",
    };
    let geom = window.tree.geometry(node).unwrap_or_default();
    let debug_id = window
        .tree
        .rare(node)
        .and_then(|r| r.debug_id.as_ref())
        .map(|s| s.to_string());
    let text = window.texts.get(node).map(|t| t.text.to_string());
    out.push(DomDumpNode {
        id: node,
        depth,
        debug_id,
        kind,
        x: geom.world_rect.origin.x.value(),
        y: geom.world_rect.origin.y.value(),
        width: geom.world_rect.size.width.value(),
        height: geom.world_rect.size.height.value(),
        text,
    });
    let mut c = window.tree.first_child(node);
    while let Some(child) = c {
        collect_node(window, child, depth + 1, out);
        c = window.tree.next_sibling(child);
    }
}
