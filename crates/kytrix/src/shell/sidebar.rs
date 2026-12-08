use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use i18n::{language::codes::LanguageCode, t_smol, translate::Translate};
use smol_str::{SmolStr, format_smolstr};
use ui_core::{
    a11y::{A11yAction, A11yOverride, A11yPatch, A11yRole},
    app::{App, TimerId},
    error::EngineError,
    event::Action,
    focus::behavior::FocusBehavior,
    interaction::{AnimationSpec, AnimationTarget, Easing, ScrollConfig, ScrollHandle},
    math::{LogicalPoint, LogicalPx, LogicalRect, LogicalSize, px},
    node::{
        builder::NodeBuilder,
        id::NodeId,
        signal::{Signal, SignalScope},
    },
    paint::{
        color::Color,
        primitive::Border,
        style::{Cursor, FocusRing, Style, StylePatch},
        style_builder::{PaintBuilder, StyleBuilder},
    },
    text::{TextOverflow, TextStylePatch, TextWrap},
    window::WindowId,
};
use ui_kit::{
    kit::{
        button::Button,
        context_menu::{ContextMenu, ContextMenuOptions},
        icon::IconKind,
        menu::{MenuAction, MenuEntry},
        size::{UnifiedSizable, UnifiedSize},
        tooltip::{Tooltip, TooltipContent, TooltipOptions},
    },
    theme::{handle::ThemeHandle, role::Role},
};

use super::{
    intent::Intent,
    metrics,
    ui::{self, Intents},
    workspaces::Workspaces,
};
use crate::composition::Composition;

pub(crate) const SIDEBAR: &str = "SIDEBAR";
pub(crate) const SIDEBAR_SCRIM: &str = "SIDEBAR_SCRIM";
pub(crate) const SIDEBAR_CONTENT: &str = "SIDEBAR_CONTENT";
pub(crate) const SIDEBAR_FUNCTIONS: &str = "SIDEBAR_FUNCTIONS";
pub(crate) const SIDEBAR_DIVIDER: &str = "SIDEBAR_DIVIDER";
pub(crate) const SIDEBAR_HEADER: &str = "SIDEBAR_HEADER";
pub(crate) const SIDEBAR_TITLE: &str = "SIDEBAR_TITLE";
pub(crate) const SIDEBAR_ADD: &str = "SIDEBAR_ADD";
pub(crate) const SIDEBAR_LIST: &str = "SIDEBAR_LIST";
pub(crate) const SIDEBAR_ROWS: &str = "SIDEBAR_ROWS";
pub(crate) const WORKSPACE_ROW: &str = "WORKSPACE_ROW";

#[cfg(any(test, feature = "acceptance"))]
pub(crate) const SIDEBAR_MENU_PANEL: &str = "kytrix.sidebar:menu:panel:panel";

const MENU_KEY: &str = "kytrix.sidebar";
const SCRIM_ACTION_KEY: &str = "kytrix.sidebar.scrim";
const ROW_KEY: &str = "kytrix.sidebar.workspace";
const RENAME_ENTRY: &str = "rename";
const DELETE_ENTRY: &str = "delete";

pub(crate) struct Sidebar {
    window: WindowId,
    node: NodeId,
    scrim: NodeId,
    scrim_action: Action,
    body: NodeId,
    insets: Option<BodyInsets>,
    rect: Option<LogicalRect>,
    window_size: Option<LogicalSize>,
    theme: ThemeHandle,
    translate: Translate,
    intents: Intents,
    scope: SignalScope,
    shown: Signal<bool>,
    interactive: Signal<bool>,
    open: bool,
    hide_timer: Option<TimerId>,
    content: Option<Content>,
    menu: ContextMenu,
    target: Rc<RefCell<Option<SmolStr>>>,
    can_delete: Rc<Cell<bool>>,
    language_signal: Signal<LanguageCode>,
    language: LanguageCode,
    names: Vec<SmolStr>,
    active: usize,
    revealed: Option<usize>,
    released: bool,
}

