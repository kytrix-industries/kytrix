use std::{
    cell::RefCell,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use smol_str::{SmolStr, format_smolstr};
use ui_core::{
    app::{App, AppHandle, Application},
    error::EngineError,
    math::{LogicalPoint, LogicalRect, LogicalSize, px},
    node::{builder::NodeBuilder, signal::Signal},
    paint::{
        color::Color,
        style::{PaintSpec, StylePatch},
    },
    perf::profile::FrameProfile,
    text::TextStylePatch,
    window::{FramePresentation, WindowId, WindowOptions, resources::WindowResourceState},
};
use windows::Win32::{
    Foundation::{HWND, LPARAM, RECT, WPARAM},
    UI::{
        HiDpi::{GetDpiForSystem, GetDpiForWindow},
        WindowsAndMessaging::{
            FindWindowW, GetClientRect, GetSystemMetrics, GetWindowRect, SM_CXSCREEN, SM_CYSCREEN,
            SendMessageW, WM_DPICHANGED,
        },
    },
};

const TITLE_A: &str = "kytrix W2a real A dpi";
const TITLE_B: &str = "kytrix W2a real B damage";
const TEXT_NODES: usize = 100;
const BOX_NODES: usize = 10_000;
const CELL_INDEX: usize = 5_000;
const STABLE_TICKS: u32 = 400;
const GRACE_TICKS: u32 = 64;
const SMALL_FRAME_LIMIT: u32 = 12;
const FIRST_FLIP_WAIT_SECS: u64 = 8;
const BUFFER_HEADROOM: u32 = 64;
const BUFFER_ALIGN: u32 = 256;
const WAIT_TICK: Duration = Duration::from_millis(1);
const PHASE_TIMEOUT: Duration = Duration::from_secs(30);
const TOTAL_TIMEOUT: Duration = Duration::from_secs(180);

const COLOR_PANEL_A: [u8; 4] = [0x10, 0x14, 0x18, 0xFF];
const COLOR_PANEL_B: [u8; 4] = [0x20, 0x28, 0x34, 0xFF];
const COLOR_CELL_A: [u8; 4] = [0xFF, 0x28, 0x28, 0xFF];
const COLOR_CELL_B: [u8; 4] = [0x28, 0xFF, 0x60, 0xFF];
const COLOR_CELL_C: [u8; 4] = [0x60, 0x60, 0xFF, 0xFF];

const EXIT_OK: i32 = 0;
const EXIT_SKIPPED: i32 = 2;
const EXIT_FAILED: i32 = 3;

fn color(rgba: [u8; 4]) -> Color {
    Color::from_rgba8(rgba)
}

fn nanos(duration: Duration) -> u64 {
    u64::try_from(duration.as_nanos()).unwrap_or(u64::MAX)
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

fn find_window(title: &str) -> Option<HWND> {
    let title = wide(title);
    let hwnd = unsafe { FindWindowW(None, windows::core::PCWSTR(title.as_ptr())) }.ok()?;
    (!hwnd.is_invalid()).then_some(hwnd)
}

fn client_size(hwnd: HWND) -> Option<(u32, u32)> {
    let mut rect = RECT::default();
    unsafe { GetClientRect(hwnd, &mut rect) }.ok()?;
    Some((
        (rect.right - rect.left).max(1) as u32,
        (rect.bottom - rect.top).max(1) as u32,
    ))
}

fn window_rect(hwnd: HWND) -> Option<RECT> {
    let mut rect = RECT::default();
    unsafe { GetWindowRect(hwnd, &mut rect) }.ok()?;
    Some(rect)
}

fn send_dpi_change(hwnd: HWND, dpi: u32, suggested: RECT) {
    unsafe {
        SendMessageW(
            hwnd,
            WM_DPICHANGED,
            Some(WPARAM(dpi as usize)),
            Some(LPARAM((&suggested as *const RECT) as isize)),
        );
    }
}

fn buffer_bytes(client: (u32, u32)) -> u64 {
    let extent = |value: u32| {
        u64::from(value.saturating_add(BUFFER_HEADROOM).div_ceil(BUFFER_ALIGN) * BUFFER_ALIGN)
    };
    extent(client.0) * extent(client.1) * 4
}

fn screen_logical_size() -> LogicalSize {
    let (width, height) = unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) };
    let dpi = unsafe { GetDpiForSystem() }.max(96);
    let scale = dpi as f32 / 96.0;
    LogicalSize::new(
        px((width as f32 / scale).max(640.0)),
        px((height as f32 / scale).max(480.0)),
    )
}

fn window_sizes() -> (LogicalSize, LogicalSize) {
    let screen = screen_logical_size();
    let width = (screen.width.value() * 0.42).max(480.0);
    let height = (screen.height.value() * 0.6).max(320.0);
    (
        LogicalSize::new(px(width), px(height)),
        LogicalSize::new(px(width), px(height)),
    )
}

fn mount_text_grid(app: &mut App, window: WindowId, size: LogicalSize) {
    let root = app.window(window).expect("window").tree().root();
    let columns = 10usize;
    let rows = TEXT_NODES.div_ceil(columns);
    let cell_width = size.width.value() / columns as f32;
    let cell_height = size.height.value() / rows as f32;
    let tree = app.window_mut(window).expect("window").tree_mut();
    for index in 0..TEXT_NODES {
        let x = (index % columns) as f32 * cell_width;
        let y = (index / columns) as f32 * cell_height;
        NodeBuilder::text(
            format_smolstr!("w2a text cell {index}"),
            TextStylePatch::new(px(14.0)),
        )
        .layout_override(LogicalRect::new(
            px(x),
            px(y),
            px(cell_width),
            px(cell_height),
        ))
        .build(tree, root)
        .expect("text cell");
    }
}

