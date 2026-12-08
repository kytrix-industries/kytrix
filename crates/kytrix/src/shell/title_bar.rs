use i18n::{language::codes::LanguageCode, t_smol, translate::Translate};
use market_participants_ui::{host::MarketParticipantsHost, menu::MarketParticipants};
use profile_ui::profile::ProfileMenu;
use smol_str::SmolStr;
use ui_core::{
    app::App,
    error::EngineError,
    math::{LogicalPx, LogicalRect, px},
    node::id::NodeId,
    paint::{color::Color, style_builder::StyleBuilder},
    window::{WindowId, WindowState},
};
use ui_kit::{
    kit::{
        button::Button,
        chrome::{ChromeAccent, ChromeButton},
        icon::IconKind,
    },
    theme::{handle::ThemeHandle, role::Role},
};
use updater_ui::{indicator::UpdateIndicator, updater::Updater};

use super::{
    intent::Intent,
    metrics,
    ui::{self, Intents},
};
use crate::composition::Composition;

pub(crate) const TITLE_BAR: &str = "TITLE_BAR";
pub(crate) const TITLE_BAR_CENTER: &str = "TITLE_BAR_CENTER";
pub(crate) const TITLE_BAR_SETTINGS: &str = "TITLE_BAR_SETTINGS";
pub(crate) const TITLE_BAR_SIDEBAR: &str = "TITLE_BAR_SIDEBAR";

pub(crate) const WINDOW_MINIMIZE: &str = "WINDOW_MINIMIZE";
pub(crate) const WINDOW_MAXIMIZE: &str = "WINDOW_MAXIMIZE";
pub(crate) const WINDOW_CLOSE: &str = "WINDOW_CLOSE";

pub(crate) const WINDOW_CLOSE_ACCENT: Color =
    Color::srgb(0.909_803_9, 0.066_666_67, 0.137_254_9, 1.0);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SystemButton {
    Minimize,
    Maximize,
    Close,
}

pub(crate) struct TitleBar {
    window: WindowId,
    node: NodeId,
    left: NodeId,
    center: NodeId,
    right: NodeId,
    intents: Intents,
    theme: ThemeHandle,
    translate: Translate,
    language: LanguageCode,
    sidebar: Option<Button>,
    sidebar_node: Option<NodeId>,
    sidebar_open: bool,
    settings: Option<ChromeButton>,
    settings_node: Option<NodeId>,
    system_buttons: Vec<(SystemButton, ChromeButton, NodeId)>,
    market: Option<MarketParticipants>,
    profile: Option<ProfileMenu>,
    updater: Option<Updater>,
    indicator: Option<UpdateIndicator>,
    right_inset: Option<NodeId>,
    maximized: bool,
    drag_regions: Vec<LogicalRect>,
}

