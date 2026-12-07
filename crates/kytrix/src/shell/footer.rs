use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use i18n::{language::codes::LanguageCode, t_smol, translate::Translate};
use smol_str::{SmolStr, format_smolstr};
use ui_core::{
    a11y::{A11yAction, A11yOverride, A11yPatch, A11yRole},
    app::App,
    error::EngineError,
    event::Action,
    focus::behavior::FocusBehavior,
    math::{LogicalPx, px},
    node::{
        builder::NodeBuilder,
        id::NodeId,
        signal::{Signal, SignalScope},
    },
    paint::{
        color::Color,
        style::{FocusRing, Style, StylePatch},
        style_builder::{PaintBuilder, StyleBuilder},
    },
    text::{TextOverflow, TextStylePatch, TextWrap},
    window::WindowId,
};
use ui_kit::{
    kit::{
        button::Button,
        context_menu::{ContextMenu, ContextMenuOptions, MenuAnchor},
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

pub(crate) const FOOTER: &str = "FOOTER";
pub(crate) const FOOTER_FIRST: &str = "FOOTER_FIRST";
pub(crate) const FOOTER_PREVIOUS: &str = "FOOTER_PREVIOUS";
pub(crate) const FOOTER_NEXT: &str = "FOOTER_NEXT";
pub(crate) const FOOTER_LAST: &str = "FOOTER_LAST";
pub(crate) const FOOTER_TABS: &str = "FOOTER_TABS";
pub(crate) const FOOTER_TAB_ROW: &str = "FOOTER_TAB_ROW";
pub(crate) const FOOTER_ADD: &str = "FOOTER_ADD";
pub(crate) const FOOTER_STATUS: &str = "FOOTER_STATUS";
pub(crate) const WORKSPACE_TAB: &str = "WORKSPACE_TAB";

#[cfg(any(test, feature = "acceptance"))]
pub(crate) const FOOTER_MENU_PANEL: &str = "kytrix.workspace-tabs:menu:panel:panel";

const MENU_KEY: &str = "kytrix.workspace-tabs";
const RENAME_ENTRY: &str = "rename";
const DELETE_ENTRY: &str = "delete";
const TAB_KEY: &str = "kytrix.workspace-tab";
const NAV_KEY: &str = "kytrix.footer.nav";

pub(crate) struct Footer {
    window: WindowId,
    parent: NodeId,
    content: Option<Content>,
    theme: ThemeHandle,
    translate: Translate,
    intents: Intents,
    language_signal: Signal<LanguageCode>,
    language: LanguageCode,
    names: Vec<SmolStr>,
    active: usize,
    can_delete: Rc<Cell<bool>>,
    target: Rc<RefCell<Option<SmolStr>>>,
    menu: ContextMenu,
    released: bool,
}

struct Content {
    node: NodeId,
    viewport: NodeId,
    row: NodeId,
    scroll: LogicalPx,
    first: Button,
    previous: Button,
    next: Button,
    last: Button,
    add: Button,
    tabs: Vec<Tab>,
    tooltips: Vec<Tooltip>,
    scope: SignalScope,
}

struct Tab {
    node: NodeId,
    selected: Signal<bool>,
}

struct FooterChrome<'a> {
    theme: &'a ThemeHandle,
    translate: &'a Translate,
    intents: &'a Intents,
    menu: &'a ContextMenu,
    target: &'a Rc<RefCell<Option<SmolStr>>>,
    can_delete: &'a Rc<Cell<bool>>,
}

impl Footer {
    pub(crate) fn build(
        app: &mut App,
        window: WindowId,
        parent: NodeId,
        composition: &Composition,
        intents: Intents,
        workspaces: &Workspaces,
    ) -> Result<Self, EngineError> {
        let target: Rc<RefCell<Option<SmolStr>>> = Rc::new(RefCell::new(None));
        let click_target = Rc::clone(&target);
        let click_intents = Rc::clone(&intents);
        let menu = ContextMenu::new(
            app,
            composition.theme.clone(),
            MENU_KEY,
            Vec::new(),
            ContextMenuOptions::default().anchor(MenuAnchor::BottomLeft),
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
        let mut footer = Self {
            window,
            parent,
            content: None,
            theme: composition.theme.clone(),
            translate: composition.translate.clone(),
            intents,
            language_signal: composition.services().language,
            language: composition.translate.language(),
            names: workspaces.names().cloned().collect(),
            active: workspaces.active_index(),
            can_delete: Rc::new(Cell::new(workspaces.can_delete())),
            target,
            menu,
            released: false,
        };
        footer.mount(app)?;

        Ok(footer)
    }

    pub(crate) fn sync(
        &mut self,
        app: &mut App,
        workspaces: &Workspaces,
    ) -> Result<(), EngineError> {
        if self.released || app.window(self.window).is_none() {
            return Ok(());
        }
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
                for (index, tab) in content.tabs.iter().enumerate() {
                    app.write(&tab.selected, index == self.active);
                }
            }
        }
        self.sync_buttons(app);
        if let Some(content) = &self.content {
            for tooltip in &content.tooltips {
                tooltip.sync(app);
            }
        }
        if let Err(error) = self.menu.sync(app) {
            log::error!("the workspace tab menu could not be synchronized: {error}");
        }
        self.reveal(app)?;

        Ok(())
    }

    pub(crate) fn release(&mut self, app: &mut App) {
        if self.released {
            return;
        }
        self.released = true;
        self.menu.release(app);
        self.release_content(app);
    }

    fn mount(&mut self, app: &mut App) -> Result<(), EngineError> {
        let scope = app.signal_scope();
        let node = ui::named(
            app,
            self.window,
            self.parent,
            FOOTER,
            StyleBuilder::new()
                .flex_row()
                .items_center()
                .width_full()
                .height(metrics::FOOTER_HEIGHT)
                .flex_none()
                .padding_x(metrics::FOOTER_PADDING)
                .gap(metrics::FOOTER_GAP)
                .build(),
        )?;
        let chrome = FooterChrome {
            theme: &self.theme,
            translate: &self.translate,
            intents: &self.intents,
            menu: &self.menu,
            target: &self.target,
            can_delete: &self.can_delete,
        };
        let mut tooltips = Vec::with_capacity(5);
        let (first, tooltip) = build_nav(
            app,
            self.window,
            node,
            &chrome,
            FOOTER_FIRST,
            "first",
            "window.workspace.first",
            IconKind::CaretLineLeft,
            Intent::SelectFirstWorkspace,
        )?;
        tooltips.push(tooltip);
        let (previous, tooltip) = build_nav(
            app,
            self.window,
            node,
            &chrome,
            FOOTER_PREVIOUS,
            "previous",
            "window.workspace.previous",
            IconKind::CaretLeft,
            Intent::SelectPreviousWorkspace,
        )?;
        tooltips.push(tooltip);
        let (next, tooltip) = build_nav(
            app,
            self.window,
            node,
            &chrome,
            FOOTER_NEXT,
            "next",
            "window.workspace.next",
            IconKind::CaretRight,
            Intent::SelectNextWorkspace,
        )?;
        tooltips.push(tooltip);
        let (last, tooltip) = build_nav(
            app,
            self.window,
            node,
            &chrome,
            FOOTER_LAST,
            "last",
            "window.workspace.last",
            IconKind::CaretLineRight,
            Intent::SelectLastWorkspace,
        )?;
        tooltips.push(tooltip);
        let (add, tooltip) = build_add(app, self.window, node, &chrome)?;
        tooltips.push(tooltip);
        let viewport = NodeBuilder::boxed()
            .id(SmolStr::new_static(FOOTER_TABS))
            .style(
                StyleBuilder::new()
                    .relative()
                    .flex_row()
                    .items_center()
                    .flex_1()
                    .min_width_0()
                    .height_full()
                    .overflow_hidden()
                    .build(),
            )
            .a11y(A11yOverride {
                role: Some(A11yRole::TabList),
                ..A11yOverride::default()
            })
            .build(ui::tree(app, self.window)?, node)?;
        let row = NodeBuilder::boxed()
            .id(SmolStr::new_static(FOOTER_TAB_ROW))
            .style(row_style(LogicalPx::ZERO))
            .build(ui::tree(app, self.window)?, viewport)?;
        let tabs = build_tabs(
            app,
            self.window,
            row,
            scope,
            &self.names,
            self.active,
            &chrome,
        )?;
        let mut status_style = StyleBuilder::new().flex_none().height_full().build();
        status_style.size_percent(metrics::STATUS_FRACTION, 1.0);
        ui::named(app, self.window, node, FOOTER_STATUS, status_style)?;
        self.content = Some(Content {
            node,
            viewport,
            row,
            scroll: LogicalPx::ZERO,
            first,
            previous,
            next,
            last,
            add,
            tabs,
            tooltips,
            scope,
        });
        self.sync_buttons(app);

        Ok(())
    }

    fn remount(&mut self, app: &mut App) -> Result<(), EngineError> {
        self.menu.close(app);
        self.release_content(app);
        self.mount(app)
    }

    fn sync_buttons(&self, app: &mut App) {
        let Some(content) = &self.content else {
            return;
        };
        let last = self.names.len().saturating_sub(1);
        let at_start = self.active == 0;
        let at_end = self.active >= last;
        for (button, disabled) in [
            (&content.first, at_start),
            (&content.previous, at_start),
            (&content.next, at_end),
            (&content.last, at_end),
        ] {
            button.set_disabled(app, disabled);
            if let Err(error) = button.sync(app) {
                log::error!("a workspace navigation button could not be synchronized: {error}");
            }
        }
        if let Err(error) = content.add.sync(app) {
            log::error!("the workspace add button could not be synchronized: {error}");
        }
    }

    fn reveal(&mut self, app: &mut App) -> Result<(), EngineError> {
        let Some(content) = &mut self.content else {
            return Ok(());
        };
        let Some(tab) = content.tabs.get(self.active) else {
            return Ok(());
        };
        let (viewport, row, target) = {
            let tree = ui::tree(app, self.window)?;
            let viewport = tree.get(content.viewport)?.layout().bounds;
            let row = tree.get(content.row)?.layout().bounds;
            let target = tree.get(tab.node)?.layout().bounds;
            (viewport, row, target)
        };
        if viewport.size.width <= LogicalPx::ZERO || row.size.width <= LogicalPx::ZERO {
            return Ok(());
        }
        let left = target.origin.x - row.origin.x;
        let right = left + target.size.width;
        let mut offset = content.scroll;
        if right > offset + viewport.size.width {
            offset = right - viewport.size.width;
        }
        if left < offset {
            offset = left;
        }
        let max = (row.size.width - viewport.size.width).max(LogicalPx::ZERO);
        let offset = offset.clamp(LogicalPx::ZERO, max);
        if offset != content.scroll {
            content.scroll = offset;
            ui::tree(app, self.window)?.set_style(content.row, row_style(offset))?;
        }

        Ok(())
    }

    fn release_content(&mut self, app: &mut App) {
        let Some(content) = self.content.take() else {
            return;
        };
        for button in [
            content.first,
            content.previous,
            content.next,
            content.last,
            content.add,
        ] {
            button.release(app);
        }
        for tooltip in content.tooltips {
            tooltip.release(app);
        }
        app.release_scope(content.scope);
        let _ = app.remove_node(self.window, content.node);
    }
}

