# Kytrix Testing & Quality Constitution

## 1. Philosophy & Scope

Kytrix is a **latency-critical, multi-platform desktop financial terminal** running natively on Windows 11 (Win32 + D3D12), macOS 14+ (AppKit + Metal), and Linux (Wayland + WGPU). Testing, coverage, static auditing, and performance regression gates are architectural invariants rather than optional afterthoughts.

This constitution governs **every crate, test binary, benchmark, `xtask` orchestrator rule, Cargo profile, and CI workflow** across all 48 workspace crates (L0, L-Platform, L1–L5):

- **L0 Foundation (`crates/foundation/*`, 4 crates)**: `i18n`, `i18n_locales`, `config`, `transport` (zero OS SDK dependencies, zero `*_ffi.rs`; `config` delegates to `platform_keyring`, `transport` delegates to `platform_proxy`).
- **L-Platform OS Abstraction & Native Backends (`crates/platform/*`, 7 zero-feature leaf crates)**:
  - 5 thin OS capability crates (`platform_keyring`, `platform_proxy`, `platform_process`, `platform_clipboard`, `platform_font`; capability trait + `#[cfg(target_os = "...")]` OS modules, exempted from Scheme A coverage).
  - 2 heavy OS crates (`platform_desktop_window`, `platform_desktop_render`; explicit per-OS modules + zero-copy data contracts, covered by Scheme A).
- **L1 Data & Protocols (`crates/data/*`, 11 crates)**: `data_core`, `market_model`, `kytrix_model`, `market_runtime`, `download`, `kytrix_client`, `venue_{binance,okx,hyperliquid,longbridge,polymarket}`.
- **L2 UI Engine (`crates/ui`, 1 crate)**: Core math/color/theme, layout, reactive DOM, scene/damage, text/IME (`parley` + `platform_font`), controls, finance primitives, `ui::headless`, `ui::perf`, and pure-Rust bridges delegating OS primitives, windowing, and GPU backends (Win32/D3D12, AppKit/Metal, Wayland/WGPU) to `crates/platform/*` (zero OS SDK dependencies, zero `*_ffi.rs`).
- **L3 Workspace & Domain Widgets (`crates/widget`, `crates/widget_registry`, `crates/widgets/*`, 21 crates)**: Pane tree, tab strip, follow groups, `widget::headless::WidgetHarness`, and all 19 financial widgets (7 perf-gated + 12 standard).
- **L4 Desktop Shell (`crates/kytrix`, 1 crate)**: `TitleBar`, `StatusBar`, `ToastHost`, workspace/connection-center popovers, unified `SplitPicker` instrument/prediction selectors, stacked credentials modal, settings, and updater.
- **L5 Local AI & Quality Infrastructure (`crates/ai/*`, `xtask`, 3 crates)**: `llama_sys`, `local_ai`, and `xtask` quality orchestrator.

---

## 2. The 10 Constitutional Iron Laws

