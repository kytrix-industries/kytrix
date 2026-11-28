use std::{
    cell::RefCell,
    rc::Rc,
    time::{self, Instant},
};

use app_config::settings::{Config, Language};
use app_config_provider::store::ConfigStore;
use i18n::{language::codes::LanguageCode, translate::Translate};
use smol_str::SmolStr;
use ui_core::{
    event::{InputEvent, KeyCode, Modifiers, PointerButton},
    math::{LogicalPoint, LogicalRect, LogicalSize, px},
    node::id::NodeId,
    test_support::app::TestApp,
    window::{WindowId, WindowOptions},
};

use crate::{composition::Composition, shell::root::Shell};
pub(crate) fn translate(language: LanguageCode) -> Translate {
    Translate::new(
        Rc::new(i18n::embedded::load().expect("the embedded catalogue loads")),
        language,
    )
}
pub(crate) fn config() -> Config {
    let mut config = Config::default();
    config.language = Language::En;
    config
}
pub(crate) struct Harness {
    pub app: TestApp,
    pub composition: Rc<Composition>,
    pub shell: Rc<RefCell<Shell>>,
    pub window: WindowId,
}
impl Harness {
    pub(crate) fn new() -> Self {
        Self::with_config(config())
    }
    pub(crate) fn with_config(config: Config) -> Self {
        let mut app = TestApp::with_options(WindowOptions {
            title: SmolStr::new_static("Kytrix test"),
            size: LogicalSize::new(px(1280.0), px(960.0)),
            ..WindowOptions::default()
        });
        let window = app.window_id();
        let runtime = app.app().runtime_handle().clone();
        let composition = Composition::with_store_for_test(
            app.app_mut(),
            runtime,
            ConfigStore::in_memory(config),
            None,
        )
        .expect("the composition root builds headlessly");
        let shell = Shell::open_in(app.app_mut(), Rc::clone(&composition), window)
            .expect("the shell opens in the test window");
        let shell = Shell::install(app.app_mut(), shell).expect("the frame route installs");
        let mut harness = Self {
            app,
            composition,
            shell,
            window,
        };
        harness.tick();
        harness.tick();
        harness
    }
    pub(crate) fn tick(&mut self) {
        self.composition
            .frame_router
            .tick(self.app.app_mut())
            .expect("the shell's route runs");
        let _ = self.app.drain();
    }
    pub(crate) fn tree(&self) -> &ui_core::node::tree::NodeTree {
        self.app
            .app()
            .window(self.window)
            .expect("the window is alive")
            .tree()
    }
    fn nodes(&self) -> Vec<NodeId> {
        let tree = self.tree();
        let mut nodes = Vec::new();
        let mut stack = vec![tree.root()];
        while let Some(node) = stack.pop() {
            nodes.push(node);
            if let Ok(entry) = tree.get(node) {
                stack.extend(entry.children().iter().rev().copied());
            }
        }
        nodes
    }
    pub(crate) fn node(&self, debug_id: &str) -> Option<NodeId> {
        let tree = self.tree();
        self.nodes()
            .into_iter()
            .find(|node| tree.debug_id(*node) == Some(debug_id))
    }
    pub(crate) fn exists(&self, debug_id: &str) -> bool {
        self.node(debug_id).is_some()
    }
    pub(crate) fn bounds(&self, debug_id: &str) -> Option<LogicalRect> {
        let node = self.node(debug_id)?;
        self.tree().get(node).ok().map(|node| node.layout().bounds)
    }
    pub(crate) fn bounds_all(&self, debug_id: &str) -> Vec<LogicalRect> {
        let tree = self.tree();
        self.nodes()
            .into_iter()
            .filter(|node| tree.debug_id(*node) == Some(debug_id))
            .filter_map(|node| tree.get(node).ok().map(|node| node.layout().bounds))
            .collect()
    }
    pub(crate) fn debug_id_containing(&self, needle: &str) -> Option<SmolStr> {
        let tree = self.tree();
        self.nodes().into_iter().find_map(|node| {
            tree.debug_id(node)
                .filter(|id| id.contains(needle))
                .map(SmolStr::from)
        })
    }
    pub(crate) fn texts(&self) -> Vec<SmolStr> {
        let tree = self.tree();
        self.nodes()
            .into_iter()
            .filter_map(|node| match tree.get(node).ok().map(|node| node.kind()) {
                Some(ui_core::node::tree::NodeKind::Text(content)) => Some(content.text.clone()),
                _ => None,
            })
            .collect()
    }
    pub(crate) fn debug_ids(&self) -> Vec<SmolStr> {
        let tree = self.tree();
        self.nodes()
            .into_iter()
            .filter_map(|node| tree.debug_id(node).map(SmolStr::from))
            .collect()
    }
    pub(crate) fn count(&self, debug_id: &str) -> usize {
        let tree = self.tree();
        self.nodes()
            .into_iter()
            .filter(|node| tree.debug_id(*node) == Some(debug_id))
            .count()
    }
    pub(crate) fn click(&mut self, debug_id: &str) {
        let wrapper = self
            .node(debug_id)
            .unwrap_or_else(|| panic!("the window should draw {debug_id}"));
        let target = self.interactive_descendant(wrapper);
        let bounds = self
            .tree()
            .get(target)
            .map(|node| node.layout().bounds)
            .unwrap_or_else(|_| panic!("{debug_id} should have a box"));
        let center = LogicalPoint::new(
            bounds.origin.x + bounds.size.width / 2.0,
            bounds.origin.y + bounds.size.height / 2.0,
        );
        let _ = self.app.inject(InputEvent::PointerDown {
            position: center,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
            timestamp: Instant::now(),
        });
        let _ = self.app.inject(InputEvent::PointerUp {
            position: center,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
            timestamp: Instant::now(),
        });
        self.tick();
    }
    fn interactive_descendant(&self, node: NodeId) -> NodeId {
        let tree = self.tree();
        let mut stack = vec![node];
        while let Some(candidate) = stack.pop() {
            if tree
                .get(candidate)
                .is_ok_and(|entry| entry.style_patch().interactive == Some(true))
            {
                return candidate;
            }
            if let Ok(entry) = tree.get(candidate) {
                stack.extend(entry.children().iter().rev().copied());
            }
        }
        node
    }
    pub(crate) fn click_at(&mut self, point: LogicalPoint) {
        let _ = self.app.inject(InputEvent::PointerDown {
            position: point,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
            timestamp: Instant::now(),
        });
        let _ = self.app.inject(InputEvent::PointerUp {
            position: point,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
            timestamp: Instant::now(),
        });
        self.tick();
    }
    pub(crate) fn children_bounds(&self, debug_id: &str) -> Vec<LogicalRect> {
        let Some(node) = self.node(debug_id) else {
            return Vec::new();
        };
        let tree = self.tree();
        tree.get(node)
            .map(|node| {
                node.children()
                    .iter()
                    .filter_map(|child| tree.get(*child).ok().map(|child| child.layout().bounds))
                    .collect()
            })
            .unwrap_or_default()
    }
    pub(crate) fn texts_under(&self, debug_id: &str) -> Vec<SmolStr> {
        let Some(root) = self.node(debug_id) else {
            return Vec::new();
        };
        let tree = self.tree();
        let mut texts = Vec::new();
        let mut stack = vec![root];
        while let Some(node) = stack.pop() {
            if let Ok(entry) = tree.get(node) {
                if let ui_core::node::tree::NodeKind::Text(content) = entry.kind() {
                    texts.push(content.text.clone());
                }
                stack.extend(entry.children().iter().rev().copied());
            }
        }
        texts
    }
    pub(crate) fn hover(&mut self, debug_id: &str) {
        let node = self
            .node(debug_id)
            .unwrap_or_else(|| panic!("the window should draw {debug_id}"));
        let bounds = self
            .tree()
            .get(node)
            .map(|node| node.layout().bounds)
            .unwrap_or_else(|_| panic!("{debug_id} should have a box"));
        let centre = LogicalPoint::new(
            bounds.origin.x + bounds.size.width / 2.0,
            bounds.origin.y + bounds.size.height / 2.0,
        );
        let _ = self.app.move_pointer(centre);
        self.tick();
    }
    pub(crate) fn press_key(&mut self, code: KeyCode, modifiers: Modifiers) {
        let _ = self.app.inject(InputEvent::key_down(code, modifiers));
        let _ = self.app.inject(InputEvent::key_up(code, modifiers));
        self.tick();
    }
    pub(crate) fn type_text(&mut self, text: &str) {
        let _ = self.app.inject(InputEvent::Text {
            text: SmolStr::new(text),
            timestamp: Instant::now(),
        });
        self.tick();
    }
    pub(crate) fn focused_id(&self) -> Option<SmolStr> {
        let node = self.app.app().focus(self.window).node?;
        self.tree().debug_id(node).map(SmolStr::from)
    }
    pub(crate) fn settle(&mut self) {
        for _ in 0..6 {
            self.app.advance(time::Duration::from_millis(40));
            self.tick();
        }
        self.app.advance(time::Duration::from_millis(200));
        self.tick();
        self.tick();
    }
    pub(crate) fn window_size(&self) -> LogicalSize {
        self.app
            .app()
            .window(self.window)
            .expect("the window is alive")
            .size()
    }
    pub(crate) fn drag(&mut self, debug_id: &str, delta: LogicalPoint) {
        let node = self
            .node(debug_id)
            .unwrap_or_else(|| panic!("the window should draw {debug_id}"));
        let bounds = self
            .tree()
            .get(node)
            .map(|node| node.layout().bounds)
            .unwrap_or_else(|_| panic!("{debug_id} should have a box"));
        assert!(
            bounds.size.width > px(0.0) && bounds.size.height > px(0.0),
            "{debug_id} should have a hit area: {bounds:?}"
        );
        let start = LogicalPoint::new(
            bounds.origin.x + bounds.size.width / 2.0,
            bounds.origin.y + bounds.size.height / 2.0,
        );
        let move_to =
            |offset: LogicalPoint| LogicalPoint::new(start.x + offset.x, start.y + offset.y);
        let _ = self.app.inject(InputEvent::PointerDown {
            position: start,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
            timestamp: Instant::now(),
        });
        let _ = self
            .app
            .move_pointer(move_to(LogicalPoint::new(delta.x * 0.5, delta.y * 0.5)));
        let _ = self
            .app
            .move_pointer(move_to(LogicalPoint::new(delta.x * 0.75, delta.y * 0.75)));
        let _ = self.app.move_pointer(move_to(delta));
        let _ = self.app.inject(InputEvent::PointerUp {
            position: move_to(delta),
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
            timestamp: Instant::now(),
        });
        self.tick();
    }
    pub(crate) fn frame_index(&self) -> u32 {
        self.app
            .app()
            .window(self.window)
            .map_or(0, |window| window.frame_index().get())
    }
    pub(crate) fn node_count(&self) -> usize {
        self.tree().len()
    }
    pub(crate) fn shutdown(&mut self) {
        self.shell.borrow_mut().close_for_test(self.app.app_mut());
    }
}
#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use app_config::{
        network::{RouteTarget, ServiceTarget},
        settings::{AccountConfig, AccountWalletKind},
        workspace::{WorkspaceConfig, WorkspaceLayout, WorkspacesConfig},
    };
    use download_provider::{request::DownloadRequest, task::DownloadId};
    use network::transport::http::HttpClientClass;
    use smol_str::format_smolstr;

    use super::*;
    use crate::shell::{
        metrics,
        title_bar::TITLE_BAR_SETTINGS,
        workspace_menu::{
            ADD_KEY, WORKSPACE_MENU, WORKSPACE_MENU_ACTIONS, WORKSPACE_MENU_ADD,
            WORKSPACE_MENU_PANEL, WORKSPACE_MENU_ROW, WORKSPACE_MENU_TRIGGER,
        },
    };
    fn command_modifiers() -> Modifiers {
        if cfg!(target_os = "macos") {
            Modifiers::META
        } else {
            Modifiers::CONTROL
        }
    }
    fn row_id(index: usize) -> SmolStr {
        format_smolstr!("{WORKSPACE_MENU_ROW}_{index}")
    }
    fn row_actions_id(index: usize) -> SmolStr {
        format_smolstr!("{WORKSPACE_MENU_ROW}_{index}_ACTIONS")
    }
    fn row_action_id(index: usize, action: &str) -> SmolStr {
        format_smolstr!("{WORKSPACE_MENU_ACTIONS}_{index}_{action}:interactive")
    }
    fn open_workspace_menu(harness: &mut Harness) {
        harness.click(WORKSPACE_MENU_TRIGGER);
        harness.tick();
        assert!(
            harness.exists(WORKSPACE_MENU_PANEL),
            "the trigger opens the workspace menu; ids: {:?}",
            harness.debug_ids()
        );
        assert!(harness.exists(WORKSPACE_MENU));
    }
    fn confirm_alert(harness: &mut Harness) {
        harness.settle();
        let ok = harness
            .debug_id_containing(".ok")
            .or_else(|| harness.debug_id_containing(":ok"))
            .expect("the alert offers its confirm button");
        harness.click(&ok);
        harness.settle();
    }
    fn menu_open(harness: &Harness) -> bool {
        harness
            .shell
            .borrow()
            .title_bar()
            .workspace_menu()
            .expect("the title bar owns the workspace menu")
            .is_open(harness.app.app())
    }
    fn many_workspaces(count: usize) -> Config {
        let mut config = config();
        config.workspaces = WorkspacesConfig {
            entries: (1..=count)
                .map(|index| WorkspaceConfig {
                    name: SmolStr::new(format!("Workspace {index}")),
                    layout: WorkspaceLayout::single_pane(),
                })
                .collect(),
            active: Some(SmolStr::new_static("Workspace 1")),
        };
        config
    }
    fn two_workspaces() -> Config {
        let mut config = config();
        config.workspaces = WorkspacesConfig {
            entries: vec![
                WorkspaceConfig {
                    name: SmolStr::new_static("one"),
                    layout: WorkspaceLayout::single_pane(),
                },
                WorkspaceConfig {
                    name: SmolStr::new_static("two"),
                    layout: WorkspaceLayout::single_pane(),
                },
            ],
            active: Some(SmolStr::new_static("one")),
        };
        config
    }
    #[test]
    fn the_harness_should_open_the_real_shell() {
        let harness = Harness::new();
        for selector in [
            "TITLE_BAR",
            WORKSPACE_MENU_TRIGGER,
            "ROOT_PAGE",
            "WORKSPACE_STAGE",
            "PANE_BODY",
            "WIDGET_SURFACE",
        ] {
            assert!(
                harness.exists(selector),
                "the shell should draw {selector}; ids: {:?}",
                harness.debug_ids()
            );
        }
        assert!(
            !harness.exists("SIDEBAR"),
            "the shell no longer draws a sidebar"
        );
        assert!(harness.node_count() > 0);
        let menu_open = harness
            .shell
            .borrow()
            .title_bar()
            .workspace_menu()
            .expect("the title bar owns the workspace menu")
            .is_open(harness.app.app());
        assert!(!menu_open);
        assert!(
            harness
                .shell
                .borrow()
                .title_bar()
                .workspace_menu()
                .expect("the title bar owns the workspace menu")
                .trigger_node()
                .is_some()
        );
    }
    #[test]
    fn the_title_bar_should_keep_a_drag_region_on_both_sides_of_its_centre() {
        let harness = Harness::new();
        let regions = harness.shell.borrow().title_bar().drag_regions().to_vec();
        assert_eq!(
            regions.len(),
            2,
            "one drag strip beside each half of the centred market button"
        );
        let bar = harness.bounds("TITLE_BAR").expect("the bar is drawn");
        let centre = harness.bounds("TITLE_BAR_CENTER").expect("the centre");
        let trigger = harness
            .bounds(WORKSPACE_MENU_TRIGGER)
            .expect("the workspace trigger");
        for region in &regions {
            assert!(region.size.width > px(0.0) && region.size.height > px(0.0));
            assert_eq!(region.size.height, bar.size.height);
            assert!(region.origin.x >= bar.origin.x);
            assert!(
                region.origin.x + region.size.width <= bar.origin.x + bar.size.width,
                "the drag region stays inside the bar: {region:?}"
            );
            assert!(
                !intersects(region, &centre) && !intersects(region, &trigger),
                "the drag region covers no control: {region:?}"
            );
            let settings = harness
                .bounds(TITLE_BAR_SETTINGS)
                .expect("the settings control");
            assert!(
                !intersects(region, &settings),
                "the drag region clears the settings control: {region:?}"
            );
        }
        if cfg!(target_os = "windows") {
            assert!(metrics::draws_system_buttons());
        }
    }
    #[test]
    fn the_market_button_should_sit_in_the_centre_of_the_title_bar() {
        let harness = Harness::new();
        let centre = harness
            .bounds("TITLE_BAR_CENTER")
            .expect("the centre container is drawn");
        let markets = harness.children_bounds("TITLE_BAR_CENTER");
        assert_eq!(markets.len(), 1, "the centre holds the market control");
        assert!(
            markets[0].size.width > px(0.0) && markets[0].size.height > px(0.0),
            "the market control is drawn: {:?}",
            markets[0]
        );
        let size = harness.window_size();
        let offset = centre.origin.x + centre.size.width / 2.0 - size.width / 2.0;
        assert!(
            offset.abs() <= px(1.0),
            "the market button is one pixel off the window centre: {offset:?}"
        );
    }
    #[test]
    fn the_workspace_trigger_should_be_two_hundred_and_thirty_pixels_wide() {
        let harness = Harness::new();
        let trigger = harness
            .bounds(WORKSPACE_MENU_TRIGGER)
            .expect("the workspace trigger is drawn");
        assert_eq!(trigger.size.width, px(230.0));
        let size = harness.window_size();
        if cfg!(target_os = "macos") {
            let expected_right = size.width - metrics::bar_right_inset();
            assert!(
                (trigger.origin.x + trigger.size.width - expected_right).abs() <= px(1.0),
                "the trigger is the rightmost control: {trigger:?}"
            );
        } else {
            assert_eq!(trigger.origin.x, metrics::bar_inset());
            let close = harness
                .bounds("WINDOW_CLOSE")
                .expect("the close button is drawn");
            assert!(
                (close.origin.x + close.size.width - (size.width - metrics::bar_right_inset()))
                    .abs()
                    <= px(1.0),
                "the window buttons keep the right inset: {close:?}"
            );
        }
    }
    #[test]
    fn the_settings_button_should_toggle_the_page_area() {
        let mut harness = Harness::new();
        harness.click(TITLE_BAR_SETTINGS);
        assert!(harness.exists("SETTINGS_PAGE"));
        assert!(matches!(
            harness.shell.borrow().pages().page(),
            crate::shell::pages::Page::Settings
        ));
        assert!(
            !stage_visible(&harness),
            "the workspace is hidden while the settings show"
        );
        harness.click(TITLE_BAR_SETTINGS);
        assert!(!harness.exists("SETTINGS_PAGE"));
        assert!(matches!(
            harness.shell.borrow().pages().page(),
            crate::shell::pages::Page::Workspace
        ));
        assert!(stage_visible(&harness));
    }
    #[test]
    fn choosing_a_workspace_should_leave_the_settings_page() {
        let mut harness = Harness::with_config(two_workspaces());
        harness.click(TITLE_BAR_SETTINGS);
        assert!(harness.exists("SETTINGS_PAGE"));
        open_workspace_menu(&mut harness);
        harness.click(&row_id(1));
        assert!(!harness.exists("SETTINGS_PAGE"));
        assert!(stage_visible(&harness));
        assert_eq!(
            harness.shell.borrow().workspaces().active_name().as_str(),
            "two"
        );
    }
    #[test]
    fn a_language_write_should_rebuild_the_open_workspace_menu() {
        let mut harness = Harness::new();
        open_workspace_menu(&mut harness);
        assert!(
            harness
                .texts_under(WORKSPACE_MENU)
                .iter()
                .any(|text| text.as_str() == "Add New Workspace"),
            "the add row starts in English: {:?}",
            harness.texts_under(WORKSPACE_MENU)
        );
        harness
            .composition
            .hub
            .edit(harness.app.app_mut(), |config| {
                config.language = Language::ZhCn;
            })
            .expect("the in-memory store stores the language");
        harness.tick();
        harness.settle();
        assert!(
            harness
                .texts_under(WORKSPACE_MENU)
                .iter()
                .any(|text| text.as_str() == "新增工作区"),
            "the open menu follows the language: {:?}",
            harness.texts_under(WORKSPACE_MENU)
        );
        assert!(
            harness
                .texts_under(WORKSPACE_MENU_TRIGGER)
                .iter()
                .any(|text| text.as_str() == "Workspace 1"),
            "the trigger keeps naming the stored workspace: {:?}",
            harness.texts_under(WORKSPACE_MENU_TRIGGER)
        );
        assert_eq!(
            harness.shell.borrow().title_bar().settings_label(),
            Some("设置"),
            "the title bar rebuilds its chrome in the new language"
        );
    }
    #[test]
    fn a_workspace_row_should_switch_the_stage() {
        let mut harness = Harness::with_config(two_workspaces());
        assert_eq!(
            harness.shell.borrow().workspaces().active_name().as_str(),
            "one"
        );
        open_workspace_menu(&mut harness);
        harness.click(&row_id(1));
        assert_eq!(
            harness.shell.borrow().workspaces().active_name().as_str(),
            "two"
        );
        assert_eq!(
            harness
                .composition
                .hub
                .read(|config| config.workspaces.active.clone()),
            Some(SmolStr::new_static("two"))
        );
        assert!(harness.exists("WORKSPACE_STAGE"));
        assert!(!menu_open(&harness), "choosing a workspace closes the menu");
        assert!(
            harness
                .texts_under(WORKSPACE_MENU_TRIGGER)
                .iter()
                .any(|text| text.as_str() == "two"),
            "the trigger names the active workspace: {:?}",
            harness.texts_under(WORKSPACE_MENU_TRIGGER)
        );
    }
    #[test]
    fn the_workspace_trigger_should_be_clickable_across_its_width() {
        let mut harness = Harness::new();
        let wrapper = harness
            .bounds(WORKSPACE_MENU_TRIGGER)
            .expect("the workspace trigger is drawn");
        let point = LogicalPoint::new(
            wrapper.origin.x + wrapper.size.width - px(2.0),
            wrapper.origin.y + wrapper.size.height / 2.0,
        );
        harness.click_at(point);
        assert!(
            harness.exists(WORKSPACE_MENU_PANEL),
            "the whole 230px trigger is the control"
        );
    }
    #[test]
    fn cancelling_a_deletion_should_keep_the_workspace() {
        let mut harness = Harness::with_config(two_workspaces());
        open_workspace_menu(&mut harness);
        harness.hover(&row_id(0));
        harness.click(&row_action_id(0, "DELETE"));
        harness.settle();
        let cancel = harness
            .debug_id_containing(":cancel")
            .expect("the confirmation offers its cancel button");
        harness.click(&cancel);
        harness.settle();
        assert_eq!(harness.shell.borrow().workspaces().names().count(), 2);
        assert_eq!(
            harness.shell.borrow().workspaces().active_name().as_str(),
            "one"
        );
    }
    #[test]
    fn reopening_the_menu_should_keep_its_rows_working() {
        let mut harness = Harness::with_config(two_workspaces());
        open_workspace_menu(&mut harness);
        harness.press_key(KeyCode::Escape, Modifiers::empty());
        harness.settle();
        open_workspace_menu(&mut harness);
        harness.hover(&row_id(1));
        harness.click(&row_action_id(1, "RENAME"));
        harness.settle();
        assert!(
            harness.debug_id_containing(".ok").is_some(),
            "renaming works after the menu was rebuilt: {:?}",
            harness.debug_ids()
        );
    }
    #[test]
    fn clicking_the_trigger_again_should_close_the_menu() {
        let mut harness = Harness::new();
        open_workspace_menu(&mut harness);
        harness.click(WORKSPACE_MENU_TRIGGER);
        assert!(!menu_open(&harness), "the trigger toggles the menu");
        harness.settle();
        assert!(!harness.exists(WORKSPACE_MENU_PANEL));
    }
    #[test]
    fn escape_should_close_the_menu() {
        let mut harness = Harness::new();
        open_workspace_menu(&mut harness);
        harness.press_key(KeyCode::Escape, Modifiers::empty());
        assert!(!menu_open(&harness), "escape closes the menu");
        harness.settle();
        assert!(!harness.exists(WORKSPACE_MENU_PANEL));
    }
    #[test]
    fn the_menu_panel_should_be_two_hundred_and_thirty_pixels_wide() {
        let mut harness = Harness::new();
        open_workspace_menu(&mut harness);
        let panel = harness
            .bounds(WORKSPACE_MENU_PANEL)
            .expect("the panel is drawn");
        assert_eq!(panel.size.width, px(230.0));
        let trigger = harness
            .bounds(WORKSPACE_MENU_TRIGGER)
            .expect("the trigger is drawn");
        assert!(
            (panel.origin.x - trigger.origin.x).abs() <= px(1.0),
            "the panel starts under its trigger: {panel:?} {trigger:?}"
        );
    }
    #[test]
    fn a_long_workspace_list_should_scroll_inside_the_menu() {
        let mut harness = Harness::with_config(many_workspaces(20));
        open_workspace_menu(&mut harness);
        assert!(harness.exists(&row_id(0)));
        assert!(
            !harness.exists(&row_id(19)),
            "the menu never mounts the whole list at once"
        );
        let panel = harness
            .bounds(WORKSPACE_MENU_PANEL)
            .expect("the panel is drawn");
        assert!(
            panel.size.height > px(0.0) && panel.size.height <= px(320.0),
            "the menu keeps a bounded height: {panel:?}"
        );
        let row = harness.bounds(&row_id(2)).expect("a visible row");
        let centre = LogicalPoint::new(
            row.origin.x + row.size.width / 2.0,
            row.origin.y + row.size.height / 2.0,
        );
        let _ = harness.app.inject(InputEvent::scroll_lines(
            centre,
            LogicalPoint::new(px(0.0), px(-4.0)),
            Modifiers::empty(),
        ));
        harness.tick();
        assert!(
            !harness.exists(&row_id(0)),
            "the wheel scrolls the list inside the menu"
        );
        assert!(menu_open(&harness), "scrolling keeps the menu open");
        assert!(
            harness.exists(&row_id(7)),
            "later rows mount after scrolling: {:?}",
            harness.debug_ids()
        );
        let panel_after = harness
            .bounds(WORKSPACE_MENU_PANEL)
            .expect("the scrolled panel is drawn");
        assert_eq!(panel_after.size.height, panel.size.height);
    }
    #[test]
    fn opening_the_menu_should_focus_the_first_item() {
        let mut harness = Harness::with_config(two_workspaces());
        open_workspace_menu(&mut harness);
        assert_eq!(
            harness.focused_id(),
            Some(format_smolstr!("{ADD_KEY}:interactive")),
            "the menu takes focus to its first item"
        );
    }
    #[test]
    fn hovering_a_row_action_should_show_its_tooltip() {
        let mut harness = Harness::with_config(two_workspaces());
        open_workspace_menu(&mut harness);
        harness.hover(&row_id(0));
        harness.hover(&row_action_id(0, "RENAME"));
        for _ in 0..20 {
            harness.app.advance(time::Duration::from_millis(100));
            harness.tick();
        }
        assert!(
            harness
                .debug_id_containing(
                    format_smolstr!("{WORKSPACE_MENU_ACTIONS}_0_RENAME:tooltip:panel").as_str()
                )
                .is_some(),
            "the rename action offers its tooltip: {:?}",
            harness.debug_ids()
        );
    }
    #[test]
    fn clicking_the_actions_slot_gap_should_not_choose_a_workspace() {
        let mut harness = Harness::with_config(two_workspaces());
        open_workspace_menu(&mut harness);
        harness.hover(&row_id(1));
        let actions = harness
            .bounds(&row_actions_id(1))
            .expect("the row exposes its action slot");
        let point = LogicalPoint::new(
            actions.origin.x + px(1.0),
            actions.origin.y + actions.size.height / 2.0,
        );
        harness.click_at(point);
        assert!(
            menu_open(&harness),
            "the gap is inert instead of choosing a workspace"
        );
        assert_eq!(
            harness.shell.borrow().workspaces().active_name().as_str(),
            "one"
        );
    }
    #[test]
    fn a_language_write_should_keep_the_menu_focused() {
        let mut harness = Harness::with_config(two_workspaces());
        open_workspace_menu(&mut harness);
        harness
            .composition
            .hub
            .edit(harness.app.app_mut(), |config| {
                config.language = Language::ZhCn;
            })
            .expect("the in-memory store stores the language");
        harness.tick();
        harness.settle();
        assert_eq!(
            harness.focused_id(),
            Some(format_smolstr!("{ADD_KEY}:interactive")),
            "the rebuilt menu restores focus to its first item"
        );
    }
    #[test]
    fn reopening_the_menu_while_it_closes_should_rebuild_its_rows() {
        let mut harness = Harness::with_config(two_workspaces());
        open_workspace_menu(&mut harness);
        harness.press_key(KeyCode::Escape, Modifiers::empty());
        harness.click(WORKSPACE_MENU_TRIGGER);
        harness.tick();
        assert!(menu_open(&harness), "the reopened menu is open again");
        assert!(harness.exists(WORKSPACE_MENU_ADD));
        assert!(harness.exists(&row_id(0)));
        assert!(harness.exists(&row_id(1)));
    }
    #[test]
    fn tabbing_out_of_the_menu_should_close_it() {
        let mut harness = Harness::with_config(two_workspaces());
        open_workspace_menu(&mut harness);
        let mut closed = false;
        for _ in 0..16 {
            harness.press_key(KeyCode::Tab, Modifiers::empty());
            if !menu_open(&harness) {
                closed = true;
                break;
            }
        }
        assert!(
            closed,
            "the menu closes instead of leaving focus behind it: {:?}",
            harness.focused_id()
        );
    }
    #[test]
    fn tab_should_reveal_the_focused_rows_actions_and_enter_should_choose() {
        let mut harness = Harness::with_config(two_workspaces());
        open_workspace_menu(&mut harness);
        let mut row_focused = false;
        let mut seen = Vec::new();
        for _ in 0..6 {
            harness.press_key(KeyCode::Tab, Modifiers::empty());
            let id = harness.focused_id();
            seen.push(id.clone());
            if id.is_some_and(|id| id.as_str() == row_id(1).as_str()) {
                row_focused = true;
                break;
            }
        }
        assert!(
            row_focused,
            "tab reaches the second workspace row: {seen:?}"
        );
        assert!(
            harness
                .debug_id_containing("WORKSPACE_MENU_ACTIONS_1_RENAME")
                .is_some(),
            "the focused row reveals its actions: {:?}",
            harness.debug_ids()
        );
        harness.press_key(KeyCode::Enter, Modifiers::empty());
        assert_eq!(
            harness.shell.borrow().workspaces().active_name().as_str(),
            "two"
        );
        assert!(!menu_open(&harness));
    }
    #[test]
    fn the_menu_should_offer_the_add_row_then_every_workspace() {
        let mut harness = Harness::with_config(two_workspaces());
        open_workspace_menu(&mut harness);
        assert!(harness.exists(WORKSPACE_MENU_ADD));
        assert!(harness.exists(&row_id(0)));
        assert!(harness.exists(&row_id(1)));
        let add = harness.bounds(WORKSPACE_MENU_ADD).expect("the add row");
        let first = harness.bounds(&row_id(0)).expect("the first row");
        assert!(
            add.origin.y + add.size.height <= first.origin.y,
            "the add row comes before the workspace list: {add:?} {first:?}"
        );
    }
    #[test]
    fn the_menu_should_add_a_workspace() {
        let mut harness = Harness::new();
        open_workspace_menu(&mut harness);
        harness.click(WORKSPACE_MENU_ADD);
        assert!(!menu_open(&harness), "the menu closes before the alert");
        confirm_alert(&mut harness);
        assert_eq!(harness.shell.borrow().workspaces().names().count(), 2);
        assert_eq!(
            harness.shell.borrow().workspaces().active_name().as_str(),
            "Workspace 2"
        );
        assert_eq!(
            harness
                .composition
                .hub
                .read(|config| config.workspaces.entries.len()),
            2
        );
        assert!(
            harness
                .texts()
                .iter()
                .any(|text| text.as_str() == "Workspace 2"),
            "the trigger names the new workspace: {:?}",
            harness.texts()
        );
    }
    #[test]
    fn the_menu_should_rename_a_workspace() {
        let mut harness = Harness::with_config(two_workspaces());
        open_workspace_menu(&mut harness);
        harness.hover(&row_id(0));
        harness.click(&row_action_id(0, "RENAME"));
        harness.tick();
        harness.click("shell.name-alert.root");
        harness.press_key(KeyCode::KeyA, command_modifiers());
        harness.type_text("renamed");
        confirm_alert(&mut harness);
        let names: Vec<SmolStr> = harness
            .shell
            .borrow()
            .workspaces()
            .names()
            .cloned()
            .collect();
        assert_eq!(
            names,
            vec![SmolStr::new_static("renamed"), SmolStr::new_static("two")]
        );
        assert_eq!(
            harness
                .composition
                .hub
                .read(|config| config.workspaces.entries[0].name.clone()),
            SmolStr::new_static("renamed")
        );
        assert!(
            harness
                .texts()
                .iter()
                .any(|text| text.as_str() == "renamed"),
            "the trigger follows the rename: {:?}",
            harness.texts()
        );
    }
    #[test]
    fn the_menu_should_delete_a_workspace_after_confirmation() {
        let mut harness = Harness::with_config(two_workspaces());
        open_workspace_menu(&mut harness);
        harness.hover(&row_id(0));
        harness.click(&row_action_id(0, "DELETE"));
        confirm_alert(&mut harness);
        let names: Vec<SmolStr> = harness
            .shell
            .borrow()
            .workspaces()
            .names()
            .cloned()
            .collect();
        assert_eq!(names, vec![SmolStr::new_static("two")]);
        assert_eq!(
            harness
                .composition
                .hub
                .read(|config| config.workspaces.entries.len()),
            1
        );
        assert_eq!(
            harness.shell.borrow().workspaces().active_name().as_str(),
            "two"
        );
    }
    #[test]
    fn the_menu_should_rename_a_non_active_workspace() {
        let mut harness = Harness::with_config(two_workspaces());
        open_workspace_menu(&mut harness);
        harness.hover(&row_id(1));
        harness.click(&row_action_id(1, "RENAME"));
        harness.tick();
        assert!(!menu_open(&harness));
        assert_eq!(
            harness.shell.borrow().workspaces().active_name().as_str(),
            "one",
            "renaming another workspace keeps the active one"
        );
        harness.click("shell.name-alert.root");
        harness.press_key(KeyCode::KeyA, command_modifiers());
        harness.type_text("renamed");
        confirm_alert(&mut harness);
        let names: Vec<SmolStr> = harness
            .shell
            .borrow()
            .workspaces()
            .names()
            .cloned()
            .collect();
        assert_eq!(
            names,
            vec![SmolStr::new_static("one"), SmolStr::new_static("renamed")]
        );
        assert_eq!(
            harness.shell.borrow().workspaces().active_name().as_str(),
            "one"
        );
    }
    #[test]
    fn the_menu_should_delete_a_non_active_workspace() {
        let mut harness = Harness::with_config(two_workspaces());
        open_workspace_menu(&mut harness);
        harness.hover(&row_id(1));
        harness.click(&row_action_id(1, "DELETE"));
        harness.tick();
        assert!(!menu_open(&harness));
        assert_eq!(
            harness.shell.borrow().workspaces().active_name().as_str(),
            "one",
            "deleting another workspace keeps the active one"
        );
        confirm_alert(&mut harness);
        let names: Vec<SmolStr> = harness
            .shell
            .borrow()
            .workspaces()
            .names()
            .cloned()
            .collect();
        assert_eq!(names, vec![SmolStr::new_static("one")]);
        assert_eq!(
            harness.shell.borrow().workspaces().active_name().as_str(),
            "one"
        );
    }
    #[test]
    fn the_last_workspace_should_offer_no_delete_action() {
        let mut harness = Harness::new();
        open_workspace_menu(&mut harness);
        harness.hover(&row_id(0));
        assert!(
            !harness
                .debug_ids()
                .iter()
                .any(|id| id.as_str() == "WORKSPACE_MENU_ACTIONS_0_DELETE"),
            "the only workspace cannot be deleted: {:?}",
            harness.debug_ids()
        );
        assert!(
            harness
                .debug_ids()
                .iter()
                .any(|id| id.as_str() == "WORKSPACE_MENU_ACTIONS_0_RENAME:interactive"),
            "renaming stays available: {:?}",
            harness.debug_ids()
        );
    }
    #[test]
    fn hovering_a_workspace_row_should_reveal_its_actions() {
        let mut harness = Harness::with_config(two_workspaces());
        open_workspace_menu(&mut harness);
        assert!(
            harness.debug_id_containing("_RENAME").is_none(),
            "the actions start unmounted: {:?}",
            harness.debug_ids()
        );
        harness.hover(&row_id(0));
        assert!(
            harness
                .debug_id_containing("WORKSPACE_MENU_ACTIONS_0_RENAME")
                .is_some(),
            "hovering the row mounts its actions: {:?}",
            harness.debug_ids()
        );
        assert!(
            harness
                .debug_id_containing("WORKSPACE_MENU_ACTIONS_1_RENAME")
                .is_none(),
            "neighbouring rows stay quiet: {:?}",
            harness.debug_ids()
        );
        assert!(harness.exists(&row_actions_id(0)));
    }
    #[test]
    fn the_workspace_menu_should_close_on_an_outside_press() {
        let mut harness = Harness::with_config(two_workspaces());
        open_workspace_menu(&mut harness);
        let stage = harness
            .bounds("WORKSPACE_STAGE")
            .expect("the stage is drawn");
        let outside = LogicalPoint::new(
            stage.origin.x + stage.size.width / 2.0,
            stage.origin.y + stage.size.height / 2.0,
        );
        let _ = harness.app.inject(InputEvent::PointerDown {
            position: outside,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
            timestamp: Instant::now(),
        });
        let _ = harness.app.inject(InputEvent::PointerUp {
            position: outside,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
            timestamp: Instant::now(),
        });
        harness.tick();
        harness.tick();
        assert!(!menu_open(&harness), "a press outside the menu closes it");
        assert!(
            !harness.exists("shell.name-alert.root"),
            "an outside press must not choose anything"
        );
        harness.settle();
        assert!(
            !harness.exists(WORKSPACE_MENU_PANEL),
            "the closed menu releases its panel"
        );
    }
    #[test]
    fn an_outside_press_on_another_control_should_replay_that_control() {
        let mut harness = Harness::with_config(two_workspaces());
        open_workspace_menu(&mut harness);
        harness.click(TITLE_BAR_SETTINGS);
        assert!(!menu_open(&harness), "the menu closes on the outside press");
        assert_eq!(
            harness.shell.borrow().pages().page(),
            crate::shell::pages::Page::Settings,
            "the same press reaches the settings button"
        );
    }
    #[test]
    fn a_pane_should_mount_a_widget_and_its_header_controls() {
        let harness = Harness::new();
        for selector in ["PANE_BODY", "PANE_HEADER", "PANE_WIDGET_BUTTON"] {
            assert!(harness.exists(selector), "the pane should draw {selector}");
        }
        assert!(
            harness.exists("WIDGET_SURFACE"),
            "the default widget is mounted"
        );
    }
    #[test]
    fn splitting_and_closing_should_change_the_pane_set() {
        let mut harness = Harness::new();
        assert_eq!(harness.shell.borrow().pages().stage().pane_count(), 1);
        harness.click("PANE_SPLIT_RIGHT");
        assert_eq!(harness.shell.borrow().pages().stage().pane_count(), 2);
        assert!(harness.exists("PANE_CLOSE_BUTTON"));
        assert_eq!(
            harness.count("WIDGET_SURFACE"),
            2,
            "the split mounts a second widget"
        );
        harness.click("PANE_CLOSE_BUTTON");
        assert_eq!(harness.shell.borrow().pages().stage().pane_count(), 1);
        assert!(!harness.exists("PANE_CLOSE_BUTTON"));
        assert_eq!(
            harness.count("WIDGET_SURFACE"),
            1,
            "the closed pane's widget is released, not left mounted"
        );
    }
    #[test]
    fn the_gallery_should_open_over_the_workspace() {
        let mut harness = Harness::new();
        assert!(!harness.shell.borrow().pages().stage().gallery_open());
        harness.click("PANE_WIDGET_BUTTON");
        assert!(harness.shell.borrow().pages().stage().gallery_open());
        assert!(harness.exists("WORKSPACE_PAGES"));
    }
    #[test]
    fn closing_the_window_should_release_the_shell() {
        let mut harness = Harness::new();
        assert!(!harness.composition.frame_router.is_empty());
        harness.shutdown();
        assert_eq!(harness.composition.frame_router.len(), 0);
        assert!(harness.app.app().window(harness.window).is_none());
    }
    fn intersects(left: &LogicalRect, right: &LogicalRect) -> bool {
        let left_end = left.origin.x + left.size.width;
        let right_end = right.origin.x + right.size.width;
        let left_bottom = left.origin.y + left.size.height;
        let right_bottom = right.origin.y + right.size.height;
        left.origin.x < right_end
            && right.origin.x < left_end
            && left.origin.y < right_bottom
            && right.origin.y < left_bottom
    }
    fn stage_visible(harness: &Harness) -> bool {
        let Some(node) = harness.node("WORKSPACE_STAGE") else {
            return false;
        };
        let tree = harness.tree();
        tree.get(node)
            .ok()
            .and_then(|node| node.style_patch().visible)
            .unwrap_or(true)
    }
    #[test]
    fn the_harness_should_report_the_frame_cursor() {
        let harness = Harness::new();
        let _ = harness.frame_index();
    }
    #[test]
    fn the_title_bar_should_mount_the_account_control() {
        let harness = Harness::new();
        assert!(
            harness.composition.services().kytrix_service().is_some(),
            "the aggregate hands the service connection to widgets and the account control"
        );
        assert!(
            harness.shell.borrow().title_bar().profile().is_some(),
            "the title bar built the account control"
        );
        assert!(
            harness.exists("TEST_PROFILE_TRIGGER_AVATAR"),
            "the account trigger is drawn; ids: {:?}",
            harness.debug_ids()
        );
    }
    #[test]
    fn an_account_write_should_reach_the_account_control_snapshot() {
        let mut harness = Harness::new();
        let host = harness.composition.profile_host();
        let account = account();
        harness
            .composition
            .hub
            .edit(harness.app.app_mut(), |config| {
                config.account = Some(account.clone());
            })
            .expect("the in-memory store stores the account");
        assert_eq!(
            host.snapshot_signal(harness.app.app()).account,
            Some(account),
            "the account control reads the published snapshot"
        );
    }
    #[test]
    fn the_title_bar_should_install_and_release_the_updater() {
        let mut harness = Harness::new();
        let (indicator, updater) = {
            let shell = harness.shell.borrow();
            let title_bar = shell.title_bar();
            assert!(title_bar.updater().is_some(), "the updater is installed");
            assert!(title_bar.indicator().is_some(), "the indicator is mounted");
            (
                title_bar.indicator().expect("mounted").clone(),
                title_bar.updater().expect("installed").clone(),
            )
        };
        assert!(!indicator.is_released());
        assert!(!updater.is_released());
        harness.shutdown();
        assert!(
            indicator.is_released(),
            "the indicator is released with the window"
        );
        assert!(
            updater.is_released(),
            "the updater is released with the window"
        );
        assert_eq!(
            harness.composition.frame_router.len(),
            0,
            "both of their routes are gone"
        );
    }
    #[test]
    fn the_downloads_seams_should_share_the_process_manager() {
        let mut harness = Harness::new();
        let request = || DownloadRequest {
            url: "http://127.0.0.1:9/model.bin"
                .parse()
                .expect("the request URL is a URL"),
            destination: PathBuf::new(),
            target: RouteTarget::Service(ServiceTarget::TranslationModelDownload),
            class: HttpClientClass::ModelDownload,
            expected_size: None,
        };
        let from_updater = harness.composition.updater_deps().downloads.add(request());
        let from_settings = DownloadId::new();
        let settings_downloads = harness.composition.downloads().settings_service();
        (settings_downloads.add)(request(), from_settings);
        let provider = Rc::clone(harness.composition.downloads().provider());
        assert!(provider.task(from_updater).is_some());
        assert!(
            provider.task(from_settings).is_some(),
            "the settings page's identity is the manager's identity"
        );
        harness.tick();
        let tasks = harness.app.app().read_with(
            &harness.composition.downloads().tasks_signal(),
            Clone::clone,
        );
        assert!(
            tasks.iter().any(|task| task.id == from_updater)
                && tasks.iter().any(|task| task.id == from_settings),
            "the frame route mirrors both seams' tasks onto the settings signal"
        );
    }
    fn account() -> AccountConfig {
        AccountConfig {
            user_id: "user-1".to_owned(),
            wallet_address: "0xabc".to_owned(),
            wallet_kind: AccountWalletKind::Ethereum,
        }
    }
    #[test]
    fn a_language_write_should_reach_the_mounted_widget() {
        let mut harness = Harness::new();
        assert!(
            harness
                .texts()
                .iter()
                .any(|text| text.contains("select a widget")),
            "the default widget starts in English: {:?}",
            harness.texts()
        );
        harness
            .composition
            .hub
            .edit(harness.app.app_mut(), |config| {
                config.language = Language::ZhCn;
            })
            .expect("the in-memory store stores the language");
        harness.tick();
        assert_eq!(
            *harness
                .app
                .app()
                .read(&harness.composition.services().language),
            LanguageCode::ZhCn,
            "the frozen language signal follows the write"
        );
        assert_eq!(
            harness
                .app
                .app()
                .read_with(&harness.composition.services().config, |config| {
                    config.language
                }),
            Language::ZhCn,
            "the frozen config snapshot follows the write"
        );
        assert!(
            harness
                .texts()
                .iter()
                .any(|text| text.contains("选择一个部件")),
            "the mounted widget redraws in the new language: {:?}",
            harness.texts()
        );
    }
    #[test]
    fn a_language_write_should_rebuild_the_settings_page() {
        let mut harness = Harness::new();
        harness.click(TITLE_BAR_SETTINGS);
        assert!(
            harness
                .texts()
                .iter()
                .any(|text| text.as_str() == "Appearance"),
            "the settings page starts in English: {:?}",
            harness.texts()
        );
        harness
            .composition
            .hub
            .edit(harness.app.app_mut(), |config| {
                config.language = Language::ZhCn;
            })
            .expect("the in-memory store stores the language");
        harness.tick();
        assert!(
            harness.texts().iter().any(|text| text.as_str() == "外观"),
            "the settings page follows the language signal: {:?}",
            harness.texts()
        );
    }
    #[test]
    fn splitting_should_lay_the_new_pane_out() {
        let mut harness = Harness::new();
        let stage = harness
            .bounds("WORKSPACE_STAGE")
            .expect("the stage is drawn");
        harness.click("PANE_SPLIT_RIGHT");
        let bodies = harness.bounds_all("PANE_BODY");
        assert_eq!(bodies.len(), 2, "the split mounts a second pane");
        for body in &bodies {
            assert!(
                body.size.width > px(0.0) && body.size.height > px(0.0),
                "every pane has a real rectangle: {bodies:?}"
            );
        }
        assert!(
            (bodies[0].size.width + bodies[1].size.width) <= stage.size.width,
            "the panes fit inside the stage: stage {stage:?}, panes {bodies:?}"
        );
        assert!(
            (bodies[0].size.width - bodies[1].size.width).abs() < px(1.0),
            "an even split gives both panes the same width: {bodies:?}"
        );
    }
    #[test]
    fn closing_a_pane_should_give_the_survivor_the_whole_stage() {
        let mut harness = Harness::new();
        let stage = harness
            .bounds("WORKSPACE_STAGE")
            .expect("the stage is drawn");
        harness.click("PANE_SPLIT_RIGHT");
        harness.click("PANE_CLOSE_BUTTON");
        let bodies = harness.bounds_all("PANE_BODY");
        assert_eq!(bodies.len(), 1, "the closed pane is gone");
        let width_ratio = bodies[0].size.width / stage.size.width;
        assert!(
            width_ratio > 0.9,
            "the surviving pane fills the stage: stage {stage:?}, pane {:?}",
            bodies[0]
        );
    }
    #[test]
    fn dragging_the_split_bar_should_move_the_panes_and_persist_once() {
        let mut harness = Harness::new();
        harness.click("PANE_SPLIT_RIGHT");
        let bar = harness
            .debug_id_containing("SPLIT_BAR")
            .expect("the split draws a bar");
        let before = harness.bounds_all("PANE_BODY");
        let commits = harness.composition.hub.commits();
        harness.drag(&bar, LogicalPoint::new(px(80.0), px(0.0)));
        let after = harness.bounds_all("PANE_BODY");
        assert!(
            after[0].size.width > before[0].size.width + 40.0,
            "the head pane follows the bar: before {before:?}, after {after:?}"
        );
        assert!(
            after[1].size.width > px(0.0),
            "the tail pane keeps a real rectangle: {after:?}"
        );
        assert_eq!(
            harness.composition.hub.commits(),
            commits + 1,
            "a drag writes the layout once, on End, not once per pointer move"
        );
    }
    #[test]
    fn the_title_bar_should_stay_the_windows_last_content_child() {
        let mut harness = Harness::new();
        let child_ids = |harness: &Harness| {
            let tree = harness.tree();
            let root = tree.root();
            tree.get(root)
                .expect("the window has a root")
                .children()
                .iter()
                .filter_map(|child| tree.debug_id(*child).map(SmolStr::from))
                .collect::<Vec<_>>()
        };
        let before = child_ids(&harness);
        open_workspace_menu(&mut harness);
        harness.press_key(KeyCode::Escape, Modifiers::empty());
        harness.tick();
        let after = child_ids(&harness);
        assert_eq!(
            before, after,
            "opening and closing the menu does not append the panel to the window root"
        );
        let title_bar = after
            .iter()
            .position(|id| id.as_str() == "TITLE_BAR")
            .expect("the window draws a title bar");
        let popup_root = after
            .iter()
            .position(|id| id.as_str() == "popup-root")
            .expect("the window owns the fixed popup root");
        assert_eq!(
            title_bar,
            popup_root - 1,
            "the title bar stays the window's last content child: {after:?}"
        );
    }
    #[test]
    fn the_gallery_confirm_should_replace_the_pane_widget_and_release_the_old_one() {
        let mut harness = Harness::new();
        let routes = harness.composition.frame_router.len();
        harness.click("PANE_WIDGET_BUTTON");
        assert!(harness.shell.borrow().pages().stage().gallery_open());
        let row = harness
            .debug_id_containing(".row.kytrix.")
            .expect("the gallery lists a widget");
        let chosen = row
            .as_str()
            .rsplit_once(".row.")
            .expect("a row's id ends in the widget id")
            .1
            .to_owned();
        harness.click(&row);
        let confirm = harness
            .debug_id_containing(".confirm")
            .expect("the gallery footer draws its confirm control");
        harness.click(&confirm);
        assert!(
            !harness.shell.borrow().pages().stage().gallery_open(),
            "the page leaves once it reported"
        );
        assert_eq!(
            harness.composition.frame_router.len(),
            routes,
            "the old widget's route is released as the new widget's route registers"
        );
        let layout = harness.shell.borrow().pages().stage().snapshot();
        let WorkspaceLayout::Pane { widget } = layout else {
            panic!("a fresh workspace is one pane");
        };
        assert_eq!(
            widget.id.as_str(),
            chosen,
            "the pane shows the widget the gallery confirmed"
        );
        assert_eq!(harness.count("WIDGET_SURFACE"), 1, "one widget, not two");
    }
    #[test]
    fn the_gallery_cancel_should_release_the_page_and_keep_the_pane_widget() {
        let mut harness = Harness::new();
        let routes = harness.composition.frame_router.len();
        let before = harness.shell.borrow().pages().stage().snapshot();
        harness.click("PANE_WIDGET_BUTTON");
        let cancel = harness
            .debug_id_containing(".cancel")
            .expect("the gallery footer draws its cancel control");
        harness.click(&cancel);
        assert!(!harness.shell.borrow().pages().stage().gallery_open());
        assert_eq!(harness.composition.frame_router.len(), routes);
        assert_eq!(
            harness.shell.borrow().pages().stage().snapshot(),
            before,
            "a cancelled page chooses nothing"
        );
        assert_eq!(harness.count("WIDGET_SURFACE"), 1);
    }

    #[test]
    fn the_menu_tab_order_skips_the_scroll_chrome() {
        let mut harness = Harness::with_config(many_workspaces(20));
        open_workspace_menu(&mut harness);
        let mut steps = 0;
        let mut observed = 0;
        while menu_open(&harness) && steps < 200 {
            harness.press_key(KeyCode::Tab, Modifiers::empty());
            steps += 1;
            if let Some(focused) = harness.focused_id() {
                observed += 1;
                assert!(
                    !focused.contains(":viewport") && !focused.contains(":scrollbar"),
                    "the menu never stops on the list chrome: {focused:?}"
                );
            }
        }

        assert!(observed > 0, "tab walks through menu controls");
        assert!(!menu_open(&harness), "tabbing out closes the menu");
    }

    #[test]
    fn scrolling_with_a_focused_row_should_keep_the_menu_open() {
        let mut harness = Harness::with_config(many_workspaces(20));
        open_workspace_menu(&mut harness);
        let mut row_focused = false;
        for _ in 0..8 {
            harness.press_key(KeyCode::Tab, Modifiers::empty());
            if harness.focused_id() == Some(row_id(0)) {
                row_focused = true;
                break;
            }
        }
        assert!(row_focused, "tab reaches the first workspace row");
        let row = harness.bounds(&row_id(2)).expect("a visible row");
        let centre = LogicalPoint::new(
            row.origin.x + row.size.width / 2.0,
            row.origin.y + row.size.height / 2.0,
        );
        let _ = harness.app.inject(InputEvent::scroll_lines(
            centre,
            LogicalPoint::new(px(0.0), px(-4.0)),
            Modifiers::empty(),
        ));
        harness.tick();

        assert!(
            menu_open(&harness),
            "the wheel scrolls the list instead of dismissing the menu"
        );
        assert!(harness.exists(&row_id(7)));
    }
}
