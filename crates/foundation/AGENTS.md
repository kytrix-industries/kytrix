# crates/foundation AGENTS.md

## 1. 测试架构、覆盖率与 OS 边界（遵循 `docs/testing/00-constitution.md`）

* `crates/foundation/` 目录下的每一个 Crate（`i18n`、`i18n_locales`、`config`、`transport`），其生产代码（`src/**/*.rs`，仅自动豁免 `*_tests.rs`、`tests.rs` 与 `*_ffi.rs`）在当前宿主平台的测试覆盖率必须达到 **A 方案双阈值**：**Crate Lines ≥ 95.00%、Crate Regions ≥ 90.00%、单文件 Lines ≥ 90.00%**。
* 单元测试必须放在独立的外置 `*_tests.rs` 文件中（禁止内联 `mod tests { ... }`），每个 crate 最多保留 1 个常规集成测试入口（`i18n/tests/zero_alloc.rs` 因 `#[global_allocator]` 受宪法豁免，禁止用 `clone_val` / `format!("{:?}")` 刷分）。
* `crates/foundation/*` 必须保持**零 OS SDK 依赖**与**零 `*_ffi.rs`**（由 `cargo xtask audit` `os-sdk-boundary` 与 `ffi-shell-bounds` 强制约束）：`config` 通过 `platform_keyring::api::Keyring` 委托底层凭据存储，`transport` 通过 `platform_proxy::api::SystemProxySource` 委托系统代理查询；跨平台解析与决策逻辑（如代理字符串解析、Bypass 规则、密钥命名、长度校验与错误映射等）留在平台无关模块并受 `proptest` 与确定性故障注入矩阵充分覆盖。
* 禁止不可达死分支、禁止未使用的 `#[derive(...)]`、禁止不可替换的进程全局静态单例；所有错误路径、超时、取消、损坏文件恢复与热更新边界都必须通过注入桩或本地回环服务确定性覆盖（零触碰宿主机 Keyring 与外部网络）。
* 验收命令：`cargo xtask coverage --group foundation`（或按单 Crate：`cargo xtask coverage --crate <name>`）与 `cargo xtask audit`。

## 2. 性能第一优先原则

* 所有热路径读操作（如 `i18n` 静态翻译查表、`transport` 代理路由表读取、`config` 配置快照读取）必须做到无锁或零堆分配。
* 严禁在持有锁（`Mutex`/`RwLock`）期间执行磁盘 I/O、网络 I/O 或构建 TLS / `reqwest::Client`。
* 优先复用连接池与客户端实例，启用 `tcp_nodelay`，严格控制流式响应体上限与零拷贝 `Bytes` 处理；敏感凭据必须经 `SecretStore` 与 `zeroize` 管理，禁止明文落盘。

## 3. 代码质量与验收

* 生产与测试 `.rs` 文件保持零注释。
* 除根目录 `AGENTS.md` 与 `docs/testing/00-constitution.md` 验收标准外，必须通过 `cargo xtask audit` 与本目录覆盖率门禁（`cargo xtask coverage --group foundation`）。
