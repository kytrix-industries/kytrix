# crates/data AGENTS.md

## 1. 测试覆盖率硬性要求（100%）

* `crates/data/` 目录下的每一个 Crate（含 `data_core`、`market_model`、`market_runtime`、`venues/*`、`kytrix_model`、`kytrix_client`、`download`），其生产代码（`src/**/*.rs`，不含 `*_tests.rs`、`tests/` 与 `test_support` 桩代码）在当前宿主平台的测试覆盖率必须达到 **100.00%**（Lines = 100.00%、Functions = 100.00%、Regions = 100.00%）。
* 单元测试应放在独立的 `*_tests.rs` 或 `tests/` 文件中（避免测试宏 `assert!` 的未触发失败分支干扰生产文件 Region 覆盖统计）。
* 所有外部协议编解码、鉴权签名、重连指数退避、Singleflight 连接去重、背压断档重同步、Range 断点续传、SHA-256 流式校验、OAuth/DPoP/Loopback 回调与全部错误分支，均须通过确定性内存桩或本地回环 HTTP/WS Mock Server 100% 覆盖。
* 禁止未使用的 `#[derive(...)]`、禁止不可达分支、禁止隐式全局状态或静默吞错。
* 验收命令：`cargo run -p xtask -- coverage --group data`（或按单 Crate：`cargo run -p xtask -- coverage --crate <name>`）。

## 2. 性能第一优先原则

* 高频行情热路径数据结构必须保持极简紧凑 `Copy` 布局（如 `OrderBookLevel` 严格 32 字节、`Candle` 扁平 `Copy`、地址采用定长字节数组 `EvmAddress([u8; 20])` / `SolanaAddress([u8; 32])`、`CapabilitySet` 采用位图掩码），杜绝 `Native* -> Domain*` 双重映射税与无意义的堆拷贝。
* 目录与快照读取采用无锁 `ArcSwap`，WebSocket 连接池采用按 Key 的 Singleflight 去重，流式数据通道严禁静默丢帧（背压时显式发出 `GapDetected` 触发重同步）。
* 下载与媒体缓存全程使用异步 `tokio::fs` 与单遍流式 SHA-256 校验，严禁在异步工作线程中持锁执行同步磁盘或网络 I/O。

## 3. 代码质量与验收

* 生产与测试 `.rs` 文件保持零注释。
* 必须通过 `cargo +nightly fmt --all -- --check`、`cargo +nightly clippy --all-targets -- -D warnings` 与 100.00% 覆盖率门禁。
