# AGENTS.md

## 1. 不维护过时设计

* 不保留向后兼容。
* 过时的 API、代码、配置和架构直接删除。
* 不添加兼容层、migration、fallback 或过渡实现。
* 不为了避免重构而继续堆叠在已经不适合当前需求的架构上。

## 2. 保持简单

* 不做预防性抽象，不增加当前没有实际需求的配置层、扩展点或间接层。
* 严禁为了“未来可能需要”而增加复杂度。
* 遇到现有架构无法合理满足需求时，优先重构，而不是继续堆叠补丁。

## 3. 保持模块化

* 保持合理的模块边界和关注点分离。
* 一个模块只负责清晰、相关的一组职责。
* 不使用 `#[path = "..."]` 引入模块，使用 Rust 标准模块布局。

## 4. 优先复用成熟方案

* 优先使用项目中已有的依赖和能力。
* 在添加新依赖或自行实现之前，先检查现有依赖是否已经能够满足需求。
* 优先使用成熟且持续维护的库；除非有明确理由，否则不要重复实现已有能力。
* 在进行架构设计或技术选型前，优先查阅官方文档和成熟项目的实际实现。
* 不基于猜测设计 API、库行为或框架机制；缺乏事实依据时先查证。

## 5. 架构决策一次做到位

* 不接受“先这样，以后再换”的临时架构。
* 不为了降低当前开发成本而引入明确需要后续重构的设计。

## 6. 不写注释

* 不在代码中保留任何注释，包括行注释、块注释、文档注释和注释掉的代码。
* 代码的意图通过命名、类型和结构表达，不通过注释补充说明。
* 需要保留的背景、决策与历史写入提交说明或文档，不写进代码。
* 外部 Git submodule 中的代码不受本规则约束。

## 7. 验收标准

* 全仓测试、覆盖率、静态审计与性能门禁规范以 `docs/testing/00-constitution.md` 为唯一权威来源。
* 所有涉及代码、资源或构建配置变更的任务在交付前均须通过以下全局验收流程（仅纯文档改动可豁免）：
  * 修改代码前，先采集性能基线：`cargo xtask perf-gate --save-baseline target/perf-baseline.json`（基线文件仅保存在 `target/` 下，不得提交进仓库）。
  * 完成全部修改后，以下全局命令必须全部通过（也可直接运行 `cargo xtask verify --baseline target/perf-baseline.json --full-perf` 统一编排执行；日常迭代可使用 `cargo xtask verify --fast`）：
    * `cargo +nightly fmt --all -- --check`
    * `cargo xtask audit`
    * `cargo +nightly clippy --workspace --all-targets -- -D warnings`
    * `cargo test --workspace`（macOS 下使用 `cargo test --workspace -- --test-threads=1`）
    * `cargo xtask coverage`（L0/L1/L2 + L-Platform 共 18 个基石 crate 满足 A 方案双阈值：Crate Lines ≥ 95.00%、Crate Regions ≥ 90.00%、单文件 Lines ≥ 90.00%）
    * `cargo xtask perf-gate --baseline target/perf-baseline.json`（默认使用 `[profile.perf-gate]` 与 5% 回归阈值；涉及发布级延迟验证时可追加 `cargo xtask perf-gate --profile release`）
    * Windows 下另须通过 `cargo xtask verify-dxil`
* 触及对应子目录时，须在此基础上叠加执行该子目录 `AGENTS.md` 规定的专属门禁（如 `--group foundation`、`--group data`、`--crate ui`、`--group platform`）。
* 所有验收命令必须在最后一次改动后验证通过；严禁通过新增 `#[allow(...)]`、跳过或忽略测试（`#[ignore]`）、放宽 `perf-gate` 回归阈值（`--max-regression-pct`）或人为刷分/逃避覆盖率等方式绕过失败。
* 若因宿主环境或工具链缺失导致任一命令无法执行，必须如实报告阻塞原因，不得声称验收通过。