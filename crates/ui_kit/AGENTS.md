# crates/ui_kit AGENTS.md

## 1. 测试覆盖率硬性要求（100%）

* `crates/ui_kit` 的全部生产代码（`src/**/*.rs`，不含 `*_tests.rs`、`tests/` 与 `examples/`）在当前宿主平台的测试覆盖率必须达到 **100.00%**（Lines = 100.00%、Functions = 100.00%、Regions = 100.00%）。
* 所有测试均应放在 `tests/` 或独立 `*_tests.rs` 文件中（避免内联 `#[cfg(test)]` 宏断言未触发分支污染生产文件 Region 覆盖统计）。
* 全部组件、布局变体、状态机、键盘/鼠标/IME/剪贴板交互、约束边界（单行、多行、`max_length`、`max_lines`、数字过滤、禁用态、只读态、错误态、聚焦态、清空按钮、焦点保持）、金融图表与虚拟列表均必须通过 `ui_core` Headless 引擎在 CPU/WGPU 管线上完成确定性验证。
* 禁止在生产代码中留下不可达死分支、无用 `#[derive(...)]`、静默吞错或无实际调用者的遗留分支。
* 验收命令：`cargo run -p xtask -- coverage --crate ui_kit`（或 `cargo run -p xtask -- coverage --group ui_kit`）。

## 2. 视觉与交互一致性原则

* 严格遵循 Graphite & Warm Titanium L0–L4 分层视觉体系与 125% / 100% / 200% 物理像素边界对齐规范，不在高密度内容区（L2）和交互控件（L3）上引入无意义磨砂模糊。
* 交互组件的状态视觉优先级必须保证 `rest < hovered < focused < pressed`，且所有输入框在编辑期间严禁因状态回写触发无谓 DOM 重建导致丢焦。
* 所有图标必须来自 `crates/ui_kit/assets/phosphor-icons/assets/regular`，严禁手绘矢量路径替代图标资源。

## 3. 代码质量与验收

* 生产与测试 `.rs` 文件保持零注释。
* 必须通过 `cargo +nightly fmt --all -- --check`、`cargo +nightly clippy -p ui_kit --all-targets -- -D warnings` 与 100.00% 覆盖率门禁。
