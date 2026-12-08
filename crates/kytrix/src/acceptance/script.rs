use std::{
    io,
    path::Path,
    time::{Duration, Instant},
};

use app_config::settings::{Appearance, Language};
use smol_str::{SmolStr, format_smolstr};
use ui_core::{
    app::App,
    event::{InputEvent, KeyCode, Modifiers, PointerButton},
    math::{LogicalPoint, LogicalRect, px},
    node::id::NodeId,
    paint::{
        color::Color,
        primitive::{Primitive, QuadPaint},
        style::Cursor,
    },
    window::{FrameIndex, WindowId},
};
use ui_kit::theme::appearance::Appearance as ThemeAppearance;

use super::report::Report;
use crate::{
    composition::Composition,
    shell::{
        sidebar::{SIDEBAR_MENU_PANEL, WORKSPACE_ROW},
        title_bar::TITLE_BAR_SIDEBAR,
    },
};

const STARTUP_FRAMES: u32 = 3;

const SETTLE_FRAMES: u32 = 2;

const SIDEBAR_SETTLE: u32 = 24;

const ESCAPE_SETTLE: u32 = 72;

const POINTER_CLEAR_FRAMES: u32 = 8;

const MINIMUM_PRIMITIVES: usize = 10;

const TICK_BUDGET: u32 = 20_000;

const TIME_BUDGET: Duration = Duration::from_secs(90);

const RENAME_EN: &str = "Rename";
const RENAME_ZH_CN: &str = "修改名称";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Startup,
    Painted,
    PointerMove,
    Language,
    Theme,
    Scroll,
    PointerClick,
    Done,
}

enum StepOutcome {
    Pass,
    Wait(u32),
    Done,
    Fail(&'static str, SmolStr),
}

pub(crate) struct Script {
    window: WindowId,
    started: Instant,
    phase: Phase,
    resumed: bool,
    wait_until: Option<u32>,
    ticks: u32,
    last_index: u32,
    report: Report,
    failure: Option<SmolStr>,
    finished: bool,
    elapsed: Duration,
    index_before: u32,
    texts_before: Vec<SmolStr>,
    colors_before: Vec<Color>,
    language_before: Language,
    requested_at: Option<u32>,
    was_dark: bool,
    language_menu_opened: bool,
    pointer_escape_sent: bool,
    pointer_precleared: bool,
    pointer_clicked: bool,
    pointer_sidebar_opened: bool,
    language_escape_sent: bool,
    language_sidebar_opened: bool,
    language_sidebar_closed: bool,
}

impl Script {
    pub(crate) fn new(window: WindowId) -> Self {
        Self {
            window,
            started: Instant::now(),
            phase: Phase::Startup,
            resumed: false,
            wait_until: None,
            ticks: 0,
            last_index: 0,
            requested_at: None,
            report: Report::new(window.to_bits()),
            failure: None,
            finished: false,
            elapsed: Duration::ZERO,
            index_before: 0,
            texts_before: Vec::new(),
            colors_before: Vec::new(),
            language_before: Language::default(),
            was_dark: false,
            language_menu_opened: false,
            pointer_escape_sent: false,
            pointer_precleared: false,
            pointer_clicked: false,
            pointer_sidebar_opened: false,
            language_escape_sent: false,
            language_sidebar_opened: false,
            language_sidebar_closed: false,
        }
    }

