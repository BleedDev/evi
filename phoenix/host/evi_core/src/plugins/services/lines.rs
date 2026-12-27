//! A plugin's line inside one of Phoenix's panels: short text, icons and buttons, left to right.
use super::*;

const MAX_PIECES: usize = 8;
const MAX_LINES: usize = 4;

pub(crate) struct Line {
    pub plugin: String,
    pub scope: u64,
    pub key: NonZeroU64,
    pub pieces: Vec<Node>,
}

fn pieces(root: &Node) -> &[Node] {
    if matches!(root.widget, Widget::Stack { horizontal: true, .. }) { &root.children } else { std::slice::from_ref(root) }
}

pub(super) fn supported(root: &Node) -> bool {
    let fits = |s: &str, max| s.chars().count() <= max && !s.contains('\n') && review::plain(s);
    let local = |image: &Image| matches!(image, Image::Named(_)) || matches!(image, Image::Svg(svg) if svg.len() <= 8192);
    let pieces = pieces(root);
    pieces.len() <= MAX_PIECES
        && pieces.iter().all(|piece| match &piece.widget {
            Widget::Text { value, .. } => fits(value, 120),
            Widget::Icon(image) => local(image),
            Widget::Button { label, icon, .. } => {
                fits(label, 32) && icon.as_ref().is_none_or(local) && (icon.is_some() || !label.trim().is_empty())
            }
            _ => false,
        })
}

pub(crate) fn at(mount: &Mount) -> Vec<Line> {
    let mut lines = Vec::new();
    let _ = for_current_plugins(|plugin, state| {
        for (key, _, resource) in state.registry.entries() {
            if let Resource::View { at, root } = resource {
                if at == mount && lines.len() < MAX_LINES && !pieces(root).is_empty() {
                    lines.push(Line { plugin: plugin.id.clone(), scope: state.scope.0, key, pieces: pieces(root).to_vec() });
                }
            }
        }
    });
    lines
}
