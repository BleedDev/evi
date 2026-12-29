//! A plugin's line inside one of Phoenix's panels: short text, icons and buttons, left to right.
use super::*;
use evi_plugin::extensions::ui::{Justify, Paint, Size, Style};

const MAX_PIECES: usize = 8;
const MAX_LINES: usize = 4;

pub(crate) struct Line {
    pub plugin: String,
    pub scope: u64,
    pub key: NonZeroU64,
    pub gap: f32,
    pub centred: bool,
    pub pieces: Vec<Node>,
}

fn pieces(root: &Node) -> &[Node] {
    if matches!(root.widget.plain(), Widget::Stack { horizontal: true, .. }) { &root.children } else { std::slice::from_ref(root) }
}

const GAP: f32 = 6.0;
const ICON: f32 = 16.0;

/// Whether a line's style is only what a line takes: `gap` and `justify`
fn spreads(root: &Node) -> bool {
    root.widget.style().is_none_or(|style| {
        let mut rest = style.clone();
        (rest.gap, rest.justify) = (None, Justify::Start);
        style.gap.is_none_or(|gap| (0.0..=32.0).contains(&gap)) && matches!(style.justify, Justify::Start | Justify::Center) && rest == Style::default()
    })
}

/// Whether a piece's style is only what a piece takes: a tooltip, a colour, an icon's size
fn dressed(piece: &Node) -> bool {
    piece.widget.style().is_none_or(|style| {
        let (icon, button) = (matches!(piece.widget.plain(), Widget::Icon(_)), matches!(piece.widget.plain(), Widget::Button { .. }));
        let sized = match (style.width, style.height) {
            (Size::Auto, Size::Auto) => true,
            (Size::Px(w), Size::Px(h)) => icon && w == h && (8.0..=24.0).contains(&w),
            _ => false,
        };
        let mut rest = style.clone();
        (rest.width, rest.height, rest.rigid, rest.tip) = (Size::Auto, Size::Auto, false, None);
        if !button {
            rest.font.colour = None;
        }
        sized && rest == Style::default()
    })
}

pub(crate) fn icon_size(piece: &Node) -> f32 {
    match piece.widget.style().map(|s| s.width) {
        Some(Size::Px(side)) => side,
        _ => ICON,
    }
}

pub(crate) fn colour_of(piece: &Node) -> Option<&Paint> {
    piece.widget.style()?.font.colour.as_ref()
}

pub(crate) fn tip_of(piece: &Node) -> Option<&str> {
    piece.widget.style()?.tip.as_deref()
}

pub(crate) fn tip(at: Piece) -> Option<String> {
    let mut found = None;
    let _ = for_current_plugins(|_, state| {
        if state.scope.0 != at.scope {
            return;
        }
        for (key, _, resource) in state.registry.entries() {
            if let (true, Resource::View { root, .. }) = (key == at.key, resource) {
                found = pieces(root).get(at.nth as usize).and_then(tip_of).map(str::to_owned);
            }
        }
    });
    found
}

pub(super) fn supported(root: &Node) -> bool {
    let fits = |s: &str, max| s.chars().count() <= max && !s.contains('\n') && review::plain(s);
    let pieces = pieces(root);
    let is_row = matches!(root.widget.plain(), Widget::Stack { .. });
    pieces.len() <= MAX_PIECES
        && (!is_row || spreads(root))
        && pieces.iter().all(|piece| dressed(piece) && tip_of(piece).is_none_or(|t| fits(t, 120)) && match piece.widget.plain() {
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
                    let style = root.widget.style().filter(|_| matches!(root.widget.plain(), Widget::Stack { .. }));
                    lines.push(Line {
                        plugin: plugin.id.clone(),
                        scope: state.scope.0,
                        key,
                        gap: style.and_then(|s| s.gap).unwrap_or(GAP),
                        centred: style.is_some_and(|s| s.justify == Justify::Center),
                        pieces: pieces(root).to_vec(),
                    });
                }
            }
        }
    });
    lines
}