fn build_nav(
    app: &mut App,
    window: WindowId,
    parent: NodeId,
    chrome: &FooterChrome<'_>,
    wrapper_id: &'static str,
    key: &'static str,
    label_key: &'static str,
    icon: IconKind,
    intent: Intent,
) -> Result<(Button, Tooltip), EngineError> {
    let label = t_smol!(chrome.translate, label_key);
    let intents = Rc::clone(chrome.intents);
    let button = Button::new(
        app,
        chrome.theme.clone(),
        format_smolstr!("{NAV_KEY}.{key}"),
    )
    .ghost()
    .small()
    .icon(icon)
    .icon_size(px(12.0))
    .a11y_label(label.clone())
    .on_click(move |ctx| ui::report(ctx, &intents, intent.clone()));
    let wrapper = ui::named(
        app,
        window,
        parent,
        wrapper_id,
        StyleBuilder::new().flex_none().build(),
    )?;
    button.build(app, window, wrapper)?;
    let tooltip = Tooltip::new(
        app,
        chrome.theme.clone(),
        format_smolstr!("{NAV_KEY}.{key}:tooltip"),
        TooltipOptions::default(),
    );
    tooltip.attach(app, window, wrapper);
    tooltip.set_content(Some(TooltipContent::new(label)));
    Ok((button, tooltip))
}