    pub(crate) fn tick(&mut self, app: &mut App, composition: &Composition) -> bool {
        if self.finished {
            return true;
        }
        self.ticks += 1;
        let index = app
            .frame_index(self.window)
            .map_or(0, |index: FrameIndex| index.get());
        self.last_index = index;
        if self.requested_at.is_some_and(|at| index > at) {
            self.requested_at = None;
        }
        if self.ticks == 1 || self.ticks.is_multiple_of(120) {
            log::info!(
                "kytrix acceptance: tick {}, phase {:?}, committed frame {index}",
                self.ticks,
                self.phase
            );
        }

        if app.window(self.window).is_none() {
            self.abandon(SmolStr::new_static(
                "the window went away before the script finished",
            ));
            return true;
        }
        if self.ticks > TICK_BUDGET {
            self.stop(
                "budget.frames",
                format_smolstr!("{TICK_BUDGET} pump turns without finishing"),
            );
            return true;
        }
        if self.started.elapsed() > TIME_BUDGET {
            self.stop(
                "budget.time",
                format_smolstr!("{} ms without finishing", TIME_BUDGET.as_millis()),
            );
            return true;
        }

        if let Some(target) = self.wait_until {
            if index < target {
                self.request_frame(app);
                return false;
            }
            self.wait_until = None;
            self.resumed = true;
        }

        let phase = self.phase;
        match self.step(app, composition, index) {
            StepOutcome::Pass => {
                log::info!("kytrix acceptance: step {phase:?} passed");
                self.request_frame(app);
                false
            }
            StepOutcome::Wait(frames) => {
                let target = index + frames;
                log::info!(
                    "kytrix acceptance: step {phase:?} waits for frame {target} (now {index})"
                );
                self.wait_until = Some(target);
                self.request_frame(app);
                false
            }
            StepOutcome::Done => {
                self.elapsed = self.started.elapsed();
                self.report.seal(index, self.elapsed);
                self.finished = true;
                let _ = app.close_window(self.window);
                true
            }
            StepOutcome::Fail(name, detail) => {
                self.stop(name, detail);
                let _ = app.close_window(self.window);
                true
            }
        }
    }

    pub(crate) fn finished(&self) -> bool {
        self.finished
    }

    pub(crate) fn failed(&self) -> bool {
        self.failure.is_some()
    }

    #[cfg(test)]
    pub(crate) fn failure(&self) -> Option<&SmolStr> {
        self.failure.as_ref()
    }

    pub(crate) fn report_text(&self) -> String {
        self.report.render()
    }

    pub(crate) fn write_report(&self, path: &Path) -> io::Result<()> {
        self.report.write(path)
    }

    pub(crate) fn abandon(&mut self, reason: SmolStr) {
        if self.finished {
            return;
        }
        self.stop("host", reason);
    }

    #[cfg(test)]
    pub(crate) fn report(&self) -> &Report {
        &self.report
    }

    fn step(&mut self, app: &mut App, composition: &Composition, index: u32) -> StepOutcome {
        match self.phase {
            Phase::Startup => self.step_startup(index),
            Phase::Painted => self.step_painted(app, index),
            Phase::PointerMove => self.step_pointer_move(app, composition),
            Phase::PointerClick => self.step_pointer_click(app, composition, index),
            Phase::Language => self.step_language(app, composition, index),
            Phase::Theme => self.step_theme(app, composition, index),
            Phase::Scroll => self.step_scroll(app, composition),
            Phase::Done => StepOutcome::Done,
        }
    }

    fn step_startup(&mut self, index: u32) -> StepOutcome {
        if !std::mem::take(&mut self.resumed) {
            return StepOutcome::Wait(STARTUP_FRAMES);
        }
        if index == 0 {
            return StepOutcome::Fail(
                "startup.frames",
                SmolStr::new_static("the window never committed a frame"),
            );
        }
        self.report.pass(
            "startup.frames",
            format_smolstr!("committed frame {index} after {STARTUP_FRAMES} waits"),
        );
        self.advance(Phase::Painted);
        StepOutcome::Pass
    }

    fn step_painted(&mut self, app: &App, index: u32) -> StepOutcome {
        let Some(window) = app.window(self.window) else {
            return StepOutcome::Fail("painted", SmolStr::new_static("the window is gone"));
        };
        let size = window.size();
        let primitives = app.painted_primitives(self.window);
        let texts = app.texts(self.window);
        if size.width <= px(0.0) || size.height <= px(0.0) {
            return StepOutcome::Fail(
                "painted",
                format_smolstr!("zero-sized window ({}x{})", size.width, size.height),
            );
        }
        if primitives < MINIMUM_PRIMITIVES {
            return StepOutcome::Fail(
                "painted",
                format_smolstr!("only {primitives} painted primitive(s)"),
            );
        }
        if texts.is_empty() {
            return StepOutcome::Fail("painted", SmolStr::new_static("the window draws no text"));
        }
        self.report.pass(
            "painted",
            format_smolstr!(
                "frame {index}, size {}x{}, {primitives} primitive(s), {} text(s)",
                size.width,
                size.height,
                texts.len()
            ),
        );
        self.advance(Phase::PointerMove);
        StepOutcome::Pass
    }

