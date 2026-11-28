use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    rc::{Rc, Weak},
};

use i18n::{language::codes::LanguageCode, t_smol, translate::Translate};
use smol_str::{SmolStr, format_smolstr};
use ui_core::{
    a11y::{A11yAction, A11yOverride, A11yPatch, A11yRole},
    app::App,
    error::EngineError,
    event::{Action, Event},
    interaction::ActionCtx,
    math::{LogicalPx, px},
    node::{
        builder::NodeBuilder,
        id::NodeId,
        signal::{Signal, SignalScope},
        tree::NodeTree,
    },
    paint::{
        color::Color,
        style::{FocusRing, StylePatch},
        style_builder::StyleBuilder,
    },
    popup::{
        Alignment, Anchor, DismissPolicy, EscapePolicy, FocusPolicy, HasPopup, OutsidePress,
        PlacementSpec, PopupA11y, PopupAnimation, PopupSpec, PopupTier, RestoreFocus, Side,
    },
    text::{TextOverflow, TextStyle, TextWrap},
    window::WindowId,
};
use ui_kit::{
    kit::{
        button::Button,
        icon::{IconKind, IconSpec},
        interactive::Interactive,
        list::{List, ListOptions, SelectionMode},
        popup_panel::{PanelWidth, PopupPanel, PopupPanelOptions, PopupSurface},
        size::{UnifiedSizable, UnifiedSize},
        tooltip::{Tooltip, TooltipContent, TooltipOptions},
    },
    theme::{components::InteractiveVariant, handle::ThemeHandle, role::Role},
};
use widget::error::popup_engine_error;

