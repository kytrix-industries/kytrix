use std::{cell::Cell, rc::Rc};

use smol_str::SmolStr;

use crate::{
    app::Window,
    controls::{
        button::{IconButton, IconButtonHandle, IconButtonStyle, IconTintColors},
        feedback::Spinner,
    },
    event::{KeyCode, Modifiers, PointerButton},
    interaction::{EventPhase, Propagation, RoutedEvent},
    kit::{
        context::{UiContext, ls, row_bar, row_c},
        icon::IconName,
        interactive::attach_input_motion,
    },
    math::{LogicalPx, px},
    style::{Cursor, InheritValue, InheritedPatch, LayoutStyle, NodeStateStyle, VisualStyle},
    text::{
        edit::TextEditor,
        shaper::{TextAlign, TextWrap},
    },
    theme::{ControlSize, IconSize, SurfaceRole, TextRole, Theme},
    tree::{FocusPolicy, NodeId},
};

fn input_visual(
    theme: &Theme,
    invalid: bool,
    disabled: bool,
) -> (VisualStyle, crate::color::Color) {
    let p = theme.palette;
    let rest_b = if invalid {
        p.danger
    } else {
        crate::color::Color::TRANSPARENT
    };
    let mut vis = theme
        .surface_visual(SurfaceRole::InputWell)
        .with_border(px(1.0), rest_b);
    if disabled {
        vis = vis.with_opacity(0.45);
    }
    (vis, rest_b)
}

#[allow(clippy::too_many_arguments)]
fn sync_input_shell(
    window: &mut Window,
    theme: &Theme,
    container: NodeId,
    text_node: NodeId,
    spinner_slot: NodeId,
    size: ControlSize,
    invalid: bool,
    disabled: bool,
    loading: bool,
) {
    let is_blocked = disabled || loading;
    let (vis, rest_b) = input_visual(theme, invalid, is_blocked);
    let rest_bg = vis.background;
    let _ = window.set_visual_style(container, vis);
    let cur = if is_blocked {
        Cursor::NotAllowed
    } else {
        Cursor::Text
    };
    let patch = InheritedPatch {
        cursor: InheritValue::Value(cur),
        enabled: InheritValue::Value(!is_blocked),
        pointer_events: InheritValue::Value(!is_blocked),
        ..Default::default()
    };
    let _ = window.merge_inherited_patch(container, patch.clone());
    let _ = window.merge_inherited_patch(text_node, patch);
    window.set_focus_policy(
        text_node,
        if is_blocked {
            FocusPolicy::None
        } else {
            FocusPolicy::TabStop
        },
    );
    if !loading {
        window.clear_children(spinner_slot);
    }
    let _ = window.set_layout_style(
        spinner_slot,
        if loading {
            ls().row().align_center().flex_shrink(0.0)
        } else {
            ls().display_none()
        },
    );
    if loading {
        window.clear_children(spinner_slot);
        let mut ctx = UiContext::new(window, std::sync::Arc::new(theme.clone()));
        let sp = Spinner::new(size.icon_size().px())
            .color(theme.palette.text_muted)
            .mount(&mut ctx, spinner_slot);
        ctx.set_pointer_transparent(sp);
    }
    if is_blocked {
        window.set_state_style(container, NodeStateStyle::default());
    } else {
        let mut ctx = UiContext::new(window, std::sync::Arc::new(theme.clone()));
        attach_input_motion(&mut ctx, container, rest_bg, rest_b, invalid, false);
    }
}

struct MountedInputCore {
    container: NodeId,
    text_node: NodeId,
    spinner_slot: NodeId,
    blocked: Rc<Cell<bool>>,
}

struct InputCoreSpec<'a> {
    value: &'a str,
    placeholder: &'a str,
    size: ControlSize,
    width: Option<LogicalPx>,
    leading_icon: Option<IconName>,
    masked: bool,
    numeric: bool,
    disabled: bool,
    invalid: bool,
    focused: bool,
    loading: bool,
    a11y_label: &'a str,
}