struct Content {
    node: NodeId,
    add: Button,
    add_tooltip: Tooltip,
    scroll: ScrollHandle,
    rows_host: NodeId,
    rows: Vec<Row>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct BodyInsets {
    left: LogicalPx,
    top: LogicalPx,
    right: LogicalPx,
    bottom: LogicalPx,
}

impl BodyInsets {
    fn of(rect: LogicalRect, window: LogicalSize) -> Self {
        Self {
            left: rect.origin.x,
            top: rect.origin.y,
            right: window.width - (rect.origin.x + rect.size.width),
            bottom: window.height - (rect.origin.y + rect.size.height),
        }
    }

    fn apply(self, window: LogicalSize) -> LogicalRect {
        LogicalRect::new(
            self.left,
            self.top,
            (window.width - self.left - self.right).max(LogicalPx::ZERO),
            (window.height - self.top - self.bottom).max(LogicalPx::ZERO),
        )
    }
}

struct Row {
    node: NodeId,
    selected: Signal<bool>,
}

struct SidebarChrome<'a> {
    theme: &'a ThemeHandle,
    translate: &'a Translate,
    intents: &'a Intents,
    menu: &'a ContextMenu,
    target: &'a Rc<RefCell<Option<SmolStr>>>,
    can_delete: &'a Rc<Cell<bool>>,
}

impl Sidebar {
    pub(crate) fn build(
        app: &mut App,
        window: WindowId,
        root: NodeId,
        body: NodeId,
        composition: &Composition,
        intents: Intents,
        workspaces: &Workspaces,
    ) -> Result<Self, EngineError> {
        let scope = app.signal_scope();
        let shown = app.signal_scoped(scope, false);
        let interactive = app.signal_scoped(scope, false);

        let target: Rc<RefCell<Option<SmolStr>>> = Rc::new(RefCell::new(None));
        let click_target = Rc::clone(&target);
        let click_intents = Rc::clone(&intents);
        let menu = ContextMenu::new(
            app,
            composition.theme.clone(),
            MENU_KEY,
            Vec::new(),
            ContextMenuOptions::default(),
        )
        .on_item_click(move |_app, id, _check| {
            let Some(name) = click_target.borrow().clone() else {
                return;
            };
            let intent = match id.as_str() {
                RENAME_ENTRY => Intent::RenameWorkspace(name),
                DELETE_ENTRY => Intent::DeleteWorkspace(name),
                _ => return,
            };
            click_intents.borrow_mut().push(intent);
        });

        let scrim_action = Action::Custom(SmolStr::new_static(SCRIM_ACTION_KEY));
        let scrim_gate = interactive;
        let scrim = NodeBuilder::boxed()
            .id(SmolStr::new_static(SIDEBAR_SCRIM))
            .style(scrim_style(LogicalRect::default()))
            .bind_style(move |cx| {
                let covered = *cx.read(&scrim_gate);
                StylePatch {
                    visible: Some(covered),
                    pointer_events: Some(covered),
                    ..StylePatch::default()
                }
            })
            .on_click(scrim_action.clone())
            .build(ui::tree(app, window)?, root)?;
        let scrim_intents = Rc::clone(&intents);
        app.set_action_handler(window, scrim, scrim_action.clone(), move |ctx| {
            ui::report(ctx, &scrim_intents, Intent::ToggleSidebar);
        })?;

        let theme = composition.theme.clone();
        let initial = ui::color(&theme, app, Role::SurfaceRaised);
        let paint_theme = theme.clone();
        let paint_shown = shown;
        let paint_interactive = interactive;
        let node = NodeBuilder::boxed()
            .id(SmolStr::new_static(SIDEBAR))
            .style(sidebar_style(LogicalRect::default()))
            .paint(
                PaintBuilder::new()
                    .background(initial)
                    .rounded(metrics::PANEL_RADIUS)
                    .build(),
            )
            .bind_style(move |cx| StylePatch {
                background: Some(paint_theme.role(cx, Role::SurfaceRaised)),
                border: Some(Border {
                    width: metrics::PANEL_BORDER,
                    color: paint_theme.role(cx, Role::LineDivider),
                }),
                visible: Some(*cx.read(&paint_shown)),
                pointer_events: Some(*cx.read(&paint_interactive)),
                ..StylePatch::default()
            })
            .build(ui::tree(app, window)?, root)?;

        let mut sidebar = Self {
            window,
            node,
            scrim,
            scrim_action,
            body,
            insets: None,
            rect: None,
            window_size: None,
            theme,
            translate: composition.translate.clone(),
            intents,
            scope,
            shown,
            interactive,
            open: false,
            hide_timer: None,
            content: None,
            menu,
            target,
            can_delete: Rc::new(Cell::new(workspaces.can_delete())),
            language_signal: composition.services().language,
            language: composition.translate.language(),
            names: workspaces.names().cloned().collect(),
            active: workspaces.active_index(),
            revealed: None,
            released: false,
        };
        sidebar.snap_closed(app)?;
        sidebar.content = Some(sidebar.build_content(app)?);

        Ok(sidebar)
    }