impl TitleBar {
    pub(crate) fn build(
        app: &mut App,
        window: WindowId,
        root: NodeId,
        composition: &Composition,
        intents: Intents,
    ) -> Result<Self, EngineError> {
        let node = ui::panel(
            app,
            window,
            root,
            TITLE_BAR,
            StyleBuilder::new()
                .height(metrics::TITLE_BAR_HEIGHT)
                .flex_none()
                .flex_row()
                .items_center()
                .gap(metrics::CONTROL_GAP)
                .padding(metrics::TITLE_BAR_PADDING)
                .build(),
            metrics::TITLE_BAR_RADIUS,
            Role::SurfaceRaised,
            &composition.theme,
        )?;
        let left = ui::container(
            app,
            window,
            node,
            StyleBuilder::new()
                .flex_1()
                .min_width_0()
                .flex_row()
                .items_center()
                .height_full()
                .build(),
        )?;
        ui::container(
            app,
            window,
            left,
            StyleBuilder::new()
                .flex_none()
                .width(metrics::bar_inset())
                .height_full()
                .build(),
        )?;
        let center = ui::named(
            app,
            window,
            node,
            TITLE_BAR_CENTER,
            StyleBuilder::new()
                .flex_none()
                .flex_row()
                .items_center()
                .height_full()
                .build(),
        )?;
        let right = ui::container(
            app,
            window,
            node,
            StyleBuilder::new()
                .flex_1()
                .min_width_0()
                .flex_row()
                .items_center()
                .justify_end()
                .height_full()
                .gap(metrics::CONTROL_GAP)
                .build(),
        )?;

        let maximized = app
            .window(window)
            .is_some_and(|target| target.state().maximized);

        let mut bar = Self {
            window,
            node,
            left,
            center,
            right,
            intents,
            theme: composition.theme.clone(),
            translate: composition.translate.clone(),
            language: composition.translate.language(),
            sidebar: None,
            sidebar_node: None,
            sidebar_open: false,
            settings: None,
            settings_node: None,
            system_buttons: Vec::new(),
            market: None,
            profile: None,
            updater: None,
            indicator: None,
            right_inset: None,
            maximized,
            drag_regions: Vec::new(),
        };
        bar.build_market_menu(app, composition)?;
        bar.build_updater(app, composition)?;
        bar.build_profile(app, composition)?;
        bar.build_sidebar(app)?;
        bar.build_settings(app)?;
        if metrics::draws_system_buttons() {
            for which in [
                SystemButton::Minimize,
                SystemButton::Maximize,
                SystemButton::Close,
            ] {
                let (button, wrapper) = bar.build_system_button(app, which)?;
                bar.system_buttons.push((which, button, wrapper));
            }
        }
        let right_inset = metrics::bar_right_inset()
            .map(|inset| {
                ui::container(
                    app,
                    window,
                    right,
                    StyleBuilder::new()
                        .flex_none()
                        .width((inset - metrics::CONTROL_GAP).max(LogicalPx::ZERO))
                        .height_full()
                        .build(),
                )
            })
            .transpose()?;
        bar.right_inset = right_inset;

        Ok(bar)
    }

    fn build_market_menu(
        &mut self,
        app: &mut App,
        composition: &Composition,
    ) -> Result<(), EngineError> {
        let Ok(host) =
            MarketParticipantsHost::from_services(std::rc::Rc::clone(composition.services()))
        else {
            log::warn!("the market participants menu is unavailable: no directory connector");
            return Ok(());
        };
        let mut menu = MarketParticipants::new(host, app);
        if let Err(error) = menu.build(app, self.window, self.center) {
            log::error!("the market participants menu could not be built: {error}");
            return Ok(());
        }
        self.market = Some(menu);

        Ok(())
    }

    fn build_updater(
        &mut self,
        app: &mut App,
        composition: &Composition,
    ) -> Result<(), EngineError> {
        let updater = Updater::install(
            app,
            self.window,
            std::rc::Rc::clone(composition.services()),
            composition.updater_deps(),
        );
        let indicator = UpdateIndicator::mount(
            app,
            self.window,
            self.right,
            std::rc::Rc::clone(composition.services()),
            updater.clone(),
            "kytrix.updater",
        );
        self.updater = Some(updater);
        self.indicator = Some(indicator);

        Ok(())
    }

    fn build_profile(
        &mut self,
        app: &mut App,
        composition: &Composition,
    ) -> Result<(), EngineError> {
        let mut menu = ProfileMenu::new(composition.profile_host());
        menu.build(app, self.window, self.right)?;
        self.profile = Some(menu);

        Ok(())
    }

    fn build_settings(&mut self, app: &mut App) -> Result<(), EngineError> {
        let wrapper = ui::named(
            app,
            self.window,
            self.right,
            TITLE_BAR_SETTINGS,
            StyleBuilder::new().build(),
        )?;
        self.settings_node = Some(wrapper);
        self.build_settings_button(app, wrapper)
    }

    fn build_sidebar(&mut self, app: &mut App) -> Result<(), EngineError> {
        let wrapper = ui::named(
            app,
            self.window,
            self.left,
            TITLE_BAR_SIDEBAR,
            StyleBuilder::new().flex_none().build(),
        )?;
        self.sidebar_node = Some(wrapper);
        self.build_sidebar_button(app, wrapper)
    }