| # | Iron Law | Constitutional Mandate | Automated Enforcer |
| --- | --- | --- | --- |
| 1 | **Zero Test Features** | Zero test-only Cargo features (enforced by `BANNED_TEST_FEATURES` in `xtask/src/audit.rs`) and zero self dev-dependencies enabling features anywhere in the workspace. Test helpers are either unconditional modules (`kytrix_model::memory`, `market_model::memory`, `widget::headless`) or private `#[cfg(test)]` modules (`kytrix_client::fake_server_tests`). | `cargo xtask audit` (`workspace-no-test-features`) |
| 2 | **Zero Production Test Code** | Zero `pub fn verify_*` test functions in production `src/` files and zero inline `mod tests { ... }` blocks or `#![cfg(...test...)]` in production files. White-box unit tests live in out-of-line `src/**/_tests.rs` files (`#[cfg(test)] mod *_tests;`). `crates/ui/src/headless.rs` contains strictly the pure headless engine + `HostIsolationGuard`, and `crates/ui/src/perf.rs` holds `PerfSuite` + platform probes. | `cargo xtask audit` (`no-prod-verify-fns`, `src-test-module-hygiene`), `clippy::inline_modules` |
| 3 | **Humble FFI Shell (`*_ffi.rs`)** | Unmockable OS/hardware boundary calls live exclusively in thin `*_ffi.rs` files under the single allowlisted path prefix (`crates/platform/desktop_window/src/`: `windows/window_ffi.rs`, `macos/window_ffi.rs`), each `<= 150` non-empty lines. All upper crates have zero `*_ffi.rs` and zero OS SDK dependencies (`os-sdk-boundary`), and all parsing, state transitions, validation, and error mapping stay outside `*_ffi.rs` under full coverage. | `cargo xtask audit` (`ffi-shell-bounds`, `os-sdk-boundary`), `cargo xtask coverage` |
| 4 | **Scheme A High-Watermark Coverage** | All 18 L0/L1/L2/L-Platform baseline crates (`foundation` 4 + `data` 11 + `ui` 1 + `platform_desktop_window` 1 + `platform_desktop_render` 1) must pass Scheme A thresholds on every host platform: **Crate Lines `>= 95.00%`**, **Crate Regions `>= 90.00%`**, and **every measured file Lines `>= 90.00%`** (excluding `*_tests.rs`, `tests.rs`, and `*_ffi.rs`). The 5 thin OS capability crates (`platform_keyring`, `platform_proxy`, `platform_process`, `platform_clipboard`, `platform_font`) are exempted from Scheme A coverage. Mechanical `Functions = 100%` and `clone_val` / `format!("{:?}")` coverage padding are abolished. | `cargo xtask coverage` |
| 5 | **Single Integration Entry** | Each crate has at most **1** regular integration test binary (`tests/integration/main.rs` or `tests/integration.rs`), consolidating the workspace to 27 integration binaries. Only `[[test]]` with `harness = false` (`crates/ui/tests/desktop_platform.rs`, `crates/platform/desktop_window/tests/desktop_platform.rs`) and files declaring `#[global_allocator]` (`crates/foundation/i18n/tests/zero_alloc.rs`) are exempted. | `cargo xtask audit` (`single-integration-entry`) |
| 6 | **Separation of Invariants vs Latency** | All **183 zero-jitter structural invariants** (draw-call bounds, idle-frame zero redraw, zero node churn, zero layout/paint on motion-only frames, arena/VRAM bounds) run deterministically in `cargo test` (`tests/integration/perf_invariants.rs` + `macos_metal.rs`/`metal_tests.rs`), backed by `thread_local!` render counters. All **121 latency metrics** run in 11 `[[bench]] name = "perf_gate" harness = false` targets (10 sharing `ui::perf::PerfSuite` plus pure-Rust `kytrix_client` emitting `backend = "none"`). | `cargo test --workspace`, `cargo xtask perf-gate` |
| 7 | **Dual-Profile Performance Gate** | `[profile.perf-gate]` (`inherits = "release"`, `lto = "thin"`, `codegen-units = 16`, `strip = false`) drives fast local/PR latency gating; `[profile.release]` (`lto = "fat"`, `opt-level = 3`, `codegen-units = 1`, `panic = "abort"`, `strip = "debuginfo"`) remains untouched and runs via `--profile release` on nightly/manual checks. Cross-profile baseline comparison is forbidden; default regression threshold is `5.0%` with confidence-interval overlap checking and single-package confirmation re-run. | `Cargo.toml`, `cargo xtask perf-gate` |
| 8 | **Property Testing & Fault Injection** | Core math, parsers, codecs, decimal/timestamp arithmetic, capability bitmaps, UTF-8/grapheme editing, orderbook delta/gap resync, and proxy/URL rules require `proptest` invariants. Network, auth, download, keyring, clipboard, and desktop host paths must be covered via deterministic in-memory or loopback HTTP/WS fault-injection matrices (`HostIsolationGuard`, `InMemorySecretStore`, `InMemoryKytrixHub`, `InMemoryMarketHub`) with zero host side effects. | `cargo test --workspace`, `cargo xtask coverage` |
| 9 | **Zero Comments & 15-Check Static Audit** | Zero comments (`//`, `/* */`, `///`, `//!`) in any `.rs` or `.metal` file (excluding external submodules `llama.cpp` and `phosphor-icons`). All 15 `cargo xtask audit` checks (including `os-sdk-boundary`, `ui-and-platform-no-features`, `font-pipeline-invariants`, and `kytrix-protocol-alignment`) operate with **zero allowlist entries**. | `cargo xtask audit` |
| 10 | **Zero-Bypass Iron Law** | Never add `#[allow(...)]`, `#[ignore]`, loosen `--max-regression-pct`, skip bench compilation, fabricate coverage padding, or weaken assertions to pass a gate. Under macOS, test execution runs single-threaded (`--test-threads=1`) for deterministic GPU/AppKit behavior. | All `cargo xtask` & CI gates |