fn mount_input_core(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    spec: InputCoreSpec<'_>,
) -> MountedInputCore {
    let p = ctx.theme.palette;
    let is_blocked = spec.disabled || spec.loading;
    let (vis, rest_b) = input_visual(&ctx.theme, spec.invalid, is_blocked);
    let rest_bg = vis.background;
    let mut lay = row_bar(spec.size.height(), px(8.0), ctx.theme.spacing.xs.0).overflow_hidden();
    if let Some(w) = spec.width {
        lay = lay.width(w);
    }
    let container = ctx.mount_box(parent, lay, vis);
    let cur = if is_blocked {
        Cursor::NotAllowed
    } else {
        Cursor::Text
    };
    ctx.set_cursor(container, cur);
    ctx.set_enabled(container, !is_blocked);
    attach_input_motion(ctx, container, rest_bg, rest_b, spec.invalid, is_blocked);
    if let Some(icon) = spec.leading_icon {
        let ic = ctx.icon(container, icon, spec.size.icon_size().px().0, p.text_muted);
        ctx.set_pointer_transparent(ic);
    }
    let slot = ctx.mount_box_plain(
        container,
        ls().row()
            .flex_grow(1.0)
            .height_percent(1.0)
            .min_width(px(0.0))
            .overflow_hidden(),
    );
    let mut editor = TextEditor::with_text(spec.value).with_masked(spec.masked);
    (editor.caret_color, editor.selection_color) = (p.accent, p.accent.with_opacity(0.28));
    if !spec.placeholder.is_empty() {
        editor.set_placeholder(spec.placeholder, p.text_muted);
    }
    let display = SmolStr::from(editor.display_text());
    let role = if spec.numeric {
        match spec.size {
            ControlSize::Xs => TextRole::NumericCompact,
            ControlSize::Sm | ControlSize::Md => TextRole::Numeric,
        }
    } else {
        match spec.size {
            ControlSize::Xs => TextRole::Meta,
            ControlSize::Sm | ControlSize::Md => TextRole::Body,
        }
    };
    let mut ts = ctx.theme.text_style(role, p.text_primary);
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
        spec.a11y_label,
        Some(display),
    );
    ctx.set_focusable(
        text_node,
        if is_blocked {
            FocusPolicy::None
        } else {
            FocusPolicy::TabStop
        },
    );
    ctx.set_cursor(text_node, cur);
    ctx.window.insert_editor(text_node, editor);
    let spinner_slot = ctx.mount_box_plain(
        container,
        if spec.loading {
            ls().row().align_center().flex_shrink(0.0)
        } else {
            ls().display_none()
        },
    );
    ctx.set_pointer_transparent(spinner_slot);
    if spec.loading {
        let sp = Spinner::new(spec.size.icon_size().px())
            .color(p.text_muted)
            .mount(ctx, spinner_slot);
        ctx.set_pointer_transparent(sp);
    }
    let blocked = Rc::new(Cell::new(is_blocked));
    let blk_click = Rc::clone(&blocked);
    for phase in [EventPhase::Target, EventPhase::Bubble] {
        let blk = Rc::clone(&blk_click);
        ctx.window.on_event(container, phase, move |ev, win| {
            if !blk.get()
                && (ev.target == container || ev.target == slot)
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
    if spec.focused && !is_blocked {
        let _ = ctx.window.focus_node(text_node, false);
    }
    MountedInputCore {
        container,
        text_node,
        spinner_slot,
        blocked,
    }
}

fn wire_editor_callbacks(
    ctx: &mut UiContext<'_>,
    text_node: NodeId,
    blocked: Rc<Cell<bool>>,
    mut on_change: Box<dyn FnMut(SmolStr)>,
    mut on_submit: Box<dyn FnMut(SmolStr)>,
) {
    let blk_c = Rc::clone(&blocked);
    ctx.window.on_editor_change(text_node, move |next| {
        if !blk_c.get() {
            on_change(SmolStr::from(next));
        }
    });
    ctx.window
        .on_event(text_node, EventPhase::Target, move |ev, win| {
            if !blocked.get()
                && let RoutedEvent::KeyDown {
                    key: KeyCode::Enter,
                    ..
                } = &ev.event
            {
                let val = win
                    .editor_text(text_node)
                    .map(SmolStr::from)
                    .unwrap_or_default();
                on_submit(val);
                return Propagation::Stop;
            }
            Propagation::Continue
        });
}

#[derive(Clone, Debug)]
pub struct TextInputHandle {
    root: NodeId,
    text_node: NodeId,
    spinner_slot: NodeId,
    size: ControlSize,
    disabled: bool,
    invalid: bool,
    loading: bool,
    blocked: Rc<Cell<bool>>,
}

impl TextInputHandle {
    pub const fn root(&self) -> NodeId {
        self.root
    }

    pub const fn text_node(&self) -> NodeId {
        self.text_node
    }

    pub const fn disabled(&self) -> bool {
        self.disabled
    }

    pub const fn invalid(&self) -> bool {
        self.invalid
    }

    pub const fn loading(&self) -> bool {
        self.loading
    }

    pub fn value(&self, window: &Window) -> String {
        window.editor_text(self.text_node).unwrap_or_default()
    }

    pub fn set_value(&mut self, window: &mut Window, value: &str, emit: bool) -> bool {
        window.set_editor_text_undoable(self.text_node, value, emit)
    }

    pub fn set_disabled(&mut self, window: &mut Window, disabled: bool, theme: &Theme) -> bool {
        if self.disabled == disabled || !window.is_alive(self.root) {
            return false;
        }
        self.disabled = disabled;
        self.blocked.set(self.disabled || self.loading);
        sync_input_shell(
            window,
            theme,
            self.root,
            self.text_node,
            self.spinner_slot,
            self.size,
            self.invalid,
            self.disabled,
            self.loading,
        );
        true
    }

    pub fn set_invalid(&mut self, window: &mut Window, invalid: bool, theme: &Theme) -> bool {
        if self.invalid == invalid || !window.is_alive(self.root) {
            return false;
        }
        self.invalid = invalid;
        sync_input_shell(
            window,
            theme,
            self.root,
            self.text_node,
            self.spinner_slot,
            self.size,
            self.invalid,
            self.disabled,
            self.loading,
        );
        true
    }

    pub fn set_loading(&mut self, window: &mut Window, loading: bool, theme: &Theme) -> bool {
        if self.loading == loading || !window.is_alive(self.root) {
            return false;
        }
        self.loading = loading;
        self.blocked.set(self.disabled || self.loading);
        sync_input_shell(
            window,
            theme,
            self.root,
            self.text_node,
            self.spinner_slot,
            self.size,
            self.invalid,
            self.disabled,
            self.loading,
        );
        true
    }

    pub fn focus(&self, window: &mut Window) -> bool {
        window.focus_node(self.text_node, true)
    }
}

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
        loading: bool = false,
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
        const loading: bool;
        into a11y_label: SmolStr;
    }
}

