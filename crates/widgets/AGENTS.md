# crates/widgets AGENTS.md

## 1. 宪法遵循义务

`crates/widgets/*`（全部 19 个业务 Widget crate）必须完全基于 `crates/ui` 与 `crates/widget` 构建，严格遵循 `docs/ui/00-constitution.md` 至 `docs/ui/05-shell-and-panes.md`：

* **零裸视觉定义**：生产代码（`src/**`）严禁出现裸 `Color::hex(` / `Color::rgb8(` / `Color::rgba8(` / `Color::srgb(` / `Color::from_linear(`、裸字体覆盖（`.font_size =`、`.with_size(`、`.font_family =`、`TextStyle::default()`）或裸圆角像素（`.with_radius(px(`、`CornerRadii::all(px(`、`CornerRadii::new(px(`）。
* **语义色彩与排版**：
  * 图表系列、情绪刻度、告警严重度、地图要素、图表画布底色、媒体徽章底色一律从 `theme.palette.{chart_series, sentiment_scale, severity_scale, map_palette, chart_canvas, media_badge_bg, media_badge_border}` 读取。
  * 系统正常/告警/错误状态使用 `theme.palette.{success, warning, danger, info}`，仅价格/涨跌/盘口/K 线方向使用 `theme.palette.{market_up, market_down}`。
  * 全部文本使用 `theme.text_style(TextRole::*, ...)`；UI 控件一律 `UI Sans`，`Mono` 严格限于盘口、K 线、报价、时间戳、地址与代码。
* **标准浮层与控件（禁止重复造轮子）**：
  * 严禁自建 `hover_card.rs`、自定义弹窗、自绘密码框或自定义模态遮罩；必须统一复用 `ui::controls::overlay::{HoverCard, Popover, ModalShell, ConfirmDialog}`、`ui::controls::menu::{DropdownMenu, ContextMenu}`、`ui::controls::select::{Select, Combobox}`、`ui::controls::tooltip::Tooltip` 及 `ui::controls::input::{SearchInput, SecretInput, NumberInput, TextInput}`。
  * 画布类 Widget（如 `candlestick`、`global_shipping_chokepoint`）使用 `FloatingCanvasToolbar`（`Xs=24px`）与 `LocalLayer` 做画布内层叠，所有弹出面板与选择器仍走 `OverlayPortal`。
  * `SegmentedControl` 仅用于视图/筛选模式切换；配置项统一放在 `SettingRow` 内使用 `Select` / `Combobox` / `RadioGroup` / `Switch`。
  * 非阻塞错误/提示统一走 `ToastHost`、`AlertBanner` 或 `FormField`，不得弹出阻塞模态框。
* **无 `Density` 与锁定符号**：禁止引用 `Density`、`UiDensity`、`mono_ts`、`GlassOverlay`、`open_popup`、`open_owned_popup`、`set_popup_root`、`set_focus_trap`、`set_z_index`、`.z_index(`。

## 2. 工程与审计门禁

* 零注释：所有 `.rs` 文件严禁任何注释或被注释代码。
* 图标一律使用 `ui::kit::icon::IconName`（来自 Phosphor Regular / chart / branding），禁止在 Widget crate 中直接引入 `.svg`。
* 变更须全部通过：`cargo +nightly fmt --all -- --check`、`cargo +nightly clippy --workspace --all-targets -- -D warnings`、`cargo xtask ui-audit`、`cargo test --workspace`。