    fn step_pointer_move(&mut self, app: &mut App, _composition: &Composition) -> StepOutcome {
        let Some(centre) = pane_centre(app, self.window) else {
            return StepOutcome::Fail("pointer.move", SmolStr::new_static("no window to aim at"));
        };
        let outcome = app.inject_input(
            self.window,
            InputEvent::pointer_move(centre, Modifiers::empty()),
        );
        let Some(hit) = outcome.hit else {
            return StepOutcome::Fail(
                "pointer.move",
                format_smolstr!("no hit at ({}, {})", centre.x, centre.y),
            );
        };
        if app.hovered(self.window) != Some(hit.node) {
            return StepOutcome::Fail(
                "pointer.move",
                SmolStr::new_static("the engine's hover does not follow the moved pointer"),
            );
        }
        if app.pointer_position(self.window) != Some(centre) {
            return StepOutcome::Fail(
                "pointer.move",
                SmolStr::new_static("the engine did not record the pointer position"),
            );
        }
        self.report.pass(
            "pointer.move",
            format_smolstr!(
                "hit node {} at ({}, {})",
                hit.node.to_bits(),
                centre.x,
                centre.y
            ),
        );
        self.advance(Phase::Language);
        StepOutcome::Pass
    }

    fn step_pointer_click(
        &mut self,
        app: &mut App,
        composition: &Composition,
        index: u32,
    ) -> StepOutcome {
        if !self.pointer_precleared {
            let _ = app.inject_input(
                self.window,
                InputEvent::key_down(KeyCode::Escape, Modifiers::empty()),
            );
            let _ = app.inject_input(
                self.window,
                InputEvent::key_up(KeyCode::Escape, Modifiers::empty()),
            );
            self.pointer_precleared = true;
            return StepOutcome::Wait(POINTER_CLEAR_FRAMES);
        }
        if !self.pointer_sidebar_opened {
            if !open_sidebar(app, self.window) {
                return StepOutcome::Fail(
                    "pointer.click",
                    SmolStr::new_static("the title bar draws no sidebar button"),
                );
            }
            self.pointer_sidebar_opened = true;
            move_pointer_away(app, self.window);
            return StepOutcome::Wait(SIDEBAR_SETTLE);
        }
        if !self.pointer_clicked {
            let row = format_smolstr!("{WORKSPACE_ROW}_0");
            let Some((_, bounds)) = click_target_for_debug_id(app, self.window, row.as_str())
            else {
                return StepOutcome::Fail(
                    "pointer.click",
                    format_smolstr!("{row} draws no interactive box with an area"),
                );
            };
            let centre = centre_of(bounds);
            let _ = app.inject_input(
                self.window,
                InputEvent::pointer_down(centre, PointerButton::Secondary, Modifiers::empty()),
            );
            let _ = app.inject_input(
                self.window,
                InputEvent::pointer_up(centre, PointerButton::Secondary, Modifiers::empty()),
            );
            self.pointer_clicked = true;
            self.index_before = index;
            move_pointer_away(app, self.window);
            return StepOutcome::Wait(SETTLE_FRAMES);
        }

        if self.pointer_escape_sent {
            if find_debug_id(app, self.window, SIDEBAR_MENU_PANEL).is_some() {
                return StepOutcome::Fail(
                    "pointer.click.settle",
                    SmolStr::new_static("escape left the workspace menu open"),
                );
            }
            self.report.pass(
                "pointer.click",
                format_smolstr!(
                    "the sidebar button opened the drawer, a right click on {WORKSPACE_ROW}_0 opened the workspace menu in {} committed frame(s) and escape released it",
                    index.saturating_sub(self.index_before)
                ),
            );
            self.advance(Phase::Done);
            return StepOutcome::Pass;
        }

        if find_debug_id(app, self.window, SIDEBAR_MENU_PANEL).is_none() {
            return StepOutcome::Fail(
                "pointer.click.settle",
                SmolStr::new_static("the workspace menu did not open"),
            );
        }
        let texts = app.texts(self.window);
        let expected = match composition.hub.read(|config| config.language) {
            Language::ZhCn => RENAME_ZH_CN,
            Language::En => RENAME_EN,
        };
        if !texts.iter().any(|text| text.as_str() == expected) {
            return StepOutcome::Fail(
                "pointer.click.settle",
                format_smolstr!("the workspace menu draws no rename entry: {texts:?}"),
            );
        }
        if index <= self.index_before {
            return StepOutcome::Fail(
                "pointer.click.settle",
                SmolStr::new_static("the shell did not commit the menu frame"),
            );
        }
        let _ = app.inject_input(
            self.window,
            InputEvent::key_down(KeyCode::Escape, Modifiers::empty()),
        );
        let _ = app.inject_input(
            self.window,
            InputEvent::key_up(KeyCode::Escape, Modifiers::empty()),
        );
        self.pointer_escape_sent = true;
        StepOutcome::Wait(ESCAPE_SETTLE)
    }
    fn step_language(
        &mut self,
        app: &mut App,
        composition: &Composition,
        index: u32,
    ) -> StepOutcome {
        if !std::mem::take(&mut self.resumed) {
            self.language_before = composition.hub.read(|config| config.language);
            self.texts_before = app.texts(self.window);
            self.index_before = index;
            let target = match self.language_before {
                Language::En => Language::ZhCn,
                Language::ZhCn => Language::En,
            };
            if let Err(error) = composition.hub.edit(app, |config| config.language = target) {
                return StepOutcome::Fail(
                    "language",
                    format_smolstr!("the settings write failed: {error}"),
                );
            }
            return StepOutcome::Wait(SETTLE_FRAMES);
        }

        let language = composition.hub.read(|config| config.language);
        let expected = match language {
            Language::ZhCn => RENAME_ZH_CN,
            Language::En => RENAME_EN,
        };
        let texts = app.texts(self.window);
        if texts == self.texts_before {
            return StepOutcome::Fail(
                "language",
                format_smolstr!(
                    "{:?} -> {language:?} changed no drawn text",
                    self.language_before
                ),
            );
        }
        if !self.language_sidebar_opened {
            if !open_sidebar(app, self.window) {
                return StepOutcome::Fail(
                    "language",
                    SmolStr::new_static("the title bar draws no sidebar button"),
                );
            }
            self.language_sidebar_opened = true;
            move_pointer_away(app, self.window);
            return StepOutcome::Wait(SIDEBAR_SETTLE);
        }
        if !self.language_menu_opened {
            let row = format_smolstr!("{WORKSPACE_ROW}_0");
            let Some((_, bounds)) = click_target_for_debug_id(app, self.window, row.as_str())
            else {
                return StepOutcome::Fail(
                    "language",
                    format_smolstr!("{row} draws no clickable box"),
                );
            };
            let centre = centre_of(bounds);
            let _ = app.inject_input(
                self.window,
                InputEvent::pointer_down(centre, PointerButton::Secondary, Modifiers::empty()),
            );
            let _ = app.inject_input(
                self.window,
                InputEvent::pointer_up(centre, PointerButton::Secondary, Modifiers::empty()),
            );
            self.language_menu_opened = true;
            self.index_before = index;
            move_pointer_away(app, self.window);
            return StepOutcome::Wait(SETTLE_FRAMES);
        }
        if !self.language_escape_sent {
            if find_debug_id(app, self.window, SIDEBAR_MENU_PANEL).is_none() {
                return StepOutcome::Fail(
                    "language",
                    SmolStr::new_static("the workspace menu did not open after the language write"),
                );
            }
            let texts = app.texts(self.window);
            if !texts.iter().any(|text| text.as_str() == expected) {
                return StepOutcome::Fail(
                    "language",
                    format_smolstr!(
                        "the shell draws no `{expected}` after switching to {language:?}"
                    ),
                );
            }
            if index <= self.index_before {
                return StepOutcome::Fail(
                    "language",
                    SmolStr::new_static("the language write committed no frame"),
                );
            }
            let _ = app.inject_input(
                self.window,
                InputEvent::key_down(KeyCode::Escape, Modifiers::empty()),
            );
            let _ = app.inject_input(
                self.window,
                InputEvent::key_up(KeyCode::Escape, Modifiers::empty()),
            );
            self.language_escape_sent = true;
            return StepOutcome::Wait(ESCAPE_SETTLE);
        }
        if find_debug_id(app, self.window, SIDEBAR_MENU_PANEL).is_some() {
            return StepOutcome::Fail(
                "language",
                SmolStr::new_static("escape left the workspace menu open"),
            );
        }
        if !self.language_sidebar_closed {
            if !open_sidebar(app, self.window) {
                return StepOutcome::Fail(
                    "language",
                    SmolStr::new_static("the title bar lost its sidebar button"),
                );
            }
            self.language_sidebar_closed = true;
            move_pointer_away(app, self.window);
            return StepOutcome::Wait(SIDEBAR_SETTLE);
        }
        self.report.pass(
            "language",
            format_smolstr!(
                "{:?} -> {language:?}: the workspace menu draws `{expected}` and escape releases it",
                self.language_before
            ),
        );
        self.advance(Phase::Theme);
        StepOutcome::Pass
    }