fn build_add(
    app: &mut App,
    window: WindowId,
    parent: NodeId,
    chrome: &FooterChrome<'_>,
) -> Result<(Button, Tooltip), EngineError> {
    let label = t_smol!(chrome.translate, "window.workspace.add");
    let intents = Rc::clone(chrome.intents);
    let button = Button::new(app, chrome.theme.clone(), "kytrix.footer.add")
        .ghost()
        .small()
        .icon(IconKind::Plus)
        .a11y_label(label.clone())
        .on_click(move |ctx| ui::report(ctx, &intents, Intent::AddWorkspace));
    let wrapper = ui::named(
        app,
        window,
        parent,
        FOOTER_ADD,
        StyleBuilder::new().flex_none().build(),
    )?;
    button.build(app, window, wrapper)?;
    let tooltip = Tooltip::new(
        app,
        chrome.theme.clone(),
        "kytrix.footer.add:tooltip",
        TooltipOptions::default(),
    );
    tooltip.attach(app, window, wrapper);
    tooltip.set_content(Some(TooltipContent::new(label)));
    Ok((button, tooltip))
}

fn build_tabs(
    app: &mut App,
    window: WindowId,
    row: NodeId,
    scope: SignalScope,
    names: &[SmolStr],
    active: usize,
    chrome: &FooterChrome<'_>,
) -> Result<Vec<Tab>, EngineError> {
    let count = names.len();
    let current = t_smol!(chrome.translate, "window.workspace.current");
    let mut tabs = Vec::with_capacity(count);
    for (index, name) in names.iter().enumerate() {
        let selected = app.signal_scoped(scope, index == active);
        let theme = chrome.theme.clone();
        let style_signal = selected;
        let a11y_signal = selected;
        let current = current.clone();
        let action = Action::Custom(format_smolstr!("{TAB_KEY}.select.{index}"));
        let menu_action = Action::Custom(format_smolstr!("{TAB_KEY}.menu.{index}"));
        let click_name = name.clone();
        let click_intents = Rc::clone(chrome.intents);
        let menu = chrome.menu.clone();
        let menu_target = Rc::clone(chrome.target);
        let menu_can_delete = Rc::clone(chrome.can_delete);
        let menu_translate = chrome.translate.clone();
        let menu_name = name.clone();
        let tab = NodeBuilder::boxed()
            .id(format_smolstr!("{WORKSPACE_TAB}_{index}"))
            .style(
                StyleBuilder::new()
                    .flex_none()
                    .height(metrics::TAB_HEIGHT)
                    .max_width(metrics::TAB_MAX_WIDTH)
                    .flex_row()
                    .items_center()
                    .padding_x(metrics::TAB_PADDING)
                    .build(),
            )
            .paint(PaintBuilder::new().rounded(metrics::PANEL_RADIUS).build())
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
                    ..StylePatch::default()
                }
            })
            .a11y(A11yOverride {
                role: Some(A11yRole::Tab),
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
            .build(ui::tree(app, window)?, row)?;
        app.set_action_handler(window, tab, action, move |ctx| {
            ui::report(
                ctx,
                &click_intents,
                Intent::SelectWorkspace(click_name.clone()),
            );
        })?;
        app.set_action_handler(window, tab, menu_action, move |ctx| {
            *menu_target.borrow_mut() = Some(menu_name.clone());
            let entries = tab_menu_entries(&menu_translate, menu_can_delete.get());
            let window = ctx.window();
            let app = ctx.app_mut();
            let Some(position) = app.pointer_position(window) else {
                return;
            };
            if let Err(error) = menu.set_entries(app, entries) {
                log::error!("the workspace tab menu could not list its entries: {error}");
                return;
            }
            if let Err(error) = menu.open(app, window, position) {
                log::error!("the workspace tab menu could not open: {error}");
            }
        })?;
        NodeBuilder::text(
            name.clone(),
            TextStylePatch::new(UnifiedSize::Small.text_size())
                .with_wrap(TextWrap::NoWrap)
                .with_overflow(TextOverflow::Ellipsis, 1),
        )
        .id(format_smolstr!("{WORKSPACE_TAB}_{index}_LABEL"))
        .style(StyleBuilder::new().min_width_0().build())
        .a11y(A11yOverride {
            hidden: true,
            ..A11yOverride::default()
        })
        .build(ui::tree(app, window)?, tab)?;
        tabs.push(Tab {
            node: tab,
            selected,
        });
    }

    Ok(tabs)
}

fn tab_menu_entries(translate: &Translate, can_delete: bool) -> Vec<MenuEntry> {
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

fn row_style(offset: LogicalPx) -> Style {
    StyleBuilder::new()
        .flex_row()
        .items_center()
        .height_full()
        .flex_none()
        .gap(metrics::FOOTER_GAP)
        .margin_sides(LogicalPx::ZERO, LogicalPx::ZERO, LogicalPx::ZERO, -offset)
        .build()
}

#[cfg(test)]
pub(crate) fn menu_entry_id(index: usize) -> SmolStr {
    format_smolstr!("{MENU_KEY}:menu:panel:list:hit:{index}")
}
