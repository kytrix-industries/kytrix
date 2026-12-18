# crates/data AGENTS.md

## 1. 测试架构与覆盖率要求（遵循 `docs/testing/00-constitution.md`）

* `crates/data/` 目录下的每一个 Crate（含 `data_core`、`market_model`、`market_runtime`、`venues/*`、`kytrix_model`、`kytrix_client`、`download`），其生产代码（`src/**/*.rs`，仅自动豁免 `*_tests.rs`、`tests.rs` 与 `*_ffi.rs`）在当前宿主平台的测试覆盖率必须达到 **A 方案双阈值**：**Crate Lines ≥ 95.00%、Crate Regions ≥ 90.00%、单文件 Lines ≥ 90.00%**。
* 禁止在全仓引入任何测试专用 Cargo feature；内存桩（`kytrix_model::memory::InMemoryKytrixHub`、`market_model::memory::InMemoryMarketHub`）为常规无 feature 模块，`kytrix_client` 内部桩隔离在 `#[cfg(test)] mod fake_server_tests;` 中。
* 单元测试必须放在独立的外置 `*_tests.rs` 文件中（禁止内联 `mod tests { ... }`），核心数据结构与协议状态机引入 `proptest` 不变量，禁止使用 `clone_val` / `format!("{:?}")` 刷覆盖率；所有外部协议编解码、鉴权签名、重连指数退避、Singleflight 连接去重、背压断档重同步、Range 断点续传、SHA-256 流式校验、OAuth/DPoP/Loopback 回调与全部错误分支，均须通过确定性内存桩或本地回环 HTTP/WS Mock Server 充分覆盖。
* 禁止未使用的 `#[derive(...)]`、禁止不可达分支、禁止隐式全局状态或静默吞错。
* 验收命令：`cargo xtask coverage --group data`（或按单 Crate：`cargo xtask coverage --crate <name>`）与 `cargo xtask audit`。

## 2. 性能第一优先原则

* 高频行情热路径数据结构必须保持极简紧凑 `Copy` 布局（如 `OrderBookLevel` 严格 32 字节、`Candle` 扁平 `Copy`、地址采用定长字节数组 `EvmAddress([u8; 20])` / `SolanaAddress([u8; 32])`、`CapabilitySet` 采用位图掩码），杜绝 `Native* -> Domain*` 双重映射税与无意义的堆拷贝。
* 目录与快照读取采用无锁 `ArcSwap`，WebSocket 连接池采用按 Key 的 Singleflight 去重，流式数据通道严禁静默丢帧（背压时显式发出 `GapDetected` 触发重同步）。
* 下载与媒体缓存全程使用异步 `tokio::fs` 与单遍流式 SHA-256 校验，严禁在异步工作线程中持锁执行同步磁盘或网络 I/O。

## 3. 代码质量与验收

* 生产与测试 `.rs` 文件保持零注释。
* 除根目录 `AGENTS.md` 与 `docs/testing/00-constitution.md` 验收标准外，必须通过 `cargo xtask audit` 与本目录覆盖率门禁（`cargo xtask coverage --group data`）。