    fn build_sidebar_button(&mut self, app: &mut App, wrapper: NodeId) -> Result<(), EngineError> {
        let label = t_smol!(self.translate, "window.sidebar");
        let intents = self.intents.clone();
        let button = Button::new(
            app,
            self.theme.clone(),
            SmolStr::new_static("kytrix.titlebar.sidebar"),
        )
        .ghost()
        .size(metrics::TITLE_BAR_CONTROL, metrics::TITLE_BAR_CONTROL)
        .icon(IconKind::Sidebar)
        .icon_size(metrics::TITLE_BAR_ICON)
        .selected(self.sidebar_open)
        .tooltip_text(label.clone())
        .a11y_label(label)
        .on_click(move |ctx| ui::report(ctx, &intents, Intent::ToggleSidebar));
        button.build(app, self.window, wrapper)?;
        self.sidebar = Some(button);

        Ok(())
    }

    fn build_settings_button(&mut self, app: &mut App, wrapper: NodeId) -> Result<(), EngineError> {
        let label = t_smol!(self.translate, "window.settings");
        let intents = self.intents.clone();
        let button = ChromeButton::new(
            app,
            self.theme.clone(),
            SmolStr::new_static("kytrix.titlebar.settings"),
        )
        .icon(IconKind::GearSix)
        .tooltip_text(label.clone())
        .a11y_label(label)
        .on_click(move |ctx| ui::report(ctx, &intents, Intent::ToggleSettings));
        button.build(app, self.window, wrapper)?;
        self.settings = Some(button);

        Ok(())
    }

    fn build_system_button(
        &mut self,
        app: &mut App,
        which: SystemButton,
    ) -> Result<(ChromeButton, NodeId), EngineError> {
        let (label, icon, selector) = match which {
            SystemButton::Minimize => (
                t_smol!(self.translate, "window.system.minimize"),
                IconKind::Minus,
                WINDOW_MINIMIZE,
            ),
            SystemButton::Maximize if self.maximized => (
                t_smol!(self.translate, "window.system.restore"),
                IconKind::CopySimple,
                WINDOW_MAXIMIZE,
            ),
            SystemButton::Maximize => (
                t_smol!(self.translate, "window.system.maximize"),
                IconKind::Square,
                WINDOW_MAXIMIZE,
            ),
            SystemButton::Close => (
                t_smol!(self.translate, "window.system.close"),
                IconKind::X,
                WINDOW_CLOSE,
            ),
        };
        let intent = match which {
            SystemButton::Minimize => Intent::Minimize,
            SystemButton::Maximize => Intent::ToggleMaximize,
            SystemButton::Close => Intent::CloseWindow,
        };
        let key = match which {
            SystemButton::Minimize => "kytrix.titlebar.minimize",
            SystemButton::Maximize => "kytrix.titlebar.maximize",
            SystemButton::Close => "kytrix.titlebar.close",
        };
        let intents = self.intents.clone();
        let accent = match which {
            SystemButton::Close => ChromeAccent::Fixed(WINDOW_CLOSE_ACCENT),
            SystemButton::Minimize | SystemButton::Maximize => ChromeAccent::Brand,
        };
        let button = ChromeButton::new(app, self.theme.clone(), SmolStr::new_static(key))
            .icon(icon)
            .accent(accent)
            .tooltip_text(label.clone())
            .a11y_label(label)
            .on_click(move |ctx| ui::report(ctx, &intents, intent.clone()));
        let wrapper = ui::named(
            app,
            self.window,
            self.right,
            selector,
            StyleBuilder::new().build(),
        )?;
        button.build(app, self.window, wrapper)?;

        Ok((button, wrapper))
    }

    pub(crate) fn sync(&mut self, app: &mut App) -> Result<(), EngineError> {
        if app.window(self.window).is_none() {
            return Ok(());
        }

        if let Some(market) = &mut self.market
            && let Err(error) = market.sync(app)
        {
            log::error!("the market participants menu could not be synchronized: {error}");
        }
        if let Some(profile) = &mut self.profile
            && let Err(error) = profile.sync(app)
        {
            log::error!("the account control could not be synchronized: {error}");
        }
        if let Some(sidebar) = &self.sidebar
            && let Err(error) = sidebar.sync(app)
        {
            log::error!("the sidebar button could not be synchronized: {error}");
        }
        if let Some(settings) = &self.settings
            && let Err(error) = settings.sync(app)
        {
            log::error!("the settings button could not be synchronized: {error}");
        }
        for (_, button, _) in &self.system_buttons {
            if let Err(error) = button.sync(app) {
                log::error!("a window button could not be synchronized: {error}");
            }
        }

        let language = self.translate.language();
        if language != self.language {
            self.language = language;
            self.rebuild_chrome(app)?;
        }

        self.sync_window_state(app)?;
        self.publish_drag_regions(app);
        self.publish_maximize_hit_region(app);

        Ok(())
    }