    pub(crate) const fn is_open(&self) -> bool {
        self.open
    }

    #[cfg(test)]
    pub(crate) fn scroll_offset(&self, app: &App) -> LogicalPoint {
        self.content
            .as_ref()
            .and_then(|content| app.scroll_state(&content.scroll))
            .map_or(LogicalPoint::ZERO, |state| state.offset)
    }

    pub(crate) fn toggle(&mut self, app: &mut App) -> Result<(), EngineError> {
        if self.open {
            self.close(app);
            Ok(())
        } else {
            self.show(app)
        }
    }

    pub(crate) fn close(&mut self, app: &mut App) {
        if !self.open || self.released {
            return;
        }
        self.open = false;
        self.menu.close(app);
        app.write(&self.interactive, false);
        let spec = AnimationSpec::tween(self.theme.tokens().animation_tick, Easing::EaseOutCubic);
        let _ = app.animate(
            self.window,
            self.node,
            AnimationTarget::Translate(hidden_offset()),
            spec,
        );
        let _ = app.animate(self.window, self.node, AnimationTarget::Opacity(0.0), spec);
        if let Some(timer) = self.hide_timer.take() {
            app.cancel_timer(&timer);
        }
        if app.reduce_motion() {
            app.write(&self.shown, false);
            return;
        }
        let shown = self.shown;
        if let Ok(timer) = app.after(self.window, spec.duration(), move |app| {
            app.write(&shown, false);
        }) {
            self.hide_timer = Some(timer);
        }
    }

    fn show(&mut self, app: &mut App) -> Result<(), EngineError> {
        if self.released {
            return Ok(());
        }
        self.open = true;
        if let Some(timer) = self.hide_timer.take() {
            app.cancel_timer(&timer);
        }
        app.write(&self.shown, true);
        app.write(&self.interactive, true);
        let spec = AnimationSpec::tween(self.theme.tokens().animation_tick, Easing::EaseOutCubic);
        app.animate(
            self.window,
            self.node,
            AnimationTarget::Translate(LogicalPoint::ZERO),
            spec,
        )?;
        app.animate(self.window, self.node, AnimationTarget::Opacity(1.0), spec)?;
        self.revealed = None;

        Ok(())
    }

    fn snap_closed(&mut self, app: &mut App) -> Result<(), EngineError> {
        let instant = AnimationSpec::tween(std::time::Duration::ZERO, Easing::Linear);
        app.animate(
            self.window,
            self.node,
            AnimationTarget::Translate(hidden_offset()),
            instant,
        )?;
        app.animate(
            self.window,
            self.node,
            AnimationTarget::Opacity(0.0),
            instant,
        )?;

        Ok(())
    }