    fn step_theme(&mut self, app: &mut App, composition: &Composition, index: u32) -> StepOutcome {
        if !std::mem::take(&mut self.resumed) {
            self.was_dark = composition.theme.current(app) == ThemeAppearance::Dark;
            self.colors_before = painted_colors(app, self.window);
            self.index_before = index;
            let target = if self.was_dark {
                Appearance::Light
            } else {
                Appearance::Dark
            };
            if let Err(error) = composition
                .hub
                .edit(app, |config| config.appearance = target)
            {
                return StepOutcome::Fail(
                    "theme",
                    format_smolstr!("the settings write failed: {error}"),
                );
            }
            return StepOutcome::Wait(SETTLE_FRAMES);
        }

        let appearance = composition.hub.read(|config| config.appearance);
        let is_dark = composition.theme.current(app) == ThemeAppearance::Dark;
        let colors = painted_colors(app, self.window);
        if is_dark == self.was_dark {
            return StepOutcome::Fail(
                "theme",
                format_smolstr!(
                    "the resolved palette stayed {} (stored preference {appearance:?})",
                    if is_dark { "dark" } else { "light" }
                ),
            );
        }
        if self.colors_before.is_empty() {
            return StepOutcome::Fail(
                "theme",
                SmolStr::new_static("the scene carries no quad fill to compare"),
            );
        }
        if colors == self.colors_before {
            return StepOutcome::Fail(
                "theme",
                format_smolstr!(
                    "the palette flipped but repainted the same {} colour(s)",
                    colors.len()
                ),
            );
        }
        if index <= self.index_before {
            return StepOutcome::Fail(
                "theme",
                SmolStr::new_static("the appearance write committed no frame"),
            );
        }
        self.report.pass(
            "theme",
            format_smolstr!(
                "{} -> {}: {} quad fill(s) changed in {} committed frame(s) (stored preference {appearance:?})",
                if self.was_dark { "dark" } else { "light" },
                if is_dark { "dark" } else { "light" },
                self.colors_before.len(),
                index - self.index_before
            ),
        );
        self.advance(Phase::Scroll);
        StepOutcome::Pass
    }

