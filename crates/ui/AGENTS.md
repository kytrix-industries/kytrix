# crates/ui AGENTS.md

## 1. 测试架构、覆盖率与 Humble FFI Shell（遵循 `docs/testing/00-constitution.md`）

* `crates/ui` 的全部生产源码（`src/**/*.rs`，仅自动豁免 `*_tests.rs`、`tests.rs` 与 `*_ffi.rs`）在 Windows 11、macOS 14+、Linux（Wayland）三端宿主平台上均必须通过 **A 方案覆盖率硬门禁**：**Crate Lines ≥ 95.00%、Crate Regions ≥ 90.00%、单文件 Lines ≥ 90.00%**。
* 单元测试必须放在外置 `src/**/_tests.rs` 文件中（通过 `#[cfg(test)] mod *_tests;` 或 `#[cfg(all(test, target_os = "..."))] mod *_tests;` 声明），禁止内联 `mod tests { ... }`、禁止在生产源码中定义无 `#[cfg(test)]` 门控的 `pub fn verify_*`、禁止在 `crates/ui/Cargo.toml` 中引入任何 `[features]`（无 `default`、无任何测试 feature）。
* 不可模拟的 OS/窗口/硬件原生薄壳必须收敛至 `crates/ui/src/platform/` 与 `crates/ui/src/render/` 下的 `*_ffi.rs`（单文件非空代码行 ≤ 150 行）；全部参数校验、状态机、错误映射与可测逻辑留在常规模块并受 A 方案覆盖，禁止留下不可达死分支、无用 `#[derive(...)]`、刷分测试或静默吞错。
* 外部集成测试收拢至单一 `crates/ui/tests/integration/main.rs`（含 46 项零抖动结构不变量）与保留的 `crates/ui/tests/desktop_platform.rs`（`harness = false`），仅可调用公开门面（`ui::{headless,perf,app,kit,controls,finance,theme,runtime,text,math,style,color}`）。
* 延迟红线基准置于 `crates/ui/benches/perf_gate.rs`（`[[bench]] name = "perf_gate" harness = false`），共享 `ui::perf::PerfSuite` 与 5 个平台内部探针。
* 验收命令：`cargo xtask audit`、`cargo xtask coverage --crate ui`、`cargo xtask perf-gate --package ui` 与 Windows 下 `cargo xtask verify-dxil`。

## 2. UI 设计系统宪法唯一所有权

`crates/ui` 是 Kytrix UI 设计系统的唯一权威来源（参见 `docs/ui/00-constitution.md` 至 `docs/ui/05-shell-and-panes.md`）：