### 2.1 Humble FFI Shell Registry (`*_ffi.rs`)

Only the following single directory prefix may contain `*_ffi.rs` files, each strictly capped at `<= 150` non-empty lines:

- `crates/platform/desktop_window/src/` (`windows/window_ffi.rs`, `macos/window_ffi.rs`)

Every `*_ffi.rs` file must contain **only** direct OS/FFI handle calls and minimal type marshaling. Validation, error mapping, fallback selection, and state management belong in the parent Rust module so `xtask coverage` instruments and verifies 100% of business logic. All upper crates (`foundation/*`, `ui`, `kytrix`) contain zero `*_ffi.rs` files and zero OS SDK dependencies.

### 2.2 Headless Test & Memory Support Boundaries

- **`crates/data/kytrix_model::memory`**: Unconditional `InMemoryKytrixHub` + `InMemoryKytrixState` implementing `KytrixAuthService`, `KytrixDataSource`, and `MediaStore`.
- **`crates/data/market_model::memory`**: Unconditional `InMemoryMarketHub` + `InMemoryMarketState` implementing `VenueDirectory`, `CatalogReader`, `MarketDataSource`, and `HyperliquidWalletSource`.
- **`crates/widget::headless`**: Unconditional `WidgetHarness::for_widget` and `WidgetHarness::for_workspace` taking explicit `catalog: Arc<i18n::catalog::I18n>`, plus `HostSpy` and `assertions::run_standard_ui_gates()`.
- **`crates/ui::headless`**: Pure deterministic headless rendering engine (`HeadlessApp`, `HeadlessBackend`, `RgbaImage`, `SceneSnapshot`, `ImeSnapshot`, `DomDumpNode`) and `HostIsolationGuard`. Zero `verify_*` test functions.
- **`crates/ui::perf`**: Shared `PerfSuite`, `PerfMetric`, `PerfReport`, `KYTRIX_PERF_ROUNDS` in-process sampling, `PERF_GATE_JSON:` serializer, and the 5 OS-gated internal probes (`bench_pso_library_load_all_9_us`, `bench_modal_wm_size_nonblocking_us`, `bench_metal_warm_binary_archive_init_us`, `bench_metal_first_frame_with_readback_us`, `bench_mac_fonts_targeted_load_us`, delegating to `platform_desktop_render`, `platform_desktop_window`, and `platform_font`).

---

## 3. L0–L5 48-Crate Test, Coverage & Performance Matrix

