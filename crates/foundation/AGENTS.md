# crates/foundation AGENTS.md

## 1. 测试覆盖率硬性要求（100%）

* `crates/foundation/` 目录下的每一个 Crate，其生产代码（`src/**/*.rs`，不含 `*_tests.rs`、`tests/` 与 `test_support` 桩代码）在当前宿主平台的测试覆盖率必须达到 **100.00%**（Lines = 100.00%、Functions = 100.00%、Regions = 100.00%）。
* 单元测试应放在独立的 `*_tests.rs` 或 `tests/` 文件中（避免测试宏 `assert!` 的未触发失败分支干扰生产文件 Region 覆盖统计）。
* 跨平台解析与决策逻辑（如代理字符串解析、Bypass 规则、PAC 辅助逻辑、Linux/macOS 配置解析、密钥命名与序列化等）必须抽离为平台无关模块，确保在任意宿主平台上均可编译并达到 100.00% 覆盖；仅极薄的 OS 原生 FFI 系统调用壳允许放在 `#[cfg(target_os = "...")]` 下。
* 禁止不可达死分支、禁止未使用的 `#[derive(...)]`、禁止不可替换的进程全局静态单例；所有错误路径、超时、取消、损坏文件恢复与热更新边界都必须通过注入桩或本地回环服务确定性覆盖。
* 验收命令：`cargo run -p xtask -- coverage --group foundation`（或按单 Crate：`cargo run -p xtask -- coverage --crate <name>`）。

## 2. 性能第一优先原则

* 所有热路径读操作（如 `i18n` 静态翻译查表、`transport` 代理路由表读取、`config` 配置快照读取）必须做到无锁或零堆分配。
* 严禁在持有锁（`Mutex`/`RwLock`）期间执行磁盘 I/O、网络 I/O 或构建 TLS / `reqwest::Client`。
* 优先复用连接池与客户端实例，启用 `tcp_nodelay`，严格控制流式响应体上限与零拷贝 `Bytes` 处理；敏感凭据必须经 `SecretStore` 与 `zeroize` 管理，禁止明文落盘。

## 3. 代码质量与验收

* 生产与测试 `.rs` 文件保持零注释。
* 必须通过 `cargo +nightly fmt --all -- --check`、`cargo +nightly clippy --all-targets -- -D warnings` 与 100.00% 覆盖率门禁。