* **材质与色彩系统**：仅暗黑主题（`Canvas` `#16161A` + `CircadianTokens`）；公开 `SurfaceRole` 共 6 个角色（`Canvas`, `GlassPanel`, `SectionCard`, `InputWell`, `Control`, `FlatRow`；`ShellBar` 与 `SHELL_BAR_BACKDROP_BLUR_PX` 已删除，顶/底栏透明）；`OverlaySurfaceRole::{GlassFloating, GlassModal}` 与 `Theme::overlay_surface_visual` 保持 `pub(crate)`；`GlassPanel`（`rgba(34,34,42,0.78)`）、`GlassFloating`（`rgba(32,32,40,0.84)`）、`GlassModal`（`rgba(30,30,38,0.88)`）及 `Tooltip` 均无外描边（`0px` border），通过磨砂填充与 `shadow_floating` / `shadow_modal` / `shadow_tooltip` 分层（`border_panel` 与 `border_glass_rim` 已删除，`border_glass_rim_strong` 仅保留用于 `controls/toggle.rs` 悬停描边）；系统状态色（`success #3CCB8C`, `warning #E5A84B`, `danger #EF6E78`, `info #7DA5D8`）与 `MarketColorScheme` 驱动的 `market_up`/`market_down` 严格解耦；`follow_groups`（9 组）与数据可视化色阶（`chart_series`, `sentiment_scale`, `severity_scale`, `map_palette`, `chart_canvas`, `media_badge_*`）统一由 `Theme` / `TerminalPalette` 持有。
* **原生字体与排版**：禁止恢复 `mono_ts` 或通用 `"sans-serif"`/`"monospace"` 主字体；Windows/macOS/Linux 原生字体栈由 `text/shaper.rs` 解析；`FontFamilyRole::{Sans, Mono}` 与 `tabular_nums`（`.tabular()`）严格分离并写入 `InheritedStyle` 与 `TextShaper` 缓存键；11 个 `TextRole` 统一控制字体大小与字重；所有 UI 控件强制 `UI Sans`，`Mono` 仅用于盘口、K 线、报价、时间戳、地址与代码；`TextEditor` 原生支持 `masked: true`（`•` 渲染与屏蔽剪贴板复制/剪切）。
* **4px 多 DPI 量子网格与像素对齐**：禁止恢复全局 `Density` / `DensityMetrics`；严格遵循 `ControlSize::{Xs=24, Sm=28, Md=32}`、`ChromeHeights`（`24/28/32/40/44/48`，其中 `titlebar = 40px`）、`IconSize::{Xs=12, Sm=16, Md=20, Lg=24}`、精简 `RadiusTokens`（`none: 0`, `base: 4px` 统一用于全部矩形容器/控件/胶囊，`pill: 999px` 仅用于真圆/点/轨道/头像/`Switch`/`Radio`/`Toast` 侧条）、`SpacingTokens` 及 `Checkbox`/`Radio`/`Switch` 几何规范；`layout.rs` 负责多子项 Flex 行的图标与 `<= 24px` 指示器奇偶物理像素对齐；`scene.rs` 负责 `1.0x..2.0x` DPI 下圆角、细线描边、焦点环及 `StateStyleTarget::shadow` 脏区扩展。

## 3. 浮层门户、可见性锁定与控件契约

* **中央 `OverlayPortal` 与堆叠 `FocusTrap`**：全部浮层（`Select` `<12`、`Combobox` `>=12`、`DropdownMenu`/`ContextMenu`、`Popover`、`HoverCard`、`Tooltip`、`ModalShell`/`ConfirmDialog`、`ToastHost`）必须挂载至 `Window` 拥有的 `portal_root`（按 `OverlayLayer` 排序并在 `clear_children(root)` / `remove_node` 后保留），使用 `trap_stack` 保存/恢复焦点、动态锚定并支持视口翻转/裁剪、非模态外点拦截（`blocked = true`）、单层 `Esc` 退栈及方向键高亮/`Enter` 提交。
* **可见性锁定与旧 API 清理**：`Window::{set_z_index, set_popup_root, active_focus_trap}` 与 `Theme::overlay_surface_visual` 必须保持 `pub(crate)`；旧版底层弹窗接口（`kit::surface::GlassOverlay`、`Window::{open_popup, open_owned_popup, set_focus_trap, z_index, discard_popup, close_popup}`、`UiContext::{set_popup_root, set_z_index}`）已彻底删除并由 `cargo xtask audit` 禁用；公开 API 仅暴露受限的 `LocalLayer::{Base, Raised, Overlay, Hud}` 用于同画布/同窗格内局部层叠。
* **控件与状态句柄**：所有交互控件提供强类型 `*Handle` 实现原地更新；非输入控件仅在 `:focus-visible` 时绘制外焦点环（鼠标/右键打开 `DropdownMenu`/`ContextMenu` 时静默聚焦容器、`Enter` 不触发首项，键盘打开聚焦首项）；输入控件点击外部或 `WindowFocusChanged { focused: false }` 时立即失焦并派发 `FocusOut`，激活边框与柔光阴影由真实 `match_focus_within` 驱动（内部附属按钮置 `FocusPolicy::None`）；`ScrollArea`、`VirtualList`、`DataGrid` 与 `OverlayScrollbar`（`OverlayScrollbarHandle`）通过 GPU `rect_override` 零重排运动引擎渲染统一悬浮滚动条（静止 `3px` 胶囊、`right`/`bottom` 内缩 `2px`、最小长度 `20px`、`text_muted @ 0.45`、无轨道且内容未溢出时隐藏；`12px` 边缘悬停区 `~140ms EaseOut` 展宽至 `6px` 且两端各延展 `6px`、最小长度 `32px`、`text_secondary @ 0.90`、拖拽不透明度 `1.0`；`10px × exp_len` 滑块命中目标支持 `Cursor::Pointer` 与 `PointerDown Primary` 捕获、空白轨道 100% 点击穿透；滚轮脉冲 `0.45 -> 0.78 -> 0.45` 保持 `0.50s` + `0.25s EaseIn` 且 `3px` 宽度不变、流式追加在 `offset == 0` 时绝不触发；`Select`/`Combobox`/`DepthRow`/选择器/弹窗彻底零右侧滚动条预留槽）；持久化句柄 `ScrollAreaHandle`、`VirtualListHandle`（`sync_rows`）与 `DataGridHandle`（`sync_rows`）替代已删除的 `always_visible`、`always_show_scrollbar` 与 `mount_virtual_with`；`SegmentedControl` 严格定高 `24/28/32px` 并带 `~160ms EaseOut` 无描边滑动胶囊（流模式切换通过 `ui::finance::mode_glyph::MarketModeGlyph` / `MarketModeGlyphHandle` 在 `Xs` 中渲染 `16×16px` 整数网格 `ChartLayer::Bars` 图标）；`TabBar` 与 `PaneTabStrip` 共享唯一标准 Underline Tab 原语（`TabStyle` 已删除）；`ToastHost` 锚定顶部正中（`top = titlebar + sp.sm = 48px`、`320px` `column_reverse()`、`OverlayDirection::FromTop`）；Showroom（`crates/ui/examples/showroom.rs`）提供交互预览与 `--export-dir` 多 DPI PNG 图谱导出。

