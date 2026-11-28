use ui_core::{node::dependency::ReadCtx, paint::style::FocusRing};

use super::handle::ThemeHandle;

pub fn focus_ring(cx: &mut ReadCtx<'_>, theme: &ThemeHandle) -> FocusRing {
    let tokens = theme.tokens().focus_ring;

    FocusRing::new(tokens.width, tokens.offset, theme.role(cx, tokens.color))
}