| Layer | Crate (`48` total) | Unit Tests (`src/`) | Integration Tests (`tests/` — `27` bins) | Perf Benches (`[[bench]]`) | Coverage Gate | Invariants / Metrics |
| --- | --- | --- | --- | --- | --- | --- |
| **L0** | `config` | `src/config_tests.rs` | `—` | `—` | Scheme A (`foundation`) | `proptest` + `InMemorySecretStore` / `MockKeyringBackend` |
| **L0** | `i18n` | `src/i18n_tests.rs` | `tests/zero_alloc.rs` (`#[global_allocator]`) | `—` | Scheme A (`foundation`) | Zero heap alloc + `proptest` format |
| **L0** | `i18n_locales` | `—` | `tests/locale_parity.rs` | `—` | Scheme A (`foundation`) | En/Zh key & placeholder parity |
| **L0** | `transport` | `src/transport_tests.rs` | `—` | `—` | Scheme A (`foundation`) | `proptest` proxy/bypass + loopback HTTP/TLS |
| **L-Platform** | `platform_keyring` | `src/keyring_tests.rs` | `—` | `—` | `—` (thin OS crate) | Error & result mapping (no host keychain touches) |
| **L-Platform** | `platform_proxy` | `src/proxy_tests.rs` | `—` | `—` | `—` (thin OS crate) | WinHttp config & env key unit tests |
| **L-Platform** | `platform_process` | `src/process_tests.rs` | `—` | `—` | `—` (thin OS crate) | External URL validation & command mapping |
| **L-Platform** | `platform_clipboard` | `src/clipboard_tests.rs` | `—` | `—` | `—` (thin OS crate) | `MemoryClipboard` & UTF-16/pasteboard unit tests |
| **L-Platform** | `platform_font` | `src/font_tests.rs` | `—` | `—` | `—` (thin OS crate) | DirectWrite/CoreText core family resolution |
| **L-Platform** | `platform_desktop_window` | `src/window_tests.rs`, `src/windows/win32_tests.rs`, `src/macos/macos_tests.rs`, `src/linux/linux_tests.rs` | `tests/desktop_platform.rs` (`harness = false`) | `—` | Scheme A (`platform`) | Native Win32/AppKit/Wayland windowing, IME, A11y, stealth |
| **L-Platform** | `platform_desktop_render` | `src/render_tests.rs`, `src/windows/d3d12_tests.rs`, `src/macos/metal_tests.rs`, `src/linux/wgpu_tests.rs` | `—` | `—` | Scheme A (`platform`) | D3D12+DComp, Metal, WGPU backends & 17 DXIL shaders |
| **L1** | `data_core` | `src/data_core_tests.rs` | `—` | `—` | Scheme A (`data`) | `proptest` `Decimal`, `UnixMillis`, addresses |
| **L1** | `download` | `src/download_tests.rs` | `—` | `—` | Scheme A (`data`) | Loopback Range/SHA-256/429/5xx/cancel |
| **L1** | `kytrix_client` | `src/{fake_server,auth,codec,endpoints,media,replay_cache,wire,wire_golden,ws_client}_tests.rs` | `—` | `benches/perf_gate.rs` | Scheme A (`data`) | PKCE/DPoP/WS/Media/wire mock server · **6** latency metrics |
| **L1** | `kytrix_model` | `src/kytrix_model_tests.rs` | `—` | `—` | Scheme A (`data`) | Session/entitlements + `InMemoryKytrixHub` |
| **L1** | `market_model` | `src/market_model_tests.rs` | `—` | `—` | Scheme A (`data`) | `CapabilitySet` `proptest` + `InMemoryMarketHub` |
| **L1** | `market_runtime` | `src/market_runtime_tests.rs` | `—` | `—` | Scheme A (`data`) | Singleflight, `ArcSwap`, orderbook `proptest` |
| **L1** | `venue_binance` | `src/binance_tests.rs` | `—` | `—` | Scheme A (`data`) | REST/WS codec, auth, resync, fault matrix |
| **L1** | `venue_hyperliquid` | `src/hyperliquid_tests.rs` | `—` | `—` | Scheme A (`data`) | REST/WS, wallet, prediction, rate limit |
| **L1** | `venue_longbridge` | `src/longbridge_tests.rs` | `—` | `—` | Scheme A (`data`) | Auth, protobuf codec, candle synth |
| **L1** | `venue_okx` | `src/okx_tests.rs` | `—` | `—` | Scheme A (`data`) | REST/WS parser, auth, depth/gap resync |
| **L1** | `venue_polymarket` | `src/polymarket_tests.rs` | `—` | `—` | Scheme A (`data`) | CLOB/categories/WS adapter fault matrix |
| **L2** | `ui` | `src/{core,window,platform,render,perf}_tests.rs` | `tests/integration/main.rs` (`13` mods incl. `macos_metal.rs`), `tests/desktop_platform.rs` (`harness = false`) | `benches/perf_gate.rs`, `benches/ui_benchmarks.rs` | Scheme A (`ui`) | **46** invariants / **31** latency metrics |
| **L3** | `widget` | `—` | `tests/integration/main.rs` (`6` mods) | `benches/perf_gate.rs` | `—` | **21** invariants / **7** latency metrics |
| **L3** | `widget_registry` | `—` | `tests/integration/main.rs` | `—` | `—` | Catalog, config serde, gallery headless |
| **L3** | `widget_candlestick` | `—` | `tests/integration/main.rs` (`3` mods) | `benches/perf_gate.rs`, `benches/candlestick_benchmarks.rs` | `—` | **17** invariants / **10** latency metrics |
| **L3** | `widget_order_book` | `—` | `tests/integration/main.rs` (`3` mods) | `benches/perf_gate.rs`, `benches/order_book_benchmarks.rs` | `—` | **9** invariants / **10** latency metrics |
| **L3** | `widget_market_trades` | `—` | `tests/integration/main.rs` (`3` mods) | `benches/perf_gate.rs`, `benches/market_trades_benchmarks.rs` | `—` | **10** invariants / **5** latency metrics |
| **L3** | `widget_watchlist` | `—` | `tests/integration/main.rs` (`3` mods) | `benches/perf_gate.rs`, `benches/watchlist_benchmarks.rs` | `—` | **28** invariants / **9** latency metrics |
| **L3** | `widget_liquidations` | `src/{config,engine,symbol_picker}_tests.rs` | `tests/integration/main.rs` (`3` mods) | `benches/perf_gate.rs`, `benches/liquidations_benchmarks.rs` | `—` | **24** invariants / **12** latency metrics |
| **L3** | `widget_perpetual_metrics` | `—` | `tests/integration/main.rs` (`3` mods) | `benches/perf_gate.rs`, `benches/perpetual_metrics_benchmarks.rs` | `—` | **9** invariants / **8** latency metrics |
| **L3** | `widget_volume_heatmap` | `—` | `tests/integration/main.rs` (`3` mods) | `benches/perf_gate.rs`, `benches/volume_heatmap_benchmarks.rs` | `—` | **9** invariants / **7** latency metrics |
| **L3** | `12` standard widgets (`crypto_etf`, `economic_calendar`, `ethereum_wallet`, `fear_and_greed`, `hyperliquid_wallet`, `market_indices`, `news`, `pentagon_pizza_index`, `prediction_market`, `shipping_chokepoints`, `solana_wallet`, `x_feed`) | `—` | `tests/integration.rs` (each) | `—` | `—` | `WidgetHarness` + `run_standard_ui_gates()` |
| **L4** | `kytrix` | `src/brand_tests.rs`, `src/chrome/titlebar_tests.rs` | `tests/integration/main.rs` (`8` test mods + `harness`) | `benches/perf_gate.rs` | `—` | **10** invariants / **16** latency metrics |
| **L5** | `llama_sys` | `—` | `—` | `—` | `—` | C/FFI bindgen sys crate |
| **L5** | `local_ai` | `src/local_ai_tests.rs` | `—` | `—` | `—` | Translation pipeline, cache, errors |
| **L5** | `xtask` | `src/{workspace,audit,coverage,perf_gate,verify,bump,dxil}_tests.rs` | `—` | `—` | `—` | Quality orchestrator self-tests |