impl TextInput {
    pub fn mount(&self, ctx: &mut UiContext<'_>, parent: NodeId) -> TextInputHandle {
        let core = mount_input_core(
            ctx,
            parent,
            InputCoreSpec {
                value: self.value.as_str(),
                placeholder: self.placeholder.as_str(),
                size: self.size,
                width: self.width,
                leading_icon: self.leading_icon,
                masked: false,
                numeric: false,
                disabled: self.disabled,
                invalid: self.invalid,
                focused: self.focused,
                loading: self.loading,
                a11y_label: self.a11y_label.as_str(),
            },
        );
        TextInputHandle {
            root: core.container,
            text_node: core.text_node,
            spinner_slot: core.spinner_slot,
            size: self.size,
            disabled: self.disabled,
            invalid: self.invalid,
            loading: self.loading,
            blocked: core.blocked,
        }
    }

    fwd_fn!(mount_with(ctx: &mut UiContext<'_>, parent: NodeId, on_change: impl FnMut(SmolStr) + 'static, on_submit: impl FnMut(SmolStr) + 'static) -> TextInputHandle => mount_with_boxed(ctx, parent, Box::new(on_change), Box::new(on_submit)));

    fn mount_with_boxed(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        on_change: Box<dyn FnMut(SmolStr)>,
        on_submit: Box<dyn FnMut(SmolStr)>,
    ) -> TextInputHandle {
        let handle = self.mount(ctx, parent);
        wire_editor_callbacks(
            ctx,
            handle.text_node,
            Rc::clone(&handle.blocked),
            on_change,
            on_submit,
        );
        handle
    }
}

fn clear_button_layout(show: bool) -> LayoutStyle {
    let base = IconButton::button_layout(px(20.0));
    if show { base } else { base.display_none() }
}

#[derive(Clone, Debug)]
pub struct SearchInputHandle {
    root: NodeId,
    text_node: NodeId,
    spinner_slot: NodeId,
    clear_slot: NodeId,
    clear_btn: IconButtonHandle,
    size: ControlSize,
    disabled: bool,
    invalid: bool,
    loading: bool,
    blocked: Rc<Cell<bool>>,
}

impl SearchInputHandle {
    pub const fn root(&self) -> NodeId {
        self.root
    }

    pub const fn text_node(&self) -> NodeId {
        self.text_node
    }

    pub const fn clear_button(&self) -> NodeId {
        self.clear_btn.root()
    }

    pub const fn disabled(&self) -> bool {
        self.disabled
    }

    pub const fn invalid(&self) -> bool {
        self.invalid
    }

    pub const fn loading(&self) -> bool {
        self.loading
    }

    pub fn value(&self, window: &Window) -> String {
        window.editor_text(self.text_node).unwrap_or_default()
    }

    pub fn set_value(&mut self, window: &mut Window, value: &str, emit: bool) -> bool {
        let chg = window.set_editor_text_undoable(self.text_node, value, emit);
        let _ = window.set_layout_style(self.clear_slot, clear_button_layout(!value.is_empty()));
        chg
    }

    pub fn set_disabled(&mut self, window: &mut Window, disabled: bool, theme: &Theme) -> bool {
        if self.disabled == disabled || !window.is_alive(self.root) {
            return false;
        }
        self.disabled = disabled;
        self.blocked.set(self.disabled || self.loading);
        self.clear_btn
            .set_disabled(window, self.disabled || self.loading, theme);
        window.set_focus_policy(self.clear_btn.root(), FocusPolicy::None);
        sync_input_shell(
            window,
            theme,
            self.root,
            self.text_node,
            self.spinner_slot,
            self.size,
            self.invalid,
            self.disabled,
            self.loading,
        );
        true
    }

    pub fn set_invalid(&mut self, window: &mut Window, invalid: bool, theme: &Theme) -> bool {
        if self.invalid == invalid || !window.is_alive(self.root) {
            return false;
        }
        self.invalid = invalid;
        sync_input_shell(
            window,
            theme,
            self.root,
            self.text_node,
            self.spinner_slot,
            self.size,
            self.invalid,
            self.disabled,
            self.loading,
        );
        true
    }

    pub fn set_loading(&mut self, window: &mut Window, loading: bool, theme: &Theme) -> bool {
        if self.loading == loading || !window.is_alive(self.root) {
            return false;
        }
        self.loading = loading;
        self.blocked.set(self.disabled || self.loading);
        self.clear_btn
            .set_disabled(window, self.disabled || self.loading, theme);
        window.set_focus_policy(self.clear_btn.root(), FocusPolicy::None);
        sync_input_shell(
            window,
            theme,
            self.root,
            self.text_node,
            self.spinner_slot,
            self.size,
            self.invalid,
            self.disabled,
            self.loading,
        );
        true
    }

    pub fn focus(&self, window: &mut Window) -> bool {
        window.focus_node(self.text_node, true)
    }
}

widget_struct! {
    #[derive(Default)]
    pub struct SearchInput {
        placeholder: SmolStr = SmolStr::new_static("Search..."),
        size: ControlSize = ControlSize::Sm,
        width: Option<LogicalPx> = None,
        disabled: bool = false,
        invalid: bool = false,
        focused: bool = false,
        loading: bool = false,
        a11y_label: SmolStr = SmolStr::new_static("search"),
    }
    new(value: impl Into<SmolStr> => value: SmolStr = value.into())
    setters {
        into placeholder: SmolStr;
        const size: ControlSize;
        const_some width: LogicalPx;
        const disabled: bool;
        const invalid: bool;
        const focused: bool;
        const loading: bool;
        into a11y_label: SmolStr;
    }
}

impl SearchInput {
    pub fn mount(&self, ctx: &mut UiContext<'_>, parent: NodeId) -> SearchInputHandle {
        let core = mount_input_core(
            ctx,
            parent,
            InputCoreSpec {
                value: self.value.as_str(),
                placeholder: self.placeholder.as_str(),
                size: self.size,
                width: self.width,
                leading_icon: Some(IconName::Search),
                masked: false,
                numeric: false,
                disabled: self.disabled,
                invalid: self.invalid,
                focused: self.focused,
                loading: self.loading,
                a11y_label: self.a11y_label.as_str(),
            },
        );
        let has_val = !self.value.is_empty();
        let clear_slot = ctx.mount_box_plain(core.container, clear_button_layout(has_val));
        let tn = core.text_node;
        let clear_flag = Rc::new(Cell::new(false));
        let flag_btn = Rc::clone(&clear_flag);
        let clear_btn = IconButton::new(IconName::Close, "Clear search")
            .size(ControlSize::Xs)
            .style(IconButtonStyle::TintOnly)
            .icon_size(IconSize::Xs.px())
            .tint_colors(IconTintColors::muted(&ctx.theme))
            .disabled(self.disabled || self.loading)
            .mount_with(ctx, clear_slot, move || {
                flag_btn.set(true);
            });
        let btn_node = clear_btn.root();
        ctx.set_focusable(btn_node, FocusPolicy::None);
        let cs_click = clear_slot;
        ctx.window
            .on_event(btn_node, EventPhase::Target, move |_, win| {
                if clear_flag.replace(false) {
                    win.clear_editor(tn, true);
                    let _ = win.set_layout_style(cs_click, clear_button_layout(false));
                }
                Propagation::Continue
            });
        let show_clear = Rc::new(Cell::new(has_val));
        let show_ref = Rc::clone(&show_clear);
        let cs_ed = clear_slot;
        ctx.window.on_editor_change(core.text_node, move |next| {
            show_ref.set(!next.is_empty());
        });
        ctx.window
            .on_event(core.text_node, EventPhase::Target, move |_, win| {
                let vis = win.editor_text(tn).is_some_and(|t| !t.is_empty());
                let _ = win.set_layout_style(cs_ed, clear_button_layout(vis));
                Propagation::Continue
            });
        SearchInputHandle {
            root: core.container,
            text_node: core.text_node,
            spinner_slot: core.spinner_slot,
            clear_slot,
            clear_btn,
            size: self.size,
            disabled: self.disabled,
            invalid: self.invalid,
            loading: self.loading,
            blocked: core.blocked,
        }
    }

    fwd_fn!(mount_with(ctx: &mut UiContext<'_>, parent: NodeId, on_change: impl FnMut(SmolStr) + 'static, on_submit: impl FnMut(SmolStr) + 'static) -> SearchInputHandle => mount_with_boxed(ctx, parent, Box::new(on_change), Box::new(on_submit)));

    fn mount_with_boxed(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        mut on_change: Box<dyn FnMut(SmolStr)>,
        on_submit: Box<dyn FnMut(SmolStr)>,
    ) -> SearchInputHandle {
        let handle = self.mount(ctx, parent);
        let cs = handle.clear_slot;
        let tn = handle.text_node;
        let blk_c = Rc::clone(&handle.blocked);
        ctx.window.on_editor_change(tn, move |next| {
            if !blk_c.get() {
                on_change(SmolStr::from(next));
            }
        });
        let blk_s = Rc::clone(&handle.blocked);
        let mut on_sub = on_submit;
        ctx.window.on_event(tn, EventPhase::Target, move |ev, win| {
            let vis = win.editor_text(tn).is_some_and(|t| !t.is_empty());
            let _ = win.set_layout_style(cs, clear_button_layout(vis));
            if !blk_s.get()
                && let RoutedEvent::KeyDown {
                    key: KeyCode::Enter,
                    ..
                } = &ev.event
            {
                let val = win.editor_text(tn).map(SmolStr::from).unwrap_or_default();
                on_sub(val);
                return Propagation::Stop;
            }
            Propagation::Continue
        });
        handle
    }
}

#[derive(Clone, Debug)]
pub struct SecretInputHandle {
    root: NodeId,
    text_node: NodeId,
    spinner_slot: NodeId,
    toggle_btn: IconButtonHandle,
    masked: Rc<Cell<bool>>,
    size: ControlSize,
    disabled: bool,
    invalid: bool,
    loading: bool,
    blocked: Rc<Cell<bool>>,
}

impl SecretInputHandle {
    pub const fn root(&self) -> NodeId {
        self.root
    }

    pub const fn text_node(&self) -> NodeId {
        self.text_node
    }

    pub const fn toggle_button(&self) -> NodeId {
        self.toggle_btn.root()
    }

    pub fn is_masked(&self) -> bool {
        self.masked.get()
    }

    pub const fn disabled(&self) -> bool {
        self.disabled
    }

    pub const fn invalid(&self) -> bool {
        self.invalid
    }

    pub const fn loading(&self) -> bool {
        self.loading
    }

    pub fn value(&self, window: &Window) -> String {
        window.editor_text(self.text_node).unwrap_or_default()
    }

    pub fn set_value(&mut self, window: &mut Window, value: &str, emit: bool) -> bool {
        window.set_editor_text_undoable(self.text_node, value, emit)
    }

    pub fn set_masked(&mut self, window: &mut Window, masked: bool, theme: &Theme) -> bool {
        if self.masked.get() == masked || !window.is_alive(self.root) {
            return false;
        }
        self.masked.set(masked);
        if let Some(ed) = window.editors_mut().get_mut(&self.text_node) {
            ed.set_masked(masked);
        }
        window.sync_editor_visuals(self.text_node);
        let icon = if masked {
            IconName::EyeOff
        } else {
            IconName::Eye
        };
        self.toggle_btn.set_icon(window, icon, theme);
        true
    }

    pub fn set_disabled(&mut self, window: &mut Window, disabled: bool, theme: &Theme) -> bool {
        if self.disabled == disabled || !window.is_alive(self.root) {
            return false;
        }
        self.disabled = disabled;
        self.blocked.set(self.disabled || self.loading);
        self.toggle_btn
            .set_disabled(window, self.disabled || self.loading, theme);
        window.set_focus_policy(self.toggle_btn.root(), FocusPolicy::None);
        sync_input_shell(
            window,
            theme,
            self.root,
            self.text_node,
            self.spinner_slot,
            self.size,
            self.invalid,
            self.disabled,
            self.loading,
        );
        true
    }

    pub fn set_invalid(&mut self, window: &mut Window, invalid: bool, theme: &Theme) -> bool {
        if self.invalid == invalid || !window.is_alive(self.root) {
            return false;
        }
        self.invalid = invalid;
        sync_input_shell(
            window,
            theme,
            self.root,
            self.text_node,
            self.spinner_slot,
            self.size,
            self.invalid,
            self.disabled,
            self.loading,
        );
        true
    }

    pub fn set_loading(&mut self, window: &mut Window, loading: bool, theme: &Theme) -> bool {
        if self.loading == loading || !window.is_alive(self.root) {
            return false;
        }
        self.loading = loading;
        self.blocked.set(self.disabled || self.loading);
        self.toggle_btn
            .set_disabled(window, self.disabled || self.loading, theme);
        window.set_focus_policy(self.toggle_btn.root(), FocusPolicy::None);
        sync_input_shell(
            window,
            theme,
            self.root,
            self.text_node,
            self.spinner_slot,
            self.size,
            self.invalid,
            self.disabled,
            self.loading,
        );
        true
    }

    pub fn focus(&self, window: &mut Window) -> bool {
        window.focus_node(self.text_node, true)
    }
}

widget_struct! {
    #[derive(Default)]
    pub struct SecretInput {
        placeholder: SmolStr = SmolStr::new_static(""),
        size: ControlSize = ControlSize::Sm,
        width: Option<LogicalPx> = None,
        masked: bool = true,
        disabled: bool = false,
        invalid: bool = false,
        focused: bool = false,
        loading: bool = false,
        a11y_label: SmolStr = SmolStr::new_static("secret input"),
    }
    new(value: impl Into<SmolStr> => value: SmolStr = value.into())
    setters {
        into placeholder: SmolStr;
        const size: ControlSize;
        const_some width: LogicalPx;
        const masked: bool;
        const disabled: bool;
        const invalid: bool;
        const focused: bool;
        const loading: bool;
        into a11y_label: SmolStr;
    }
}

impl SecretInput {
    pub fn mount(&self, ctx: &mut UiContext<'_>, parent: NodeId) -> SecretInputHandle {
        let core = mount_input_core(
            ctx,
            parent,
            InputCoreSpec {
                value: self.value.as_str(),
                placeholder: self.placeholder.as_str(),
                size: self.size,
                width: self.width,
                leading_icon: Some(IconName::Lock),
                masked: self.masked,
                numeric: false,
                disabled: self.disabled,
                invalid: self.invalid,
                focused: self.focused,
                loading: self.loading,
                a11y_label: self.a11y_label.as_str(),
            },
        );
        let masked_cell = Rc::new(Cell::new(self.masked));
        let toggle_flag = Rc::new(Cell::new(false));
        let flag_btn = Rc::clone(&toggle_flag);
        let init_icon = if self.masked {
            IconName::EyeOff
        } else {
            IconName::Eye
        };
        let mut toggle_btn = IconButton::new(init_icon, "Toggle secret visibility")
            .size(ControlSize::Xs)
            .style(IconButtonStyle::TintOnly)
            .icon_size(IconSize::Xs.px())
            .tint_colors(IconTintColors::muted(&ctx.theme))
            .disabled(self.disabled || self.loading)
            .mount_with(ctx, core.container, move || {
                flag_btn.set(true);
            });
        let tn = core.text_node;
        let mc = Rc::clone(&masked_cell);
        let th = std::sync::Arc::clone(&ctx.theme);
        let btn_node = toggle_btn.root();
        ctx.set_focusable(btn_node, FocusPolicy::None);
        let mut btn_clone = toggle_btn.clone();
        ctx.window
            .on_event(btn_node, EventPhase::Target, move |_, win| {
                if toggle_flag.replace(false) {
                    let next = !mc.get();
                    mc.set(next);
                    if let Some(ed) = win.editors_mut().get_mut(&tn) {
                        ed.set_masked(next);
                    }
                    win.sync_editor_visuals(tn);
                    let ic = if next {
                        IconName::EyeOff
                    } else {
                        IconName::Eye
                    };
                    btn_clone.set_icon(win, ic, &th);
                    let _ = win.focus_node(tn, false);
                }
                Propagation::Continue
            });
        let _ = &mut toggle_btn;
        SecretInputHandle {
            root: core.container,
            text_node: core.text_node,
            spinner_slot: core.spinner_slot,
            toggle_btn,
            masked: masked_cell,
            size: self.size,
            disabled: self.disabled,
            invalid: self.invalid,
            loading: self.loading,
            blocked: core.blocked,
        }
    }

    fwd_fn!(mount_with(ctx: &mut UiContext<'_>, parent: NodeId, on_change: impl FnMut(SmolStr) + 'static, on_submit: impl FnMut(SmolStr) + 'static) -> SecretInputHandle => mount_with_boxed(ctx, parent, Box::new(on_change), Box::new(on_submit)));

    fn mount_with_boxed(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        on_change: Box<dyn FnMut(SmolStr)>,
        on_submit: Box<dyn FnMut(SmolStr)>,
    ) -> SecretInputHandle {
        let handle = self.mount(ctx, parent);
        wire_editor_callbacks(
            ctx,
            handle.text_node,
            Rc::clone(&handle.blocked),
            on_change,
            on_submit,
        );
        handle
    }
}

#[derive(Clone, Copy, Debug)]
struct NumberBounds {
    min: Option<f64>,
    max: Option<f64>,
    step: f64,
    precision: usize,
}

impl NumberBounds {
    fn clamp(self, val: f64) -> f64 {
        let mut v = if val.is_finite() { val } else { 0.0 };
        if let Some(lo) = self.min {
            v = v.max(lo);
        }
        if let Some(hi) = self.max {
            v = v.min(hi);
        }
        v
    }

    fn format(self, val: f64) -> String {
        let v = self.clamp(val);
        format!("{:.*}", self.precision, v)
    }

    fn is_valid(self, v: f64) -> bool {
        v.is_finite() && self.min.is_none_or(|lo| v >= lo) && self.max.is_none_or(|hi| v <= hi)
    }

    fn parse_valid(self, text: &str) -> Option<f64> {
        text.trim()
            .parse::<f64>()
            .ok()
            .filter(|&v| self.is_valid(v))
    }
}

fn step_number_editor(
    window: &mut Window,
    text_node: NodeId,
    bounds: NumberBounds,
    dir: f64,
) -> Option<f64> {
    let cur = window
        .editor_text(text_node)
        .and_then(|s| s.trim().parse::<f64>().ok())
        .filter(|v| v.is_finite())
        .unwrap_or_else(|| bounds.min.unwrap_or(0.0));
    let next = bounds.clamp(cur + bounds.step * dir);
    let formatted = bounds.format(next);
    window.set_editor_text_undoable(text_node, &formatted, true);
    Some(next)
}

#[derive(Clone, Debug)]
pub struct NumberInputHandle {
    root: NodeId,
    text_node: NodeId,
    spinner_slot: NodeId,
    dec_btn: Option<IconButtonHandle>,
    inc_btn: Option<IconButtonHandle>,
    bounds: NumberBounds,
    size: ControlSize,
    disabled: bool,
    invalid: bool,
    loading: bool,
    blocked: Rc<Cell<bool>>,
}

impl NumberInputHandle {
    pub const fn root(&self) -> NodeId {
        self.root
    }

    pub const fn text_node(&self) -> NodeId {
        self.text_node
    }

    pub const fn disabled(&self) -> bool {
        self.disabled
    }

    pub const fn invalid(&self) -> bool {
        self.invalid
    }

    pub const fn loading(&self) -> bool {
        self.loading
    }

    pub fn value(&self, window: &Window) -> String {
        window.editor_text(self.text_node).unwrap_or_default()
    }

    pub fn numeric_value(&self, window: &Window) -> Option<f64> {
        window
            .editor_text(self.text_node)
            .and_then(|raw| self.bounds.parse_valid(&raw))
    }

    pub fn set_value(&mut self, window: &mut Window, value: &str, emit: bool) -> bool {
        window.set_editor_text_undoable(self.text_node, value, emit)
    }

    pub fn set_numeric_value(&mut self, window: &mut Window, value: f64, emit: bool) -> bool {
        let text = self.bounds.format(value);
        window.set_editor_text_undoable(self.text_node, &text, emit)
    }

    pub fn set_disabled(&mut self, window: &mut Window, disabled: bool, theme: &Theme) -> bool {
        if self.disabled == disabled || !window.is_alive(self.root) {
            return false;
        }
        self.disabled = disabled;
        let is_blocked = self.disabled || self.loading;
        self.blocked.set(is_blocked);
        if let Some(btn) = &mut self.dec_btn {
            btn.set_disabled(window, is_blocked, theme);
            window.set_focus_policy(btn.root(), FocusPolicy::None);
        }
        if let Some(btn) = &mut self.inc_btn {
            btn.set_disabled(window, is_blocked, theme);
            window.set_focus_policy(btn.root(), FocusPolicy::None);
        }
        sync_input_shell(
            window,
            theme,
            self.root,
            self.text_node,
            self.spinner_slot,
            self.size,
            self.invalid,
            self.disabled,
            self.loading,
        );
        true
    }

    pub fn set_invalid(&mut self, window: &mut Window, invalid: bool, theme: &Theme) -> bool {
        if self.invalid == invalid || !window.is_alive(self.root) {
            return false;
        }
        self.invalid = invalid;
        sync_input_shell(
            window,
            theme,
            self.root,
            self.text_node,
            self.spinner_slot,
            self.size,
            self.invalid,
            self.disabled,
            self.loading,
        );
        true
    }

    pub fn set_loading(&mut self, window: &mut Window, loading: bool, theme: &Theme) -> bool {
        if self.loading == loading || !window.is_alive(self.root) {
            return false;
        }
        self.loading = loading;
        let is_blocked = self.disabled || self.loading;
        self.blocked.set(is_blocked);
        if let Some(btn) = &mut self.dec_btn {
            btn.set_disabled(window, is_blocked, theme);
            window.set_focus_policy(btn.root(), FocusPolicy::None);
        }
        if let Some(btn) = &mut self.inc_btn {
            btn.set_disabled(window, is_blocked, theme);
            window.set_focus_policy(btn.root(), FocusPolicy::None);
        }
        sync_input_shell(
            window,
            theme,
            self.root,
            self.text_node,
            self.spinner_slot,
            self.size,
            self.invalid,
            self.disabled,
            self.loading,
        );
        true
    }

    pub fn focus(&self, window: &mut Window) -> bool {
        window.focus_node(self.text_node, true)
    }
}

widget_struct! {
    pub struct NumberInput {
        min: Option<f64> = None,
        max: Option<f64> = None,
        step: f64 = 1.0,
        precision: usize = 2,
        unit: Option<SmolStr> = None,
        show_stepper: bool = true,
        placeholder: SmolStr = SmolStr::new_static("0.00"),
        size: ControlSize = ControlSize::Sm,
        width: Option<LogicalPx> = None,
        disabled: bool = false,
        invalid: bool = false,
        focused: bool = false,
        loading: bool = false,
        a11y_label: SmolStr = SmolStr::new_static("number input"),
    }
    const new(value: f64 => value: f64 = value)
    setters {
        const_some min: f64;
        const_some max: f64;
        const step: f64;
        const precision: usize;
        into_some unit: SmolStr;
        const show_stepper: bool;
        into placeholder: SmolStr;
        const size: ControlSize;
        const_some width: LogicalPx;
        const disabled: bool;
        const invalid: bool;
        const focused: bool;
        const loading: bool;
        into a11y_label: SmolStr;
    }
}

impl NumberInput {
    pub fn mount(&self, ctx: &mut UiContext<'_>, parent: NodeId) -> NumberInputHandle {
        let bounds = NumberBounds {
            min: self.min,
            max: self.max,
            step: if self.step.is_finite() && self.step > 0.0 {
                self.step
            } else {
                1.0
            },
            precision: self.precision.min(8),
        };
        let init_str = bounds.format(self.value);
        let core = mount_input_core(
            ctx,
            parent,
            InputCoreSpec {
                value: init_str.as_str(),
                placeholder: self.placeholder.as_str(),
                size: self.size,
                width: self.width,
                leading_icon: None,
                masked: false,
                numeric: true,
                disabled: self.disabled,
                invalid: self.invalid,
                focused: self.focused,
                loading: self.loading,
                a11y_label: self.a11y_label.as_str(),
            },
        );
        if let (Some(lo), Some(hi)) = (self.min, self.max) {
            ctx.set_a11y_numeric(core.text_node, Some((bounds.clamp(self.value), lo, hi)));
        }
        let p = ctx.theme.palette;
        if let Some(u) = &self.unit {
            let u_node = ctx.text(core.container, u.clone(), TextRole::Meta, p.text_muted);
            ctx.set_pointer_transparent(u_node);
        }
        let (dec_btn, inc_btn) = if self.show_stepper {
            let step_wrap = ctx.mount_box_plain(core.container, row_c(px(2.0).0).flex_shrink(0.0));
            let dec_flag = Rc::new(Cell::new(false));
            let dec_f = Rc::clone(&dec_flag);
            let dec = IconButton::new(IconName::Minus, "Decrement")
                .size(ControlSize::Xs)
                .style(IconButtonStyle::TintOnly)
                .icon_size(IconSize::Xs.px())
                .tint_colors(IconTintColors::muted(&ctx.theme))
                .disabled(self.disabled || self.loading)
                .mount_with(ctx, step_wrap, move || dec_f.set(true));
            let inc_flag = Rc::new(Cell::new(false));
            let inc_f = Rc::clone(&inc_flag);
            let inc = IconButton::new(IconName::Plus, "Increment")
                .size(ControlSize::Xs)
                .style(IconButtonStyle::TintOnly)
                .icon_size(IconSize::Xs.px())
                .tint_colors(IconTintColors::muted(&ctx.theme))
                .disabled(self.disabled || self.loading)
                .mount_with(ctx, step_wrap, move || inc_f.set(true));
            ctx.set_focusable(dec.root(), FocusPolicy::None);
            ctx.set_focusable(inc.root(), FocusPolicy::None);
            let tn = core.text_node;
            let blk_dec = Rc::clone(&core.blocked);
            ctx.window
                .on_event(dec.root(), EventPhase::Target, move |_, win| {
                    if dec_flag.replace(false) && !blk_dec.get() {
                        step_number_editor(win, tn, bounds, -1.0);
                    }
                    Propagation::Continue
                });
            let blk_inc = Rc::clone(&core.blocked);
            ctx.window
                .on_event(inc.root(), EventPhase::Target, move |_, win| {
                    if inc_flag.replace(false) && !blk_inc.get() {
                        step_number_editor(win, tn, bounds, 1.0);
                    }
                    Propagation::Continue
                });
            (Some(dec), Some(inc))
        } else {
            (None, None)
        };
        let tn = core.text_node;
        let blk_key = Rc::clone(&core.blocked);
        ctx.window.on_event(tn, EventPhase::Target, move |ev, win| {
            if !blk_key.get()
                && let RoutedEvent::KeyDown { key, .. } = ev.event
            {
                match key {
                    KeyCode::ArrowUp => {
                        step_number_editor(win, tn, bounds, 1.0);
                        return Propagation::Stop;
                    }
                    KeyCode::ArrowDown => {
                        step_number_editor(win, tn, bounds, -1.0);
                        return Propagation::Stop;
                    }
                    _ => {}
                }
            }
            Propagation::Continue
        });
        NumberInputHandle {
            root: core.container,
            text_node: core.text_node,
            spinner_slot: core.spinner_slot,
            dec_btn,
            inc_btn,
            bounds,
            size: self.size,
            disabled: self.disabled,
            invalid: self.invalid,
            loading: self.loading,
            blocked: core.blocked,
        }
    }

    pub fn mount_with(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        mut on_change: impl FnMut(Option<f64>) + 'static,
        mut on_submit: impl FnMut(Option<f64>) + 'static,
    ) -> NumberInputHandle {
        let handle = self.mount(ctx, parent);
        let bounds = handle.bounds;
        let tn = handle.text_node;
        let blk_c = Rc::clone(&handle.blocked);
        ctx.window.on_editor_change(tn, move |next| {
            if !blk_c.get() {
                on_change(bounds.parse_valid(next));
            }
        });
        let blk_s = Rc::clone(&handle.blocked);
        ctx.window.on_event(tn, EventPhase::Target, move |ev, win| {
            if !blk_s.get()
                && let RoutedEvent::KeyDown {
                    key: KeyCode::Enter,
                    ..
                } = &ev.event
            {
                let val = win.editor_text(tn).and_then(|s| bounds.parse_valid(&s));
                on_submit(val);
                return Propagation::Stop;
            }
            Propagation::Continue
        });
        handle
    }
}