    pub(crate) fn sync(
        &mut self,
        app: &mut App,
        workspaces: &Workspaces,
    ) -> Result<(), EngineError> {
        if self.released || app.window(self.window).is_none() {
            return Ok(());
        }
        self.sync_geometry(app)?;
        let language = app.read_with(&self.language_signal, |language| *language);
        let names: Vec<SmolStr> = workspaces.names().cloned().collect();
        let active = workspaces.active_index();
        let can_delete = workspaces.can_delete();
        if language != self.language || names != self.names || can_delete != self.can_delete.get() {
            self.language = language;
            self.names = names;
            self.active = active;
            self.can_delete.set(can_delete);
            self.remount(app)?;
        } else if active != self.active {
            self.active = active;
            if let Some(content) = &self.content {
                for (index, row) in content.rows.iter().enumerate() {
                    app.write(&row.selected, index == self.active);
                }
            }
        }
        if let Some(content) = &self.content {
            if let Err(error) = content.add.sync(app) {
                log::error!("the sidebar add button could not be synchronized: {error}");
            }
            let _ = content.add_tooltip.sync(app);
        }
        if let Err(error) = self.menu.sync(app) {
            log::error!("the workspace menu could not be synchronized: {error}");
        }
        self.sync_scroll(app);
        self.reveal(app)?;

        Ok(())
    }

    fn sync_geometry(&mut self, app: &mut App) -> Result<(), EngineError> {
        let Some(window) = app.window(self.window) else {
            return Ok(());
        };
        let size = window.size();
        let body = window
            .tree()
            .get(self.body)
            .ok()
            .map(|body| body.layout().bounds)
            .filter(|rect| rect.size.width > LogicalPx::ZERO && rect.size.height > LogicalPx::ZERO);
        let stable = self.window_size == Some(size);
        self.window_size = Some(size);
        let rect = match (body, self.insets, stable) {
            (Some(rect), _, true) => {
                self.insets = Some(BodyInsets::of(rect, size));
                rect
            }
            (_, Some(insets), _) => insets.apply(size),
            _ => return Ok(()),
        };
        if self.rect == Some(rect) {
            return Ok(());
        }
        self.rect = Some(rect);
        let tree = ui::tree(app, self.window)?;
        tree.set_style(self.node, sidebar_style(rect))?;
        tree.set_style(self.scrim, scrim_style(rect))?;

        Ok(())
    }

    fn sync_scroll(&mut self, app: &mut App) {
        let Some(content) = &self.content else {
            return;
        };
        let Ok(tree) = ui::tree(app, self.window) else {
            return;
        };
        let Ok(rows) = tree.get(content.rows_host) else {
            return;
        };
        let size = rows.layout().bounds.size;
        if size.width <= LogicalPx::ZERO || size.height <= LogicalPx::ZERO {
            return;
        }
        let _ = app.set_scroll_content(&content.scroll, LogicalSize::new(size.width, size.height));
    }

    fn reveal(&mut self, app: &mut App) -> Result<(), EngineError> {
        if self.revealed == Some(self.active) {
            return Ok(());
        }
        let Some(content) = &self.content else {
            return Ok(());
        };
        let Some(row) = content.rows.get(self.active) else {
            self.revealed = Some(self.active);
            return Ok(());
        };
        let (row_bounds, host_bounds, state) = {
            let tree = ui::tree(app, self.window)?;
            let row_bounds = tree.get(row.node).map(|node| node.layout().bounds);
            let host_bounds = tree.get(content.rows_host).map(|node| node.layout().bounds);
            (row_bounds, host_bounds, app.scroll_state(&content.scroll))
        };
        let (Ok(row_bounds), Ok(host_bounds), Some(state)) = (row_bounds, host_bounds, state)
        else {
            return Ok(());
        };
        let top = row_bounds.origin.y - host_bounds.origin.y;
        let bottom = top + row_bounds.size.height;
        let viewport = state.viewport.height;
        let offset = state.offset.y;
        let target = if top < offset {
            top
        } else if bottom > offset + viewport {
            bottom - viewport
        } else {
            offset
        };
        if target != offset {
            let _ = app.scroll_to(
                &content.scroll,
                LogicalPoint::new(LogicalPx::ZERO, target.max(LogicalPx::ZERO)),
            );
        }
        self.revealed = Some(self.active);

        Ok(())
    }

