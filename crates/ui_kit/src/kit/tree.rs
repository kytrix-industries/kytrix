use std::{cell::RefCell, collections::BTreeSet, rc::Rc};

use smol_str::{SmolStr, format_smolstr};
use ui_core::{
    a11y::{A11yOverride, A11yPatch, A11yRole},
    app::App,
    error::EngineError,
    event::{Action, KeyBinding, KeyCode, Modifiers},
    focus::behavior::FocusBehavior,
    interaction::{ActionCtx, ItemAlign},
    math::{LogicalPx, px},
    node::{
        builder::NodeBuilder,
        id::NodeId,
        signal::{Signal, SignalScope},
        tree::NodeTree,
    },
    paint::{style::StylePatch, style_builder::StyleBuilder},
    text::TextStylePatch,
    window::WindowId,
};

use crate::{
    kit::list::{List, ListOptions, RowFocus, RowHeight, SelectionMode},
    theme::{handle::ThemeHandle, role::Role},
};

#[derive(Clone, Debug, PartialEq)]
pub struct TreeItem {
    pub id: SmolStr,
    pub label: SmolStr,
    pub disabled: bool,
    pub children: Vec<TreeItem>,
}

impl TreeItem {
    #[must_use]
    pub fn new(id: impl Into<SmolStr>, label: impl Into<SmolStr>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            disabled: false,
            children: Vec::new(),
        }
    }

    #[must_use]
    pub fn child(mut self, child: Self) -> Self {
        self.children.push(child);
        self
    }

    #[must_use]
    pub fn disabled(mut self) -> Self {
        self.disabled = true;
        self
    }

    #[must_use]
    pub fn is_folder(&self) -> bool {
        !self.children.is_empty()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FlatRow {
    pub id: SmolStr,
    pub label: SmolStr,
    pub depth: usize,
    pub folder: bool,
    pub expanded: bool,
    pub disabled: bool,
    pub parent: Option<SmolStr>,
}

impl FlatRow {
    #[must_use]
    pub fn indent_depth(&self) -> usize {
        if self.folder {
            self.depth
        } else {
            self.depth + 1
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct TreeState {
    roots: Vec<TreeItem>,
    expanded: BTreeSet<SmolStr>,
}

impl TreeState {
    #[must_use]
    pub fn new(roots: impl IntoIterator<Item = TreeItem>) -> Self {
        Self {
            roots: roots.into_iter().collect(),
            expanded: BTreeSet::new(),
        }
    }

    #[must_use]
    pub fn roots(&self) -> &[TreeItem] {
        &self.roots
    }

    #[must_use]
    pub fn expanded(&self) -> &BTreeSet<SmolStr> {
        &self.expanded
    }

    #[must_use]
    pub fn is_expanded(&self, id: &str) -> bool {
        self.expanded.contains(id)
    }

    pub fn toggle(&mut self, id: &str) -> bool {
        if self
            .find(id)
            .is_none_or(|item| !item.is_folder() || item.disabled)
        {
            return false;
        }
        if !self.expanded.remove(id) {
            self.expanded.insert(SmolStr::new(id));
        }
        true
    }

    #[must_use]
    pub fn is_disabled(&self, id: &str) -> bool {
        self.find(id).is_some_and(|item| item.disabled)
    }

    pub fn expand(&mut self, id: &str) -> bool {
        if self
            .find(id)
            .is_none_or(|item| !item.is_folder() || item.disabled)
        {
            return false;
        }
        self.expanded.insert(SmolStr::new(id))
    }

    pub fn collapse(&mut self, id: &str) -> bool {
        self.expanded.remove(id)
    }

    pub fn set_all_expanded(&mut self, expanded: bool) {
        self.expanded.clear();
        if expanded {
            let mut ids = Vec::new();
            collect_folder_ids(&self.roots, &mut ids);
            self.expanded.extend(ids);
        }
    }

    fn find(&self, id: &str) -> Option<&TreeItem> {
        fn walk<'a>(items: &'a [TreeItem], id: &str) -> Option<&'a TreeItem> {
            for item in items {
                if item.id == id {
                    return Some(item);
                }
                if let Some(found) = walk(&item.children, id) {
                    return Some(found);
                }
            }
            None
        }
        walk(&self.roots, id)
    }

    #[must_use]
    pub fn rows(&self) -> Vec<FlatRow> {
        let mut rows = Vec::new();
        fn walk(
            items: &[TreeItem],
            depth: usize,
            parent: Option<&SmolStr>,
            expanded: &BTreeSet<SmolStr>,
            rows: &mut Vec<FlatRow>,
        ) {
            for item in items {
                let expanded_item = item.is_folder() && expanded.contains(&item.id);
                rows.push(FlatRow {
                    id: item.id.clone(),
                    label: item.label.clone(),
                    depth,
                    folder: item.is_folder(),
                    expanded: expanded_item,
                    disabled: item.disabled,
                    parent: parent.cloned(),
                });
                if expanded_item {
                    walk(&item.children, depth + 1, Some(&item.id), expanded, rows);
                }
            }
        }
        walk(&self.roots, 0, None, &self.expanded, &mut rows);
        rows
    }

    pub fn apply_key(&mut self, selected: Option<usize>, key: TreeKey) -> KeyOutcome {
        let rows = self.rows();
        if rows.is_empty() {
            return KeyOutcome::None;
        }
        let Some(current) = selected.map(|index| index.min(rows.len() - 1)) else {
            return match key {
                TreeKey::Down | TreeKey::Home => rows
                    .iter()
                    .position(|candidate| !candidate.disabled)
                    .map_or(KeyOutcome::None, KeyOutcome::Select),
                TreeKey::Up | TreeKey::End => rows
                    .iter()
                    .rposition(|candidate| !candidate.disabled)
                    .map_or(KeyOutcome::None, KeyOutcome::Select),
                TreeKey::Left | TreeKey::Right | TreeKey::Enter => KeyOutcome::None,
            };
        };
        let row = &rows[current];
        if row.disabled && matches!(key, TreeKey::Left | TreeKey::Right | TreeKey::Enter) {
            return KeyOutcome::None;
        }
        match key {
            TreeKey::Up => KeyOutcome::Select(step_over_disabled(&rows, current, false)),
            TreeKey::Down => KeyOutcome::Select(step_over_disabled(&rows, current, true)),
            TreeKey::Right => {
                if row.folder {
                    if row.expanded {
                        KeyOutcome::Select(step_over_disabled(&rows, current, true))
                    } else if self.expand(&row.id) {
                        KeyOutcome::Toggle { row: current }
                    } else {
                        KeyOutcome::None
                    }
                } else {
                    KeyOutcome::None
                }
            }
            TreeKey::Left => {
                if row.folder && row.expanded {
                    if self.collapse(&row.id) {
                        KeyOutcome::Toggle { row: current }
                    } else {
                        KeyOutcome::None
                    }
                } else if let Some(parent) = row.parent.as_deref() {
                    let parent_row = rows.iter().position(|candidate| candidate.id == parent);
                    parent_row.map_or(KeyOutcome::None, KeyOutcome::Select)
                } else {
                    KeyOutcome::Select(current)
                }
            }
            TreeKey::Enter => {
                if row.folder && self.toggle(&row.id) {
                    KeyOutcome::Toggle { row: current }
                } else {
                    KeyOutcome::None
                }
            }
            TreeKey::Home => rows
                .iter()
                .position(|candidate| !candidate.disabled)
                .map_or(KeyOutcome::None, KeyOutcome::Select),
            TreeKey::End => rows
                .iter()
                .rposition(|candidate| !candidate.disabled)
                .map_or(KeyOutcome::None, KeyOutcome::Select),
        }
    }
}

fn step_over_disabled(rows: &[FlatRow], current: usize, forward: bool) -> usize {
    if forward {
        (current + 1..rows.len())
            .find(|index| !rows[*index].disabled)
            .unwrap_or(current)
    } else {
        (0..current)
            .rev()
            .find(|index| !rows[*index].disabled)
            .unwrap_or(current)
    }
}

fn collect_folder_ids(items: &[TreeItem], ids: &mut Vec<SmolStr>) {
    for item in items {
        if item.is_folder() {
            ids.push(item.id.clone());
            collect_folder_ids(&item.children, ids);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TreeKey {
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    Enter,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyOutcome {
    Select(usize),
    Toggle { row: usize },
    None,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TreeOptions {
    pub row_height: LogicalPx,
    pub indent: LogicalPx,
    pub selection: SelectionMode,
    pub scrollbar: bool,
}

impl Default for TreeOptions {
    fn default() -> Self {
        Self {
            row_height: px(30.0),
            indent: px(12.0),
            selection: SelectionMode::Single,
            scrollbar: true,
        }
    }
}

impl TreeOptions {
    #[must_use]
    pub fn row_height(mut self, row_height: LogicalPx) -> Self {
        self.row_height = row_height.max(px(1.0));
        self
    }

    #[must_use]
    pub fn indent(mut self, indent: LogicalPx) -> Self {
        self.indent = indent.max(LogicalPx::ZERO);
        self
    }
}

struct TreeInner {
    key: SmolStr,
    scope: SignalScope,
    state: Signal<TreeState>,
    flat: Rc<RefCell<Vec<FlatRow>>>,
    list: List,
    geometry: RefCell<TreeGeometry>,
    window: RefCell<Option<WindowId>>,
    actions: TreeActions,
}

struct TreeActions {
    left: Action,
    right: Action,
}

#[derive(Default)]
struct TreeGeometry {
    outer: Option<NodeId>,
}

#[derive(Clone)]
pub struct Tree {
    inner: Rc<TreeInner>,
}

impl Tree {
    pub fn new(
        app: &mut App,
        theme: ThemeHandle,
        key: impl Into<SmolStr>,
        roots: impl IntoIterator<Item = TreeItem>,
        options: TreeOptions,
    ) -> Self {
        let key = key.into();
        let scope = app.signal_scope();
        let state = TreeState::new(roots);
        let flat = Rc::new(RefCell::new(state.rows()));
        let signal = app.signal_scoped(scope, state);
        let key_list = key.clone();
        let theme_list = theme.clone();
        let flat_rows = flat.clone();
        let row_state = signal;
        let list = List::new(
            app,
            theme,
            format_smolstr!("{key_list}:rows"),
            ListOptions {
                row_height: RowHeight::Fixed(options.row_height),
                overscan: 2,
                selection: options.selection,
                capacity: None,
                reverse: false,
                keep_on_newest: false,
                padding_x: px(6.0),
                padding_y: px(2.0),
                row_stretch: false,
                scrollbar: options.scrollbar,
                scroll_tab_stops: true,
                separator: false,
                content_width: None,
            },
            move |tree, parent, index| {
                let Some(row) = flat_rows.borrow().get(index).cloned() else {
                    return Ok(());
                };
                build_row(tree, parent, &row, &theme_list, row_state, options)?;
                Ok(())
            },
        );
        list.set_rows_focus(FocusBehavior::Programmatic);
        let count = flat.borrow().len();
        list.set_initial_count(app, count);
        let disabled = disabled_rows(&flat.borrow());
        list.set_disabled_rows(disabled);
        let flat_a11y = flat.clone();
        list.set_row_a11y(move |_cx, index| {
            let flat = flat_a11y.borrow();
            let Some(row) = flat.get(index) else {
                return A11yPatch::default();
            };
            A11yPatch {
                role: Some(A11yRole::TreeItem),
                label: Some(row.label.clone()),
                level: Some(row.depth),
                expanded: row.folder.then_some(row.expanded),
                ..A11yPatch::default()
            }
        });
        let inner = TreeInner {
            list,
            scope,
            state: signal,
            flat,
            geometry: RefCell::new(TreeGeometry::default()),
            window: RefCell::new(None),
            actions: TreeActions {
                left: Action::Custom(format_smolstr!("{key}.left")),
                right: Action::Custom(format_smolstr!("{key}.right")),
            },
            key,
        };
        let this = Self {
            inner: Rc::new(inner),
        };
        let tree = this.clone();
        this.inner.list.on_activate(move |app, row| {
            let _ = tree.toggle_row(app, row);
        });
        this
    }

    #[must_use]
    pub fn key(&self) -> &str {
        &self.inner.key
    }

    #[must_use]
    pub fn list(&self) -> &List {
        &self.inner.list
    }

    pub fn build(&self, tree: &mut NodeTree, parent: NodeId) -> Result<NodeId, EngineError> {
        let count = self.inner.list.count_signal();
        let outer = NodeBuilder::boxed()
            .id(format_smolstr!("{}:tree", self.inner.key))
            .style(
                StyleBuilder::new()
                    .relative()
                    .size_full()
                    .min_width_0()
                    .min_height_0()
                    .overflow_hidden()
                    .build(),
            )
            .a11y(A11yOverride {
                role: Some(A11yRole::Tree),
                ..A11yOverride::default()
            })
            .bind_a11y(move |cx| A11yPatch {
                size_of_set: Some(*cx.read(&count)),
                ..A11yPatch::default()
            })
            .build(tree, parent)?;
        self.inner.list.build(tree, outer)?;
        self.inner.geometry.borrow_mut().outer = Some(outer);
        Ok(outer)
    }

    pub fn attach(&self, app: &mut App, window: WindowId) -> Result<(), EngineError> {
        self.inner.list.attach(app, window)?;
        *self.inner.window.borrow_mut() = Some(window);
        self.bind_keys(app)?;
        Ok(())
    }

    pub fn mount(
        &self,
        app: &mut App,
        window: WindowId,
        parent: NodeId,
    ) -> Result<NodeId, EngineError> {
        let outer = {
            let Some(target) = app.window_mut(window) else {
                return Err(EngineError::UnknownWindow { window });
            };
            self.build(target.tree_mut(), parent)?
        };
        self.attach(app, window)?;
        Ok(outer)
    }

    pub fn bind_keys(&self, app: &mut App) -> Result<(), EngineError> {
        let (Some(window), Some(viewport)) =
            (*self.inner.window.borrow(), self.inner.list.viewport_node())
        else {
            return Ok(());
        };
        let keys = [
            (
                KeyCode::ArrowLeft,
                self.inner.actions.left.clone(),
                TreeKey::Left,
            ),
            (
                KeyCode::ArrowRight,
                self.inner.actions.right.clone(),
                TreeKey::Right,
            ),
        ];
        for (code, action, key) in keys {
            app.bind_key_scoped(
                window,
                viewport,
                KeyBinding {
                    key: code,
                    modifiers: Modifiers::empty(),
                    action: action.clone(),
                },
            )?;
            let tree = self.clone();
            app.set_action_handler(window, viewport, action, move |ctx| {
                tree.on_key(ctx, key);
            })
            .map_err(|_| EngineError::StaleNode { node: viewport })?;
        }
        Ok(())
    }

    pub fn release(&self, app: &mut App) -> usize {
        if let (Some(window), Some(viewport)) =
            (*self.inner.window.borrow(), self.inner.list.viewport_node())
        {
            app.unbind_scope_keys(window, viewport);
            for action in [&self.inner.actions.left, &self.inner.actions.right] {
                let _ = app.clear_action_handler(window, viewport, action);
            }
        }
        self.inner.list.release(app) + app.release_scope(self.inner.scope)
    }

    pub fn toggle_row(&self, app: &mut App, row: usize) -> Result<bool, EngineError> {
        let Some(flat) = self.inner.flat.borrow().get(row).cloned() else {
            return Ok(false);
        };
        if flat.disabled || !flat.folder {
            return Ok(false);
        }
        let mut state = app.read_with(&self.inner.state, TreeState::clone);
        if !state.toggle(&flat.id) {
            return Ok(false);
        }
        self.rebuild_rows(app, state)
    }

    pub fn toggle(&self, app: &mut App, id: &str) -> Result<bool, EngineError> {
        let mut state = app.read_with(&self.inner.state, TreeState::clone);
        if state.is_disabled(id) || !state.toggle(id) {
            return Ok(false);
        }
        self.rebuild_rows(app, state)
    }

    pub fn set_roots(
        &self,
        app: &mut App,
        roots: impl IntoIterator<Item = TreeItem>,
    ) -> Result<(), EngineError> {
        let focused = self.focused_row_id(app);
        let state = TreeState::new(roots);
        let rows = state.rows();
        let count = rows.len();
        let disabled = disabled_rows(&rows);
        *self.inner.flat.borrow_mut() = rows;
        self.inner.list.set_disabled_rows(disabled);
        app.write(&self.inner.state, state);
        self.inner.list.replace_items(app, count)?;
        self.restore_row_focus(app, focused)
    }

    fn rebuild_rows(&self, app: &mut App, state: TreeState) -> Result<bool, EngineError> {
        let focused = self.focused_row_id(app);
        let rows = state.rows();
        let count = rows.len();
        let disabled = disabled_rows(&rows);
        *self.inner.flat.borrow_mut() = rows;
        self.inner.list.set_disabled_rows(disabled);
        app.write(&self.inner.state, state);
        self.inner.list.replace_count(app, count)?;
        self.restore_row_focus(app, focused)?;
        Ok(true)
    }

    fn focused_row_id(&self, app: &App) -> Option<SmolStr> {
        let index = self.inner.list.focused_row(app)?;
        self.inner
            .flat
            .borrow()
            .get(index)
            .map(|row| row.id.clone())
    }

    fn restore_row_focus(&self, app: &mut App, id: Option<SmolStr>) -> Result<(), EngineError> {
        let (Some(id), Some(window), Some(viewport)) = (
            id,
            *self.inner.window.borrow(),
            self.inner.list.viewport_node(),
        ) else {
            return Ok(());
        };
        let index = self.inner.flat.borrow().iter().position(|row| row.id == id);
        let focused = match index {
            Some(index) => self.inner.list.focus_row(app, index)?,
            None => RowFocus::Rejected,
        };
        if focused == RowFocus::Rejected {
            app.set_focus(window, Some(viewport));
        }
        Ok(())
    }

    #[must_use]
    pub fn state(&self, app: &App) -> TreeState {
        app.read_with(&self.inner.state, TreeState::clone)
    }

    #[must_use]
    pub fn rows(&self) -> Vec<FlatRow> {
        self.inner.flat.borrow().clone()
    }

    #[must_use]
    pub fn is_expanded(&self, app: &App, id: &str) -> bool {
        app.read_with(&self.inner.state, |state| state.is_expanded(id))
    }

    #[must_use]
    pub fn selected_row(&self, app: &App) -> Option<usize> {
        self.inner.list.selection(app).first()
    }

    #[must_use]
    pub fn selected(&self, app: &App) -> Option<SmolStr> {
        let row = self.selected_row(app)?;
        self.inner.flat.borrow().get(row).map(|row| row.id.clone())
    }

    pub fn select_row(&self, app: &mut App, row: usize) -> Result<(), EngineError> {
        self.inner.list.select(app, Some(row));
        self.inner.list.scroll_to_item(app, row, ItemAlign::Nearest)
    }

    pub fn handle_key(&self, app: &mut App, key: TreeKey) -> Result<(), EngineError> {
        let current = self
            .inner
            .list
            .focused_row(app)
            .or_else(|| self.selected_row(app));
        let mut state = app.read_with(&self.inner.state, TreeState::clone);
        let outcome = state.apply_key(current, key);
        match outcome {
            KeyOutcome::None => Ok(()),
            KeyOutcome::Select(row) => {
                self.inner.list.select(app, Some(row));
                self.inner.list.focus_row(app, row)?;
                Ok(())
            }
            KeyOutcome::Toggle { row } => {
                self.rebuild_rows(app, state)?;
                self.inner.list.select(app, Some(row));
                self.inner.list.focus_row(app, row)?;
                Ok(())
            }
        }
    }

    pub fn sync(&self, app: &mut App) -> Result<bool, EngineError> {
        self.inner.list.sync(app)
    }

    #[must_use]
    pub fn outer_node(&self) -> Option<NodeId> {
        self.inner.geometry.borrow().outer
    }

    fn on_key(&self, ctx: &mut ActionCtx<'_>, key: TreeKey) {
        let window = ctx.window();
        let Some(viewport) = self.inner.list.viewport_node() else {
            return;
        };
        let Some(focused) = ctx.app_mut().focus(window).node else {
            return;
        };
        let in_scope = ctx
            .app_mut()
            .window(window)
            .is_some_and(|target| target.tree().is_ancestor(viewport, focused));
        if !in_scope {
            return;
        }
        let _ = self.handle_key(ctx.app_mut(), key);
    }
}

fn disabled_rows(rows: &[FlatRow]) -> Vec<usize> {
    rows.iter()
        .enumerate()
        .filter(|(_, row)| row.disabled)
        .map(|(index, _)| index)
        .collect()
}

fn build_row(
    tree: &mut NodeTree,
    parent: NodeId,
    row: &FlatRow,
    theme: &ThemeHandle,
    state: Signal<TreeState>,
    options: TreeOptions,
) -> Result<(), EngineError> {
    let line_height = (options.row_height - 4.0).max(px(1.0));
    for _ in 0..row.indent_depth() {
        let slot = NodeBuilder::boxed()
            .style(
                StyleBuilder::new()
                    .flex_row()
                    .items_center()
                    .justify_center()
                    .width(options.indent)
                    .flex_none()
                    .build(),
            )
            .build(tree, parent)?;
        let line_theme = theme.clone();
        NodeBuilder::boxed()
            .style(
                StyleBuilder::new()
                    .width(px(1.0))
                    .height(line_height)
                    .flex_none()
                    .build(),
            )
            .bind_style(move |cx| StylePatch {
                background: Some(line_theme.role(cx, Role::LineDivider)),
                ..StylePatch::default()
            })
            .build(tree, slot)?;
    }
    if row.folder {
        let caret_theme = theme.clone();
        let id = row.id.clone();
        NodeBuilder::text(
            SmolStr::new_static("▸"),
            TextStylePatch::new(theme.tokens().small.font_size),
        )
        .a11y(A11yOverride {
            hidden: true,
            ..A11yOverride::default()
        })
        .bind_text(move |cx| {
            let state = cx.read(&state);
            let expanded = state.is_expanded(&id);
            if expanded {
                SmolStr::new_static("▾")
            } else {
                SmolStr::new_static("▸")
            }
        })
        .bind_style(move |cx| StylePatch {
            foreground: Some(caret_theme.role(cx, Role::FgMuted)),
            ..StylePatch::default()
        })
        .build(tree, parent)?;
    } else {
        NodeBuilder::boxed()
            .style(
                StyleBuilder::new()
                    .width(theme.tokens().small.icon_size)
                    .flex_none()
                    .build(),
            )
            .build(tree, parent)?;
    }
    let label_theme = theme.clone();
    let disabled = row.disabled;
    NodeBuilder::text(
        row.label.clone(),
        TextStylePatch::new(theme.tokens().medium.font_size),
    )
    .a11y(A11yOverride {
        hidden: true,
        ..A11yOverride::default()
    })
    .bind_style(move |cx| StylePatch {
        foreground: Some(label_theme.role(
            cx,
            if disabled {
                Role::FgDisabled
            } else {
                Role::FgDefault
            },
        )),
        ..StylePatch::default()
    })
    .build(tree, parent)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use ui_core::math::px;

    use super::{FlatRow, KeyOutcome, TreeItem, TreeKey, TreeOptions, TreeState};

    fn folders() -> Vec<TreeItem> {
        vec![
            TreeItem::new("first", "first").child(TreeItem::new("first/a", "a")),
            TreeItem::new("leaf", "leaf"),
            TreeItem::new("last", "last").child(TreeItem::new("last/a", "a")),
        ]
    }

    fn labels(state: &TreeState) -> Vec<String> {
        state
            .rows()
            .into_iter()
            .map(|row| row.label.to_string())
            .collect()
    }

    #[test]
    fn a_folded_tree_shows_only_its_roots() {
        let state = TreeState::new(folders());
        assert_eq!(labels(&state), ["first", "leaf", "last"]);
        let rows = state.rows();
        assert_eq!(rows[0].depth, 0);
        assert!(rows[0].folder);
        assert!(!rows[0].expanded);
        assert_eq!(rows[0].indent_depth(), 0);
        assert_eq!(rows[1].indent_depth(), 1, "叶子比同级文件夹多缩进一格");
    }

    #[test]
    fn expanding_and_collapsing_changes_the_visible_rows() {
        let mut state = TreeState::new(folders());
        assert!(state.expand("first"));
        assert_eq!(labels(&state), ["first", "a", "leaf", "last"]);
        assert_eq!(state.rows()[1].depth, 1);
        assert_eq!(state.rows()[1].parent.as_deref(), Some("first"));
        assert!(state.collapse("first"));
        assert_eq!(labels(&state), ["first", "leaf", "last"]);
        assert!(!state.collapse("first"), "已折叠再折叠是 no-op");
        assert!(!state.expand("leaf"), "叶子不能展开");
        assert!(!state.toggle("leaf"), "叶子不能切换");
        assert!(state.toggle("last"));
        assert_eq!(labels(&state), ["first", "leaf", "last", "a"]);
    }

    #[test]
    fn keyboard_navigation_moves_expands_and_collapses() {
        let mut state = TreeState::new(folders());
        assert_eq!(
            state.apply_key(None, TreeKey::Down),
            KeyOutcome::Select(0),
            "无当前行时 ↓ 落到首个可聚焦行"
        );
        assert_eq!(
            state.apply_key(None, TreeKey::Up),
            KeyOutcome::Select(2),
            "无当前行时 ↑ 落到末个可聚焦行"
        );
        assert_eq!(
            state.apply_key(None, TreeKey::Enter),
            KeyOutcome::None,
            "无当前行时回车无目标"
        );
        assert_eq!(
            state.apply_key(Some(0), TreeKey::Down),
            KeyOutcome::Select(1)
        );
        assert_eq!(
            state.apply_key(Some(2), TreeKey::Down),
            KeyOutcome::Select(2),
            "末行不越界"
        );
        assert_eq!(state.apply_key(Some(1), TreeKey::Up), KeyOutcome::Select(0));
        assert_eq!(
            state.apply_key(Some(2), TreeKey::Home),
            KeyOutcome::Select(0),
            "Home 到首行"
        );
        assert_eq!(
            state.apply_key(Some(0), TreeKey::End),
            KeyOutcome::Select(2),
            "End 到末行"
        );

        assert_eq!(
            state.apply_key(Some(0), TreeKey::Right),
            KeyOutcome::Toggle { row: 0 },
            "折叠的文件夹右键展开"
        );
        let rows = state.rows();
        assert_eq!(rows.len(), 4);
        assert_eq!(
            state.apply_key(Some(0), TreeKey::Right),
            KeyOutcome::Select(1),
            "已展开的文件夹右键选到第一个子节点"
        );
        assert_eq!(
            state.apply_key(Some(1), TreeKey::Left),
            KeyOutcome::Select(0),
            "子节点左键选父节点"
        );
        assert_eq!(
            state.apply_key(Some(0), TreeKey::Left),
            KeyOutcome::Toggle { row: 0 },
            "展开的文件夹左键折叠"
        );
        assert_eq!(
            state.apply_key(Some(0), TreeKey::Enter),
            KeyOutcome::Toggle { row: 0 }
        );
        assert_eq!(
            state.apply_key(Some(1), TreeKey::Enter),
            KeyOutcome::None,
            "叶子回车无动作"
        );
    }

    #[test]
    fn right_on_a_leaf_is_a_no_op() {
        let mut state = TreeState::new(folders());
        assert_eq!(
            state.apply_key(Some(1), TreeKey::Right),
            KeyOutcome::None,
            "叶子上的右键不移动选中（常见树语义）"
        );
        assert_eq!(state.rows().len(), 3, "行表不变");
    }

    #[test]
    fn disabled_rows_are_skipped_and_do_not_toggle() {
        let mut state = TreeState::new(vec![
            TreeItem::new("first", "first").child(TreeItem::new("first/a", "a")),
            TreeItem::new("disabled", "disabled").disabled(),
            TreeItem::new("disabled-folder", "disabled-folder")
                .child(TreeItem::new("disabled-folder/a", "a"))
                .disabled(),
            TreeItem::new("leaf", "leaf"),
        ]);
        assert_eq!(
            state.apply_key(Some(0), TreeKey::Down),
            KeyOutcome::Select(3),
            "下移跳过禁用行"
        );
        assert_eq!(
            state.apply_key(Some(3), TreeKey::Up),
            KeyOutcome::Select(0),
            "上移跳过禁用行"
        );
        assert_eq!(
            state.apply_key(Some(3), TreeKey::Home),
            KeyOutcome::Select(0),
            "Home 跳过禁用行"
        );
        assert_eq!(
            state.apply_key(Some(0), TreeKey::End),
            KeyOutcome::Select(3),
            "End 落末个可用行"
        );
        assert_eq!(
            state.apply_key(Some(2), TreeKey::Enter),
            KeyOutcome::None,
            "禁用文件夹不能展开"
        );
        assert_eq!(
            state.apply_key(Some(2), TreeKey::Right),
            KeyOutcome::None,
            "禁用行不响应右键"
        );
        assert!(!state.toggle("disabled-folder"), "禁用文件夹不能切换");
        assert!(!state.is_expanded("disabled-folder"));
        assert!(state.is_disabled("disabled"));
        assert!(!state.is_disabled("leaf"));
    }

    #[test]
    fn indent_depth_and_folder_flags_survive_flattening() {
        let mut state =
            TreeState::new(vec![TreeItem::new("root", "root").child(
                TreeItem::new("mid", "mid").child(TreeItem::new("leaf", "leaf")),
            )]);
        state.set_all_expanded(true);
        let rows: Vec<FlatRow> = state.rows();
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[2].depth, 2);
        assert_eq!(rows[2].parent.as_deref(), Some("mid"));
        assert!(!rows[2].folder);
        assert_eq!(rows[2].indent_depth(), 3);
        state.set_all_expanded(false);
        assert_eq!(state.rows().len(), 1);
    }

    #[test]
    fn options_default_to_a_compact_single_selection_tree() {
        let options = TreeOptions::default();
        assert_eq!(options.row_height, px(30.0));
        assert_eq!(options.indent, px(12.0));
        assert!(options.scrollbar);
        assert_eq!(options.selection, crate::kit::list::SelectionMode::Single);
    }
}

#[cfg(test)]
mod ui_tests {
    use smol_str::{SmolStr, format_smolstr};
    use ui_core::{
        a11y::A11yRole,
        event::{Action, Event, InputEvent, KeyCode, Modifiers, PointerButton},
        focus::{behavior::FocusBehavior, record::FocusOrigin},
        interaction::ScrollConfig,
        math::{LogicalPx, LogicalSize, px},
        node::{builder::NodeBuilder, tree::NodeKind},
        paint::style_builder::StyleBuilder,
        test_support::{a11y::assert_incremental_within, app::TestApp},
    };

    use super::{Tree, TreeItem, TreeOptions};
    use crate::{
        kit::test_support::{
            A11yUpdates, a11y_id, a11y_of, assert_single_parent_per_node, frame_a11y, full_a11y,
        },
        theme::{appearance::Appearance, handle::ThemeHandle, resolved::Theme, role::Role},
    };

    struct Harness {
        app: TestApp,
        tree: Tree,
        theme: ThemeHandle,
    }

    fn items() -> Vec<TreeItem> {
        vec![
            TreeItem::new("first", "first").child(TreeItem::new("first/a", "a")),
            TreeItem::new("leaf", "leaf"),
            TreeItem::new("last", "last").child(TreeItem::new("last/a", "a")),
        ]
    }

    fn harness() -> Harness {
        harness_with(items())
    }

    fn harness_with(items: Vec<TreeItem>) -> Harness {
        let mut app = TestApp::new();
        let theme = ThemeHandle::new(app.app_mut(), Appearance::Light);
        let tree = Tree::new(
            app.app_mut(),
            theme.clone(),
            "tree",
            items,
            TreeOptions::default(),
        );
        let window = app.window_id();
        let root = app.app().window(window).expect("window").tree().root();
        let parent = {
            let tree = app.app_mut().window_mut(window).expect("window").tree_mut();
            NodeBuilder::boxed()
                .style(
                    StyleBuilder::new()
                        .width(px(240.0))
                        .height(px(180.0))
                        .build(),
                )
                .build(tree, root)
                .expect("parent")
        };
        tree.mount(app.app_mut(), window, parent).expect("mount");
        let mut harness = Harness { app, tree, theme };
        settle(&mut harness);
        harness
    }

    fn settle(harness: &mut Harness) {
        for _ in 0..6 {
            let _ = harness.app.drain().expect("frame");
            let _ = harness.tree.sync(harness.app.app_mut()).expect("sync");
        }
        let _ = harness.app.drain().expect("frame");
    }

    fn click_row(harness: &mut Harness, row: usize) -> ui_core::event::InputOutcome {
        let node = harness
            .tree
            .list()
            .row_node(harness.app.app(), row)
            .expect("row");
        let bounds = harness.app.probe().bounds(node).expect("bounds");
        let point = ui_core::math::LogicalPoint::new(
            bounds.origin.x + bounds.size.width / 2.0,
            bounds.origin.y + bounds.size.height / 2.0,
        );
        let _ = harness.app.inject(InputEvent::pointer_down(
            point,
            PointerButton::Primary,
            Modifiers::empty(),
        ));
        harness.app.inject(InputEvent::pointer_up(
            point,
            PointerButton::Primary,
            Modifiers::empty(),
        ))
    }

    fn key(harness: &mut Harness, code: KeyCode) -> ui_core::event::InputOutcome {
        harness
            .app
            .inject(InputEvent::key_down(code, Modifiers::empty()))
    }

    fn row_texts(harness: &Harness, row: usize) -> Vec<SmolStr> {
        let window = harness.app.window_id();
        let tree = harness.app.app().window(window).expect("window").tree();
        let Some(node) = harness.tree.list().row_node(harness.app.app(), row) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        fn walk(
            tree: &ui_core::node::tree::NodeTree,
            node: ui_core::node::id::NodeId,
            out: &mut Vec<SmolStr>,
        ) {
            let Ok(target) = tree.get(node) else {
                return;
            };
            if let NodeKind::Text(content) = target.kind() {
                out.push(content.text.clone());
            }
            for child in tree.children_ids(node) {
                walk(tree, child, out);
            }
        }
        walk(tree, node, &mut out);
        out
    }

    fn focused_row(harness: &Harness) -> Option<usize> {
        harness.tree.list().focused_row(harness.app.app())
    }

    fn focus_events(harness: &mut Harness) -> Vec<Event> {
        harness
            .app
            .app_mut()
            .drain_events()
            .into_iter()
            .map(|(_, event)| event)
            .filter(|event| matches!(event, Event::NodeFocusChanged { .. }))
            .collect()
    }

    fn row_quad_fill(harness: &Harness, row: usize) -> Option<[f32; 4]> {
        let record = harness.app.frame_record();
        let frame = record.frame.as_ref()?;
        let node = harness.tree.list().row_node(harness.app.app(), row)?;
        frame
            .quads
            .iter()
            .find(|quad| quad.node == node)
            .map(|quad| quad.fill.to_array())
    }

    fn settle_idle(harness: &mut Harness) {
        for _ in 0..6 {
            harness.app.advance(std::time::Duration::from_millis(200));
            let _ = harness.app.drain().expect("frame");
            let _ = harness.tree.sync(harness.app.app_mut()).expect("sync");
        }
        harness.app.advance(std::time::Duration::from_millis(200));
        let _ = harness.app.drain().expect("frame");
    }

    #[test]
    fn a_tree_mounts_its_roots_with_carets_and_indentation() {
        let harness = harness();
        assert_eq!(harness.tree.rows().len(), 3, "折叠状态只显示根节点");
        let texts = row_texts(&harness, 0);
        assert!(texts.contains(&SmolStr::new_static("first")), "{texts:?}");
        assert!(texts.contains(&SmolStr::new_static("▸")), "{texts:?}");
        let leaf_texts = row_texts(&harness, 1);
        assert!(leaf_texts.contains(&SmolStr::new_static("leaf")));
        assert!(
            !leaf_texts.contains(&SmolStr::new_static("▸")),
            "叶子没有折叠标：{leaf_texts:?}"
        );
    }

    #[test]
    fn clicking_selects_and_enter_folds_a_folder() {
        let mut harness = harness();
        click_row(&mut harness, 0);
        assert_eq!(
            harness.tree.selected_row(harness.app.app()),
            Some(0),
            "点击选中第一行"
        );
        assert_eq!(
            harness.tree.selected(harness.app.app()),
            Some(SmolStr::new_static("first"))
        );
        assert_eq!(focused_row(&harness), Some(0), "点击同时把真实焦点落到行上");
        key(&mut harness, KeyCode::Enter);
        settle(&mut harness);
        assert!(harness.tree.is_expanded(harness.app.app(), "first"));
        assert_eq!(harness.tree.rows().len(), 4, "展开后多出一行");
        assert_eq!(
            focused_row(&harness),
            Some(0),
            "整批重建行后焦点必须回到同一逻辑行"
        );
        assert_eq!(
            row_texts(&harness, 1),
            vec![SmolStr::new_static("a")],
            "子节点缩进后显示在第二行"
        );
        key(&mut harness, KeyCode::Enter);
        settle(&mut harness);
        assert!(!harness.tree.is_expanded(harness.app.app(), "first"));
        assert_eq!(harness.tree.rows().len(), 3);
        assert_eq!(focused_row(&harness), Some(0), "折叠后焦点仍在该行");
    }

    #[test]
    fn arrow_keys_move_the_selection_and_left_walks_to_the_parent() {
        let mut harness = harness();
        click_row(&mut harness, 0);
        key(&mut harness, KeyCode::ArrowDown);
        assert_eq!(harness.tree.selected_row(harness.app.app()), Some(1));
        assert_eq!(focused_row(&harness), Some(1), "↓ 同时移动真实焦点");
        key(&mut harness, KeyCode::ArrowUp);
        assert_eq!(harness.tree.selected_row(harness.app.app()), Some(0));
        assert_eq!(focused_row(&harness), Some(0), "↑ 同时移动真实焦点");
        key(&mut harness, KeyCode::Enter);
        settle(&mut harness);
        key(&mut harness, KeyCode::ArrowRight);
        assert_eq!(harness.tree.selected_row(harness.app.app()), Some(1));
        assert_eq!(focused_row(&harness), Some(1), "→ 进入首个可聚焦子项");
        assert_eq!(
            harness.tree.selected(harness.app.app()),
            Some(SmolStr::new_static("first/a"))
        );
        key(&mut harness, KeyCode::ArrowLeft);
        assert_eq!(harness.tree.selected_row(harness.app.app()), Some(0));
        assert_eq!(focused_row(&harness), Some(0), "← 回到父项");
        key(&mut harness, KeyCode::ArrowLeft);
        settle(&mut harness);
        assert!(!harness.tree.is_expanded(harness.app.app(), "first"));
        assert_eq!(focused_row(&harness), Some(0), "折叠后焦点仍在折叠的父行");
    }

    #[test]
    fn home_and_end_move_the_focus_to_the_first_and_last_rows() {
        let mut harness = harness();
        click_row(&mut harness, 1);
        key(&mut harness, KeyCode::End);
        assert_eq!(harness.tree.selected_row(harness.app.app()), Some(2));
        assert_eq!(focused_row(&harness), Some(2), "End 落末行");
        key(&mut harness, KeyCode::Home);
        assert_eq!(harness.tree.selected_row(harness.app.app()), Some(0));
        assert_eq!(focused_row(&harness), Some(0), "Home 落首行");
    }

    #[test]
    fn end_home_and_down_land_on_the_ends_when_no_row_is_current() {
        for (code, expected) in [
            (KeyCode::End, 2usize),
            (KeyCode::Home, 0usize),
            (KeyCode::ArrowDown, 0usize),
        ] {
            let mut harness = harness();
            let window = harness.app.window_id();
            let viewport = harness.tree.list().viewport_node().expect("viewport");
            let bounds = harness
                .app
                .probe()
                .bounds(viewport)
                .expect("viewport bounds");
            let point = ui_core::math::LogicalPoint::new(
                bounds.origin.x + bounds.size.width / 2.0,
                bounds.origin.y + bounds.size.height - px(6.0),
            );
            let _ = harness.app.inject(InputEvent::pointer_down(
                point,
                PointerButton::Primary,
                Modifiers::empty(),
            ));
            let _ = harness.app.inject(InputEvent::pointer_up(
                point,
                PointerButton::Primary,
                Modifiers::empty(),
            ));
            assert_eq!(
                harness.app.app().focus(window).node,
                Some(viewport),
                "前置：点击树空白区让 viewport 获焦"
            );
            assert_eq!(focused_row(&harness), None, "前置：无当前行");
            assert_eq!(
                harness.tree.selected_row(harness.app.app()),
                None,
                "前置：空白区点击不选中任何行"
            );
            key(&mut harness, code);
            assert_eq!(
                focused_row(&harness),
                Some(expected),
                "无当前行时 {code:?} 的落点"
            );
            assert_eq!(
                harness.tree.selected_row(harness.app.app()),
                Some(expected),
                "无当前行时 {code:?} 同时写选中"
            );
        }
    }

    #[test]
    fn space_activates_the_focused_folder_like_enter() {
        let mut harness = harness();
        click_row(&mut harness, 0);
        key(&mut harness, KeyCode::Space);
        settle(&mut harness);
        assert!(
            harness.tree.is_expanded(harness.app.app(), "first"),
            "Space 与 Enter 同走引擎 Activate"
        );
        assert_eq!(focused_row(&harness), Some(0));
    }

    #[test]
    fn an_idle_tree_requests_no_frames() {
        let mut harness = harness();
        let mut idle = false;
        for _ in 0..6 {
            harness.app.advance(std::time::Duration::from_millis(200));
            if !harness.app.drain().expect("frame").rendered {
                idle = true;
                break;
            }
        }
        assert!(idle, "静止的树最终不得再出帧（I3）");
        assert!(
            !harness.tree.sync(harness.app.app_mut()).expect("sync"),
            "无变化的 sync 不写状态"
        );
    }

    fn key_on(app: &mut TestApp, code: KeyCode) {
        let _ = app.inject(InputEvent::key_down(code, Modifiers::empty()));
    }

    #[test]
    fn disabled_rows_reject_clicks_selection_and_toggle() {
        let mut harness = harness_with(vec![
            TreeItem::new("first", "first").child(TreeItem::new("first/a", "a")),
            TreeItem::new("disabled", "disabled").disabled(),
            TreeItem::new("disabled-folder", "disabled-folder")
                .child(TreeItem::new("disabled-folder/a", "a"))
                .disabled(),
            TreeItem::new("leaf", "leaf"),
        ]);
        click_row(&mut harness, 1);
        assert_eq!(harness.tree.selected_row(harness.app.app()), None);
        assert_eq!(focused_row(&harness), None, "禁用行不是焦点目标");
        harness
            .tree
            .select_row(harness.app.app_mut(), 2)
            .expect("select");
        assert_eq!(
            harness.tree.selected_row(harness.app.app()),
            None,
            "程序化选中禁用行被拒绝"
        );
        click_row(&mut harness, 0);
        assert_eq!(harness.tree.selected_row(harness.app.app()), Some(0));
        key(&mut harness, KeyCode::ArrowDown);
        assert_eq!(
            harness.tree.selected_row(harness.app.app()),
            Some(3),
            "方向键跳过禁用行"
        );
        assert_eq!(focused_row(&harness), Some(3), "焦点也跳过禁用行");
        key(&mut harness, KeyCode::ArrowUp);
        assert_eq!(harness.tree.selected_row(harness.app.app()), Some(0));
        assert_eq!(focused_row(&harness), Some(0));
        assert!(
            !harness
                .tree
                .toggle(harness.app.app_mut(), "disabled-folder")
                .expect("toggle")
        );
        assert!(
            !harness
                .tree
                .is_expanded(harness.app.app(), "disabled-folder")
        );
    }

    #[test]
    fn a_leading_disabled_row_is_skipped_by_the_tab_entry() {
        let mut harness = harness_with(vec![
            TreeItem::new("disabled", "disabled").disabled(),
            TreeItem::new("leaf", "leaf"),
        ]);
        let window = harness.app.window_id();
        let first = harness
            .tree
            .list()
            .row_node(harness.app.app(), 1)
            .expect("row 1");
        assert_eq!(
            harness.app.app_mut().focus_next(window),
            Some(first),
            "roving 入口只解析可聚焦行：禁用行被跳过"
        );
    }

    #[test]
    fn arrow_keys_are_scoped_to_the_focused_tree_and_leave_other_scroll_containers_alone() {
        let mut app = TestApp::new();
        let window = app.window_id();
        let theme = ThemeHandle::new(app.app_mut(), Appearance::Light);
        let first = Tree::new(
            app.app_mut(),
            theme.clone(),
            "tree-a",
            items(),
            TreeOptions::default(),
        );
        let second = Tree::new(
            app.app_mut(),
            theme,
            "tree-b",
            items(),
            TreeOptions::default(),
        );
        let root = app.app().window(window).expect("window").tree().root();
        for tree in [&first, &second] {
            let parent = {
                let tree_mut = app.app_mut().window_mut(window).expect("window").tree_mut();
                NodeBuilder::boxed()
                    .style(
                        StyleBuilder::new()
                            .width(px(240.0))
                            .height(px(180.0))
                            .build(),
                    )
                    .build(tree_mut, root)
                    .expect("parent")
            };
            tree.mount(app.app_mut(), window, parent).expect("mount");
        }
        let external = {
            let tree = app.app_mut().window_mut(window).expect("window").tree_mut();
            NodeBuilder::boxed()
                .style(
                    StyleBuilder::new()
                        .relative()
                        .width(px(100.0))
                        .height(px(100.0))
                        .overflow_hidden()
                        .build(),
                )
                .focus(FocusBehavior::Tab)
                .on_click(Action::custom("external-scroll-focus"))
                .build(tree, root)
                .expect("external")
        };
        let handle = app
            .app_mut()
            .make_scroll(window, external, ScrollConfig::default())
            .expect("scrollable");
        app.app_mut()
            .set_scroll_content(&handle, LogicalSize::new(px(100.0), px(400.0)))
            .expect("content");
        for _ in 0..4 {
            let _ = app.drain().expect("frame");
            let _ = first.sync(app.app_mut()).expect("sync");
            let _ = second.sync(app.app_mut()).expect("sync");
        }
        let first_viewport = first.list().viewport_node().expect("first viewport");
        let second_viewport = second.list().viewport_node().expect("second viewport");

        assert!(
            app.app_mut().set_focus(window, Some(first_viewport)),
            "第一棵树的 viewport 必须是可聚焦的 Tab 停靠点"
        );
        key_on(&mut app, KeyCode::ArrowDown);
        assert_eq!(
            first.selected_row(app.app()),
            Some(0),
            "无当前行时 ↓ 落到首个可聚焦行"
        );
        assert_eq!(second.selected_row(app.app()), None, "未聚焦的树不动");
        assert_eq!(
            app.app().focus(window).node,
            first.list().row_node(app.app(), 0),
            "方向键必须把真实焦点移进被聚焦的树"
        );

        assert!(
            app.app_mut().set_focus(window, Some(second_viewport)),
            "第二棵树的 viewport 必须是可聚焦的 Tab 停靠点"
        );
        key_on(&mut app, KeyCode::ArrowDown);
        assert_eq!(second.selected_row(app.app()), Some(0));
        assert_eq!(first.selected_row(app.app()), Some(0), "第一棵树保持不动");
        assert_eq!(
            app.app().focus(window).node,
            second.list().row_node(app.app(), 0),
            "焦点只落在被聚焦的树"
        );

        assert!(
            app.app_mut().set_focus(window, Some(external)),
            "外部滚动容器必须是可聚焦的 Tab 停靠点"
        );
        key_on(&mut app, KeyCode::ArrowDown);
        let offset = app
            .app()
            .scroll_state(&handle)
            .expect("scroll state")
            .offset
            .y;
        assert!(
            offset > px(0.0),
            "树的实例级绑定不得吞掉其它控件的默认方向键滚动（offset={offset}）"
        );
        assert_eq!(first.selected_row(app.app()), Some(0));
        assert_eq!(second.selected_row(app.app()), Some(0));
    }

    #[test]
    fn tree_items_declare_tree_semantics_to_a11y() {
        let mut harness = harness();
        harness.app.enable_a11y_capture();
        let _ = harness.app.drain().expect("frame");
        harness.app.assert_a11y_contract();
        let outer = harness.tree.outer_node().expect("tree node");
        let viewport = harness.tree.list().viewport_node().expect("viewport");
        let row0 = harness
            .tree
            .list()
            .row_node(harness.app.app(), 0)
            .expect("row 0");
        {
            let snapshot = harness.app.a11y().expect("a11y snapshot");
            let tree = a11y_of(snapshot, outer);
            assert_eq!(tree.role, A11yRole::Tree);
            assert_eq!(tree.size_of_set, Some(3), "集合大小 = 可见行数");
            let row = a11y_of(snapshot, row0);
            assert_eq!(row.role, A11yRole::TreeItem);
            assert_eq!(row.label_text(), Some("first"));
            assert_eq!(
                row.level,
                Some(0),
                "根层级 0（AccessKit 的 level 是 0-based）"
            );
            assert_eq!(row.expanded, Some(false), "文件夹行宣告折叠态");
            assert_eq!(
                row.parent,
                Some(tree.id),
                "树项的 a11y 父是 Tree（行窗口只是布局包裹层）"
            );
            let window = a11y_of(snapshot, viewport);
            assert_eq!(
                window.role,
                A11yRole::GenericContainer,
                "集合行窗口不得再自动声明 List（否则 AT 读到「树里套列表」）"
            );
            assert!(window.children.is_empty(), "行窗口不得再列树项");
            assert!(
                snapshot.nodes().iter().any(|node| node.hidden),
                "装饰文本必须 hidden"
            );
            for node in snapshot.visible_nodes_in_batch() {
                if let Some(text) = node.value.as_deref() {
                    assert!(
                        !text.contains('▸') && !text.contains('▾'),
                        "折叠标不得作为可见文本进 a11y：{text:?}"
                    );
                }
            }
        }
        click_row(&mut harness, 0);
        key(&mut harness, KeyCode::Enter);
        settle(&mut harness);
        let snapshot = full_a11y(&mut harness.app);
        assert_single_parent_per_node(&snapshot);
        let outer_id = a11y_id(&snapshot, outer);
        let row0 = harness
            .tree
            .list()
            .row_node(harness.app.app(), 0)
            .expect("row 0");
        let first = a11y_of(&snapshot, row0);
        assert_eq!(first.selected, Some(true));
        assert_eq!(first.expanded, Some(true), "展开后折叠态更新");
        let child_row = harness
            .tree
            .list()
            .row_node(harness.app.app(), 1)
            .expect("child row");
        let child = a11y_of(&snapshot, child_row);
        assert_eq!(child.role, A11yRole::TreeItem);
        assert_eq!(child.label_text(), Some("a"));
        assert_eq!(child.level, Some(1), "子节点层级 = 1");
        assert_eq!(
            child.parent,
            Some(outer_id),
            "扁平化虚拟树：子项仍是 Tree 的直接子节点（层级走 aria-level）"
        );
        assert_eq!(
            a11y_of(&snapshot, outer).size_of_set,
            Some(4),
            "展开后可见行数 4"
        );
    }

    #[test]
    fn tree_state_changes_are_incremental_a11y_updates() {
        let mut harness = harness_with(vec![
            TreeItem::new("first", "first").child(TreeItem::new("first/a", "a")),
            TreeItem::new("disabled", "disabled").disabled(),
            TreeItem::new("leaf", "leaf"),
        ]);
        harness.app.enable_a11y_capture();
        let _ = harness.app.drain().expect("frame");
        harness.app.assert_a11y_contract();
        let mut updates = A11yUpdates::new();
        updates.apply(&harness.app);

        click_row(&mut harness, 1);
        frame_a11y(&mut harness.app);
        updates.apply(&harness.app);
        assert_eq!(harness.tree.selected_row(harness.app.app()), None);

        assert!(
            harness
                .tree
                .toggle(harness.app.app_mut(), "first")
                .expect("toggle")
        );
        let _ = harness.app.drain().expect("展开帧");
        harness.app.assert_a11y_contract();
        updates.apply(&harness.app);
        let update = harness
            .app
            .a11y_update()
            .expect("展开必须产生 a11y 交付")
            .clone();
        assert!(update.tree.is_none(), "展开只发增量笔（不是全树重置）");

        let snapshot = full_a11y(&mut harness.app);
        let disabled_row = harness
            .tree
            .list()
            .row_node(harness.app.app(), 2)
            .expect("disabled row");
        let disabled = a11y_of(&snapshot, disabled_row);
        assert_eq!(disabled.role, A11yRole::TreeItem);
        assert_eq!(disabled.label_text(), Some("disabled"));
        assert!(disabled.disabled, "禁用态进 a11y");
        assert_eq!(disabled.expanded, None, "叶子不宣告展开态");

        click_row(&mut harness, 0);
        let _ = harness.app.drain().expect("选中帧");
        harness.app.assert_a11y_contract();
        updates.apply(&harness.app);
        let update = harness
            .app
            .a11y_update()
            .expect("选中必须产生 a11y 交付")
            .clone();
        assert!(update.tree.is_none(), "选中只发增量笔");
        let mounted = harness.tree.list().mounted_rows(harness.app.app()).len();
        assert_incremental_within(&update, mounted + 8);
        let snapshot = full_a11y(&mut harness.app);
        let row0 = harness
            .tree
            .list()
            .row_node(harness.app.app(), 0)
            .expect("row 0");
        assert_eq!(a11y_of(&snapshot, row0).selected, Some(true));
        assert!(
            updates.applied() >= 4,
            "每次状态变化都必须逐笔过 ShadowTree 契约（实际 {} 笔）",
            updates.applied()
        );
    }

    #[test]
    fn a_virtualized_tree_exposes_mounted_items_and_the_logical_set() {
        let roots: Vec<TreeItem> = (0..40)
            .map(|index| {
                TreeItem::new(format_smolstr!("n{index}"), format_smolstr!("node {index}"))
            })
            .collect();
        let mut harness = harness_with(roots);
        harness.app.enable_a11y_capture();
        let _ = harness.app.drain().expect("frame");
        harness.app.assert_a11y_contract();
        let mut updates = A11yUpdates::new();
        updates.apply(&harness.app);
        let outer = harness.tree.outer_node().expect("tree");
        let mounted = harness.tree.list().mounted_rows(harness.app.app());
        assert!(mounted.len() < 40, "40 行只挂可见窗口：{}", mounted.len());
        let snapshot = full_a11y(&mut harness.app);
        assert_single_parent_per_node(&snapshot);
        let tree = a11y_of(&snapshot, outer);
        assert_eq!(tree.size_of_set, Some(40), "集合大小是逻辑总数（可见行数）");
        let visible_items = tree
            .children
            .iter()
            .filter(|id| {
                snapshot
                    .node(**id)
                    .is_some_and(|node| node.role == A11yRole::TreeItem)
            })
            .count();
        assert_eq!(
            visible_items,
            mounted.len(),
            "a11y 树只含已挂载的可见行（未挂载行不产生节点）"
        );
        for (_, row) in &mounted {
            let node = a11y_of(&snapshot, *row);
            assert_eq!(node.role, A11yRole::TreeItem);
            assert_eq!(node.parent, Some(tree.id));
        }

        harness
            .tree
            .list()
            .scroll_to_item(
                harness.app.app_mut(),
                30,
                ui_core::interaction::ItemAlign::Start,
            )
            .expect("scroll");
        frame_a11y(&mut harness.app);
        updates.apply(&harness.app);
        settle(&mut harness);
        let snapshot = full_a11y(&mut harness.app);
        assert_single_parent_per_node(&snapshot);
        let tree = a11y_of(&snapshot, outer);
        assert_eq!(tree.size_of_set, Some(40), "滚动不改变逻辑集合大小");
        let mounted = harness.tree.list().mounted_rows(harness.app.app());
        assert!(
            mounted.first().is_some_and(|(index, _)| *index > 0),
            "滚动后可见窗口换页"
        );
        for (_, row) in &mounted {
            let node = a11y_of(&snapshot, *row);
            assert_eq!(node.role, A11yRole::TreeItem);
            assert_eq!(node.parent, Some(tree.id), "换页后的行仍被领养到 Tree");
        }
        let visible_items = tree
            .children
            .iter()
            .filter(|id| {
                snapshot
                    .node(**id)
                    .is_some_and(|node| node.role == A11yRole::TreeItem)
            })
            .count();
        assert_eq!(visible_items, mounted.len());
        assert!(updates.applied() >= 2, "滚动前后两笔交付都必须过影子树契约");
    }

    #[test]
    fn replacing_the_roots_resets_scroll_and_selection() {
        let mut harness = harness_with(vec![
            TreeItem::new("a", "a"),
            TreeItem::new("b", "b"),
            TreeItem::new("c", "c"),
            TreeItem::new("d", "d"),
            TreeItem::new("e", "e"),
            TreeItem::new("f", "f"),
            TreeItem::new("g", "g"),
            TreeItem::new("h", "h"),
        ]);
        click_row(&mut harness, 4);
        harness
            .tree
            .list()
            .scroll_to_item(
                harness.app.app_mut(),
                6,
                ui_core::interaction::ItemAlign::Start,
            )
            .expect("scroll");
        let _ = harness.app.drain().expect("frame");
        assert!(
            harness
                .tree
                .list()
                .offset(harness.app.app())
                .unwrap_or(LogicalPx::ZERO)
                > LogicalPx::ZERO
        );
        harness
            .tree
            .set_roots(harness.app.app_mut(), vec![TreeItem::new("only", "only")])
            .expect("roots");
        settle(&mut harness);
        assert_eq!(harness.tree.rows().len(), 1);
        assert_eq!(
            harness.tree.list().offset(harness.app.app()),
            Some(px(0.0)),
            "换根数据回到顶部"
        );
        assert_eq!(harness.tree.selected_row(harness.app.app()), None);
    }

    #[test]
    fn releasing_the_tree_scope_reclaims_its_signal_slots() {
        let mut app = TestApp::new();
        let theme = ThemeHandle::new(app.app_mut(), Appearance::Light);
        let tree = Tree::new(
            app.app_mut(),
            theme,
            "released-tree",
            items(),
            TreeOptions::default(),
        );
        let released = tree.release(app.app_mut());
        assert!(
            released >= 6,
            "展开状态 + 行体列表 / 滚动条信号必须被回收（实际 {released}）"
        );
        assert_eq!(tree.release(app.app_mut()), 0, "重复释放幂等");
    }

    #[test]
    fn releasing_the_tree_unbinds_its_keys_and_removes_the_handlers() {
        let mut harness = harness();
        let window = harness.app.window_id();
        let viewport = harness.tree.list().viewport_node().expect("viewport");
        let actions = [
            harness.tree.inner.actions.left.clone(),
            harness.tree.inner.actions.right.clone(),
        ];
        for action in &actions {
            assert!(
                harness.app.app().node_handler_registered(action),
                "attach 必须注册树的左右键 handler"
            );
        }
        assert_eq!(
            harness.app.app().scoped_key_binding_count(window, viewport),
            8,
            "attach 在行窗口上注册 6 条列表导航绑定 + 2 条树的左右键绑定"
        );

        click_row(&mut harness, 0);
        assert_eq!(
            harness.tree.selected_row(harness.app.app()),
            Some(0),
            "释放前方向键/点击正常"
        );

        let row_point = {
            let node = harness
                .tree
                .list()
                .row_node(harness.app.app(), 1)
                .expect("row 1");
            let bounds = harness.app.probe().bounds(node).expect("row bounds");
            ui_core::math::LogicalPoint::new(
                bounds.origin.x + bounds.size.width / 2.0,
                bounds.origin.y + bounds.size.height / 2.0,
            )
        };
        assert!(harness.tree.release(harness.app.app_mut()) >= 6);
        assert_eq!(
            harness.app.app().scoped_key_binding_count(window, viewport),
            0,
            "release 必须解绑全部 8 条 scoped 绑定（节点未卸载，自动清理不会触发）"
        );
        assert!(
            harness.app.probe().bounds(viewport).is_some(),
            "release 不得删除树节点"
        );
        for action in &actions {
            assert!(
                !harness.app.app().node_handler_registered(action),
                "release 后节点仍存活时方向键 handler 必须已摘除"
            );
        }

        let key_outcome = key(&mut harness, KeyCode::ArrowDown);
        assert_eq!(
            key_outcome.action, None,
            "释放后重放方向键不得命中已解绑的 scoped 绑定"
        );
        let _ = harness.app.inject(InputEvent::pointer_down(
            row_point,
            PointerButton::Primary,
            Modifiers::empty(),
        ));
        let click_outcome = harness.app.inject(InputEvent::pointer_up(
            row_point,
            PointerButton::Primary,
            Modifiers::empty(),
        ));
        assert_eq!(
            click_outcome.action, None,
            "释放后重放点击不得命中已回收的行选择 handler"
        );
    }

    fn resolved(color: ui_core::paint::color::Color) -> [f32; 4] {
        ui_core::paint::color::ColorResolver
            .resolve(color)
            .components
    }

    fn row_text_foregrounds(
        harness: &Harness,
        row: usize,
    ) -> Vec<Option<ui_core::paint::color::Color>> {
        let window = harness.app.window_id();
        let tree = harness.app.app().window(window).expect("window").tree();
        let Some(node) = harness.tree.list().row_node(harness.app.app(), row) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        let mut stack = vec![node];
        while let Some(current) = stack.pop() {
            let Ok(entry) = tree.get(current) else {
                continue;
            };
            if matches!(entry.kind(), NodeKind::Text(_)) {
                out.push(entry.style_patch().foreground);
            }
            stack.extend(tree.children_ids(current).rev());
        }
        out
    }

    #[test]
    fn switching_appearance_repaints_tree_row_text_and_selection() {
        let mut harness = harness();
        click_row(&mut harness, 0);
        settle(&mut harness);

        let light = Theme::of(Appearance::Light);
        let window = harness.app.window_id();
        let row_node = harness
            .tree
            .list()
            .row_node(harness.app.app(), 0)
            .expect("row");
        let row_background = |harness: &Harness| {
            harness
                .app
                .app()
                .window(window)
                .expect("window")
                .tree()
                .get(row_node)
                .expect("row node")
                .style_patch()
                .background
        };
        assert_eq!(
            row_background(&harness).map(resolved),
            Some(resolved(light.role(Role::Selection))),
            "浅色选中行底色"
        );
        let texts = row_text_foregrounds(&harness, 0);
        assert_eq!(
            texts.first().copied().flatten().map(resolved),
            Some(resolved(light.role(Role::FgMuted))),
            "浅色折叠标"
        );
        assert_eq!(
            texts.last().copied().flatten().map(resolved),
            Some(resolved(light.role(Role::FgDefault))),
            "浅色行标签"
        );

        let static_node = {
            let parent = harness.tree.outer_node().expect("树的外层");
            let window = harness.app.window_id();
            let tree = harness
                .app
                .app_mut()
                .window_mut(window)
                .expect("window")
                .tree_mut();
            NodeBuilder::boxed()
                .style(StyleBuilder::new().size(px(8.0), px(8.0)).build())
                .build(tree, parent)
                .expect("静态兄弟")
        };
        settle(&mut harness);

        assert!(
            harness
                .theme
                .set_appearance(harness.app.app_mut(), Appearance::Dark)
        );
        let record = harness.app.drain().expect("切深色").clone();
        assert!(
            record.dirty_nodes.contains(&row_node),
            "读过主题的行节点必须被失效：{:?}",
            record.dirty_nodes
        );
        assert!(
            !record.dirty_nodes.contains(&static_node),
            "未读主题的静态节点不得被失效：{:?}",
            record.dirty_nodes
        );
        settle(&mut harness);

        let dark = Theme::of(Appearance::Dark);
        assert_eq!(
            row_background(&harness).map(resolved),
            Some(resolved(dark.role(Role::Selection))),
            "深色选中行底色"
        );
        let texts = row_text_foregrounds(&harness, 0);
        assert_eq!(
            texts.first().copied().flatten().map(resolved),
            Some(resolved(dark.role(Role::FgMuted))),
            "深色折叠标"
        );
        assert_eq!(
            texts.last().copied().flatten().map(resolved),
            Some(resolved(dark.role(Role::FgDefault))),
            "深色行标签"
        );
        assert_ne!(
            resolved(light.role(Role::FgDefault)),
            resolved(dark.role(Role::FgDefault)),
            "两套外观的 FgDefault 必须不同（否则上面的断言无意义）"
        );
    }

    #[test]
    fn tab_enters_the_tree_scope_and_lands_on_a_row() {
        let mut harness = harness();
        let window = harness.app.window_id();
        let row0 = harness
            .tree
            .list()
            .row_node(harness.app.app(), 0)
            .expect("第一行已挂载");
        let row1 = harness
            .tree
            .list()
            .row_node(harness.app.app(), 1)
            .expect("第二行已挂载");
        assert_eq!(
            harness.app.app_mut().focus_next(window),
            Some(row0),
            "整棵树只占一个 Tab 停靠点，进入必须落 roving 行"
        );
        assert_eq!(harness.app.app().focus(window).node, Some(row0));
        assert!(
            harness.app.app_mut().set_focus(window, Some(row1)),
            "树行是真实焦点目标（Programmatic），不再是 Never"
        );
    }

    #[test]
    fn the_tree_focus_stops_paint_the_engine_ring_and_report_no_diagnostics() {
        let mut harness = harness();
        let window = harness.app.window_id();
        let rows: Vec<ui_core::node::id::NodeId> =
            (0..harness.tree.list().count(harness.app.app()))
                .filter_map(|index| harness.tree.list().row_node(harness.app.app(), index))
                .collect();
        assert!(!rows.is_empty(), "前置：树至少挂载一行");
        let viewport = harness.tree.list().viewport_node().expect("viewport");
        for node in std::iter::once(viewport).chain(rows.iter().copied()) {
            assert!(harness.app.app_mut().set_focus(window, Some(node)));
            let _ = harness.app.drain().expect("frame");
            let diagnostics = harness.app.app().focus_diagnostics(window);
            assert!(
                diagnostics.is_empty(),
                "树停靠点 {node:?} 不得报焦点诊断：{diagnostics:?}"
            );
            let patch = harness
                .app
                .app()
                .window(window)
                .expect("window")
                .tree()
                .get(node)
                .expect("node")
                .style_patch()
                .clone();
            assert!(
                patch.focus_ring.is_some(),
                "树停靠点 {node:?} 的环必须常驻 StylePatch"
            );
        }
        let row = rows[0];
        assert!(harness.app.app_mut().set_focus(window, Some(row)));
        settle(&mut harness);
        let drawn = harness
            .app
            .frame_record()
            .frame
            .as_ref()
            .map(|frame| {
                frame
                    .quads
                    .iter()
                    .filter(|quad| {
                        quad.node == row && quad.fill.is_transparent() && quad.border.is_some()
                    })
                    .count()
            })
            .unwrap_or(0);
        assert_eq!(drawn, 1, "聚焦树行只画一个引擎环");
    }

    #[test]
    fn expanding_and_collapsing_keep_the_row_focus_across_the_rebuild() {
        let mut harness = harness();
        let window = harness.app.window_id();
        let row0 = harness
            .tree
            .list()
            .row_node(harness.app.app(), 0)
            .expect("第一行已挂载");
        assert_eq!(harness.app.app_mut().focus_next(window), Some(row0));
        key(&mut harness, KeyCode::Enter);
        settle(&mut harness);
        assert!(harness.tree.is_expanded(harness.app.app(), "first"));
        assert_eq!(
            focused_row(&harness),
            Some(0),
            "展开整批重建行后焦点按逻辑 id 回到同一行（无选择也成立）"
        );
        key(&mut harness, KeyCode::Enter);
        settle(&mut harness);
        assert!(!harness.tree.is_expanded(harness.app.app(), "first"));
        assert_eq!(focused_row(&harness), Some(0), "折叠后焦点仍在该行");
    }

    #[test]
    fn the_rebuild_reports_its_focus_transitions_and_paints_one_frame() {
        let mut harness = harness();
        let window = harness.app.window_id();
        let row0 = harness
            .tree
            .list()
            .row_node(harness.app.app(), 0)
            .expect("第一行已挂载");
        assert_eq!(harness.app.app_mut().focus_next(window), Some(row0));
        settle_idle(&mut harness);
        let _ = harness.app.app_mut().drain_events();
        let selection = Theme::of(Appearance::Light).resolve(Role::Selection);
        harness.app.invalidate_all_chunks();
        let _ = harness.app.drain().expect("before frame");
        assert_eq!(
            row_quad_fill(&harness, 0),
            Some(selection.to_array()),
            "前置：聚焦行以选中底色呈现（P5 之前的焦点视觉）"
        );
        key(&mut harness, KeyCode::Enter);
        let after_row = harness
            .tree
            .list()
            .row_node(harness.app.app(), 0)
            .expect("重建后的首行");
        assert_ne!(after_row, row0, "展开必然整批重建行节点");
        let events = focus_events(&mut harness);
        assert_eq!(
            events.len(),
            2,
            "整批重建只产生两条焦点事件（无可见中间态）：{events:?}"
        );
        assert!(
            matches!(
                &events[0],
                Event::NodeFocusChanged {
                    previous,
                    current: None,
                    active_descendant: None,
                    origin: FocusOrigin::Programmatic,
                    visible: true,
                    ..
                } if *previous == Some(row0)
            ),
            "第一条：repair 在同一帧内清空死焦点：{:?}",
            events[0]
        );
        assert!(
            matches!(
                &events[1],
                Event::NodeFocusChanged {
                    previous: None,
                    current,
                    active_descendant: None,
                    origin: FocusOrigin::Programmatic,
                    visible: true,
                    ..
                } if *current == Some(after_row)
            ),
            "第二条：同一帧内把焦点重绑到重建后的行：{:?}",
            events[1]
        );
        let record = harness.app.drain().expect("rebuild frame").clone();
        assert!(record.rendered, "重建必须出帧");
        assert_eq!(
            row_quad_fill(&harness, 0),
            Some(selection.to_array()),
            "重建帧本身已经画出聚焦行：不得出现高亮消失的一帧"
        );
        settle_idle(&mut harness);
        assert!(
            !harness.app.drain().expect("frame").rendered,
            "重建收敛后不得继续出帧（I3）"
        );
    }

    #[test]
    fn set_roots_restores_the_focus_of_the_row_or_falls_back_to_the_viewport() {
        let mut harness = harness();
        let window = harness.app.window_id();
        let viewport = harness.tree.list().viewport_node().expect("viewport");
        let leaf = harness
            .tree
            .list()
            .row_node(harness.app.app(), 1)
            .expect("叶子行已挂载");
        assert!(harness.app.app_mut().set_focus(window, Some(leaf)));
        harness
            .tree
            .set_roots(
                harness.app.app_mut(),
                vec![
                    TreeItem::new("leaf", "leaf"),
                    TreeItem::new("first", "first"),
                    TreeItem::new("last", "last"),
                ],
            )
            .expect("roots");
        settle(&mut harness);
        assert_eq!(
            harness.tree.rows()[0].id,
            SmolStr::new_static("leaf"),
            "前置：同一逻辑行换到新下标"
        );
        assert_eq!(
            focused_row(&harness),
            Some(0),
            "set_roots 按逻辑 id 找回重建后的行"
        );
        harness
            .tree
            .set_roots(harness.app.app_mut(), vec![TreeItem::new("only", "only")])
            .expect("roots");
        settle(&mut harness);
        assert_eq!(
            harness.app.app().focus(window).node,
            Some(viewport),
            "逻辑行随数据消失 ⇒ 回退 viewport，保持键盘可达"
        );
        assert_eq!(focused_row(&harness), None);
    }

    #[test]
    fn page_keys_move_the_row_focus_like_a_list() {
        let items: Vec<TreeItem> = (0..12)
            .map(|index| {
                TreeItem::new(
                    format_smolstr!("leaf-{index}"),
                    format_smolstr!("leaf {index}"),
                )
            })
            .collect();
        let mut harness = harness_with(items);
        let window = harness.app.window_id();
        let first = harness
            .tree
            .list()
            .row_node(harness.app.app(), 0)
            .expect("第一行已挂载");
        assert_eq!(harness.app.app_mut().focus_next(window), Some(first));
        let viewport = harness
            .tree
            .list()
            .state(harness.app.app())
            .expect("state")
            .viewport
            .height;
        let page = (0..)
            .take_while(|index| px(30.0) * (*index as f32) < viewport)
            .count();
        assert!(page > 1, "前置：视口可容纳多行（page={page}）");
        key(&mut harness, KeyCode::PageDown);
        assert_eq!(focused_row(&harness), Some(page), "PageDown 步进一页");
        key(&mut harness, KeyCode::PageUp);
        assert_eq!(focused_row(&harness), Some(0), "PageUp 反向步进一页");
    }

    #[test]
    fn an_empty_tree_ignores_navigation_keys() {
        let mut harness = harness_with(Vec::new());
        let window = harness.app.window_id();
        let viewport = harness.tree.list().viewport_node().expect("viewport");
        assert!(harness.app.app_mut().set_focus(window, Some(viewport)));
        for code in [
            KeyCode::ArrowUp,
            KeyCode::ArrowDown,
            KeyCode::Home,
            KeyCode::End,
            KeyCode::ArrowLeft,
            KeyCode::ArrowRight,
            KeyCode::Enter,
            KeyCode::Space,
        ] {
            key(&mut harness, code);
        }
        assert_eq!(
            harness.app.app().focus(window).node,
            Some(viewport),
            "空树方向键/激活不得改焦点"
        );
        assert_eq!(harness.tree.selected_row(harness.app.app()), None);
        assert!(harness.tree.rows().is_empty());
    }

    #[test]
    fn keyboard_navigation_settles_without_extra_frames() {
        let mut harness = harness();
        click_row(&mut harness, 0);
        settle_idle(&mut harness);
        assert!(
            !harness.app.drain().expect("frame").rendered,
            "前置：静止的树不出帧"
        );
        key(&mut harness, KeyCode::ArrowDown);
        settle_idle(&mut harness);
        assert_eq!(focused_row(&harness), Some(1));
        assert!(
            !harness.app.drain().expect("frame").rendered,
            "焦点移动收敛后不得继续出帧（I3）"
        );
        key(&mut harness, KeyCode::ArrowDown);
        assert_eq!(focused_row(&harness), Some(2));
        let record = harness.app.drain().expect("boundary frame").clone();
        assert!(record.rendered, "末行移动仍有帧");
        key(&mut harness, KeyCode::ArrowDown);
        assert_eq!(focused_row(&harness), Some(2), "末行不越界");
        assert!(
            !harness.app.drain().expect("frame").rendered,
            "边界处不移动焦点不得出帧"
        );
    }
}