struct DamageSignals {
    panel: Signal<Color>,
    cell: Signal<Color>,
}

fn mount_damage_scene(app: &mut App, window: WindowId, size: LogicalSize) -> DamageSignals {
    let panel = app.signal(color(COLOR_PANEL_A));
    let cell = app.signal(color(COLOR_CELL_A));
    let root = app.window(window).expect("window").tree().root();
    let columns = 100usize;
    let rows = BOX_NODES.div_ceil(columns);
    let cell_width = size.width.value() / columns as f32;
    let cell_height = size.height.value() / rows as f32;
    let tree = app.window_mut(window).expect("window").tree_mut();
    NodeBuilder::boxed()
        .layout_override(LogicalRect::new(px(0.0), px(0.0), size.width, size.height))
        .paint(PaintSpec {
            background: color(COLOR_PANEL_A),
            ..PaintSpec::default()
        })
        .bind_style(move |cx| StylePatch {
            background: Some(*cx.read(&panel)),
            ..StylePatch::default()
        })
        .build(tree, root)
        .expect("damage panel");
    for index in 0..BOX_NODES {
        let x = (index % columns) as f32 * cell_width;
        let y = (index / columns) as f32 * cell_height;
        let builder = NodeBuilder::boxed()
            .layout_override(LogicalRect::new(
                px(x),
                px(y),
                px(cell_width),
                px(cell_height),
            ))
            .paint(PaintSpec {
                background: color([0x30, 0x40, 0x50, 0xFF]),
                ..PaintSpec::default()
            });
        let builder = if index == CELL_INDEX {
            builder.bind_style(move |cx| StylePatch {
                background: Some(*cx.read(&cell)),
                ..StylePatch::default()
            })
        } else {
            builder
        };
        builder.build(tree, root).expect("damage box");
    }
    DamageSignals { panel, cell }
}

#[derive(Clone, Copy, Debug)]
struct BlitSample {
    index: u32,
    damage_rects: u32,
    copy_rects: u32,
    blit_bytes: u64,
    full_blit: bool,
    present_full: bool,
    resubmitted_chunks: u32,
}

impl BlitSample {
    fn read(app: &App, window: WindowId, presentation: FramePresentation) -> Option<Self> {
        let profile: &FrameProfile = app.window(window)?.frame_profile_at(presentation.index)?;
        let damage_rects = profile.damage_rects?;
        let present_full = profile.present_full?;
        Some(Self {
            index: presentation.index.get(),
            damage_rects,
            copy_rects: profile.copy_rects?,
            blit_bytes: profile.blit_bytes?,
            full_blit: profile.full_blit?,
            present_full,
            resubmitted_chunks: profile.resubmitted_chunks.unwrap_or(0),
        })
    }