    fn build_content(&self, app: &mut App) -> Result<Content, EngineError> {
        let theme = self.theme.clone();
        let translate = self.translate.clone();
        let intents = Rc::clone(&self.intents);
        let chrome = SidebarChrome {
            theme: &theme,
            translate: &translate,
            intents: &intents,
            menu: &self.menu,
            target: &self.target,
            can_delete: &self.can_delete,
        };
        let node = ui::named(
            app,
            self.window,
            self.node,
            SIDEBAR_CONTENT,
            StyleBuilder::new()
                .flex_1()
                .min_height_0()
                .width_full()
                .flex_col()
                .gap(metrics::SIDEBAR_GAP)
                .build(),
        )?;
        ui::named(
            app,
            self.window,
            node,
            SIDEBAR_FUNCTIONS,
            StyleBuilder::new()
                .flex_none()
                .width_full()
                .height(metrics::SIDEBAR_FUNCTION_HEIGHT)
                .build(),
        )?;
        let divider_theme = theme.clone();
        let divider_initial = ui::color(&theme, app, Role::LineDivider);
        NodeBuilder::boxed()
            .id(SmolStr::new_static(SIDEBAR_DIVIDER))
            .style(
                StyleBuilder::new()
                    .flex_none()
                    .width_full()
                    .height(metrics::SIDEBAR_DIVIDER_HEIGHT)
                    .build(),
            )
            .paint(PaintBuilder::new().background(divider_initial).build())
            .bind_style(move |cx| StylePatch {
                background: Some(divider_theme.role(cx, Role::LineDivider)),
                ..StylePatch::default()
            })
            .a11y(A11yOverride {
                role: Some(A11yRole::Separator),
                ..A11yOverride::default()
            })
            .build(ui::tree(app, self.window)?, node)?;
        let header = ui::named(
            app,
            self.window,
            node,
            SIDEBAR_HEADER,
            StyleBuilder::new()
                .flex_none()
                .width_full()
                .height(metrics::SIDEBAR_HEADER_HEIGHT)
                .flex_row()
                .items_center()
                .gap(metrics::WORKSPACE_ROW_GAP)
                .build(),
        )?;
        let title_theme = theme.clone();
        let title_initial = ui::color(&theme, app, Role::FgMuted);
        NodeBuilder::text(
            t_smol!(translate, "window.workspace.title"),
            TextStylePatch::new(metrics::SIDEBAR_TITLE_SIZE)
                .with_weight(600)
                .with_color(title_initial),
        )
        .id(SmolStr::new_static(SIDEBAR_TITLE))
        .style(StyleBuilder::new().min_width_0().build())
        .bind_style(move |cx| StylePatch {
            foreground: Some(title_theme.role(cx, Role::FgMuted)),
            ..StylePatch::default()
        })
        .build(ui::tree(app, self.window)?, header)?;
        ui::container(
            app,
            self.window,
            header,
            StyleBuilder::new().flex_1().height_full().build(),
        )?;
        let (add, add_tooltip) = build_add(app, self.window, header, &chrome)?;
        let viewport = NodeBuilder::boxed()
            .id(SmolStr::new_static(SIDEBAR_LIST))
            .style(
                StyleBuilder::new()
                    .relative()
                    .flex_1()
                    .min_height_0()
                    .width_full()
                    .flex_col()
                    .overflow_hidden()
                    .build(),
            )
            .a11y(A11yOverride {
                role: Some(A11yRole::List),
                ..A11yOverride::default()
            })
            .build(ui::tree(app, self.window)?, node)?;
        let rows_host = NodeBuilder::boxed()
            .id(SmolStr::new_static(SIDEBAR_ROWS))
            .style(
                StyleBuilder::new()
                    .flex_col()
                    .flex_none()
                    .width_full()
                    .gap(metrics::WORKSPACE_ROW_GAP)
                    .build(),
            )
            .build(ui::tree(app, self.window)?, viewport)?;
        let scroll = app.make_scroll(self.window, viewport, ScrollConfig::default())?;
        let rows = build_rows(
            app,
            self.window,
            rows_host,
            self.scope,
            &self.names,
            self.active,
            &chrome,
        )?;

        Ok(Content {
            node,
            add,
            add_tooltip,
            scroll,
            rows_host,
            rows,
        })
    }

    fn remount(&mut self, app: &mut App) -> Result<(), EngineError> {
        self.menu.close(app);
        self.release_content(app);
        self.content = Some(self.build_content(app)?);
        self.revealed = None;

        Ok(())
    }