    fn step_scroll(&mut self, app: &mut App, _composition: &Composition) -> StepOutcome {
        let Some(centre) = pane_centre(app, self.window) else {
            return StepOutcome::Fail("scroll", SmolStr::new_static("no window to aim at"));
        };
        let outcome = app.inject_input(
            self.window,
            InputEvent::scroll_lines(
                centre,
                LogicalPoint::new(px(0.0), px(-1.0)),
                Modifiers::empty(),
            ),
        );
        if outcome.hit.is_none() {
            return StepOutcome::Fail(
                "scroll",
                format_smolstr!("no hit at ({}, {})", centre.x, centre.y),
            );
        }
        if app.pointer_position(self.window) != Some(centre) {
            return StepOutcome::Fail(
                "scroll",
                SmolStr::new_static("the engine did not record the scroll's position"),
            );
        }
        self.report.pass(
            "scroll",
            format_smolstr!("delivered at ({}, {})", centre.x, centre.y),
        );
        self.advance(Phase::PointerClick);
        StepOutcome::Pass
    }

    fn advance(&mut self, phase: Phase) {
        self.phase = phase;
        self.resumed = false;
    }

    fn request_frame(&mut self, app: &mut App) {
        if self.requested_at == Some(self.last_index) {
            return;
        }
        self.requested_at = Some(self.last_index);
        let Some(window) = app.window(self.window) else {
            return;
        };
        let size = window.size();
        let _ = app.request_repaint(
            self.window,
            LogicalRect::new(px(0.0), px(0.0), size.width, size.height),
        );
    }