**Workspace Totals**: **48** crates · **18** Scheme A coverage crates · **27** integration test binaries · **11** `perf_gate` benchmark packages · **183** structural invariants (`cargo test`) · **121** latency metrics (`cargo xtask perf-gate`).

---

## 4. Cargo Profiles, `xtask` CLI & Audit Rules

### 4.1 Workspace Cargo Profiles (`Cargo.toml`)

```toml
[profile.dev.package."*"]
opt-level = 2
debug = 0

[profile.perf-gate]
inherits = "release"
lto = "thin"
codegen-units = 16
strip = false

[profile.release]
lto = "fat"
opt-level = 3
codegen-units = 1
panic = "abort"
strip = "debuginfo"
```

### 4.2 `xtask` Subcommand Contracts

| Command | Flags & Scope | Purpose |
| --- | --- | --- |
| `cargo xtask audit` | Zero flags | Executes all 15 zero-allowlist static checks across the workspace. |
| `cargo xtask coverage` | `[--group foundation\|data\|ui\|platform \| --crate <name> \| --changed [--base <ref>]]` | Single parallel `cargo test --no-run` + direct binary execution + Scheme A thresholds (`>= 95%` crate lines, `>= 90%` crate regions, `>= 90%` file lines). |
| `cargo xtask perf-gate` | `[--profile perf-gate\|release] [--package <pkg>]... [--changed [--base <ref>]] [--rounds <n>] [--baseline <path>] [--save-baseline <path>] [--max-regression-pct <pct>]` | Single parallel `cargo bench --no-run` for `perf_gate` targets + single-process per-package `KYTRIX_PERF_ROUNDS` sampling + redline & baseline regression gate. |
| `cargo xtask verify` | `[--fast] [--baseline <path>] [--full-perf] [--base <ref>] [--skip-dxil]` | Orchestrates `fmt` -> `audit` -> `clippy` -> `test` -> `coverage` -> `perf-gate` -> `verify-dxil` (Windows). |
| `cargo xtask verify-dxil` | Zero flags (Windows) | Recompiles all 17 D3D12 HLSL entry points in `crates/platform/desktop_render/src/windows/shaders/` via `dxc.exe` and compares byte-for-byte against committed `.dxil` binaries. |
| `cargo xtask bump-version` | `<major\|minor\|patch>` | Updates workspace/packager versions and scaffolds `release_notes/vX.Y.Z/`. |

