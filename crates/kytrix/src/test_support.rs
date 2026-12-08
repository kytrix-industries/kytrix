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
    math::{DevicePixelRatio, LogicalPoint, LogicalRect, LogicalSize, px},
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
        Self::with_config_scale(config, DevicePixelRatio::ONE)
    }
    pub(crate) fn with_config_scale(config: Config, dpr: DevicePixelRatio) -> Self {
        let mut app = TestApp::with_options(WindowOptions {
            title: SmolStr::new_static("Kytrix test"),
            size: LogicalSize::new(px(1280.0), px(960.0)),
            ..WindowOptions::default()
        });
        app.set_dpr(dpr);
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
            stack.extend(tree.children_ids(node).rev());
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
            if tree.get(candidate).is_ok_and(|entry| {
                matches!(
                    entry.style_patch().cursor,
                    Some(ui_core::paint::style::Cursor::Default)
                        | Some(ui_core::paint::style::Cursor::NotAllowed)
                )
            }) {
                return candidate;
            }
            if tree.get(candidate).is_ok() {
                stack.extend(tree.children_ids(candidate).rev());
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
    pub(crate) fn right_click(&mut self, debug_id: &str) {
        let node = self
            .node(debug_id)
            .unwrap_or_else(|| panic!("the window should draw {debug_id}"));
        let target = self.interactive_descendant(node);
        let bounds = self
            .tree()
            .get(target)
            .map(|node| node.layout().bounds)
            .unwrap_or_else(|_| panic!("{debug_id} should have a box"));
        let centre = LogicalPoint::new(
            bounds.origin.x + bounds.size.width / 2.0,
            bounds.origin.y + bounds.size.height / 2.0,
        );
        let _ = self.app.inject(InputEvent::PointerDown {
            position: centre,
            button: PointerButton::Secondary,
            modifiers: Modifiers::empty(),
            timestamp: Instant::now(),
        });
        let _ = self.app.inject(InputEvent::PointerUp {
            position: centre,
            button: PointerButton::Secondary,
            modifiers: Modifiers::empty(),
            timestamp: Instant::now(),
        });
        self.tick();
        self.tick();
    }
    pub(crate) fn children_bounds(&self, debug_id: &str) -> Vec<LogicalRect> {
        let Some(node) = self.node(debug_id) else {
            return Vec::new();
        };
        let tree = self.tree();
        tree.children_ids(node)
            .filter_map(|child| tree.get(child).ok().map(|child| child.layout().bounds))
            .collect()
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
                stack.extend(tree.children_ids(node).rev());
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
    use ui_core::paint::color::{Color, ColorResolver};
    use ui_kit::theme::role::Role;

    use super::*;
    use crate::shell::{
        metrics,
        root::{BODY_PANEL, FOOTER},
        sidebar::{
            SIDEBAR, SIDEBAR_ADD, SIDEBAR_DIVIDER, SIDEBAR_FUNCTIONS, SIDEBAR_HEADER, SIDEBAR_LIST,
            SIDEBAR_MENU_PANEL, SIDEBAR_SCRIM, SIDEBAR_TITLE, WORKSPACE_ROW, menu_entry_id,
        },
        title_bar::{
            TITLE_BAR_SETTINGS, TITLE_BAR_SIDEBAR, WINDOW_CLOSE, WINDOW_CLOSE_ACCENT,
            WINDOW_MAXIMIZE, WINDOW_MINIMIZE,
        },
    };
    fn command_modifiers() -> Modifiers {
        if cfg!(target_os = "macos") {
            Modifiers::META
        } else {
            Modifiers::CONTROL
        }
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
    fn row_id(index: usize) -> SmolStr {
        format_smolstr!("{WORKSPACE_ROW}_{index}")
    }
    fn open_sidebar(harness: &mut Harness) {
        harness.click(TITLE_BAR_SIDEBAR);
        assert!(
            harness.shell.borrow().sidebar().is_open(),
            "the title bar button opens the sidebar"
        );
        harness.settle();
    }
    fn open_row_menu(harness: &mut Harness, index: usize) {
        let open = harness.shell.borrow().sidebar().is_open();
        if !open {
            open_sidebar(harness);
        }
        harness.right_click(&row_id(index));
        assert!(
            harness.exists(SIDEBAR_MENU_PANEL),
            "the right click opens the workspace menu; ids: {:?}",
            harness.debug_ids()
        );
    }
    fn menu_labels(harness: &Harness) -> Vec<SmolStr> {
        harness.texts_under(SIDEBAR_MENU_PANEL)
    }
    fn role_color(harness: &Harness, role: Role) -> [f32; 4] {
        let theme = &harness.composition.theme;
        ColorResolver
            .resolve(theme.theme_for(theme.current(harness.app.app())).role(role))
            .components
    }
    fn sidebar_button(harness: &Harness) -> NodeId {
        let wrapper = harness.node(TITLE_BAR_SIDEBAR).expect("the sidebar button");
        harness
            .tree()
            .children_ids(wrapper)
            .next()
            .expect("the button's control")
    }
    fn sidebar_button_background(harness: &Harness) -> [f32; 4] {
        let background = harness
            .tree()
            .get(sidebar_button(harness))
            .expect("the sidebar button")
            .style_patch()
            .background
            .expect("the sidebar button paints a background");
        ColorResolver.resolve(background).components
    }
    fn assert_background(harness: &Harness, expected: [f32; 4], message: &str) {
        let actual = sidebar_button_background(harness);
        for (channel, (actual, expected)) in actual.iter().zip(expected).enumerate() {
            assert!(
                (actual - expected).abs() < 1.0e-4,
                "{message}: channel {channel} is {actual} where {expected} is expected"
            );
        }
    }
    fn transparent() -> [f32; 4] {
        ColorResolver.resolve(Color::TRANSPARENT).components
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
            TITLE_BAR_SIDEBAR,
            BODY_PANEL,
            "ROOT_PAGE",
            "WORKSPACE_STAGE",
            "PANE_BODY",
            "WIDGET_SURFACE",
            FOOTER,
            SIDEBAR,
            SIDEBAR_SCRIM,
            SIDEBAR_FUNCTIONS,
            SIDEBAR_DIVIDER,
            SIDEBAR_HEADER,
            SIDEBAR_TITLE,
            SIDEBAR_ADD,
            SIDEBAR_LIST,
        ] {
            assert!(
                harness.exists(selector),
                "the shell should draw {selector}; ids: {:?}",
                harness.debug_ids()
            );
        }
        assert!(
            harness.exists(&row_id(0)),
            "the sidebar lists the workspace"
        );
        assert!(
            !harness.exists("FOOTER_TABS") && !harness.exists("WORKSPACE_TAB_0"),
            "the footer no longer draws the workspace tabs"
        );
        assert!(
            !harness.exists("WORKSPACE_MENU") && !harness.exists("TITLE_BAR_WORKSPACE_MENU"),
            "the title bar no longer draws a workspace dropdown"
        );
        assert!(
            !harness.exists(SIDEBAR_MENU_PANEL),
            "the workspace menu starts closed"
        );
        assert!(harness.node_count() > 0);
    }
    #[test]
    fn the_page_should_leave_two_pixels_around_its_panels() {
        let harness = Harness::new();
        let size = harness.window_size();
        let bar = harness.bounds("TITLE_BAR").expect("the title bar is drawn");
        assert_eq!(bar.origin, LogicalPoint::new(px(2.0), px(2.0)));
        assert_eq!(bar.size.width, size.width - px(4.0));
        assert_eq!(bar.size.height, metrics::TITLE_BAR_HEIGHT);
        let body = harness.bounds(BODY_PANEL).expect("the body is drawn");
        assert_eq!(
            body.origin,
            LogicalPoint::new(px(2.0), bar.origin.y + bar.size.height + px(2.0))
        );
        assert_eq!(body.size.width, size.width - px(4.0));
        let footer = harness.bounds(FOOTER).expect("the footer is drawn");
        assert_eq!(footer.origin.x, body.origin.x);
        assert_eq!(footer.size.width, body.size.width);
        assert_eq!(footer.origin.y, body.origin.y + body.size.height + px(2.0));
        assert_eq!(footer.origin.y + footer.size.height, size.height - px(2.0));
    }
    #[test]
    fn the_footer_should_be_an_empty_twenty_four_pixel_strip() {
        let harness = Harness::new();
        let footer = harness.bounds(FOOTER).expect("the footer is drawn");
        assert_eq!(footer.size.height, metrics::FOOTER_HEIGHT);
        assert!(
            harness.children_bounds(FOOTER).is_empty(),
            "the footer reserves its space without drawing anything"
        );
        let node = harness.node(FOOTER).expect("the footer node");
        let patch = harness.tree().get(node).expect("the footer").style_patch();
        assert!(
            patch.background.is_none(),
            "the footer paints no background"
        );
        assert!(patch.border.is_none(), "the footer paints no border");
    }
    #[test]
    fn the_body_should_hold_the_page_alone() {
        let harness = Harness::new();
        let body = harness.node(BODY_PANEL).expect("the body node");
        let children: Vec<SmolStr> = harness
            .tree()
            .children_ids(body)
            .filter_map(|child| harness.tree().debug_id(child).map(SmolStr::from))
            .collect();
        assert_eq!(
            children,
            vec![SmolStr::new_static("ROOT_PAGE")],
            "the footer and the sidebar left the body"
        );
    }
    #[test]
    fn the_sidebar_add_button_should_show_its_tooltip() {
        let mut harness = Harness::with_config(two_workspaces());
        open_sidebar(&mut harness);
        harness.hover(SIDEBAR_ADD);
        harness.app.advance(time::Duration::from_millis(700));
        harness.settle();
        harness.settle();
        assert!(
            harness
                .texts()
                .iter()
                .any(|text| text.as_str() == "Add New Workspace"),
            "the add button should show `Add New Workspace`: {:?}",
            harness.texts()
        );
    }
    #[test]
    fn a_long_workspace_name_should_keep_the_row_bounded() {
        let mut config = config();
        config.workspaces = WorkspacesConfig {
            entries: vec![WorkspaceConfig {
                name: SmolStr::new("W".repeat(200)),
                layout: WorkspaceLayout::single_pane(),
            }],
            active: None,
        };
        let harness = Harness::with_config(config);
        let row = harness.bounds(&row_id(0)).expect("the row is drawn");
        let list = harness.bounds(SIDEBAR_LIST).expect("the list viewport");
        assert_eq!(row.size.height, metrics::WORKSPACE_ROW_HEIGHT);
        assert_eq!(row.size.width, list.size.width);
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
        for region in &regions {
            assert!(region.size.width > px(0.0) && region.size.height > px(0.0));
            assert_eq!(region.size.height, bar.size.height);
            assert!(region.origin.x >= bar.origin.x);
            assert!(
                region.origin.x + region.size.width <= bar.origin.x + bar.size.width,
                "the drag region stays inside the bar: {region:?}"
            );
            assert!(
                !intersects(region, &centre),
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
        assert_eq!(
            markets[0].size,
            LogicalSize::new(px(24.0), px(24.0)),
            "the title bar control is a 24 px square"
        );
        let size = harness.window_size();
        let offset = centre.origin.x + centre.size.width / 2.0 - size.width / 2.0;
        assert!(
            offset.abs() <= px(1.0),
            "the market button is one pixel off the window centre: {offset:?}"
        );
    }
    #[test]
    fn the_title_bar_controls_should_all_be_twenty_four_pixel_squares() {
        let harness = Harness::new();
        let square = LogicalSize::new(px(24.0), px(24.0));
        let icon = LogicalSize::new(px(16.0), px(16.0));
        let market_icon_size = LogicalSize::new(px(20.0), px(20.0));

        let settings_node = harness
            .node(TITLE_BAR_SETTINGS)
            .expect("the settings control is drawn");
        let settings = harness
            .tree()
            .get(settings_node)
            .expect("the settings control is drawn")
            .layout()
            .bounds;
        assert_eq!(settings.size, square, "the settings control");
        let icon_size = |control: NodeId| {
            let tree = harness.tree();
            let button = tree
                .children_ids(control)
                .next()
                .expect("the control's button");
            let icon = tree.children_ids(button).next().expect("the button's icon");
            tree.get(icon)
                .expect("the icon is drawn")
                .layout()
                .bounds
                .size
        };
        assert_eq!(icon_size(settings_node), icon, "the settings icon");
        let settings_button = {
            let tree = harness.tree();
            tree.children_ids(settings_node)
                .next()
                .expect("the settings button")
        };
        assert_eq!(
            harness
                .tree()
                .get(settings_button)
                .expect("the settings button")
                .style_patch()
                .cursor,
            Some(ui_core::paint::style::Cursor::Default),
            "the settings button uses the arrow cursor"
        );

        let sidebar_node = harness
            .node(TITLE_BAR_SIDEBAR)
            .expect("the sidebar control is drawn");
        let sidebar = harness
            .tree()
            .get(sidebar_node)
            .expect("the sidebar control is drawn")
            .layout()
            .bounds;
        assert_eq!(sidebar.size, square, "the sidebar control");
        assert_eq!(icon_size(sidebar_node), icon, "the sidebar icon");

        if metrics::draws_system_buttons() {
            for selector in [WINDOW_MINIMIZE, WINDOW_MAXIMIZE, WINDOW_CLOSE] {
                let bounds = harness.bounds(selector).expect("a window control");
                assert_eq!(bounds.size, square, "{selector}");
                let control = harness.node(selector).expect("a window control");
                assert_eq!(icon_size(control), icon, "{selector} icon");
            }
            let maximize = harness
                .bounds(WINDOW_MAXIMIZE)
                .expect("the maximize control is drawn");
            let region = harness
                .app
                .app()
                .window(harness.window)
                .expect("the window is alive")
                .maximize_hit_region()
                .expect("the maximize hit region is published");
            assert_eq!(
                region, maximize,
                "the native hit region is the maximize control"
            );
        }

        let trigger = harness
            .shell
            .borrow()
            .title_bar()
            .profile()
            .expect("the account control")
            .trigger_node()
            .expect("the account trigger");
        let account = harness
            .tree()
            .get(trigger)
            .expect("the account trigger is drawn")
            .layout()
            .bounds;
        assert_eq!(account.size, square, "the account control");
        let account_icon = {
            let tree = harness.tree();
            tree.children_ids(trigger)
                .next()
                .expect("the account placeholder icon")
        };
        let tree = harness.tree();
        assert_eq!(
            tree.get(account_icon)
                .expect("the account placeholder icon is drawn")
                .layout()
                .bounds
                .size,
            icon,
            "the account icon"
        );

        let centre = harness
            .node("TITLE_BAR_CENTER")
            .expect("the title bar centre is drawn");
        let (market, market_icon) = {
            let tree = harness.tree();
            let market = tree
                .children_ids(centre)
                .next()
                .expect("the market control");
            let market_icon = tree.children_ids(market).next().expect("the market icon");
            (market, market_icon)
        };
        let tree = harness.tree();
        assert_eq!(
            tree.get(market)
                .expect("the market control is drawn")
                .layout()
                .bounds
                .size,
            square,
            "the market control"
        );
        assert_eq!(
            tree.get(market_icon)
                .expect("the market icon is drawn")
                .layout()
                .bounds
                .size,
            market_icon_size,
            "the market icon keeps its own size"
        );
    }
    #[test]
    fn the_close_button_should_stand_at_the_title_bars_padding_from_the_right_edge() {
        if !metrics::draws_system_buttons() {
            return;
        }
        let harness = Harness::new();
        let bar = harness.bounds("TITLE_BAR").expect("the title bar is drawn");
        let close = harness
            .bounds(WINDOW_CLOSE)
            .expect("the close control is drawn");
        let gap = bar.origin.x + bar.size.width - (close.origin.x + close.size.width);

        assert_eq!(
            gap,
            metrics::TITLE_BAR_PADDING,
            "the close control sits on the bar's padding"
        );
    }
    #[test]
    fn the_close_control_should_tint_red_without_painting_a_background() {
        if !metrics::draws_system_buttons() {
            return;
        }
        let mut harness = Harness::new();
        harness.hover(WINDOW_CLOSE);
        harness.settle();
        let wrapper = harness.node(WINDOW_CLOSE).expect("the close control");
        let (button, icon) = {
            let tree = harness.tree();
            let button = tree
                .children_ids(wrapper)
                .next()
                .expect("the close control's button");
            let icon = tree
                .children_ids(button)
                .next()
                .expect("the close control's icon");
            (button, icon)
        };
        let tree = harness.tree();
        assert_eq!(
            tree.get(button)
                .expect("the close button")
                .style_patch()
                .background,
            None,
            "the close control paints no background"
        );
        harness.app.invalidate_all_chunks();
        let record = harness.app.drain().expect("the tint frame").clone();
        let actual = record
            .frame
            .as_ref()
            .and_then(|frame| {
                frame
                    .primitives
                    .iter()
                    .find(|primitive| primitive.node == icon)
                    .and_then(|primitive| primitive.image_modulation)
            })
            .map(|modulation| modulation.components)
            .expect("the close icon is painted");
        let expected = ColorResolver.resolve(WINDOW_CLOSE_ACCENT).components;
        for channel in 0..4 {
            assert!(
                (actual[channel] - expected[channel]).abs() < 1.0e-4,
                "the close icon uses the fixed close red, channel {channel}: {actual:?} vs {expected:?}"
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
        open_sidebar(&mut harness);
        harness.click(&row_id(1));
        harness.settle();
        assert!(!harness.exists("SETTINGS_PAGE"));
        assert!(stage_visible(&harness));
        assert_eq!(
            harness.shell.borrow().workspaces().active_name().as_str(),
            "two"
        );
        assert!(
            !harness.shell.borrow().sidebar().is_open(),
            "choosing a workspace collapses the sidebar"
        );
    }
    #[test]
    fn clicking_a_row_should_switch_the_workspace() {
        let mut harness = Harness::with_config(two_workspaces());
        open_sidebar(&mut harness);
        harness.click(&row_id(1));
        harness.settle();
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
        open_sidebar(&mut harness);
        harness.click(&row_id(0));
        harness.settle();
        assert_eq!(
            harness.shell.borrow().workspaces().active_name().as_str(),
            "one"
        );
    }
    #[test]
    fn the_add_button_should_create_a_workspace() {
        let mut harness = Harness::new();
        open_sidebar(&mut harness);
        harness.click(SIDEBAR_ADD);
        assert!(
            harness.exists("shell.name-alert.root"),
            "the add button asks for a name"
        );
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
        assert!(harness.exists(&row_id(1)), "the new workspace gets a row");
        assert!(
            harness
                .texts()
                .iter()
                .any(|text| text.as_str() == "Workspace 2"),
            "the row names the new workspace: {:?}",
            harness.texts()
        );
        assert!(
            harness.shell.borrow().sidebar().is_open(),
            "adding keeps the sidebar open"
        );
    }
    #[test]
    fn the_workspace_menu_should_rename_a_workspace() {
        let mut harness = Harness::with_config(two_workspaces());
        open_row_menu(&mut harness, 0);
        let labels = menu_labels(&harness);
        assert!(labels.iter().any(|text| text.as_str() == "Rename"));
        assert!(labels.iter().any(|text| text.as_str() == "Delete"));
        harness.click(&menu_entry_id(0));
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
            "the tab follows the rename: {:?}",
            harness.texts()
        );
    }
    #[test]
    fn the_workspace_menu_should_delete_a_workspace_after_confirmation() {
        let mut harness = Harness::with_config(two_workspaces());
        open_row_menu(&mut harness, 0);
        harness.click(&menu_entry_id(1));
        harness.tick();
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
            harness.shell.borrow().workspaces().active_name().as_str(),
            "two"
        );
        assert_eq!(
            harness
                .composition
                .hub
                .read(|config| config.workspaces.entries.len()),
            1
        );
        assert!(harness.exists(&row_id(0)));
        assert!(!harness.exists(&row_id(1)), "the deleted tab is gone");
    }
    #[test]
    fn the_workspace_menu_should_act_on_a_non_active_workspace() {
        let mut harness = Harness::with_config(two_workspaces());
        open_row_menu(&mut harness, 1);
        harness.click(&menu_entry_id(0));
        harness.tick();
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
        open_row_menu(&mut harness, 1);
        harness.click(&menu_entry_id(1));
        harness.tick();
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
            "one",
            "deleting another workspace keeps the active one"
        );
    }
    #[test]
    fn the_last_workspace_should_offer_no_delete_entry() {
        let mut harness = Harness::new();
        open_row_menu(&mut harness, 0);
        let labels = menu_labels(&harness);
        assert!(labels.iter().any(|text| text.as_str() == "Rename"));
        assert!(
            !labels.iter().any(|text| text.as_str() == "Delete"),
            "the only workspace cannot be deleted: {labels:?}"
        );
        assert!(!harness.exists(&menu_entry_id(1)));
    }
    #[test]
    fn the_sidebar_should_start_closed_and_cover_the_body() {
        let harness = Harness::new();
        assert!(
            !harness.shell.borrow().sidebar().is_open(),
            "the sidebar starts collapsed"
        );
        let body = harness.bounds(BODY_PANEL).expect("the body is drawn");
        let sidebar = harness.bounds(SIDEBAR).expect("the sidebar is laid out");
        assert_eq!(sidebar.origin.x, body.origin.x);
        assert_eq!(sidebar.origin.y, body.origin.y);
        assert_eq!(sidebar.size.height, body.size.height);
        assert_eq!(sidebar.size.width, metrics::SIDEBAR_WIDTH);
    }
    #[test]
    fn the_sidebar_layout_should_stack_its_sections() {
        let mut harness = Harness::with_config(two_workspaces());
        open_sidebar(&mut harness);
        let sidebar = harness.bounds(SIDEBAR).expect("the sidebar");
        let functions = harness.bounds(SIDEBAR_FUNCTIONS).expect("the functions");
        let divider = harness.bounds(SIDEBAR_DIVIDER).expect("the divider");
        let header = harness.bounds(SIDEBAR_HEADER).expect("the header");
        let title = harness.bounds(SIDEBAR_TITLE).expect("the title");
        let add = harness.bounds(SIDEBAR_ADD).expect("the add button");
        let list = harness.bounds(SIDEBAR_LIST).expect("the list");
        let row = harness.bounds(&row_id(0)).expect("the first row");
        assert_eq!(functions.size.height, metrics::SIDEBAR_FUNCTION_HEIGHT);
        assert_eq!(divider.size.height, metrics::SIDEBAR_DIVIDER_HEIGHT);
        assert_eq!(header.size.height, metrics::SIDEBAR_HEADER_HEIGHT);
        assert!(functions.origin.y < divider.origin.y);
        assert!(divider.origin.y < header.origin.y);
        assert!(header.origin.y < list.origin.y);
        assert!(
            row.origin.y >= list.origin.y
                && row.origin.y + row.size.height <= list.origin.y + list.size.height,
            "the first row sits inside the list viewport: {row:?} vs {list:?}"
        );
        assert!(list.origin.y + list.size.height <= sidebar.origin.y + sidebar.size.height);
        assert!(
            title.origin.x < add.origin.x,
            "the title sits left of the add button"
        );
        assert!(
            (title.origin.y + title.size.height / 2.0
                - (header.origin.y + header.size.height / 2.0))
                .abs()
                <= px(2.0),
            "the title and the add button share the header row"
        );
        assert_eq!(
            harness.texts_under(SIDEBAR_TITLE),
            vec![SmolStr::new_static("Workspaces")]
        );
    }
    #[test]
    fn the_sidebar_button_should_toggle_the_sidebar() {
        let mut harness = Harness::with_config(two_workspaces());
        assert!(
            !harness.app.app().animations_running(harness.window),
            "nothing animates before the first press"
        );
        let _ = harness
            .app
            .move_pointer(LogicalPoint::new(px(600.0), px(600.0)));
        harness.settle();
        assert_background(
            &harness,
            transparent(),
            "the collapsed sidebar leaves the button unchecked",
        );
        harness.click(TITLE_BAR_SIDEBAR);
        assert!(harness.shell.borrow().sidebar().is_open());
        assert!(
            harness.app.app().animations_running(harness.window),
            "opening runs the slide and fade"
        );
        harness.settle();
        assert!(
            !harness.app.app().animations_running(harness.window),
            "the animation settles"
        );
        assert_background(
            &harness,
            role_color(&harness, Role::VeilActive),
            "the open sidebar leaves the button checked",
        );
        let patch = harness
            .tree()
            .get(harness.node(SIDEBAR).expect("the sidebar"))
            .expect("the sidebar")
            .style_patch();
        assert_eq!(patch.visible, Some(true), "the open sidebar is painted");
        assert_eq!(
            patch.pointer_events,
            Some(true),
            "the open sidebar takes the pointer"
        );
        let scrim = {
            let node = harness.node(SIDEBAR_SCRIM).expect("the scrim");
            harness.tree().get(node).expect("the scrim").style_patch()
        };
        assert_eq!(scrim.visible, Some(true), "the scrim covers the body");
        assert_eq!(scrim.pointer_events, Some(true));

        harness.click(TITLE_BAR_SIDEBAR);
        harness.settle();
        assert!(!harness.shell.borrow().sidebar().is_open());
        let _ = harness
            .app
            .move_pointer(LogicalPoint::new(px(600.0), px(600.0)));
        harness.settle();
        assert_background(
            &harness,
            transparent(),
            "closing returns the button to unchecked",
        );
        let patch = harness
            .tree()
            .get(harness.node(SIDEBAR).expect("the sidebar"))
            .expect("the sidebar")
            .style_patch();
        assert_eq!(patch.visible, Some(false), "the closed sidebar is hidden");
        assert_eq!(patch.pointer_events, Some(false));
    }
    #[test]
    fn a_click_outside_the_sidebar_should_only_close_it() {
        let mut harness = Harness::with_config(two_workspaces());
        open_sidebar(&mut harness);
        let button = harness
            .bounds("PANE_WIDGET_BUTTON")
            .expect("the pane widget button");
        assert!(
            button.origin.x > px(metrics::SIDEBAR_WIDTH.value()),
            "the control sits right of the open sidebar: {button:?}"
        );
        let centre = LogicalPoint::new(
            button.origin.x + button.size.width / 2.0,
            button.origin.y + button.size.height / 2.0,
        );
        harness.click_at(centre);
        harness.settle();
        assert!(
            !harness.shell.borrow().sidebar().is_open(),
            "the press outside the sidebar closes it"
        );
        assert!(
            !harness.shell.borrow().pages().stage().gallery_open(),
            "the swallowed press never reaches the pane control"
        );
    }
    #[test]
    fn a_reduced_motion_shell_should_land_the_sidebar_at_once() {
        let mut harness = Harness::with_config(two_workspaces());
        harness.app.app_mut().set_reduce_motion(true);
        harness.click(TITLE_BAR_SIDEBAR);
        assert!(
            !harness.app.app().animations_running(harness.window),
            "reduce_motion registers no animation slot"
        );
        harness.tick();
        let patch = harness
            .tree()
            .get(harness.node(SIDEBAR).expect("the sidebar"))
            .expect("the sidebar")
            .style_patch();
        assert_eq!(patch.visible, Some(true));
        harness.click(TITLE_BAR_SIDEBAR);
        harness.tick();
        let patch = harness
            .tree()
            .get(harness.node(SIDEBAR).expect("the sidebar"))
            .expect("the sidebar")
            .style_patch();
        assert_eq!(patch.visible, Some(false));
    }
    #[test]
    fn many_workspaces_should_scroll_the_active_row_into_view() {
        let mut config = many_workspaces(40);
        config.workspaces.active = Some(SmolStr::new_static("Workspace 40"));
        let mut harness = Harness::with_config(config);
        open_sidebar(&mut harness);
        let list = harness.bounds(SIDEBAR_LIST).expect("the list viewport");
        let offset = harness
            .shell
            .borrow()
            .sidebar()
            .scroll_offset(harness.app.app());
        let step = metrics::WORKSPACE_ROW_HEIGHT.value() + metrics::WORKSPACE_ROW_GAP.value();
        let top = step * 39.0;
        let bottom = top + metrics::WORKSPACE_ROW_HEIGHT.value();
        assert!(
            offset.y.value() > 0.0,
            "the overflowing list scrolled to the active row: {offset:?}"
        );
        assert!(
            offset.y.value() <= top + 0.5,
            "the active row's top stays inside the viewport: {offset:?}"
        );
        assert!(
            offset.y.value() + list.size.height.value() >= bottom - 0.5,
            "the active row's bottom stays inside the viewport: {offset:?}"
        );
    }
    #[test]
    fn a_language_write_should_relabel_the_sidebar() {
        let mut harness = Harness::with_config(two_workspaces());
        let title_before = harness.node(SIDEBAR_TITLE).expect("the title");
        let row_before = harness.node(&row_id(0)).expect("the first row");
        harness
            .composition
            .hub
            .edit(harness.app.app_mut(), |config| {
                config.language = Language::ZhCn;
            })
            .expect("the in-memory store stores the language");
        harness.tick();
        harness.settle();
        assert_ne!(
            title_before,
            harness.node(SIDEBAR_TITLE).expect("the title"),
            "the sidebar rebuilds its labels for the new language"
        );
        assert_ne!(
            row_before,
            harness.node(&row_id(0)).expect("the first row"),
            "the sidebar rebuilds the rows for the new language"
        );
        assert_eq!(
            harness.texts_under(SIDEBAR_TITLE),
            vec![SmolStr::new_static("工作区")]
        );
        open_row_menu(&mut harness, 0);
        let labels = menu_labels(&harness);
        assert!(labels.iter().any(|text| text.as_str() == "修改名称"));
        assert!(labels.iter().any(|text| text.as_str() == "删除"));
        harness.press_key(KeyCode::Escape, Modifiers::empty());
        harness.settle();
        assert!(!harness.exists(SIDEBAR_MENU_PANEL));
    }
    #[test]
    fn the_workspace_menu_should_open_at_the_pointer() {
        let mut harness = Harness::with_config(two_workspaces());
        open_sidebar(&mut harness);
        let row = harness.bounds(&row_id(0)).expect("the row");
        let point = LogicalPoint::new(
            row.origin.x + row.size.width / 2.0,
            row.origin.y + row.size.height / 2.0,
        );
        harness.right_click(&row_id(0));
        assert!(harness.exists(SIDEBAR_MENU_PANEL));
        let panel = harness.bounds(SIDEBAR_MENU_PANEL).expect("the menu panel");
        assert!(
            (panel.origin.x - point.x).abs() <= px(1.0),
            "the menu's left edge sits on the pointer: {panel:?} vs {point:?}"
        );
        assert!(
            (panel.origin.y - point.y).abs() <= px(1.0),
            "the menu's top edge sits on the pointer: {panel:?} vs {point:?}"
        );
    }
    #[test]
    fn the_workspace_menu_should_close_on_an_outside_press() {
        let mut harness = Harness::with_config(two_workspaces());
        open_row_menu(&mut harness, 0);
        let functions = harness
            .bounds(SIDEBAR_FUNCTIONS)
            .expect("the functions area");
        harness.click_at(LogicalPoint::new(
            functions.origin.x + functions.size.width / 2.0,
            functions.origin.y + functions.size.height / 2.0,
        ));
        harness.settle();
        assert!(
            !harness.exists(SIDEBAR_MENU_PANEL),
            "a press outside the menu closes it"
        );
        assert!(
            harness.shell.borrow().sidebar().is_open(),
            "the press stays inside the sidebar"
        );
    }
    #[test]
    fn tab_and_enter_should_select_the_focused_workspace() {
        let mut harness = Harness::with_config(two_workspaces());
        open_sidebar(&mut harness);
        let target = row_id(1);
        let mut reached = false;
        for _ in 0..60 {
            harness.press_key(KeyCode::Tab, Modifiers::empty());
            if harness.focused_id() == Some(target.clone()) {
                reached = true;
                break;
            }
        }
        assert!(reached, "tab walks into the workspace rows");
        harness.press_key(KeyCode::Enter, Modifiers::empty());
        assert_eq!(
            harness.shell.borrow().workspaces().active_name().as_str(),
            "two"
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
        let trigger = harness
            .shell
            .borrow()
            .title_bar()
            .profile()
            .expect("the title bar built the account control")
            .trigger_node()
            .expect("the account control draws its trigger");
        assert!(
            harness.tree().get(trigger).is_ok(),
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
    fn the_body_should_follow_the_title_bar() {
        let harness = Harness::new();
        let tree = harness.tree();
        let root = tree.root();
        let ids: Vec<SmolStr> = tree
            .children_ids(root)
            .filter_map(|child| tree.debug_id(child).map(SmolStr::from))
            .collect();
        let title = ids
            .iter()
            .position(|id| id.as_str() == "TITLE_BAR")
            .expect("the window draws a title bar");
        let body = ids
            .iter()
            .position(|id| id.as_str() == BODY_PANEL)
            .expect("the window draws the body");
        assert!(title < body, "the title bar comes before the body: {ids:?}");
        assert!(!ids.iter().any(|id| id.as_str() == "WORKSPACE_MENU"));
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

    fn pixel_at(image: &ui_core::test_support::snapshot::SnapshotImage, x: u32, y: u32) -> [u8; 4] {
        let offset = ((y * image.width + x) * 4) as usize;
        [
            image.rgba8[offset],
            image.rgba8[offset + 1],
            image.rgba8[offset + 2],
            image.rgba8[offset + 3],
        ]
    }

    fn device_px(value: f32, dpr: f32) -> u32 {
        (value * dpr).round() as u32
    }

    #[test]
    fn the_shell_frame_should_align_to_the_device_grid() {
        let _guard = ui_core::test_support::snapshot::gpu_guard();
        for factor in [1.0f32, 1.25, 1.5, 1.75, 2.0] {
            let dpr = DevicePixelRatio::new(factor).expect("valid dpr");
            let harness = Harness::with_config_scale(config(), dpr);
            let image = harness.app.read_pixels().expect("readback");
            let background = pixel_at(&image, 0, 0);
            let bar = harness.bounds("TITLE_BAR").expect("title bar");
            let body = harness.bounds(BODY_PANEL).expect("body");
            let margin = device_px(2.0, factor);
            let border = device_px(1.0, factor);
            let bar_top = device_px(bar.origin.y.value(), factor);
            let bar_height = device_px(bar.size.height.value(), factor);
            let bar_middle = bar_top + bar_height / 2;

            let mut left = 0u32;
            while left < image.width && pixel_at(&image, left, bar_middle) == background {
                left += 1;
            }
            let mut right = 0u32;
            while right < image.width
                && pixel_at(&image, image.width - 1 - right, bar_middle) == background
            {
                right += 1;
            }
            let mut top = 0u32;
            while top < image.height && pixel_at(&image, image.width / 2, top) == background {
                top += 1;
            }
            let mut bottom = 0u32;
            while bottom < image.height
                && pixel_at(&image, image.width / 2, image.height - 1 - bottom) == background
            {
                bottom += 1;
            }
            let mut border_width = 0u32;
            let edge = pixel_at(&image, left, bar_middle);
            while left + border_width < image.width
                && pixel_at(&image, left + border_width, bar_middle) == edge
                && border_width < border + 2
            {
                border_width += 1;
            }
            let bar_bottom = bar_top + bar_height;
            let body_top = device_px(body.origin.y.value(), factor);
            let mut gap = 0u32;
            for y in bar_bottom..body_top {
                if pixel_at(&image, image.width / 2, y) == background {
                    gap += 1;
                }
            }

            assert_eq!(left, margin, "dpr {factor}: left gutter");
            assert_eq!(right, margin, "dpr {factor}: right gutter");
            assert_eq!(top, margin, "dpr {factor}: top gutter");
            let footer_strip = device_px(2.0 + metrics::FOOTER_HEIGHT.value() + 2.0, factor);
            assert!(
                (bottom as f32 - footer_strip as f32).abs() <= 1.0,
                "dpr {factor}: the transparent footer and its gutters: {bottom} vs {footer_strip}"
            );
            assert_eq!(gap, margin, "dpr {factor}: bar-body gap");
            assert_eq!(border_width, border, "dpr {factor}: border width");
        }
    }

    #[test]
    fn the_sidebar_should_follow_the_body_through_a_resize() {
        for factor in [1.0f32, 1.25] {
            let dpr = DevicePixelRatio::new(factor).expect("valid dpr");
            let mut harness = Harness::with_config_scale(two_workspaces(), dpr);
            harness
                .app
                .app_mut()
                .window_mut(harness.window)
                .expect("the window is alive")
                .set_size(LogicalSize::new(px(1000.0), px(700.0)));
            harness.tick();
            let body = harness.bounds(BODY_PANEL).expect("the body is drawn");
            let sidebar = harness.bounds(SIDEBAR).expect("the sidebar is laid out");
            let tolerance = px(0.01);
            assert!(
                (sidebar.origin.y - body.origin.y).abs() <= tolerance
                    && (sidebar.size.height - body.size.height).abs() <= tolerance,
                "dpr {factor}: the resized sidebar is {sidebar:?} against {body:?}"
            );
        }
    }

    #[test]
    fn the_sidebar_should_track_the_body_at_every_scale() {
        for factor in [1.0f32, 1.25, 1.5, 1.75, 2.0, 3.0] {
            let dpr = DevicePixelRatio::new(factor).expect("valid dpr");
            let harness = Harness::with_config_scale(config(), dpr);
            let body = harness.bounds(BODY_PANEL).expect("the body is drawn");
            let sidebar = harness.bounds(SIDEBAR).expect("the sidebar is laid out");
            let scrim = harness
                .bounds(SIDEBAR_SCRIM)
                .expect("the scrim is laid out");
            let tolerance = px(0.01);
            assert!(
                (sidebar.origin.x - body.origin.x).abs() <= tolerance,
                "dpr {factor}: the sidebar's left edge is {sidebar:?} against {body:?}"
            );
            assert!(
                (sidebar.origin.y - body.origin.y).abs() <= tolerance,
                "dpr {factor}: the sidebar's top edge is {sidebar:?} against {body:?}"
            );
            assert!(
                (sidebar.size.height - body.size.height).abs() <= tolerance,
                "dpr {factor}: the sidebar's height is {sidebar:?} against {body:?}"
            );
            assert_eq!(sidebar.size.width, metrics::SIDEBAR_WIDTH);
            assert!(
                (scrim.origin.x - body.origin.x).abs() <= tolerance
                    && (scrim.origin.y - body.origin.y).abs() <= tolerance,
                "dpr {factor}: the scrim covers the body: {scrim:?} against {body:?}"
            );
            assert!(
                (scrim.size.width - body.size.width).abs() <= tolerance
                    && (scrim.size.height - body.size.height).abs() <= tolerance,
                "dpr {factor}: the scrim's size is {scrim:?} against {body:?}"
            );
        }
    }
}
