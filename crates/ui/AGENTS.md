# crates/ui AGENTS.md

## 1. 测试覆盖率硬性要求（零白名单 100.00%）

* `crates/ui` 的全部生产源码（`src/**/*.rs`，零文件豁免）在 Windows 11、macOS 14+、Linux（Wayland）三端宿主平台上均必须达到 **100.00%** 测试覆盖率（Lines = 100.00%、Functions = 100.00%、Regions = 100.00%）。
* 所有测试必须放在 `crates/ui/tests/`，禁止使用内联 `#[cfg(test)]` 模块，禁止在 `crates/ui/Cargo.toml` 中引入任何 `[features]`（无 `default`、无 `test-support`）。
* 全部平台 FFI 与 GPU Surface 错误分支通过无 feature 门控的内部 `pub(crate)` trait 接缝 + 原生隐藏/离屏/无头测试完整覆盖，禁止留下不可达死分支、无用 `#[derive(...)]` 或静默吞错。
* 验收命令：`cargo xtask coverage --crate ui`。

## 2. Headless 与性能门禁

* `ui::headless` 是零特征门控的确定性测试引擎，在 Windows 上跑在 D3D12 WARP / Headless 管线上、在非 Windows 平台上跑在 WGPU Headless 管线上，覆盖绘制（`DisplayList`/几何/像素 ROI 采样）、动画（虚拟时钟、`motion-only` 零重排/零合批重建）、IME（Preedit/Clause/Caret 坐标/Commit/Cancel）与双向 A11y（AccessKit `TreeUpdate` 增量投影 + `ActionRequest` 回流）。
* 长期性能门禁由 `crates/ui/benches/`（Criterion）与 `cargo xtask perf-gate` 共同承担，三端 CI 硬阻断零抖动结构/分配红线，参考机验收强制 5% 回归门禁。

## 3. 架构封装与代码规范

* `platform`、`render`、`scene`、`layout`、`a11y`、`macros` 为 crate 私有模块，`Window` 内部子系统字段全部 `pub(crate)`；上层仅通过 `ui::runtime`、`ui::app`、`ui::kit`、`ui::controls`、`ui::finance`、`ui::theme` 与 `ui::headless` 等门面交互。
* 严格遵循零注释规则（生产与测试 `.rs` 文件不得保留任何注释），严格通过 `cargo +nightly fmt --all -- --check`、`cargo +nightly clippy -p ui --all-targets -- -D warnings`。
* 所有图标必须来自 `crates/ui/assets/phosphor-icons/assets/regular`。