### 4.3 The 15 `cargo xtask audit` Checks (Zero Allowlist)

1. `upper-tokens`: Forbids bare `Color::*`, bare font overrides, bare `px(...)` radii, `Density`/`UiDensity`, `mono_ts`, `*hover_card*.rs`, deleted popup APIs, and `always_visible`/`always_show_scrollbar`/`scrollbar_width` in `crates/{widget,widget_registry,kytrix,widgets/*}/src/**`.
2. `upper-raw-vertical-scroll`: Forbids `.enable_scroll(..., ScrollAxes::Vertical | Both)` in upper production crates (`ScrollAxes::Horizontal` remains allowed).
3. `zero-comments`: Forbids `//` and `/* ... */` in all `.rs` under `crates/` & `xtask/` (excluding `llama.cpp` and `phosphor-icons` submodules) and `.metal` under `crates/platform/desktop_render/src/macos/shaders/`.
4. `svg-assets`: Restricts `.svg` includes strictly to `crates/ui/src/kit/icon.rs` and `crates/kytrix/src/brand.rs`.
5. `ui-and-platform-no-features`: Forbids any `[features]` / `[features.*]` section in `crates/ui/Cargo.toml` and all `crates/platform/*/Cargo.toml`.
6. `win32-dcomp-invariants`: Forbids `WS_EX_NOREDIRECTIONBITMAP` in `crates/platform/desktop_window/src/windows` and `crates/platform/desktop_render/src/windows`, `IDCompositionRectangleClip` / `SetClip` in `crates/platform/desktop_render/src/windows/dcomp.rs`, and `DwmFlush` in `crates/platform/desktop_window/src/windows/window.rs`.
7. `macos-metal-invariants`: Forbids `wgpu` `"metal"` feature in `Cargo.toml` and `wgpu`/`raw-window-handle`/`pollster`/`CVDisplayLink`/`presentDrawable_atTime`/`presentAtTime` in `crates/ui/Cargo.toml`, `crates/platform/desktop_{window,render}/Cargo.toml`, `crates/platform/desktop_window/src/macos`, and `crates/platform/desktop_render/src/macos`.
8. `workspace-no-test-features`: Forbids test-only Cargo feature names (`BANNED_TEST_FEATURES` in `xtask/src/audit.rs`) in `[features]` or `[dev-dependencies]`, and forbids self dev-dependencies enabling features.
9. `no-prod-verify-fns`: Forbids bare `pub fn verify_*` in non-test production `crates/**/src/**/*.rs` (excluding `*_tests.rs`, `tests.rs`, `*_ffi.rs`, and `#[cfg(test)]` items).
10. `src-test-module-hygiene`: Forbids `#![cfg(...test...)]`, `#[test]` outside `*_tests.rs`/`tests.rs`, inline `#[cfg(...test...)] mod foo { ... }`, and non-`*_tests` test modules in production `src/`.
11. `ffi-shell-bounds`: Enforces the single allowlisted directory prefix (`crates/platform/desktop_window/src/`) and `<= 150` non-empty lines for every `*_ffi.rs` file (`windows/window_ffi.rs`, `macos/window_ffi.rs`).
12. `single-integration-entry`: Enforces `<= 1` regular integration entry per crate (`tests/*.rs` or `tests/<dir>/main.rs`), exempting only `harness = false` and `#[global_allocator]` files.
13. `os-sdk-boundary`: Scans all workspace package `Cargo.toml` manifests (`crates/**` and `xtask/Cargo.toml`, exempting only `crates/platform/*` and `crates/ai/llama_sys/Cargo.toml`), forbidding any dependency (including `dev-dependencies`, `build-dependencies`, `target.*` tables, `[dependencies.<pkg>]` subtables, and `package = "..."` renames) on `windows`, `objc2`, `objc2-*`, `core-foundation`, `core-foundation-sys`, `block2`, `dispatch2`, `wayland-client`, `wayland-protocols`, `calloop`, `calloop-wayland-source`, `xkbcommon`, `accesskit_windows`, `accesskit_macos`, `accesskit_unix`, `keyring`, `wgpu`, `raw-window-handle`, `pollster`, or `libc`.
14. `font-pipeline-invariants`: Enforces subpixel-sharp 1-Bpp font pipeline invariants across production code (skipping `#[cfg(test)]` items and `*_tests.rs`/`tests.rs`): forbids `DARKEN_LUT` in `crates/ui/src/text/*.rs`; forbids mapping `AtlasKind::Mask` to `DXGI_FORMAT_R8G8B8A8_UNORM`, `DXGI_FORMAT_R8G8B8A8_UNORM_SRGB`, `MTLPixelFormat::RGBA8Unorm`, `MTLPixelFormat::RGBA8Unorm_sRGB`, `TextureFormat::Rgba8Unorm`, or `TextureFormat::Rgba8UnormSrgb` in `crates/platform/desktop_render/src/**`; forbids hardcoded empty `normalized_coords` slices (`[0i16; 0]`, `normalized_coords(&[])`) in `crates/ui/src/text/atlas.rs`; and forbids `detail_title_node` in `crates/kytrix/src/settings/modal.rs`.
15. `kytrix-protocol-alignment`: Enforces `kytrix.v1` canonical wire/auth/widget alignment across the workspace: forbids `kytrix_proto` in any workspace `Cargo.toml`; forbids `prost` in `crates/data/kytrix_client/`, `crates/data/kytrix_model/`, and `crates/kytrix/` (`Cargo.toml` & `*.rs`, while `crates/data/venues/longbridge/` retains `prost`); forbids legacy auth/entitlement symbols (`WalletKind`, `AccountWalletKind`, `CopyWalletAddress`, `TopicLimitExceeded`, `financial_index_topic_limit`, `entitlement_catalog`, `financial_indices`, `cryptocurrency_etf`, `financial_calendar`, `global_shipping_chokepoint`, `ethereum_wallet_monitoring`, `solana_wallet_monitoring`, `coin_market_cap_fear_and_greed_index`) in non-test `crates/` source files; forbids `/dashboard#` and legacy `"resource"` OAuth query/form pairs in non-test `crates/data/kytrix_client/src/*.rs`; and forbids `REFRESH_INTERVAL` in non-test `crates/widgets/{crypto_etf,economic_calendar,fear_and_greed,pentagon_pizza_index,market_indices}/src/*.rs`.