    fn release_content(&mut self, app: &mut App) {
        let Some(content) = self.content.take() else {
            return;
        };
        content.add.release(app);
        content.add_tooltip.release(app);
        let _ = app.remove_node(self.window, content.node);
    }

    pub(crate) fn release(&mut self, app: &mut App) {
        if self.released {
            return;
        }
        self.released = true;
        if let Some(timer) = self.hide_timer.take() {
            app.cancel_timer(&timer);
        }
        self.menu.release(app);
        self.release_content(app);
        let _ = app.clear_action_handler(self.window, self.scrim, &self.scrim_action);
        let _ = app.remove_node(self.window, self.scrim);
        let _ = app.remove_node(self.window, self.node);
        app.release_scope(self.scope);
    }
}

fn hidden_offset() -> LogicalPoint {
    let width = metrics::SIDEBAR_WIDTH.value();
    LogicalPoint::new(px(-width), LogicalPx::ZERO)
}

fn sidebar_style(rect: LogicalRect) -> Style {
    StyleBuilder::new()
        .absolute()
        .top(rect.origin.y)
        .left(rect.origin.x)
        .width(metrics::SIDEBAR_WIDTH)
        .height(rect.size.height)
        .flex_col()
        .overflow_hidden()
        .padding(metrics::SIDEBAR_PADDING)
        .build()
}

fn scrim_style(rect: LogicalRect) -> Style {
    StyleBuilder::new()
        .absolute()
        .top(rect.origin.y)
        .left(rect.origin.x)
        .width(rect.size.width)
        .height(rect.size.height)
        .build()
}

fn build_add(
    app: &mut App,
    window: WindowId,
    parent: NodeId,
    chrome: &SidebarChrome<'_>,
) -> Result<(Button, Tooltip), EngineError> {
    let label = t_smol!(chrome.translate, "window.workspace.add");
    let intents = Rc::clone(chrome.intents);
    let button = Button::new(app, chrome.theme.clone(), "kytrix.sidebar.add")
        .ghost()
        .small()
        .icon(IconKind::Plus)
        .a11y_label(label.clone())
        .on_click(move |ctx| ui::report(ctx, &intents, Intent::AddWorkspace));
    let wrapper = ui::named(
        app,
        window,
        parent,
        SIDEBAR_ADD,
        StyleBuilder::new().flex_none().build(),
    )?;
    button.build(app, window, wrapper)?;
    let tooltip = Tooltip::new(
        app,
        chrome.theme.clone(),
        "kytrix.sidebar.add:tooltip",
        TooltipOptions::default(),
    );
    tooltip.attach(app, window, wrapper);
    tooltip.set_content(Some(TooltipContent::new(label)));

    Ok((button, tooltip))
}