## 4. Headless 与性能门禁

* `ui::headless` 是零特征门控的纯无头渲染引擎（仅包含 `HeadlessApp`、`HeadlessBackend`、快照/像素回读与 `HostIsolationGuard`，不含任何 `verify_*` 测试函数），在 Windows 上跑在 D3D12 WARP / Headless 管线上、在 macOS 上跑在 Metal Headless 管线上、在 Linux 上跑在 WGPU Headless 管线上，覆盖绘制（`DisplayList`/几何/像素 ROI 采样）、动画（虚拟时钟、`motion-only` 零重排/零合批重建）、IME（Preedit/Clause/Caret 坐标/Commit/Cancel）与双向 A11y（AccessKit `TreeUpdate` 增量投影 + `ActionRequest` 回流）。
* `ui::perf` 集中提供 `PerfSuite` 与 5 个平台内部探针；46 项零抖动结构不变量随 `cargo test -p ui` 运行（`tests/integration/perf_invariants.rs` 与 `macos_metal.rs`/`metal_tests.rs`），28 项延迟红线指标由 `crates/ui/benches/perf_gate.rs` 与 `cargo xtask perf-gate` 承担（支持 `[profile.perf-gate]` 与 `--profile release`，默认 5% 回归门禁）。

## 5. 架构封装与代码规范

* `platform`、`render`、`scene`、`layout`、`a11y`、`macros` 为 crate 私有模块，`Window` 内部子系统字段全部 `pub(crate)`；上层仅通过 `ui::runtime`、`ui::app`、`ui::kit`、`ui::controls`、`ui::finance`、`ui::theme`、`ui::headless` 与 `ui::perf` 等门面交互。
* 严格遵循零注释规则（生产、测试、bench、example `.rs` 及 `.metal` 文件不得保留任何注释）；除根目录 `AGENTS.md` 与 `docs/testing/00-constitution.md` 验收标准外，必须通过 `cargo xtask audit`、`cargo xtask coverage --crate ui` 及 Windows 下 `cargo xtask verify-dxil`。
* 全部 UI 图标必须来自 `crates/ui/assets/phosphor-icons/assets/regular`（辅以 `crates/ui/assets/chart/` 与 `crates/ui/assets/branding/`），且不得在 `kit/icon.rs` 之外的 `crates/ui` 源码中直接引入 `.svg`。