    fn present_matches_the_plan(self) -> bool {
        self.present_full == (self.damage_rects == 0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    WaitResources,
    WaitFirstPresent,
    StabilizeB,
    PostDpi,
    WaitDpiFrame,
    VerifyBIsolation,
    RequestBAfterDpi,
    WaitBResubmit,
    RequestFullFrame,
    WaitFullFrame,
    RequestSmallFrame,
    WaitSmallFrame,
    Done,
}

struct Driver {
    window_a: WindowId,
    window_b: WindowId,
    panel: Signal<Color>,
    cell: Signal<Color>,
    phase: Phase,
    entered: Instant,
    started: Instant,
    stable_ticks: u32,
    grace_ticks: u32,
    cell_toggle: u32,
    panel_toggle: u32,
    a_first: Option<FramePresentation>,
    b_first: Option<FramePresentation>,
    flip_wait: Option<Instant>,
    a_scale_before: f32,
    a_dpi_scale: Option<f32>,
    a_target_dpi: Option<u32>,
    a_index_before_dpi: u32,
    a_client_before: Option<(u32, u32)>,
    a_client_after: Option<(u32, u32)>,
    a_blit_before: Option<u64>,
    a_dpi_frame: Option<BlitSample>,
    dpi_debug: Option<String>,
    b_before: Option<Vec<FramePresentation>>,
    b_index_before: u32,
    b_last_index: u32,
    b_last_count_before: Option<u32>,
    b_last_count_after: Option<u32>,
    b_after_dpi_resubmitted: Option<u32>,
    full_sample: Option<BlitSample>,
    full_ref_bytes: u64,
    small_full_frames: u32,
    partial_sample: Option<BlitSample>,
    small_debug: Option<String>,
    failure: Option<String>,
    notes: Vec<SmolStr>,
}

impl Driver {
    fn new(window_a: WindowId, window_b: WindowId, signals: DamageSignals, a_scale: f32) -> Self {
        Self {
            window_a,
            window_b,
            panel: signals.panel,
            cell: signals.cell,
            phase: Phase::WaitResources,
            entered: Instant::now(),
            started: Instant::now(),
            stable_ticks: 0,
            grace_ticks: 0,
            cell_toggle: 0,
            panel_toggle: 0,
            a_first: None,
            b_first: None,
            flip_wait: None,
            a_scale_before: a_scale,
            a_dpi_scale: None,
            a_target_dpi: None,
            a_index_before_dpi: 0,
            a_client_before: None,
            a_client_after: None,
            a_blit_before: None,
            a_dpi_frame: None,
            dpi_debug: None,
            b_before: None,
            b_index_before: 0,
            b_last_index: 0,
            b_last_count_before: None,
            b_last_count_after: None,
            b_after_dpi_resubmitted: None,
            full_sample: None,
            full_ref_bytes: 0,
            small_full_frames: 0,
            partial_sample: None,
            small_debug: None,
            failure: None,
            notes: Vec::new(),
        }
    }

    fn enter(&mut self, phase: Phase) {
        self.phase = phase;
        self.entered = Instant::now();
    }

    fn wait(&mut self, app: &mut App) {
        std::thread::sleep(WAIT_TICK);
        app.request_frame_hook();
    }

    fn fail(&mut self, app: &mut App, message: impl Into<String>) {
        if self.failure.is_none() {
            self.failure = Some(message.into());
        }
        self.close(app);
    }

    fn close(&mut self, app: &mut App) {
        app.close_window(self.window_a);
        app.close_window(self.window_b);
        self.enter(Phase::Done);
    }

    fn toggle_cell(&mut self, app: &mut App) -> bool {
        self.cell_toggle = self.cell_toggle.wrapping_add(1);
        let next = match self.cell_toggle % 3 {
            0 => COLOR_CELL_B,
            1 => COLOR_CELL_C,
            _ => COLOR_CELL_A,
        };
        app.write(&self.cell, color(next))
    }

    fn toggle_panel(&mut self, app: &mut App) -> bool {
        self.panel_toggle = self.panel_toggle.wrapping_add(1);
        let next = if self.panel_toggle.is_multiple_of(2) {
            COLOR_PANEL_A
        } else {
            COLOR_PANEL_B
        };
        app.write(&self.panel, color(next))
    }

    fn last_presentation(app: &App, window: WindowId) -> Option<FramePresentation> {
        app.window(window)?.last_frame_presentation()
    }

    fn presentations(app: &App, window: WindowId) -> Vec<FramePresentation> {
        app.window(window)
            .map(|window| window.recent_frame_presentations().collect())
            .unwrap_or_default()
    }

    fn presented(app: &App, window: WindowId) -> Option<BlitSample> {
        let presentation = Self::last_presentation(app, window)?;
        BlitSample::read(app, window, presentation)
    }

    fn frame_index(app: &App, window: WindowId) -> u32 {
        app.window(window)
            .map(|window| window.frame_index().get())
            .unwrap_or(0)
    }

    fn visible(presentation: &FramePresentation) -> bool {
        presentation.flip.is_some() || presentation.presented_at.is_some()
    }

    fn step(&mut self, app: &mut App) {
        if matches!(self.phase, Phase::Done) {
            return;
        }
        if self.started.elapsed() > TOTAL_TIMEOUT {
            self.fail(app, "W2a 总超时：真实窗口 present 隔离未在 180 s 内完成");
            return;
        }
        if self.failure.is_some() {
            self.close(app);
            return;
        }
        if self.entered.elapsed() > PHASE_TIMEOUT {
            let phase = self.phase;
            self.fail(app, format!("W2a 阶段 {phase:?} 超时（30 s）"));
            return;
        }
        match self.phase {
            Phase::WaitResources => self.step_wait_resources(app),
            Phase::WaitFirstPresent => self.step_wait_first_present(app),
            Phase::StabilizeB => self.step_stabilize_b(app),
            Phase::PostDpi => self.step_post_dpi(app),
            Phase::WaitDpiFrame => self.step_wait_dpi_frame(app),
            Phase::VerifyBIsolation => self.step_verify_b_isolation(app),
            Phase::RequestBAfterDpi => self.step_request_b_after_dpi(app),
            Phase::WaitBResubmit => self.step_wait_b_resubmit(app),
            Phase::RequestFullFrame => self.step_request_full_frame(app),
            Phase::WaitFullFrame => self.step_wait_full_frame(app),
            Phase::RequestSmallFrame => self.step_request_small_frame(app),
            Phase::WaitSmallFrame => self.step_wait_small_frame(app),
            Phase::Done => {}
        }
    }

    fn step_wait_resources(&mut self, app: &mut App) {
        let ready = |window: WindowId| {
            app.window(window)
                .is_some_and(|window| window.window_resources().state == WindowResourceState::Ready)
        };
        if ready(self.window_a) && ready(self.window_b) {
            self.enter(Phase::WaitFirstPresent);
        }
        self.wait(app);
    }

    fn step_wait_first_present(&mut self, app: &mut App) {
        let a_history = Self::presentations(app, self.window_a);
        let b_history = Self::presentations(app, self.window_b);
        let a_ready = !a_history.is_empty() && a_history.iter().all(Self::visible);
        let b_ready = !b_history.is_empty() && b_history.iter().all(Self::visible);
        if a_ready && b_ready {
            let flips = a_history.iter().all(|entry| entry.flip.is_some())
                && b_history.iter().all(|entry| entry.flip.is_some());
            let fallback = self
                .flip_wait
                .get_or_insert_with(|| Instant::now() + Duration::from_secs(FIRST_FLIP_WAIT_SECS));
            if flips {
                self.a_first = Some(a_history[0]);
                self.b_first = Some(b_history[0]);
                self.enter(Phase::StabilizeB);
            } else if Instant::now() >= *fallback {
                self.fail(
                    app,
                    format!(
                        "W2a flip 硬断言失败：A 首帧 flip={:?}、B 首帧 flip={:?}；presented_at 下界不得替代 flip 证据（A history={}、B history={}）",
                        a_history[0].flip.map(|flip| flip.present_count),
                        b_history[0].flip.map(|flip| flip.present_count),
                        a_history.len(),
                        b_history.len()
                    ),
                );
            }
        }
        self.wait(app);
    }

    fn step_stabilize_b(&mut self, app: &mut App) {
        let current = Self::presentations(app, self.window_b);
        if self.b_before.as_ref() == Some(&current) {
            self.stable_ticks = self.stable_ticks.saturating_add(1);
        } else {
            self.b_before = Some(current);
            self.stable_ticks = 0;
        }
        if self.stable_ticks >= STABLE_TICKS {
            self.b_index_before = Self::frame_index(app, self.window_b);
            self.b_last_index = self
                .b_before
                .as_ref()
                .and_then(|history| history.last())
                .map_or(self.b_index_before, |entry| entry.index.get());
            self.b_last_count_before = self
                .b_before
                .as_ref()
                .and_then(|history| history.last())
                .and_then(|entry| entry.flip)
                .map(|flip| flip.present_count);
            self.enter(Phase::PostDpi);
        }
        self.wait(app);
    }

    fn step_post_dpi(&mut self, app: &mut App) {
        let Some(hwnd) = find_window(TITLE_A) else {
            self.fail(app, "W2a 找不到 A 的真实 HWND（FindWindowW 失败）");
            return;
        };
        let Some(rect) = window_rect(hwnd) else {
            self.fail(app, "W2a 读取 A 的窗口矩形失败（GetWindowRect）");
            return;
        };
        let Some(client_before) = client_size(hwnd) else {
            self.fail(app, "W2a 读取 A 的客户区失败（GetClientRect）");
            return;
        };
        let current_dpi = unsafe { GetDpiForWindow(hwnd) }.max(96);
        let target_dpi = if current_dpi >= 192 { 144 } else { 192 };
        let Some(before) = Self::presented(app, self.window_a) else {
            self.fail(app, "W2a：A 的 DPI 变化前没有可读的 full blit 样本");
            return;
        };
        if !before.full_blit || before.damage_rects != 0 {
            self.fail(
                app,
                format!(
                    "W2a：A 的 DPI 变化前基线必须是 full blit（full_blit={} damage_rects={} blit={}B）",
                    before.full_blit, before.damage_rects, before.blit_bytes
                ),
            );
            return;
        }
        self.a_scale_before = app
            .window(self.window_a)
            .map(|window| window.device_pixel_ratio().factor())
            .unwrap_or(1.0);
        self.a_index_before_dpi = Self::frame_index(app, self.window_a);
        self.a_client_before = Some(client_before);
        self.a_blit_before = Some(before.blit_bytes);
        self.a_target_dpi = Some(target_dpi);
        let ratio = f64::from(target_dpi) / f64::from(current_dpi);
        let width = f64::from(rect.right - rect.left);
        let height = f64::from(rect.bottom - rect.top);
        let suggested = RECT {
            left: rect.left,
            top: rect.top,
            right: rect.left + (width * ratio).round() as i32,
            bottom: rect.top + (height * ratio).round() as i32,
        };
        send_dpi_change(hwnd, target_dpi, suggested);
        self.notes.push(format_smolstr!(
            "A 的 DPI 变化 = 向真实 HWND 同步投递 WM_DPICHANGED（dpi {current_dpi} -> {target_dpi}，lParam 为 suggested RECT [{}, {}, {}, {}]，wndproc 内真实 SetWindowPos 触发 WM_SIZE/resize/swapchain 重建）",
            suggested.left,
            suggested.top,
            suggested.right,
            suggested.bottom
        ));
        self.enter(Phase::WaitDpiFrame);
        self.wait(app);
    }

    fn step_wait_dpi_frame(&mut self, app: &mut App) {
        let Some(window) = app.window(self.window_a) else {
            self.fail(app, "W2a A 窗口消失");
            return;
        };
        let Some(hwnd) = find_window(TITLE_A) else {
            self.fail(app, "W2a A 的 HWND 消失");
            return;
        };
        let Some(client_now) = client_size(hwnd) else {
            self.fail(app, "W2a 读取 A 的客户区失败（GetClientRect）");
            return;
        };
        let scale = window.device_pixel_ratio().factor();
        let target_scale = self.a_target_dpi.map(|dpi| dpi as f32 / 96.0);
        let client_before = self.a_client_before.unwrap_or_default();
        let blit_before = self.a_blit_before.unwrap_or(0);
        let resized = client_now.0 > client_before.0 && client_now.1 > client_before.1;
        let history = Self::presentations(app, self.window_a);
        let candidate = history.iter().copied().find(|presentation| {
            presentation.index.get() > self.a_index_before_dpi
                && window
                    .frame_profile_at(presentation.index)
                    .is_some_and(|profile| {
                        profile
                            .resubmitted_chunks
                            .is_some_and(|resubmitted| resubmitted > 0)
                    })
        });
        if let Some(presentation) = candidate
            && let Some(sample) = BlitSample::read(app, self.window_a, presentation)
        {
            let scale_matches =
                target_scale.is_some_and(|target| (scale - target).abs() <= f32::EPSILON);
            let blit_changed = sample.blit_bytes > blit_before;
            let buffer_matches = sample.blit_bytes == buffer_bytes(client_now);
            if resized
                && scale_matches
                && sample.full_blit
                && sample.damage_rects == 0
                && blit_changed
                && buffer_matches
            {
                self.a_client_after = Some(client_now);
                self.a_dpi_scale = Some(scale);
                self.a_dpi_frame = Some(sample);
                self.enter(Phase::VerifyBIsolation);
                self.wait(app);
                return;
            }
        }
        let mut history_debug = String::new();
        for entry in &history {
            let profile = window.frame_profile_at(entry.index);
            history_debug.push_str(&format!(
                " [{}: resub={:?} damage={:?} blit={:?} full={:?} present={:?} flip={:?}]",
                entry.index.get(),
                profile.and_then(|profile| profile.resubmitted_chunks),
                profile.and_then(|profile| profile.damage_rects),
                profile.and_then(|profile| profile.blit_bytes),
                profile.and_then(|profile| profile.full_blit),
                profile.and_then(|profile| profile.present_full),
                entry.flip.map(|flip| flip.present_count),
            ));
        }
        self.dpi_debug = Some(format!(
            "scale={scale} target={target_scale:?} client_before={client_before:?} client_now={client_now:?} blit_before={blit_before} buffer_now={} before={} frame_index={} history={history_debug}",
            buffer_bytes(client_now),
            self.a_index_before_dpi,
            window.frame_index().get()
        ));
        if self.entered.elapsed() > Duration::from_secs(10) {
            let debug = self.dpi_debug.clone().unwrap_or_default();
            self.fail(
                app,
                format!(
                    "W2a：A 的 WM_DPICHANGED suggested RECT 没有产生真实 resize/swapchain 重建后的 full blit 呈现（{debug}）"
                ),
            );
            return;
        }
        self.wait(app);
    }

    fn step_verify_b_isolation(&mut self, app: &mut App) {
        self.grace_ticks = self.grace_ticks.saturating_add(1);
        if self.grace_ticks >= GRACE_TICKS {
            let current = Self::presentations(app, self.window_b);
            let before = self.b_before.clone().unwrap_or_default();
            if current != before {
                let detail = |history: &[FramePresentation]| {
                    history
                        .iter()
                        .map(|entry| (entry.index.get(), entry.flip.map(|flip| flip.present_count)))
                        .collect::<Vec<_>>()
                };
                self.fail(
                    app,
                    format!(
                        "W2a：A 的 DPI 变化期间 B 出现了新的 present/flip（before={:?} after={:?}）",
                        detail(&before),
                        detail(&current)
                    ),
                );
                return;
            }
            let index_now = Self::frame_index(app, self.window_b);
            if index_now != self.b_index_before {
                self.fail(
                    app,
                    format!(
                        "W2a：A 的 DPI 变化期间 B 提交了新帧（{index_now} != {}）",
                        self.b_index_before
                    ),
                );
                return;
            }
            let last_count_now = current
                .last()
                .and_then(|entry| entry.flip)
                .map(|flip| flip.present_count);
            if last_count_now != self.b_last_count_before {
                self.fail(
                    app,
                    format!(
                        "W2a：A 的 DPI 变化期间 B 的 last present count 变了（{:?} != {:?}）",
                        last_count_now, self.b_last_count_before
                    ),
                );
                return;
            }
            self.b_last_count_after = last_count_now;
            self.enter(Phase::RequestBAfterDpi);
        }
        self.wait(app);
    }

    fn step_request_b_after_dpi(&mut self, app: &mut App) {
        if !self.toggle_cell(app) {
            self.fail(
                app,
                "W2a：A 的 DPI 变化后 B 的小改没有改变颜色（信号写入 no-op）",
            );
            return;
        }
        self.enter(Phase::WaitBResubmit);
        self.wait(app);
    }

    fn step_wait_b_resubmit(&mut self, app: &mut App) {
        let Some(presentation) = Self::last_presentation(app, self.window_b) else {
            self.wait(app);
            return;
        };
        if presentation.index.get() <= self.b_last_index {
            self.wait(app);
            return;
        }
        let Some(sample) = BlitSample::read(app, self.window_b, presentation) else {
            self.wait(app);
            return;
        };
        if sample.resubmitted_chunks != 0 {
            self.fail(
                app,
                format!(
                    "W2a：A 的 DPI 变化后 B 的帧重提交了 {} 条 chunk（必须为 0）",
                    sample.resubmitted_chunks
                ),
            );
            return;
        }
        self.b_after_dpi_resubmitted = Some(sample.resubmitted_chunks);
        self.b_last_index = sample.index;
        self.enter(Phase::RequestFullFrame);
        self.wait(app);
    }

    fn step_request_full_frame(&mut self, app: &mut App) {
        if !self.toggle_panel(app) {
            self.fail(app, "W2a：B 的全屏改没有改变面板颜色（信号写入 no-op）");
            return;
        }
        self.enter(Phase::WaitFullFrame);
        self.wait(app);
    }

    fn step_wait_full_frame(&mut self, app: &mut App) {
        let Some(sample) = Self::presented(app, self.window_b) else {
            self.wait(app);
            return;
        };
        if sample.index <= self.b_last_index {
            self.wait(app);
            return;
        }
        if !sample.present_matches_the_plan() {
            self.fail(
                app,
                format!(
                    "W2a：B 的全屏改帧 present_full 必须由 present 派生（damage_rects={} present_full={}）",
                    sample.damage_rects, sample.present_full
                ),
            );
            return;
        }
        if !sample.full_blit
            || !sample.present_full
            || sample.damage_rects != 0
            || sample.copy_rects != 0
        {
            self.fail(
                app,
                format!(
                    "W2a：B 的全屏改帧必须是 full blit + full present 且无 rect copy（full_blit={} present_full={} damage_rects={} copy_rects={} blit={}B）",
                    sample.full_blit,
                    sample.present_full,
                    sample.damage_rects,
                    sample.copy_rects,
                    sample.blit_bytes
                ),
            );
            return;
        }
        self.full_ref_bytes = self.full_ref_bytes.max(sample.blit_bytes);
        self.full_sample = Some(sample);
        self.b_last_index = sample.index;
        self.enter(Phase::RequestSmallFrame);
        self.wait(app);
    }

    fn step_request_small_frame(&mut self, app: &mut App) {
        if !self.toggle_cell(app) {
            self.fail(app, "W2a：B 的小改没有改变颜色（信号写入 no-op）");
            return;
        }
        self.enter(Phase::WaitSmallFrame);
        self.wait(app);
    }

    fn small_state(&self, app: &App) -> String {
        let Some(window) = app.window(self.window_b) else {
            return "B gone".to_owned();
        };
        let mut out = format!(
            "last={} frame_index={} cell_toggle={} panel_toggle={} small_full={}",
            self.b_last_index,
            window.frame_index().get(),
            self.cell_toggle,
            self.panel_toggle,
            self.small_full_frames
        );
        for entry in window.recent_frame_presentations() {
            let profile = window.frame_profile_at(entry.index);
            out.push_str(&format!(
                " [{}: resub={:?} damage={:?} blit={:?} full={:?} present={:?} flip={:?}]",
                entry.index.get(),
                profile.and_then(|profile| profile.resubmitted_chunks),
                profile.and_then(|profile| profile.damage_rects),
                profile.and_then(|profile| profile.blit_bytes),
                profile.and_then(|profile| profile.full_blit),
                profile.and_then(|profile| profile.present_full),
                entry.flip.map(|flip| flip.present_count),
            ));
        }
        out
    }

    fn step_wait_small_frame(&mut self, app: &mut App) {
        let Some(sample) = Self::presented(app, self.window_b) else {
            self.small_debug = Some(self.small_state(app));
            if self.entered.elapsed() > Duration::from_secs(15) {
                let debug = self.small_debug.clone().unwrap_or_default();
                self.fail(
                    app,
                    format!("W2a：B 的小改帧没有可读的 blit 观察（{debug}）"),
                );
                return;
            }
            self.wait(app);
            return;
        };
        if sample.index <= self.b_last_index {
            self.small_debug = Some(self.small_state(app));
            if self.entered.elapsed() > Duration::from_secs(15) {
                let debug = self.small_debug.clone().unwrap_or_default();
                self.fail(app, format!("W2a：B 的小改帧没有新的 present（{debug}）"));
                return;
            }
            self.wait(app);
            return;
        }
        self.b_last_index = sample.index;
        if !sample.present_matches_the_plan() {
            self.fail(
                app,
                format!(
                    "W2a：B 的小改帧 present_full 必须由 present 派生（damage_rects={} present_full={}）",
                    sample.damage_rects, sample.present_full
                ),
            );
            return;
        }
        if sample.full_blit {
            self.full_ref_bytes = self.full_ref_bytes.max(sample.blit_bytes);
            self.small_full_frames = self.small_full_frames.saturating_add(1);
            if !sample.present_full && sample.damage_rects != 1 {
                self.fail(
                    app,
                    format!(
                        "W2a：B 的小改帧 damage_rects 必须是 1（实际 {}，present_full={}）",
                        sample.damage_rects, sample.present_full
                    ),
                );
                return;
            }
            if sample.copy_rects != 1 {
                self.fail(
                    app,
                    format!(
                        "W2a：B 的小改整面帧必须恰好一次 whole-surface copy（copy_rects={}）",
                        sample.copy_rects
                    ),
                );
                return;
            }
            if self.small_full_frames >= SMALL_FRAME_LIMIT {
                self.fail(
                    app,
                    format!(
                        "W2a：{SMALL_FRAME_LIMIT} 个小改帧都还是整面 blit，未测到 partial blit"
                    ),
                );
                return;
            }
            if !self.toggle_cell(app) {
                self.fail(app, "W2a：B 的小改没有改变颜色（信号写入 no-op）");
                return;
            }
            self.wait(app);
            return;
        }
        if sample.damage_rects != 1 || sample.present_full || sample.copy_rects != 1 {
            self.fail(
                app,
                format!(
                    "W2a：B 的 partial 帧 damage_rects 必须是 1、copy_rects 必须是 1 且 present 必须是 partial（damage_rects={} copy_rects={} present_full={}）",
                    sample.damage_rects, sample.copy_rects, sample.present_full
                ),
            );
            return;
        }
        if sample.blit_bytes.saturating_mul(2) > self.full_ref_bytes {
            self.fail(
                app,
                format!(
                    "W2a：partial blit {}B 超过整帧 blit {}B 的 50%（damage_rects={} copy_rects={}）",
                    sample.blit_bytes, self.full_ref_bytes, sample.damage_rects, sample.copy_rects
                ),
            );
            return;
        }
        self.partial_sample = Some(sample);
        self.close(app);
    }

    fn report(&self, run_error: Option<&EngineError>) -> i32 {
        if let Some(failure) = self.failure.as_ref() {
            println!("FAIL W2a {failure}");
            for note in &self.notes {
                println!("# W2a note: {note}");
            }
            return EXIT_FAILED;
        }
        if let Some(error) = run_error {
            if environment_skip(error) && self.a_first.is_none() && self.b_first.is_none() {
                println!(
                    "SKIP W2a 环境不可用（无桌面/无设备）：{error}；这是环境 SKIP（exit {EXIT_SKIPPED}），不是通过"
                );
                return EXIT_SKIPPED;
            }
            println!("FAIL W2a 真实窗口运行失败：{error}");
            return EXIT_FAILED;
        }
        let (
            Some(a_first),
            Some(b_first),
            Some(full),
            Some(partial),
            Some(dpi_frame),
            Some(a_client_before),
            Some(a_client_after),
            Some(a_blit_before),
        ) = (
            self.a_first,
            self.b_first,
            self.full_sample,
            self.partial_sample,
            self.a_dpi_frame,
            self.a_client_before,
            self.a_client_after,
            self.a_blit_before,
        )
        else {
            println!(
                "FAIL W2a 没有采到完整的真实窗口 present/resize 样本（a_first={} b_first={} full={} partial={} dpi={} client_before={} client_after={} blit_before={}）",
                self.a_first.is_some(),
                self.b_first.is_some(),
                self.full_sample.is_some(),
                self.partial_sample.is_some(),
                self.a_dpi_frame.is_some(),
                self.a_client_before.is_some(),
                self.a_client_after.is_some(),
                self.a_blit_before.is_some()
            );
            return EXIT_FAILED;
        };
        let before = self.b_before.clone().unwrap_or_default();
        let flips_before = before.iter().filter(|entry| entry.flip.is_some()).count();
        let last_count_before = before
            .last()
            .and_then(|entry| entry.flip.map(|flip| flip.present_count));
        let ratio = if full.blit_bytes == 0 {
            0.0
        } else {
            partial.blit_bytes as f64 / full.blit_bytes as f64 * 100.0
        };
        println!(
            "# W2a 真实窗口 A={} B={} A首帧 index={} flip_present_count={:?} B首帧 index={} flip_present_count={:?}",
            self.window_a.to_bits(),
            self.window_b.to_bits(),
            a_first.index.get(),
            a_first.flip.map(|flip| flip.present_count),
            b_first.index.get(),
            b_first.flip.map(|flip| flip.present_count),
        );
        println!(
            "# W2a DPI 隔离: A scale {}->{} dpi 帧 index={} resubmitted_chunks={} damage_rects={} copy_rects={} blit={}B full_blit={} present_full={}；B present 数={} flip 数={} last_present_count={:?}->{:?} resubmitted_chunks={}",
            self.a_scale_before,
            self.a_dpi_scale.unwrap_or(self.a_scale_before),
            dpi_frame.index,
            dpi_frame.resubmitted_chunks,
            dpi_frame.damage_rects,
            dpi_frame.copy_rects,
            dpi_frame.blit_bytes,
            dpi_frame.full_blit,
            dpi_frame.present_full,
            before.len(),
            flips_before,
            last_count_before,
            self.b_last_count_after,
            self.b_after_dpi_resubmitted.unwrap_or(0),
        );
        println!(
            "# W2a DPI resize: A client {}x{} -> {}x{}（真实 WM_DPICHANGED suggested RECT → SetWindowPos → WM_SIZE）；surface/blit {}B -> {}B，期望 buffer_bytes(after)={}B，blit 增量={}B",
            a_client_before.0,
            a_client_before.1,
            a_client_after.0,
            a_client_after.1,
            a_blit_before,
            dpi_frame.blit_bytes,
            buffer_bytes(a_client_after),
            dpi_frame.blit_bytes.saturating_sub(a_blit_before),
        );
        println!(
            "# W2a damage/blit: 全屏改帧 index={} blit={}B full_blit={} present_full={} damage_rects={} copy_rects={}；小改整面帧 {} 个；partial 帧 index={} blit={}B full_blit={} present_full={} damage_rects={} copy_rects={} ratio={ratio:.4}%",
            full.index,
            full.blit_bytes,
            full.full_blit,
            full.present_full,
            full.damage_rects,
            full.copy_rects,
            self.small_full_frames,
            partial.index,
            partial.blit_bytes,
            partial.full_blit,
            partial.present_full,
            partial.damage_rects,
            partial.copy_rects,
        );
        for note in &self.notes {
            println!("# W2a note: {note}");
        }
        println!(
            "PASS W2a 两个真实窗口：A 首帧 flip 可见、A 的 WM_DPICHANGED suggested RECT 触发真实 resize（client {}x{} -> {}x{}、surface/blit {}B -> {}B）且只重提交本窗（{} 条 chunk），B 的 present/flip 序列与 last present count {:?} 完全不变且 resubmitted=0，B 的小改 partial blit {}B <= 全屏 {}B 的 50%",
            a_client_before.0,
            a_client_before.1,
            a_client_after.0,
            a_client_after.1,
            a_blit_before,
            dpi_frame.blit_bytes,
            dpi_frame.resubmitted_chunks,
            last_count_before,
            partial.blit_bytes,
            full.blit_bytes
        );
        EXIT_OK
    }
}

fn environment_skip(error: &EngineError) -> bool {
    matches!(
        error,
        EngineError::UnsupportedGpu { .. } | EngineError::WindowCreate { .. }
    )
}

fn spawn_waker(handle: AppHandle, stop: Arc<AtomicBool>) -> Option<std::thread::JoinHandle<()>> {
    std::thread::Builder::new()
        .name("kytrix-w2a-waker".to_owned())
        .spawn(move || {
            while !stop.load(Ordering::Acquire) {
                std::thread::sleep(WAIT_TICK);
                handle.send(|app| app.request_frame_hook());
            }
        })
        .ok()
}

fn format_duration(ns: u64) -> String {
    let value = ns as f64;
    if value >= 1e9 {
        format!("{:.2}s", value / 1e9)
    } else if value >= 1e6 {
        format!("{:.2}ms", value / 1e6)
    } else if value >= 1e3 {
        format!("{:.2}us", value / 1e3)
    } else {
        format!("{ns}ns")
    }
}

pub(crate) fn run() -> i32 {
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            println!(
                "SKIP W2a 环境不可用（tokio runtime 创建失败）：{error}；这是环境 SKIP（exit {EXIT_SKIPPED}），不是通过"
            );
            return EXIT_SKIPPED;
        }
    };
    let mut app = App::new(runtime.handle().clone());
    let (size_a, size_b) = window_sizes();
    let window_a = match app.try_create_window(WindowOptions {
        title: SmolStr::new_static(TITLE_A),
        size: size_a,
        position: Some(LogicalPoint::new(px(8.0), px(8.0))),
        always_on_top: true,
        background: color([0x08, 0x0A, 0x0E, 0xFF]),
        ..WindowOptions::default()
    }) {
        Ok(window) => window,
        Err(error) if environment_skip(&error) => {
            println!(
                "SKIP W2a 环境不可用（无桌面/无设备）：{error}；这是环境 SKIP（exit {EXIT_SKIPPED}），不是通过"
            );
            return EXIT_SKIPPED;
        }
        Err(error) => {
            println!("FAIL W2a A 窗口创建失败：{error}");
            return EXIT_FAILED;
        }
    };
    let window_b = match app.try_create_window(WindowOptions {
        title: SmolStr::new_static(TITLE_B),
        size: size_b,
        position: Some(LogicalPoint::new(px(size_a.width.value() + 24.0), px(8.0))),
        always_on_top: true,
        background: color([0x08, 0x0A, 0x0E, 0xFF]),
        ..WindowOptions::default()
    }) {
        Ok(window) => window,
        Err(error) if environment_skip(&error) => {
            println!(
                "SKIP W2a 环境不可用（无桌面/无设备）：{error}；这是环境 SKIP（exit {EXIT_SKIPPED}），不是通过"
            );
            return EXIT_SKIPPED;
        }
        Err(error) => {
            println!("FAIL W2a B 窗口创建失败：{error}");
            return EXIT_FAILED;
        }
    };
    mount_text_grid(&mut app, window_a, size_a);
    let signals = mount_damage_scene(&mut app, window_b, size_b);
    let a_scale = app
        .window(window_a)
        .map(|window| window.device_pixel_ratio().factor())
        .unwrap_or(1.0);
    println!(
        "# W2a windows: A {}x{} B {}x{} dpr={a_scale}",
        size_a.width.value(),
        size_a.height.value(),
        size_b.width.value(),
        size_b.height.value(),
    );
    let driver = Rc::new(RefCell::new(Driver::new(
        window_a, window_b, signals, a_scale,
    )));
    let hook_driver = Rc::clone(&driver);
    app.on_frame(move |app| {
        hook_driver.borrow_mut().step(app);
    });
    let handle = app.handle();
    let stop = Arc::new(AtomicBool::new(false));
    println!(
        "# build: perf-probe={} automation={} scene=W2a_real_windows",
        cfg!(feature = "perf-probe"),
        cfg!(feature = "automation"),
    );
    println!(
        "# W2a 口径: 两个真实全局窗口（DComp flip swapchain）；A 的 DPI 变化用带 suggested RECT 的 WM_DPICHANGED 投递到真实 HWND，wndproc 真实 SetWindowPos → WM_SIZE → ResizeBuffers；B 的 present/flip 证据 = DXGI GetLastPresentCount + DXGI_FRAME_STATISTICS；blit 计量 = D3D12 Present1/copy 路径的 damage_rects/blit_bytes/full_blit/present_full（FrameProfile，perf-probe）；partial 帧像素由 test-support 离屏 PersistentPixels 用例校验"
    );
    let waker = spawn_waker(handle, Arc::clone(&stop));
    let run_result = Application::new().run(app);
    stop.store(true, Ordering::Release);
    if let Some(waker) = waker {
        let _ = waker.join();
    }
    let state = driver.borrow();
    let code = state.report(run_result.as_ref().err());
    if let Some(first) = state.a_first {
        println!(
            "# W2a A 首帧距 bench 启动 {}",
            format_duration(nanos(
                first.completed_at.saturating_duration_since(state.started)
            ))
        );
    }
    code
}