fn build_rows(
    app: &mut App,
    window: WindowId,
    host: NodeId,
    scope: SignalScope,
    names: &[SmolStr],
    active: usize,
    chrome: &SidebarChrome<'_>,
) -> Result<Vec<Row>, EngineError> {
    let count = names.len();
    let current = t_smol!(chrome.translate, "window.workspace.current");
    let mut rows = Vec::with_capacity(count);
    for (index, name) in names.iter().enumerate() {
        let selected = app.signal_scoped(scope, index == active);
        let theme = chrome.theme.clone();
        let style_signal = selected;
        let a11y_signal = selected;
        let current = current.clone();
        let action = Action::Custom(format_smolstr!("{ROW_KEY}.select.{index}"));
        let menu_action = Action::Custom(format_smolstr!("{ROW_KEY}.menu.{index}"));
        let click_name = name.clone();
        let click_intents = Rc::clone(chrome.intents);
        let menu = chrome.menu.clone();
        let menu_target = Rc::clone(chrome.target);
        let menu_can_delete = Rc::clone(chrome.can_delete);
        let menu_translate = chrome.translate.clone();
        let menu_name = name.clone();
        let row = NodeBuilder::boxed()
            .id(format_smolstr!("{WORKSPACE_ROW}_{index}"))
            .style(
                StyleBuilder::new()
                    .flex_none()
                    .width_full()
                    .min_width_0()
                    .height(metrics::WORKSPACE_ROW_HEIGHT)
                    .flex_row()
                    .items_center()
                    .padding_x(metrics::WORKSPACE_ROW_PADDING)
                    .build(),
            )
            .paint(
                PaintBuilder::new()
                    .rounded(metrics::WORKSPACE_ROW_RADIUS)
                    .build(),
            )
            .bind_style(move |cx| {
                let selected = *cx.read(&style_signal);
                let hovered = cx.hover().within;
                StylePatch {
                    background: Some(if selected {
                        theme.role(cx, Role::Selection)
                    } else if hovered {
                        theme.role(cx, Role::VeilHover)
                    } else {
                        Color::TRANSPARENT
                    }),
                    foreground: Some(theme.role(
                        cx,
                        if selected || hovered {
                            Role::FgDefault
                        } else {
                            Role::FgMuted
                        },
                    )),
                    focus_ring: Some(FocusRing::new(
                        px(2.0),
                        px(-2.0),
                        theme.role(cx, Role::LineFocus),
                    )),
                    cursor: Some(Cursor::Default),
                    ..StylePatch::default()
                }
            })
            .a11y(A11yOverride {
                role: Some(A11yRole::ListBoxOption),
                label: Some(name.clone()),
                actions: Some(vec![A11yAction::Click]),
                ..A11yOverride::default()
            })
            .bind_a11y(move |cx| {
                let selected = *cx.read(&a11y_signal);
                A11yPatch {
                    selected: Some(selected),
                    description: selected.then(|| current.clone()),
                    pos_in_set: Some(index),
                    size_of_set: Some(count),
                    ..A11yPatch::default()
                }
            })
            .focus(FocusBehavior::Tab)
            .on_click(action.clone())
            .on_secondary_click(menu_action.clone())
            .build(ui::tree(app, window)?, host)?;
        app.set_action_handler(window, row, action, move |ctx| {
            ui::report(
                ctx,
                &click_intents,
                Intent::SelectWorkspace(click_name.clone()),
            );
        })?;
        app.set_action_handler(window, row, menu_action, move |ctx| {
            *menu_target.borrow_mut() = Some(menu_name.clone());
            let entries = menu_entries(&menu_translate, menu_can_delete.get());
            let window = ctx.window();
            let app = ctx.app_mut();
            let Some(position) = app.pointer_position(window) else {
                return;
            };
            if let Err(error) = menu.set_entries(app, entries) {
                log::error!("the workspace menu could not list its entries: {error}");
                return;
            }
            if let Err(error) = menu.open(app, window, position) {
                log::error!("the workspace menu could not open: {error}");
            }
        })?;
        NodeBuilder::text(
            name.clone(),
            TextStylePatch::new(UnifiedSize::Small.text_size())
                .with_wrap(TextWrap::NoWrap)
                .with_overflow(TextOverflow::Ellipsis, 1),
        )
        .id(format_smolstr!("{WORKSPACE_ROW}_{index}_LABEL"))
        .style(StyleBuilder::new().min_width_0().build())
        .a11y(A11yOverride {
            hidden: true,
            ..A11yOverride::default()
        })
        .build(ui::tree(app, window)?, row)?;
        rows.push(Row {
            node: row,
            selected,
        });
    }

    Ok(rows)
}

fn menu_entries(translate: &Translate, can_delete: bool) -> Vec<MenuEntry> {
    let rename = t_smol!(translate, "window.workspace.rename");
    let mut entries = vec![MenuEntry::Action(
        MenuAction::new(RENAME_ENTRY, rename).icon(IconKind::NotePencil),
    )];
    if can_delete {
        let delete = t_smol!(translate, "window.workspace.delete");
        entries.push(MenuEntry::Action(
            MenuAction::new(DELETE_ENTRY, delete).icon(IconKind::Trash),
        ));
    }

    entries
}

#[cfg(test)]
pub(crate) fn menu_entry_id(index: usize) -> SmolStr {
    format_smolstr!("{MENU_KEY}:menu:panel:list:hit:{index}")
}