use super::{
    intent::Intent,
    ui::{self, Intents},
    workspaces::Workspaces,
};
use crate::composition::Composition;
pub(crate) const WORKSPACE_MENU_TRIGGER: &str = "TITLE_BAR_WORKSPACE_MENU";
pub(crate) const WORKSPACE_MENU: &str = "WORKSPACE_MENU";
pub(crate) const WORKSPACE_MENU_ADD: &str = "WORKSPACE_MENU_ADD";
pub(crate) const WORKSPACE_MENU_ROW: &str = "WORKSPACE_MENU_ROW";
pub(crate) const WORKSPACE_MENU_ACTIONS: &str = "WORKSPACE_MENU_ACTIONS";
#[cfg(any(test, feature = "acceptance"))]
pub(crate) const WORKSPACE_MENU_PANEL: &str = "kytrix.workspace-menu:panel";
const PANEL_KEY: &str = "kytrix.workspace-menu";
pub(crate) const TRIGGER_KEY: &str = "kytrix.workspace-menu.trigger";
pub(crate) const ADD_KEY: &str = "kytrix.workspace-menu.add";
pub(crate) const LIST_KEY: &str = "kytrix.workspace-menu.list";
const TRIGGER_WIDTH: LogicalPx = px(230.0);
const PANEL_WIDTH: LogicalPx = px(230.0);
const ROW_HEIGHT: LogicalPx = px(30.0);
const MAX_LIST_HEIGHT: LogicalPx = px(240.0);
const ACTIONS_WIDTH: LogicalPx = px(48.0);
const ROW_PADDING_LEFT: LogicalPx = px(8.0);
const ROW_PADDING_RIGHT: LogicalPx = px(4.0);
const ROW_GAP: LogicalPx = px(2.0);
const CONTENT_GAP: LogicalPx = px(2.0);
const ACTION_ICON_SIZE: LogicalPx = px(10.0);
pub(crate) struct WorkspaceMenu {
    inner: Rc<RefCell<MenuInner>>,
}
impl WorkspaceMenu {
    pub(crate) fn build(
        app: &mut App,
        window: WindowId,
        parent: NodeId,
        composition: &Composition,
        intents: Intents,
        workspaces: &Workspaces,
    ) -> Result<Self, EngineError> {
        let scope = app.signal_scope();
        let theme = composition.theme.clone();
        let translate = composition.translate.clone();
        let language = composition
            .hub
            .read(|config| crate::language::code(config.language));
        let entries: Rc<Vec<SmolStr>> = Rc::new(workspaces.names().cloned().collect());
        let active = entries
            .iter()
            .position(|name| name == workspaces.active_name())
            .unwrap_or(0);
        let active_name = app.signal_scoped(scope, workspaces.active_name().clone());
        let panel = PopupPanel::new(
            app,
            theme.clone(),
            PANEL_KEY,
            PopupPanelOptions::new(PopupSurface::menu(), PanelWidth::Exact(PANEL_WIDTH)),
        );
        let signature = Signature {
            language,
            names: Rc::clone(&entries),
            active,
        };
        let inner = Rc::new(RefCell::new(MenuInner {
            window,
            scope,
            theme,
            translate,
            intents,
            language_signal: composition.services().language,
            entries,
            active,
            signature: Some(signature),
            active_name,
            can_delete: workspaces.can_delete(),
            escape_armed: false,
            self_weak: Weak::new(),
            trigger: None,
            trigger_node: None,
            tooltip: None,
            panel,
            content: None,
            released: false,
        }));
        inner.borrow_mut().self_weak = Rc::downgrade(&inner);
        inner.borrow_mut().build_trigger(app, window, parent)?;
        Ok(Self { inner })
    }
    pub(crate) fn sync(
        &mut self,
        app: &mut App,
        workspaces: &Workspaces,
    ) -> Result<(), EngineError> {
        self.inner.borrow_mut().sync(app, workspaces)
    }
    pub(crate) fn dispatch(&mut self, app: &mut App, event: &Event) {
        let (trigger, buttons) = {
            let inner = self.inner.borrow();
            let mut buttons = Vec::new();
            if let Some(content) = &inner.content {
                buttons.push(content.add.clone());
                for row in content.rows.values() {
                    buttons.push(row.rename.clone());
                    if let Some(delete) = &row.delete {
                        buttons.push(delete.clone());
                    }
                }
            }
            (inner.trigger.clone(), buttons)
        };
        if let Some(trigger) = trigger {
            let _ = trigger.dispatch(app, event);
        }
        for button in buttons {
            let _ = button.dispatch(app, event);
        }
    }
    pub(crate) fn release(&mut self, app: &mut App) {
        self.inner.borrow_mut().release(app);
    }
    #[cfg(test)]
    pub(crate) fn is_open(&self, app: &App) -> bool {
        self.inner.borrow().panel.is_open(app)
    }
    #[cfg(test)]
    pub(crate) fn trigger_node(&self) -> Option<NodeId> {
        self.inner.borrow().trigger_node
    }
}
struct MenuInner {
    window: WindowId,
    scope: SignalScope,
    theme: ThemeHandle,
    translate: Translate,
    intents: Intents,
    language_signal: Signal<LanguageCode>,
    entries: Rc<Vec<SmolStr>>,
    active: usize,
    signature: Option<Signature>,
    active_name: Signal<SmolStr>,
    can_delete: bool,
    escape_armed: bool,
    self_weak: Weak<RefCell<MenuInner>>,
    trigger: Option<Interactive>,
    trigger_node: Option<NodeId>,
    tooltip: Option<Tooltip>,
    panel: PopupPanel,
    content: Option<MenuContent>,
    released: bool,
}
impl MenuInner {
    fn build_trigger(
        &mut self,
        app: &mut App,
        window: WindowId,
        parent: NodeId,
    ) -> Result<(), EngineError> {
        let open_state = self.panel.open_state();
        let wrapper_theme = self.theme.clone();
        let wrapper = NodeBuilder::boxed()
            .id(SmolStr::new_static(WORKSPACE_MENU_TRIGGER))
            .style(
                StyleBuilder::new()
                    .flex_col()
                    .width(TRIGGER_WIDTH)
                    .height(UnifiedSize::Medium.h())
                    .flex_none()
                    .build(),
            )
            .bind_style(move |cx| StylePatch {
                background: cx
                    .read(&open_state)
                    .then(|| wrapper_theme.role(cx, Role::VeilActive)),
                ..StylePatch::default()
            })
            .build(ui::tree(app, window)?, parent)?;
        let theme = self.theme.clone();
        let caret_theme = theme.clone();
        let active = self.active_name;
        let weak = self.self_weak.clone();
        let trigger = Interactive::new(app, theme.clone(), TRIGGER_KEY)
            .variant(InteractiveVariant::Ghost)
            .with_unified_size(UnifiedSize::Medium)
            .a11y_role(A11yRole::Button)
            .a11y_label_signal(self.active_name)
            .a11y_expanded(self.panel.open_state())
            .a11y_has_popup(HasPopup::Dialog)
            .on_click(move |ctx| {
                let Some(inner) = weak.upgrade() else {
                    return;
                };
                if let Err(error) = inner.borrow_mut().toggle(ctx.app_mut()) {
                    log::error!("the workspace menu could not be toggled: {error}");
                }
            });
        let text_trigger = trigger.clone();
        let watch_trigger = trigger.clone();
        let trigger_node = trigger.build(app, window, wrapper, move |app, window, parent| {
            let text = NodeBuilder::text(
                SmolStr::default(),
                TextStyle::new(UnifiedSize::Medium.text_size())
                    .with_wrap(TextWrap::NoWrap)
                    .with_overflow(TextOverflow::Ellipsis, 1),
            )
            .style(StyleBuilder::new().flex_1().min_width_0().build())
            .bind_text(move |cx| cx.read(&active).clone())
            .bind_style(move |cx| StylePatch {
                foreground: Some(text_trigger.foreground_color(cx)),
                ..StylePatch::default()
            })
            .build(ui::tree(app, window)?, parent)?;
            watch_trigger.watch(text);
            if let Err(error) = IconSpec::new(IconKind::CaretDown)
                .with_size(UnifiedSize::Medium.icon_size())
                .build_themed(app, window, parent, &caret_theme, Role::FgMuted)
            {
                log::error!("the workspace menu caret could not be built: {error}");
            }
            Ok(())
        })?;
        let tooltip = Tooltip::new(
            app,
            theme,
            format_smolstr!("{TRIGGER_KEY}:tooltip"),
            TooltipOptions::default(),
        );
        tooltip.attach(app, window, trigger_node);
        tooltip.set_content(Some(TooltipContent::new(t_smol!(
            self.translate,
            "window.workspace.menu"
        ))));
        self.trigger = Some(trigger);
        self.trigger_node = Some(trigger_node);
        self.tooltip = Some(tooltip);
        Ok(())
    }
    fn sync(&mut self, app: &mut App, workspaces: &Workspaces) -> Result<(), EngineError> {
        if self.released {
            return Ok(());
        }
        let language = app.read_with(&self.language_signal, |language| *language);
        let active = workspaces
            .names()
            .position(|name| name == workspaces.active_name())
            .unwrap_or(0);
        let changed = self.signature.as_ref().is_none_or(|signature| {
            signature.language != language
                || signature.active != active
                || !signature.names.iter().eq(workspaces.names())
        });
        if changed {
            let names: Rc<Vec<SmolStr>> = Rc::new(workspaces.names().cloned().collect());
            self.signature = Some(Signature {
                language,
                names: Rc::clone(&names),
                active,
            });
            self.entries = names;
            self.active = active;
            self.can_delete = workspaces.can_delete();
            let _ = app.write(&self.active_name, workspaces.active_name().clone());
            if self.panel.is_open(app) {
                let focused = self.focus_position(app) == FocusPosition::Inside;
                self.build_content(app)?;
                if focused {
                    self.focus_add(app);
                }
            }
        }
        if let Some(trigger) = self.trigger.clone() {
            trigger.sync(app)?;
        }
        self.panel.sync(app);
        let open = self.panel.is_open(app);
        if !open && self.panel.id().is_none() && self.content.is_some() {
            self.release_content(app);
        }
        if open {
            if self.content.is_none() {
                self.build_content(app)?;
            }
            if app.focused(self.window).is_some() {
                match self.focus_position(app) {
                    FocusPosition::Inside => self.escape_armed = true,
                    FocusPosition::Wrapper => self.focus_add(app),
                    FocusPosition::Outside if self.escape_armed => {
                        self.panel.close(app);
                        self.sync_tooltip(app, false);
                        return Ok(());
                    }
                    FocusPosition::Outside => self.focus_add(app),
                }
            }
            if let Some(mut content) = self.content.take() {
                let result = content.sync(
                    app,
                    self.window,
                    &self.theme,
                    &self.entries,
                    &self.translate,
                    &self.intents,
                    &self.panel,
                );
                self.content = Some(content);
                result?;
            }
        }
        self.sync_tooltip(app, open);
        Ok(())
    }
    fn focus_position(&self, app: &App) -> FocusPosition {
        let Some(content) = &self.content else {
            return FocusPosition::Outside;
        };
        let Some(focused) = app.focused(self.window) else {
            return FocusPosition::Outside;
        };
        let Some(target) = app.window(self.window) else {
            return FocusPosition::Outside;
        };
        let tree = target.tree();
        let mut cursor = Some(focused);
        while let Some(node) = cursor {
            if node == content.root {
                return FocusPosition::Inside;
            }
            cursor = tree.get(node).ok().and_then(|node| node.parent());
        }
        let mut cursor = Some(content.root);
        while let Some(node) = cursor {
            if node == focused {
                return FocusPosition::Wrapper;
            }
            cursor = tree.get(node).ok().and_then(|node| node.parent());
        }
        FocusPosition::Outside
    }
    fn focus_add(&self, app: &mut App) {
        let Some(node) = self.content.as_ref().and_then(|content| content.add.node()) else {
            return;
        };
        let _ = app.set_focus(self.window, Some(node));
    }
    fn sync_tooltip(&self, app: &mut App, open: bool) {
        let Some(tooltip) = self.tooltip.clone() else {
            return;
        };
        let content = if open {
            None
        } else {
            Some(TooltipContent::new(t_smol!(
                self.translate,
                "window.workspace.menu"
            )))
        };
        tooltip.set_content(content);
        let _ = tooltip.sync(app);
    }
    fn toggle(&mut self, app: &mut App) -> Result<(), EngineError> {
        if self.released {
            return Ok(());
        }
        if self.panel.is_open(app) {
            self.panel.close(app);
            return Ok(());
        }
        let Some(trigger) = self.trigger_node else {
            return Ok(());
        };
        self.release_content(app);
        self.escape_armed = false;
        let mut spec = PopupSpec::new(
            Anchor::Node { node: trigger },
            PlacementSpec {
                side: Side::Bottom,
                align: Alignment::Start,
                gap: px(4.0),
                ..PlacementSpec::default()
            },
        );
        spec.tier = PopupTier::Auto;
        spec.dismiss = DismissPolicy::Chain {
            outside: OutsidePress::Replay,
            escape: EscapePolicy::CloseTopmost,
            anchor_lost: true,
            focus_lost: true,
        };
        spec.focus = FocusPolicy::Take {
            restore: RestoreFocus::Opener,
        };
        spec.opener = Some(trigger);
        spec.animation = PopupAnimation::Fade;
        spec.a11y = PopupA11y {
            role: Some(A11yRole::Dialog),
            label: Some(t_smol!(self.translate, "window.workspace.menu")),
            ..PopupA11y::default()
        };
        self.panel
            .open(app, self.window, spec, |_, _, _| Ok(()))
            .map_err(popup_engine_error)?;
        self.build_content(app)?;
        self.focus_add(app);
        Ok(())
    }
    fn build_content(&mut self, app: &mut App) -> Result<(), EngineError> {
        self.release_content(app);
        let Some(body) = self.panel.body_node() else {
            return Ok(());
        };
        let _ = self.panel.set_a11y(
            app,
            PopupA11y {
                role: Some(A11yRole::Dialog),
                label: Some(t_smol!(self.translate, "window.workspace.menu")),
                ..PopupA11y::default()
            },
        );
        let window = self.window;
        let entries = Rc::clone(&self.entries);
        let active = self.active;
        let theme = self.theme.clone();
        let translate = self.translate.clone();
        let intents = Rc::clone(&self.intents);
        let root = ui::named(
            app,
            window,
            body,
            WORKSPACE_MENU,
            StyleBuilder::new()
                .relative()
                .flex_col()
                .width_full()
                .min_width_0()
                .gap(CONTENT_GAP)
                .build(),
        )?;
        let add_label = t_smol!(translate, "window.workspace.add");
        let add_row = ui::named(
            app,
            window,
            root,
            WORKSPACE_MENU_ADD,
            StyleBuilder::new().flex_col().width_full().build(),
        )?;
        let add_intents = Rc::clone(&intents);
        let add_panel = self.panel.clone();
        let add = Button::new(app, theme.clone(), ADD_KEY)
            .ghost()
            .medium()
            .icon(IconKind::Plus)
            .label(add_label.clone())
            .a11y_label(add_label)
            .on_click(move |ctx| {
                choose(ctx, &add_intents, &add_panel, Intent::AddWorkspace);
            });
        add.build(app, window, add_row)?;
        ui::separator_horizontal(app, window, root, &theme)?;
        let list_height = (ROW_HEIGHT * entries.len() as f32).min(MAX_LIST_HEIGHT);
        let list_area = ui::container(
            app,
            window,
            root,
            StyleBuilder::new()
                .flex_none()
                .width_full()
                .height(list_height)
                .build(),
        )?;
        let select_actions = Rc::new(self.register_actions(app));
        let slots: Rc<RefCell<BTreeMap<usize, NodeId>>> = Rc::new(RefCell::new(BTreeMap::new()));
        let row_entries = Rc::clone(&entries);
        let row_select = Rc::clone(&select_actions);
        let row_slots = Rc::clone(&slots);
        let row_theme = theme.clone();
        let focus_color = theme.theme_for(theme.current(app)).role(Role::LineFocus);
        let row_current = t_smol!(translate, "window.workspace.current");
        let list = List::new(
            app,
            theme,
            LIST_KEY,
            ListOptions::fixed(ROW_HEIGHT)
                .selection(SelectionMode::None)
                .scroll_tab_stops(false)
                .padding(px(0.0), px(0.0)),
            move |tree, parent, index| {
                build_row(
                    tree,
                    parent,
                    index,
                    &row_entries,
                    active,
                    &row_theme,
                    focus_color,
                    &row_current,
                    &row_select,
                    &row_slots,
                )
            },
        );
        list.set_row_a11y(|_, _| A11yPatch {
            role: Some(A11yRole::GenericContainer),
            ..A11yPatch::default()
        });
        list.set_initial_count(app, entries.len());
        list.build(ui::tree(app, window)?, list_area)?;
        list.attach(app, window)?;
        list.select(app, Some(active));
        self.content = Some(MenuContent {
            root,
            add,
            list,
            slots,
            rows: BTreeMap::new(),
            actions: select_actions,
            can_delete: self.can_delete,
        });
        Ok(())
    }
    fn register_actions(&self, app: &mut App) -> Vec<Action> {
        let mut actions = Vec::with_capacity(self.entries.len());
        for index in 0..self.entries.len() {
            let action = Action::Custom(format_smolstr!("{LIST_KEY}.select.{index}"));
            let intents = Rc::clone(&self.intents);
            let panel = self.panel.clone();
            let name = self.entries[index].clone();
            app.on_action(action.clone(), move |ctx| {
                choose(ctx, &intents, &panel, Intent::SelectWorkspace(name.clone()));
            });
            actions.push(action);
        }
        actions
    }
    fn release_content(&mut self, app: &mut App) {
        if let Some(content) = self.content.take() {
            content.release(app, self.window);
        }
    }
    fn release(&mut self, app: &mut App) {
        if self.released {
            return;
        }
        self.released = true;
        self.release_content(app);
        self.panel.release(app);
        if let Some(tooltip) = self.tooltip.take() {
            tooltip.release(app);
        }
        if let Some(trigger) = self.trigger.take() {
            trigger.release(app);
        }
        self.trigger_node = None;
        let _ = app.release_scope(self.scope);
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FocusPosition {
    Inside,
    Wrapper,
    Outside,
}
#[derive(PartialEq)]
struct Signature {
    language: LanguageCode,
    names: Rc<Vec<SmolStr>>,
    active: usize,
}
struct MenuContent {
    root: NodeId,
    add: Button,
    list: List,
    slots: Rc<RefCell<BTreeMap<usize, NodeId>>>,
    rows: BTreeMap<usize, RowActions>,
    actions: Rc<Vec<Action>>,
    can_delete: bool,
}
impl MenuContent {
    fn sync(
        &mut self,
        app: &mut App,
        window: WindowId,
        theme: &ThemeHandle,
        entries: &Rc<Vec<SmolStr>>,
        translate: &Translate,
        intents: &Intents,
        panel: &PopupPanel,
    ) -> Result<(), EngineError> {
        self.list.sync(app)?;
        self.add.sync(app)?;
        let hovered = app.read_with(&self.list.hovered_signal(), |row| *row);
        let focused = focused_row(app, window, &self.list);
        self.mount_row_actions(
            app, window, theme, entries, translate, intents, panel, hovered, focused,
        )?;
        Ok(())
    }
    fn mount_row_actions(
        &mut self,
        app: &mut App,
        window: WindowId,
        theme: &ThemeHandle,
        entries: &Rc<Vec<SmolStr>>,
        translate: &Translate,
        intents: &Intents,
        panel: &PopupPanel,
        hovered: Option<usize>,
        focused: Option<usize>,
    ) -> Result<(), EngineError> {
        let mounted_rows: BTreeMap<usize, NodeId> =
            self.list.mounted_rows(app).into_iter().collect();
        let mut revealed: BTreeSet<usize> = BTreeSet::new();
        for index in [hovered, focused].into_iter().flatten() {
            if mounted_rows.contains_key(&index) {
                revealed.insert(index);
            }
        }
        let stale: Vec<usize> = self
            .rows
            .keys()
            .copied()
            .filter(|index| !revealed.contains(index))
            .collect();
        for index in stale {
            if let Some(row) = self.rows.remove(&index) {
                release_row_actions(app, window, row);
            }
        }
        for index in revealed {
            let Some(slot) = self.slots.borrow().get(&index).copied() else {
                continue;
            };
            if self.rows.get(&index).is_some_and(|row| row.slot == slot) {
                continue;
            }
            if let Some(row) = self.rows.remove(&index) {
                release_row_actions(app, window, row);
            }
            let Some(name) = entries.get(index) else {
                continue;
            };
            let row = build_row_actions(
                app,
                window,
                slot,
                index,
                name,
                self.can_delete,
                theme,
                translate,
                intents,
                panel,
            )?;
            self.rows.insert(index, row);
        }
        for row in self.rows.values() {
            row.sync(app)?;
        }
        Ok(())
    }
    fn release(self, app: &mut App, window: WindowId) {
        let Self {
            root,
            add,
            list,
            rows,
            actions,
            ..
        } = self;
        for action in actions.iter() {
            app.off_action(action);
        }
        for row in rows.into_values() {
            release_row_actions(app, window, row);
        }
        list.release(app);
        add.release(app);
        let _ = app.remove_node(window, root);
    }
}
struct RowActions {
    slot: NodeId,
    rename: Button,
    delete: Option<Button>,
    rename_tooltip: Tooltip,
    delete_tooltip: Option<Tooltip>,
}
impl RowActions {
    fn sync(&self, app: &mut App) -> Result<(), EngineError> {
        self.rename.sync(app)?;
        self.rename_tooltip.sync(app);
        if let Some(delete) = &self.delete {
            delete.sync(app)?;
        }
        if let Some(tooltip) = &self.delete_tooltip {
            tooltip.sync(app);
        }
        Ok(())
    }
}
fn build_row(
    tree: &mut NodeTree,
    parent: NodeId,
    index: usize,
    entries: &Rc<Vec<SmolStr>>,
    active: usize,
    theme: &ThemeHandle,
    focus_color: Color,
    current: &SmolStr,
    select_actions: &Rc<Vec<Action>>,
    slots: &Rc<RefCell<BTreeMap<usize, NodeId>>>,
) -> Result<(), EngineError> {
    let (Some(name), Some(select)) = (entries.get(index), select_actions.get(index)) else {
        return Ok(());
    };
    let select = select.clone();
    let current = current.clone();
    let text_theme = theme.clone();
    let row = NodeBuilder::boxed()
        .id(format_smolstr!("{WORKSPACE_MENU_ROW}_{index}"))
        .style(
            StyleBuilder::new()
                .flex_1()
                .min_width_0()
                .height(ROW_HEIGHT)
                .flex_row()
                .items_center()
                .padding_sides(px(0.0), px(0.0), px(0.0), ROW_PADDING_LEFT)
                .build(),
        )
        .a11y(A11yOverride {
            role: Some(A11yRole::Button),
            label: Some(name.clone()),
            actions: Some(vec![A11yAction::Click]),
            ..A11yOverride::default()
        })
        .bind_a11y(move |_| A11yPatch {
            description: (index == active).then(|| current.clone()),
            ..A11yPatch::default()
        })
        .focus_ring(FocusRing::new(px(2.0), px(-2.0), focus_color))
        .on_click(select)
        .build(tree, parent)?;
    NodeBuilder::text(
        name.clone(),
        TextStyle::new(UnifiedSize::Medium.text_size())
            .with_wrap(TextWrap::NoWrap)
            .with_overflow(TextOverflow::Ellipsis, 1),
    )
    .id(format_smolstr!("{WORKSPACE_MENU_ROW}_{index}_LABEL"))
    .style(StyleBuilder::new().flex_1().min_width_0().build())
    .a11y(A11yOverride {
        hidden: true,
        ..A11yOverride::default()
    })
    .bind_style(move |cx| StylePatch {
        foreground: Some(text_theme.role(cx, Role::FgDefault)),
        ..StylePatch::default()
    })
    .build(tree, row)?;
    let actions_node = NodeBuilder::boxed()
        .id(format_smolstr!("{WORKSPACE_MENU_ROW}_{index}_ACTIONS"))
        .style(
            StyleBuilder::new()
                .flex_none()
                .width(ACTIONS_WIDTH)
                .height(ROW_HEIGHT)
                .flex_row()
                .items_center()
                .justify_end()
                .gap(ROW_GAP)
                .padding_sides(px(0.0), ROW_PADDING_RIGHT, px(0.0), px(0.0))
                .build(),
        )
        .tab_stop(false)
        .a11y(A11yOverride {
            role: Some(A11yRole::GenericContainer),
            actions: Some(Vec::new()),
            ..A11yOverride::default()
        })
        .build(tree, parent)?;
    slots.borrow_mut().insert(index, actions_node);
    Ok(())
}
fn build_row_actions(
    app: &mut App,
    window: WindowId,
    slot: NodeId,
    index: usize,
    name: &SmolStr,
    can_delete: bool,
    theme: &ThemeHandle,
    translate: &Translate,
    intents: &Intents,
    panel: &PopupPanel,
) -> Result<RowActions, EngineError> {
    let rename_label = t_smol!(translate, "window.workspace.rename");
    let rename_key = format_smolstr!("{WORKSPACE_MENU_ACTIONS}_{index}_RENAME");
    let rename_intents = Rc::clone(intents);
    let rename_panel = panel.clone();
    let rename_target = name.clone();
    let rename = Button::new(app, theme.clone(), rename_key.clone())
        .ghost()
        .small()
        .icon(IconKind::NotePencil)
        .icon_size(ACTION_ICON_SIZE)
        .a11y_label(rename_label.clone())
        .on_click(move |ctx| {
            choose(
                ctx,
                &rename_intents,
                &rename_panel,
                Intent::RenameWorkspace(rename_target.clone()),
            );
        });
    rename.build(app, window, slot)?;
    let rename_tooltip = Tooltip::new(
        app,
        theme.clone(),
        format_smolstr!("{rename_key}:tooltip"),
        TooltipOptions::default(),
    );
    if let Some(node) = rename.node() {
        rename_tooltip.attach(app, window, node);
    }
    rename_tooltip.set_content(Some(TooltipContent::new(rename_label)));
    let delete = if can_delete {
        let delete_label = t_smol!(translate, "window.workspace.delete");
        let delete_key = format_smolstr!("{WORKSPACE_MENU_ACTIONS}_{index}_DELETE");
        let delete_intents = Rc::clone(intents);
        let delete_panel = panel.clone();
        let delete_target = name.clone();
        let delete = Button::new(app, theme.clone(), delete_key.clone())
            .ghost()
            .small()
            .icon(IconKind::Trash)
            .icon_size(ACTION_ICON_SIZE)
            .a11y_label(delete_label.clone())
            .on_click(move |ctx| {
                choose(
                    ctx,
                    &delete_intents,
                    &delete_panel,
                    Intent::DeleteWorkspace(delete_target.clone()),
                );
            });
        delete.build(app, window, slot)?;
        let delete_tooltip = Tooltip::new(
            app,
            theme.clone(),
            format_smolstr!("{delete_key}:tooltip"),
            TooltipOptions::default(),
        );
        if let Some(node) = delete.node() {
            delete_tooltip.attach(app, window, node);
        }
        delete_tooltip.set_content(Some(TooltipContent::new(delete_label)));
        Some((delete, delete_tooltip))
    } else {
        None
    };
    let (delete, delete_tooltip) = delete.unzip();
    Ok(RowActions {
        slot,
        rename,
        delete,
        rename_tooltip,
        delete_tooltip,
    })
}
fn release_row_actions(app: &mut App, window: WindowId, row: RowActions) {
    let RowActions {
        rename,
        delete,
        rename_tooltip,
        delete_tooltip,
        ..
    } = row;
    rename_tooltip.release(app);
    if let Some(tooltip) = delete_tooltip {
        tooltip.release(app);
    }
    for button in std::iter::once(&rename).chain(delete.iter()) {
        if let Some(node) = button.node() {
            let _ = app.remove_node(window, node);
        }
        button.release(app);
    }
}
fn focused_row(app: &App, window: WindowId, list: &List) -> Option<usize> {
    let focused = app.focused(window)?;
    let mounted = list.mounted_rows(app);
    let tree = app.window(window)?.tree();
    let mut cursor = Some(focused);
    while let Some(node) = cursor {
        if let Some((index, _)) = mounted.iter().find(|(_, row)| *row == node) {
            return Some(*index);
        }
        cursor = tree.get(node).ok()?.parent();
    }
    None
}
fn choose(ctx: &mut ActionCtx<'_>, intents: &Intents, panel: &PopupPanel, intent: Intent) {
    ui::report(ctx, intents, intent);
    panel.close(ctx.app_mut());
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn the_popup_panel_id_matches_the_panel_key_convention() {
        assert_eq!(format_smolstr!("{PANEL_KEY}:panel"), WORKSPACE_MENU_PANEL);
    }
}
