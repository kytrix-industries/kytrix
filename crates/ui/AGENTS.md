# crates/ui AGENTS.md

## 1. 测试覆盖率硬性要求（零白名单 100.00%）

* `crates/ui` 的全部生产源码（`src/**/*.rs`，零文件豁免）在 Windows 11、macOS 14+、Linux（Wayland）三端宿主平台上均必须达到 **100.00%** 测试覆盖率（Lines = 100.00%、Functions = 100.00%、Regions = 100.00%）。
* 所有测试必须放在 `crates/ui/tests/`，禁止在 `crates/ui/src/` 中出现任何内联 `#[cfg(test)]`、`#[cfg(all(test, ...))]` 或 `*_tests.rs` 模块，禁止在 `crates/ui/Cargo.toml` 中引入任何 `[features]`（无 `default`、无 `test-support`）。
* 全部平台 FFI 与 GPU Surface 错误分支通过无 feature 门控的内部 `pub(crate)` trait 接缝 + 原生隐藏/离屏/无头测试完整覆盖，禁止留下不可达死分支、无用 `#[derive(...)]` 或静默吞错。
* 外部集成测试（`crates/ui/tests/*.rs`）仅可调用公开门面（`ui::{headless,app,kit,controls,finance,theme,runtime,text,math,style,color}`）。
* 验收命令：`cargo xtask coverage --crate ui`。

## 2. UI 设计系统宪法唯一所有权

`crates/ui` 是 Kytrix UI 设计系统的唯一权威来源（参见 `docs/ui/00-constitution.md` 至 `docs/ui/05-shell-and-panes.md`）：

* **材质与色彩系统**：仅暗黑主题（`Canvas` `#16161A` + `CircadianTokens`）；公开 `SurfaceRole`（`Canvas`, `ShellBar`, `GlassPanel`, `SectionCard`, `InputWell`, `Control`, `FlatRow`）；`OverlaySurfaceRole::{GlassFloating, GlassModal}` 与 `Theme::overlay_surface_visual` 保持 `pub(crate)`；系统状态色（`success #3CCB8C`, `warning #E5A84B`, `danger #EF6E78`, `info #7DA5D8`）与 `MarketColorScheme` 驱动的 `market_up`/`market_down` 严格解耦；`follow_groups`（9 组）与数据可视化色阶（`chart_series`, `sentiment_scale`, `severity_scale`, `map_palette`, `chart_canvas`, `media_badge_*`）统一由 `Theme` / `TerminalPalette` 持有。
* **原生字体与排版**：禁止恢复 `mono_ts` 或通用 `"sans-serif"`/`"monospace"` 主字体；Windows/macOS/Linux 原生字体栈由 `text/shaper.rs` 解析；`FontFamilyRole::{Sans, Mono}` 与 `tabular_nums`（`.tabular()`）严格分离并写入 `InheritedStyle` 与 `TextShaper` 缓存键；11 个 `TextRole` 统一控制字体大小与字重；所有 UI 控件强制 `UI Sans`，`Mono` 仅用于盘口、K 线、报价、时间戳、地址与代码；`TextEditor` 原生支持 `masked: true`（`•` 渲染与屏蔽剪贴板复制/剪切）。
* **4px 多 DPI 量子网格与像素对齐**：禁止恢复全局 `Density` / `DensityMetrics`；严格遵循 `ControlSize::{Xs=24, Sm=28, Md=32}`、`ChromeHeights`（`24/28/32/36/44/48`）、`IconSize::{Xs=12, Sm=16, Md=20, Lg=24}`、`RadiusTokens`、`SpacingTokens` 及 `Checkbox`/`Radio`/`Switch` 几何规范；`layout.rs` 负责多子项 Flex 行的图标与 `<= 24px` 指示器奇偶物理像素对齐；`scene.rs` 负责 `1.0x..2.0x` DPI 下圆角、细线描边、焦点环及 `StateStyleTarget::shadow` 脏区扩展。

## 3. 浮层门户、可见性锁定与控件契约

* **中央 `OverlayPortal` 与堆叠 `FocusTrap`**：全部浮层（`Select` `<12`、`Combobox` `>=12`、`DropdownMenu`/`ContextMenu`、`Popover`、`HoverCard`、`Tooltip`、`ModalShell`/`ConfirmDialog`、`ToastHost`）必须挂载至 `Window` 拥有的 `portal_root`（按 `OverlayLayer` 排序并在 `clear_children(root)` / `remove_node` 后保留），使用 `trap_stack` 保存/恢复焦点、动态锚定并支持视口翻转/裁剪、非模态外点拦截（`blocked = true`）、单层 `Esc` 退栈及方向键高亮/`Enter` 提交。
* **可见性锁定与旧 API 清理**：`Window::{set_z_index, set_popup_root, active_focus_trap}` 与 `Theme::overlay_surface_visual` 必须保持 `pub(crate)`；旧版底层弹窗接口（`kit::surface::GlassOverlay`、`Window::{open_popup, open_owned_popup, set_focus_trap, z_index, discard_popup, close_popup}`、`UiContext::{set_popup_root, set_z_index}`）已彻底删除并由 `cargo xtask ui-audit` 禁用；公开 API 仅暴露受限的 `LocalLayer::{Base, Raised, Overlay, Hud}` 用于同画布/同窗格内局部层叠。
* **控件与状态句柄**：所有交互控件提供强类型 `*Handle` 实现原地更新；非输入控件仅在 `:focus-visible` 时绘制外焦点环，输入控件聚焦显示 `1px` 强调描边 + 柔光阴影；`ScrollArea` 与 `VirtualList` 渲染 `4px` 悬浮滚动条（`ScrollStore` 变更后同步更新）；`SegmentedControl` 仅限视图/筛选模式切换；Showroom（`crates/ui/examples/showroom.rs`）提供交互预览与 `--export-dir` 多 DPI PNG 图谱导出。

## 4. Headless 与性能门禁

* `ui::headless` 是零特征门控的确定性测试引擎，在 Windows 上跑在 D3D12 WARP / Headless 管线上、在非 Windows 平台上跑在 WGPU Headless 管线上，覆盖绘制（`DisplayList`/几何/像素 ROI 采样）、动画（虚拟时钟、`motion-only` 零重排/零合批重建）、IME（Preedit/Clause/Caret 坐标/Commit/Cancel）与双向 A11y（AccessKit `TreeUpdate` 增量投影 + `ActionRequest` 回流）。
* 长期性能门禁由 `crates/ui/benches/`（Criterion）与 `cargo xtask perf-gate` 共同承担，三端 CI 硬阻断零抖动结构/分配红线，参考机验收强制 5% 回归门禁。

## 5. 架构封装与代码规范

* `platform`、`render`、`scene`、`layout`、`a11y`、`macros` 为 crate 私有模块，`Window` 内部子系统字段全部 `pub(crate)`；上层仅通过 `ui::runtime`、`ui::app`、`ui::kit`、`ui::controls`、`ui::finance`、`ui::theme` 与 `ui::headless` 等门面交互。
* 严格遵循零注释规则（生产、测试、example `.rs` 文件不得保留任何注释），严格通过 `cargo +nightly fmt --all -- --check`、`cargo +nightly clippy -p ui --all-targets -- -D warnings` 及 `cargo xtask ui-audit`。
* 全部 UI 图标必须来自 `crates/ui/assets/phosphor-icons/assets/regular`（辅以 `crates/ui/assets/chart/` 与 `crates/ui/assets/branding/`），且不得在 `kit/icon.rs` 之外的 `crates/ui` 源码中直接引入 `.svg`。