    fn stop(&mut self, name: &'static str, detail: SmolStr) {
        self.report.fail(name, detail.clone());
        self.failure = Some(format_smolstr!("{name}: {detail}"));
        self.elapsed = self.started.elapsed();
        self.report.seal(self.last_index, self.elapsed);
        self.finished = true;
    }
}

fn pane_centre(app: &App, window: WindowId) -> Option<LogicalPoint> {
    let node = find_debug_id(app, window, "WORKSPACE_STAGE")?;
    let bounds = node_bounds(app, window, node)?;
    Some(centre_of(bounds))
}

fn click_target_for_debug_id(
    app: &App,
    window: WindowId,
    debug_id: &str,
) -> Option<(NodeId, LogicalRect)> {
    let tree = app.window(window)?.tree();
    let mut wrappers = Vec::new();
    let mut stack = vec![tree.root()];
    while let Some(node) = stack.pop() {
        if tree.debug_id(node) == Some(debug_id) {
            wrappers.push(node);
        }
        stack.extend(tree.children_ids(node).rev());
    }
    let area = |bounds: &LogicalRect| bounds.size.width.value() * bounds.size.height.value();
    wrappers
        .into_iter()
        .filter_map(|wrapper| click_target(app, window, wrapper))
        .max_by(|(_, left), (_, right)| area(left).total_cmp(&area(right)))
}

fn open_sidebar(app: &mut App, window: WindowId) -> bool {
    let Some((_, bounds)) = click_target_for_debug_id(app, window, TITLE_BAR_SIDEBAR) else {
        return false;
    };
    let centre = centre_of(bounds);
    let _ = app.inject_input(
        window,
        InputEvent::pointer_down(centre, PointerButton::Primary, Modifiers::empty()),
    );
    let _ = app.inject_input(
        window,
        InputEvent::pointer_up(centre, PointerButton::Primary, Modifiers::empty()),
    );
    true
}

fn find_debug_id(app: &App, window: WindowId, debug_id: &str) -> Option<NodeId> {
    let tree = app.window(window)?.tree();
    let mut stack = vec![tree.root()];
    while let Some(node) = stack.pop() {
        if tree.debug_id(node) == Some(debug_id) {
            return Some(node);
        }
        stack.extend(tree.children_ids(node).rev());
    }
    None
}

fn click_target(app: &App, window: WindowId, wrapper: NodeId) -> Option<(NodeId, LogicalRect)> {
    let tree = app.window(window)?.tree();
    let mut best: Option<(NodeId, LogicalRect)> = None;
    let mut stack = vec![wrapper];
    while let Some(node) = stack.pop() {
        let Ok(entry) = tree.get(node) else {
            continue;
        };
        let bounds = entry.layout().bounds;
        if matches!(
            entry.style_patch().cursor,
            Some(Cursor::Default) | Some(Cursor::Pointer)
        ) && bounds.size.width > px(0.0)
            && bounds.size.height > px(0.0)
        {
            let area = bounds.size.width.value() * bounds.size.height.value();
            if best.is_none_or(|(_, current)| {
                area > current.size.width.value() * current.size.height.value()
            }) {
                best = Some((node, bounds));
            }
        }
        stack.extend(tree.children_ids(node).rev());
    }
    best.or_else(|| {
        node_bounds(app, window, wrapper).and_then(|bounds| {
            (bounds.size.width > px(0.0) && bounds.size.height > px(0.0))
                .then_some((wrapper, bounds))
        })
    })
}

fn node_bounds(app: &App, window: WindowId, node: NodeId) -> Option<LogicalRect> {
    app.window(window)?
        .tree()
        .get(node)
        .ok()
        .map(|entry| entry.layout().bounds)
}

fn move_pointer_away(app: &mut App, window: WindowId) {
    let Some(target) = app.window(window) else {
        return;
    };
    let size = target.size();
    let away = LogicalPoint::new(size.width / 2.0, size.height / 2.0);
    let _ = app.inject_input(window, InputEvent::pointer_move(away, Modifiers::empty()));
}

fn centre_of(bounds: LogicalRect) -> LogicalPoint {
    LogicalPoint::new(
        bounds.origin.x + bounds.size.width / 2.0,
        bounds.origin.y + bounds.size.height / 2.0,
    )
}

fn painted_colors(app: &App, window: WindowId) -> Vec<Color> {
    let Some(window) = app.window(window) else {
        return Vec::new();
    };
    window
        .scene()
        .iter()
        .filter_map(|primitive| match primitive {
            Primitive::Quad(quad) => Some(match &quad.paint {
                QuadPaint::Solid { fill, .. } => *fill,
                QuadPaint::Gradient(gradient) => gradient.from,
            }),
            _ => None,
        })
        .collect()
}
