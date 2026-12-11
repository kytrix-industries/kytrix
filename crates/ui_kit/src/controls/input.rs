use smol_str::SmolStr;
use ui_core::{
    event::{KeyCode, Modifiers, PointerButton},
    interaction::{EventPhase, Propagation, RoutedEvent},
    math::{LogicalPx, px},
    style::Cursor,
    text::{
        edit::TextEditor,
        shaper::{TextAlign, TextWrap},
    },
    tree::{FocusPolicy, NodeId},
};

use crate::{
    kit::{
        context::{UiContext, ls, row_bar},
        icon::IconName,
        interactive::attach_input_motion,
    },
    theme::{ControlSize, SurfaceRole, TextRole},
};

widget_struct! {
    #[derive(Default)]
    pub struct TextInput {
        placeholder: SmolStr = SmolStr::new_static(""),
        size: ControlSize = ControlSize::Sm,
        width: Option<LogicalPx> = None,
        leading_icon: Option<IconName> = None,
        disabled: bool = false,
        invalid: bool = false,
        focused: bool = false,
        a11y_label: SmolStr = SmolStr::new_static("text input"),
    }
    new(value: impl Into<SmolStr> => value: SmolStr = value.into())
    setters {
        into placeholder: SmolStr;
        const size: ControlSize;
        const_some width: LogicalPx;
        const_some leading_icon: IconName;
        const disabled: bool;
        const invalid: bool;
        const focused: bool;
        into a11y_label: SmolStr;
    }
}

impl TextInput {
    pub fn mount(&self, ctx: &mut UiContext<'_>, parent: NodeId) -> (NodeId, NodeId) {
        let p = ctx.theme.palette;
        let rest_b = if self.invalid {
            p.danger
        } else if self.focused {
            p.accent
        } else {
            p.content_border
        };
        let mut vis = ctx
            .theme
            .surface_visual(SurfaceRole::Content)
            .with_border(px(1.0), rest_b);
        if self.focused {
            vis.focus_ring = Some(ctx.theme.focus_ring());
        }
        if self.disabled {
            vis = vis.with_opacity(0.45);
        }
        let rest_bg = vis.background;
        let mut lay =
            row_bar(ctx.theme.density.control_height(self.size), px(8.0), 6.0).overflow_hidden();
        if let Some(w) = self.width {
            lay = lay.width(w);
        }
        let container = ctx.mount_box(parent, lay, vis);
        let cur = if self.disabled {
            Cursor::NotAllowed
        } else {
            Cursor::Text
        };
        ctx.set_cursor(container, cur);
        ctx.set_enabled(container, !self.disabled);
        attach_input_motion(ctx, container, rest_bg, rest_b, self.invalid, self.disabled);
        if let Some(icon) = self.leading_icon {
            ctx.icon(container, icon, 12.0, p.text_muted);
        }
        let slot = ctx.mount_box_plain(
            container,
            ls().row()
                .flex_grow(1.0)
                .height_percent(1.0)
                .min_width(px(0.0))
                .overflow_hidden(),
        );
        let mut editor = TextEditor::with_text(self.value.as_str());
        (editor.caret_color, editor.selection_color) = (p.accent, p.accent.with_opacity(0.28));
        if !self.placeholder.is_empty() {
            editor.set_placeholder(self.placeholder.clone(), p.text_muted);
        }
        let display = SmolStr::from(editor.text());
        let mut ts = ctx.theme.text_style(TextRole::Body, p.text_primary);
        (ts.align, ts.wrap) = (TextAlign::Start, TextWrap::NoWrap);
        let text_node = ctx.mount_text_styled(
            slot,
            display.clone(),
            ts,
            ls().fill().min_width(px(0.0)).overflow_hidden(),
        );
        ctx.set_a11y(
            text_node,
            accesskit::Role::TextInput,
            self.a11y_label.clone(),
            Some(display),
        );
        ctx.set_focusable(
            text_node,
            if self.disabled {
                FocusPolicy::None
            } else {
                FocusPolicy::TabStop
            },
        );
        ctx.set_cursor(text_node, cur);
        ctx.window.editors.insert(text_node, editor);
        if !self.disabled {
            for phase in [EventPhase::Target, EventPhase::Bubble] {
                ctx.window
                    .interaction
                    .on_event(container, phase, move |ev, win| {
                        if ev.target != text_node
                            && let RoutedEvent::PointerDown {
                                position,
                                button: PointerButton::Primary,
                                modifiers,
                                click_count,
                            } = ev.event
                        {
                            win.focus_editor_at(
                                text_node,
                                position,
                                modifiers.contains(Modifiers::SHIFT),
                                click_count,
                            );
                            return Propagation::Stop;
                        }
                        Propagation::Continue
                    });
            }
        }
        (container, text_node)
    }

    fwd_fn!(mount_with(ctx: &mut UiContext<'_>, parent: NodeId, on_change: impl FnMut(SmolStr) + 'static, on_submit: impl FnMut(SmolStr) + 'static) -> (NodeId, NodeId) => mount_with_boxed(ctx, parent, Box::new(on_change), Box::new(on_submit)));

    fn mount_with_boxed(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        mut on_change: Box<dyn FnMut(SmolStr)>,
        mut on_submit: Box<dyn FnMut(SmolStr)>,
    ) -> (NodeId, NodeId) {
        let (container, text_node) = self.mount(ctx, parent);
        if !self.disabled {
            ctx.window
                .interaction
                .on_editor_change(text_node, move |next| on_change(SmolStr::from(next)));
            ctx.window
                .interaction
                .on_event(text_node, EventPhase::Target, move |ev, win| {
                    if let RoutedEvent::KeyDown {
                        key: KeyCode::Enter,
                        ..
                    } = &ev.event
                    {
                        let val = win
                            .editors
                            .get(&text_node)
                            .map(|e| SmolStr::from(e.text()))
                            .unwrap_or_default();
                        on_submit(val);
                        return Propagation::Stop;
                    }
                    Propagation::Continue
                });
        }
        (container, text_node)
    }
}