---

## 5. Multi-Tier Verification Workflows

### 5.1 Tier 0 — Local Fast Iteration (`cargo xtask verify --fast`)

Executed during active development. Runs formatting, all 15 static `audit` checks, workspace `clippy --all-targets -- -D warnings`, full `cargo test --workspace` (including all 183 structural invariants), plus `coverage --changed` and `perf-gate --changed` computed over the reverse transitive closure of modified files (`xtask/src/workspace.rs`), and `verify-dxil` on Windows.

```powershell
cargo xtask verify --fast
```

### 5.2 Tier 1 — Pre-Delivery Full Acceptance (`cargo xtask verify`)

Executed before completing any code, asset, or build-configuration change:

```powershell
# 1. Capture pre-edit baseline (stored under target/, never committed)
cargo xtask perf-gate --save-baseline target/perf-baseline.json

# 2. Run full verification after final edits
cargo xtask verify --baseline target/perf-baseline.json --full-perf
```

Equivalent explicit command sequence (plus macOS `--test-threads=1` rule and example compile check):

```powershell
cargo +nightly fmt --all -- --check
cargo xtask audit
cargo +nightly clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo xtask coverage
cargo xtask perf-gate --baseline target/perf-baseline.json
cargo xtask verify-dxil
cargo build --package kytrix --examples
```

