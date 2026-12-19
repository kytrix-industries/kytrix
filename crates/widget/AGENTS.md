# crates/widget AGENTS.md

## 1. 宪法遵循义务

`crates/widget` 与 `crates/widget_registry` 负责工作区窗格框架、标签条、拆分树、拖拽预览与联动分组（Follow Group），必须严格遵循 `docs/ui/00-constitution.md` 至 `docs/ui/05-shell-and-panes.md`：

* **严禁硬编码视觉原语**：禁止在 `src/` 中出现裸 `Color::hex(` / `Color::rgb8(` / `Color::rgba8(` / `Color::srgb(` / `Color::from_linear(`、裸字体大小/族（`.font_size =`、`.with_size(`、`.font_family =`、`TextStyle::default()`）或裸像素圆角（`.with_radius(px(`、`CornerRadii::all(px(`、`CornerRadii::new(px(`）。
* **Follow Group 与色板来源**：`follow.rs` 等模块必须从 `theme.palette.follow_groups` 读取 9 组联动色板，不得自建十六进制色表。
* **标准窗格骨架与对齐**：窗格头部与工具栏统一使用 `ui::controls::pane::{PaneHeader, PaneToolbar, PaneFooter}`（`32px` / `32px` / `28px`）及 `ControlSize::Xs`（`24px`）控件，确保跨 Split 分隔线的左右/上下窗格头部与工具栏像素齐平。
* **浮层与局部层叠**：工作区/窗格菜单与弹出内容必须使用 `ui::controls::{menu::DropdownMenu, menu::ContextMenu, overlay::Popover, overlay::ModalShell}`；禁止使用或绕过 `GlassOverlay`、`open_popup`、`open_owned_popup`、`set_popup_root`、`set_focus_trap` 或裸 `z_index`；拖拽预览或画布内堆叠仅限 `LocalLayer`。
* **无 `Density` 残留**：禁止引入或消费 `Density` / `UiDensity`。

## 2. 工程、测试与审计门禁（遵循 `docs/testing/00-constitution.md`）

* 零注释：任何 `.rs` 文件（生产、测试、benchmark）均禁止保留 `//`、`/* */`、`///`、`//!` 或注释掉的代码。
* 图标仅通过 `ui::kit::icon::IconName` 使用，禁止直接 `include_str!` / `include_bytes!` `.svg` 文件。
* 无头测试与零测试 Feature：`widget::headless`（`WidgetHarness`、`HostSpy`、`assertions::run_standard_ui_gates`）为常规无 feature 模块（禁止引入任何测试专用 feature）；`crates/widget` 与 `crates/widget_registry` 各自收拢为单一 `tests/integration/main.rs`，`crates/widget` 的 21 项结构不变量随 `cargo test` 运行，7 项延迟红线由 `crates/widget/benches/perf_gate.rs`（基于 `ui::perf::PerfSuite`）承担。
* 除根目录 `AGENTS.md` 全局验收标准外，变更须通过 `cargo xtask audit`、`cargo test -p widget -p widget_registry` 及 `cargo xtask perf-gate --package widget`。