    pub(crate) fn set_sidebar_open(&mut self, app: &mut App, open: bool) {
        if self.sidebar_open == open {
            return;
        }
        self.sidebar_open = open;
        if let Some(sidebar) = &self.sidebar {
            sidebar.set_selected(app, open);
        }
    }

    fn rebuild_chrome(&mut self, app: &mut App) -> Result<(), EngineError> {
        if let Some(sidebar) = self.sidebar.take() {
            if let Some(node) = sidebar.node() {
                let _ = app.remove_node(self.window, node);
            }
            sidebar.release(app);
        }
        if let Some(wrapper) = self.sidebar_node {
            self.build_sidebar_button(app, wrapper)?;
        }
        if let Some(settings) = self.settings.take() {
            if let Some(node) = settings.node() {
                let _ = app.remove_node(self.window, node);
            }
            settings.release(app);
        }
        if let Some(wrapper) = self.settings_node {
            self.build_settings_button(app, wrapper)?;
        }
        for (_, button, wrapper) in std::mem::take(&mut self.system_buttons) {
            button.release(app);
            let _ = app.remove_node(self.window, wrapper);
        }
        if metrics::draws_system_buttons() {
            for which in [
                SystemButton::Minimize,
                SystemButton::Maximize,
                SystemButton::Close,
            ] {
                let (button, wrapper) = self.build_system_button(app, which)?;
                self.system_buttons.push((which, button, wrapper));
            }
        }
        self.order_right_children(app)
    }

    fn sync_window_state(&mut self, app: &mut App) -> Result<(), EngineError> {
        let Some(state): Option<WindowState> = app.window(self.window).map(|target| target.state())
        else {
            return Ok(());
        };
        if state.maximized == self.maximized {
            return Ok(());
        }
        self.maximized = state.maximized;

        let Some(index) = self
            .system_buttons
            .iter()
            .position(|(which, _, _)| *which == SystemButton::Maximize)
        else {
            return Ok(());
        };
        let (_, old, old_wrapper) = self.system_buttons.remove(index);
        old.release(app);
        let _ = app.remove_node(self.window, old_wrapper);
        let (button, wrapper) = self.build_system_button(app, SystemButton::Maximize)?;
        self.system_buttons
            .insert(index, (SystemButton::Maximize, button, wrapper));
        self.order_right_children(app)
    }

    fn order_right_children(&self, app: &mut App) -> Result<(), EngineError> {
        let wrappers: Vec<NodeId> = self
            .system_buttons
            .iter()
            .map(|(_, _, wrapper)| *wrapper)
            .collect();
        let tree = ui::tree(app, self.window)?;
        let mut order: Vec<NodeId> = tree
            .children_ids(self.right)
            .filter(|child| !wrappers.contains(child) && Some(*child) != self.right_inset)
            .collect();
        order.extend(wrappers);
        if let Some(inset) = self.right_inset {
            order.push(inset);
        }
        tree.reorder_children(self.right, &order)
    }