On macOS, run `cargo test --workspace -- --test-threads=1`. `cargo xtask verify` automatically handles `--test-threads=1` and skips `verify-dxil` on non-Windows hosts.

### 5.3 Tier 2 — 3-OS Parallel CI DAG (`.github/workflows/ci.yml`)

GitHub Actions executes a fail-fast parallel DAG across `windows-2025` (`windows-x64`), `macos-26` (`macos-arm64`), and `ubuntu-24.04` (`linux-x64`):

```text
                ┌──► clippy-and-test (Win / macOS / Linux)
lint-and-audit ─┼──► coverage (Win / macOS / Linux, all 18 crates)
(ubuntu-24.04)  └──► perf-gate (Win / macOS / Linux, [profile.perf-gate] + Win verify-dxil)

release-perf-check (nightly schedule + workflow_dispatch, Win / macOS / Linux, --profile release)
```

1. **`lint-and-audit`** (`ubuntu-24.04`): Fails fast in minutes on `cargo +nightly fmt --all -- --check` and `cargo xtask audit`.
2. **`clippy-and-test`** (`needs: lint-and-audit`, 3-OS matrix): `cargo +nightly clippy --workspace --all-targets -- -D warnings` + `cargo test --workspace` (`-- --test-threads=1` on macOS).
3. **`coverage`** (`needs: lint-and-audit`, 3-OS matrix): `cargo xtask coverage` across all 18 L0/L1/L2/L-Platform baseline crates under Scheme A.
4. **`perf-gate`** (`needs: lint-and-audit`, 3-OS matrix): `cargo xtask perf-gate` across all 11 packages under `[profile.perf-gate]`, plus `cargo xtask verify-dxil` on Windows.
5. **`release-perf-check`** (`schedule` nightly + `workflow_dispatch`, 3-OS matrix): `cargo xtask perf-gate --profile release` verifying Fat-LTO production binary latency redlines.