    fn publish_drag_regions(&mut self, app: &mut App) {
        let Some(target) = app.window(self.window) else {
            return;
        };
        let tree = target.tree();
        let bounds = |node: NodeId| {
            tree.get(node)
                .map(|node| node.layout().bounds)
                .unwrap_or_default()
        };
        let bar = bounds(self.node);
        if bar.size.height <= px(0.0) {
            return;
        }
        let center = bounds(self.center);
        let gap = metrics::CONTROL_GAP;
        let left_cluster = cluster_span(tree, self.left).unwrap_or((bar.origin.x, bar.origin.x));
        let right_cluster = cluster_span(tree, self.right)
            .unwrap_or((bar.origin.x + bar.size.width, bar.origin.x + bar.size.width));
        let mut regions = Vec::with_capacity(2);
        let left_region = span(
            left_cluster.1 + gap,
            center.origin.x - gap,
            bar.origin.y,
            bar.size.height,
        );
        if let Some(region) = left_region {
            regions.push(region);
        }
        let right_region = span(
            center.origin.x + center.size.width + gap,
            right_cluster.0 - gap,
            bar.origin.y,
            bar.size.height,
        );
        if let Some(region) = right_region {
            regions.push(region);
        }
        if regions != self.drag_regions {
            self.drag_regions = regions.clone();
            if let Some(target) = app.window_mut(self.window) {
                target.set_drag_regions(&regions);
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn drag_regions(&self) -> &[LogicalRect] {
        &self.drag_regions
    }

    fn publish_maximize_hit_region(&self, app: &mut App) {
        let region = self
            .system_buttons
            .iter()
            .find(|(which, _, _)| *which == SystemButton::Maximize)
            .and_then(|(_, _, wrapper)| {
                let tree = app.window(self.window)?.tree();
                let bounds = tree.get(*wrapper).ok()?.layout().bounds;
                (bounds.size.width > px(0.0) && bounds.size.height > px(0.0)).then_some(bounds)
            });
        app.set_maximize_hit_region(self.window, region);
    }

    pub(crate) fn release(&mut self, app: &mut App) {
        app.set_maximize_hit_region(self.window, None);
        if let Some(profile) = &mut self.profile {
            if let Some(node) = profile.trigger_node() {
                let _ = app.remove_node(self.window, node);
            }
            profile.release(app);
        }
        if let Some(indicator) = self.indicator.take() {
            indicator.release(app);
        }
        if let Some(updater) = self.updater.take() {
            updater.release(app);
        }
        if let Some(mut market) = self.market.take() {
            market.release(app);
        }
        if let Some(sidebar) = self.sidebar.take() {
            sidebar.release(app);
        }
        if let Some(node) = self.sidebar_node.take() {
            let _ = app.remove_node(self.window, node);
        }
        if let Some(settings) = self.settings.take() {
            settings.release(app);
        }
        if let Some(node) = self.settings_node.take() {
            let _ = app.remove_node(self.window, node);
        }
        for (_, button, wrapper) in std::mem::take(&mut self.system_buttons) {
            button.release(app);
            let _ = app.remove_node(self.window, wrapper);
        }
        let _ = app.remove_node(self.window, self.node);
    }

    #[cfg(test)]
    pub(crate) fn indicator(&self) -> Option<&UpdateIndicator> {
        self.indicator.as_ref()
    }

    #[cfg(test)]
    pub(crate) fn updater(&self) -> Option<&Updater> {
        self.updater.as_ref()
    }

    pub(crate) fn profile_mut(&mut self) -> Option<&mut ProfileMenu> {
        self.profile.as_mut()
    }

    #[cfg(test)]
    pub(crate) fn profile(&self) -> Option<&ProfileMenu> {
        self.profile.as_ref()
    }
}

fn cluster_span(
    tree: &ui_core::node::tree::NodeTree,
    parent: NodeId,
) -> Option<(LogicalPx, LogicalPx)> {
    tree.get(parent).ok()?;
    let mut span: Option<(LogicalPx, LogicalPx)> = None;
    for child in tree.children_ids(parent) {
        let Ok(child) = tree.get(child) else {
            continue;
        };
        let bounds = child.layout().bounds;
        if bounds.size.width <= px(0.0) || bounds.size.height <= px(0.0) {
            continue;
        }
        let end = bounds.origin.x + bounds.size.width;
        span = Some(match span {
            Some((start, current_end)) => (start.min(bounds.origin.x), current_end.max(end)),
            None => (bounds.origin.x, end),
        });
    }

    span
}

fn span(start: LogicalPx, end: LogicalPx, y: LogicalPx, height: LogicalPx) -> Option<LogicalRect> {
    (end > start).then(|| LogicalRect::new(start, y, end - start, height))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_window_buttons_should_map_to_window_controls() {
        assert_eq!(
            Intent::Minimize.window_control(),
            Some(ui_core::window::WindowControl::Minimize)
        );
        assert_eq!(
            Intent::ToggleMaximize.window_control(),
            Some(ui_core::window::WindowControl::ToggleMaximize)
        );
        assert!(Intent::CloseWindow.window_control().is_none());
        assert!(Intent::ToggleSettings.window_control().is_none());
    }
}
