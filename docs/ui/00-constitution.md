# Kytrix UI Design System Constitution

## 1. Philosophy & Scope

Kytrix is a **dark-only professional trading and market-intelligence terminal**. Its visual identity is built on low-luminance precision, frosted obsidian glass depth, warm titanium accents, crisp multi-DPI geometry, and deterministic native typography.

This constitution governs **every visual surface, typography token, grid dimension, overlay layer, interactive control, workspace pane, and shell chrome** across the entire workspace:

- **`crates/ui`**: Sole owner of tokens (`Theme`, `TerminalPalette`, `CircadianTokens`, `RadiusTokens`, `SpacingTokens`, `ChromeHeights`, `MotionTokens`), materials (`SurfaceRole`, internal `OverlaySurfaceRole`), typography (`TextRole`, `FontFamilyRole`, `TextShaper`), geometry & pixel rounding (`ControlSize`, `IconSize`, `layout.rs`, `scene.rs`), `OverlayPortal`, stacked `FocusTrap`, `LocalLayer`, `ui::kit`, `ui::controls`, and `ui::finance`.
- **`crates/widget` & `crates/widget_registry`**: Workspace pane chrome (`PaneHeader`, `PaneToolbar`, `PaneFooter`), tab strips, follow-group badges, split tree overlays, and widget contracts—consuming `ui::theme`, `ui::kit`, and `ui::controls` exclusively.
- **`crates/widgets/*` (all 19 widget crates)**: Domain widgets consuming `ui::*` and `widget::*` tokens, controls, and overlay primitives without defining bespoke colors, font sizes, radii, or custom floating layers.
- **`crates/kytrix`**: Desktop application shell (`TitleBar`, `StatusBar`, `ToastHost`, workspace/venue popovers, instrument selectors, settings, updater)—consuming `ui::*` and `widget::*` without bypassing the constitution.

---

## 2. The 14 Constitutional Design Decisions

| # | Decision | Constitutional Mandate | Spec Reference |
| --- | --- | --- | --- |
| 1 | **100% Glass-Native Frosted System** | Single dark-only Glass-Native theme (`Canvas` `#16161A` + circadian ambient lighting) with 6 public borderless `SurfaceRole` tiers and 2 crate-internal `OverlaySurfaceRole` frosted glass tiers; linear-calibrated translucent white/colored glass fills replace all opaque grey control fills and decorative rest borders; warm titanium `#DDD6C7` accent. | [01-materials-and-colors.md](./01-materials-and-colors.md) |
| 2 | **Decoupled System vs Market Semantics** | Constant system state colors (`success #3CCB8C`, `warning #E5A84B`, `danger #EF6E78`, `info #7DA5D8`) NEVER change with `MarketColorScheme`; `market_up`/`market_down` apply strictly to financial price/PnL/orderbook/candlestick direction. | [01-materials-and-colors.md](./01-materials-and-colors.md) |
| 3 | **Centralized Domain & Viz Palettes** | `follow_groups` (9 groups), `chart_series` (6), `sentiment_scale` (5), `severity_scale` (4), `map_palette`, `chart_canvas` (`#101216`), and `media_badge_*` live inside `Theme` / `TerminalPalette`. | [01-materials-and-colors.md](./01-materials-and-colors.md) |
| 4 | **Platform-Native Font Stacks** | Windows (`Segoe UI` / `Cascadia Mono, Consolas`), macOS (`.AppleSystemUIFont, SF Pro Text` / `SF Mono, Menlo`), Linux (`Inter, Noto Sans, Ubuntu` / `JetBrains Mono, Noto Sans Mono`) with CJK & emoji fallbacks. | [02-typography.md](./02-typography.md) |
| 5 | **Sans vs Mono & `.tabular()` Separation** | `FontFamilyRole::{Sans, Mono}` is independent of `tabular_nums` (`.tabular()`). All UI controls use `UI Sans`; `Mono` is reserved strictly for orderbook, candlestick, quote, timestamp, address, and code values. | [02-typography.md](./02-typography.md) |
| 6 | **11-Token `TextRole` Scale** | All text styling resolves through the 11 `TextRole` tokens (`DisplayKpi`..`Code`) via `Theme::text_style(role, color)`. Zero bare font sizes or raw font families in upper crates. | [02-typography.md](./02-typography.md) |
| 7 | **4px Multi-DPI Quantum Grid (No `Density`)** | Global `Density` / `UiDensity` switching is deleted. Fixed `ControlSize` (`Xs=24`, `Sm=28`, `Md=32`), structural heights (`24..48px`), `IconSize` (`12/16/20/24`), unified `RadiusTokens` (`none: 0`, `base: 4px`, `pill: 999px`), and `SpacingTokens` align to a 4px grid. | [03-geometry-and-grid.md](./03-geometry-and-grid.md) |
| 8 | **Multi-DPI Parity & Physical Pixel Rounding** | Multi-child Flex rows enforce odd/even physical parity for icons and `<= 24px` indicators; `scene.rs` rounds corner radii, hairline strokes, and focus rings across `1.0x..2.0x` DPI with state-shadow damage expansion. | [03-geometry-and-grid.md](./03-geometry-and-grid.md) |
| 9 | **Central `OverlayPortal` & Stacked `FocusTrap`** | All floating layers mount inside `Window`-owned `OverlayPortal` ordered by `OverlayLayer`, survive parent tree clears, use stacked `FocusTrap` with focus restoration, dynamic viewport-clamped anchoring, `blocked = true` outside-click swallowing, single-layer `Esc`, and Arrow-highlight / Enter-commit. | [04-overlays-and-controls.md](./04-overlays-and-controls.md) |
| 10 | **Closed 7-Type Overlay Suite & Visibility Lockdown** | Only `Select` (`<12`), `Combobox` (`>=12`), `DropdownMenu`/`ContextMenu`, `Popover`, `HoverCard`, `Tooltip`, and `ModalShell`/`ConfirmDialog` exist publicly (unified borderless frosted-glass triggers, `SelectTone` deleted). `GlassOverlay`, `open_popup`, `open_owned_popup`, `set_popup_root`, `set_focus_trap`, and bare `i32 z_index` are `pub(crate)`; only `LocalLayer` is public for intra-canvas stacking. | [04-overlays-and-controls.md](./04-overlays-and-controls.md) |
| 11 | **Typed `*Handle` Updates, Pure-Optical States, `:focus-visible` & Floating Overlay Scrollbars** | Interactive controls expose `*Handle` for in-place runtime updates without DOM rebuild. Controls use pure-optical translucent white/colored glass state transitions (hover brighten, pressed luminous attenuation, zero press scaling — `press_scale` deleted; borderless warm-titanium active/open wash). Non-inputs draw `:focus-visible` exterior rings on keyboard focus only (pointer/context-menu `DropdownMenu`/`ContextMenu` opens with silent container focus); inputs stay borderless at rest/hover and draw real `match_focus_within` `1px` accent (or `danger`) stroke + soft glow with outside-click and window-blur `FocusOut`; `ScrollArea`, `VirtualList`, `DataGrid`, and `OverlayScrollbar` render zero-layout GPU `rect_override` floating overlay scrollbars (`3px` rest pill expanding `~140ms EaseOut` to `6px` across a `12px` edge hover strip, `10px × exp_len` click-through-track hit target, wheel pulse `0.45 -> 0.78 -> 0.45`, zero right-side scrollbar gutters) via persistent `ScrollAreaHandle`, `VirtualListHandle`, `DataGridHandle`, and `OverlayScrollbarHandle`. | [04-overlays-and-controls.md](./04-overlays-and-controls.md) |
| 12 | **Strict Control Semantics & Feedback Hierarchy** | `ButtonTone` converges to `Primary`, `Default`, `Ghost`, `Buy`, `Sell`, `Danger` (`Secondary` deleted); `SegmentedControl` (`24/28/32px` borderless frosted track + `~160ms EaseOut` sliding frosted capsule) is restricted to view/filter mode switching (`SettingRow` uses `Select`/`Combobox`/`RadioGroup`/`Switch`); `TabBar` & `PaneTabStrip` share a single Underline Tab primitive. `SecretInput` uses native `TextEditor` masking (`•` + copy/cut block). Non-blocking errors use top-center `ToastHost` (`48px` top offset, max 3), `AlertBanner`, or `FormField`; only destructive/blocking choices use `ConfirmDialog`. | [04-overlays-and-controls.md](./04-overlays-and-controls.md) |
| 13 | **Shell, Pane & `ModalShell` Skeletons** | `TitleBar` (`40px`, `ControlSize::Md` `32px` borderless frosted triggers, `gear` settings + 4 equidistant `38×40px` `TintOnly` window-cluster buttons) and `StatusBar` (`24px`) are transparent (`VisualStyle::default()`); `PaneHeader`/`PaneToolbar` (`32px`) and `PaneFooter` (`28px`) unify all widget controls (`Button`, `IconButton`, `Select`, `Combobox`, `Input`, `SegmentedControl`) to `ControlSize::Xs` + Glass-Native `Default` (`TintOnly` strictly for `PaneChrome`) aligned across splitters; pure canvas widgets use `FloatingCanvasToolbar`; modals use `ModalShell` presets (`Confirm 400px`, `Form 520–640px`, `SplitPicker 760–960px`, `12px` body/header/footer horizontal padding). | [05-shell-and-panes.md](./05-shell-and-panes.md) |
| 14 | **Zero-Allowlist Enforcement & Engineering Hygiene** | `cargo xtask audit` enforces zero bare colors/fonts/radii/locked APIs (`always_visible`, `always_show_scrollbar`, `scrollbar_width`, `SelectTone`, `press_scale`, `border_default`, `border_subtle`, `border_glass_rim_strong`, `control_subtle`) and zero raw vertical/both `.enable_scroll(...)` (`upper-raw-vertical-scroll`; `ScrollAxes::Horizontal` remains allowed) in upper production crates, zero comments across all `.rs`/`.metal` files, zero test features (`workspace-no-test-features`), out-of-line `src/**/_tests.rs` hygiene (`no-prod-verify-fns`, `src-test-module-hygiene`), Humble FFI Shell bounds (`ffi-shell-bounds`), single integration entry (`single-integration-entry`), zero `[features]` in `crates/ui/Cargo.toml`, Scheme A `ui` coverage, and strict Phosphor/branding/chart SVG sourcing. | [§4 Enforcement](#4-enforcement--verification-gates) |

---

## 3. Crate Layering & Dependency Boundaries

```text
crates/kytrix          (Desktop Shell: TitleBar, StatusBar, ToastHost, Settings, Selectors, Updater)
       │
crates/widgets/*       (19 Domain Widgets: Candlestick, OrderBook, Watchlist, Wallets, ShippingChokepoints, XFeed, ...)
       │
crates/widget_registry (Widget Registration & Metadata Catalog)
       │
crates/widget          (Workspace Abstraction: PaneHeader, PaneToolbar, PaneTabStrip, Follow, SplitTree)
       │
crates/ui              (Design System Foundation: Theme, Kit, Controls, Finance, OverlayPortal, Renderer)
```

Rules across boundaries:
1. **No upward leaks**: `crates/ui` never knows about trading venues, workspaces, or domain widgets.
2. **No side-channel primitives**: `crates/widget`, `crates/widget_registry`, `crates/widgets/*`, and `crates/kytrix` must construct surfaces via `SurfaceRole`, text via `Theme::text_style(TextRole::*, ...)`, radii via `theme.radius.*`, spacing via `theme.spacing.*`, heights via `theme.chrome.*` / `ControlSize`, icons via `ui::kit::icon::IconName`, and overlays exclusively via `ui::controls::{select,menu,overlay,tooltip}`.
3. **No backward compatibility or shims**: Obsolete tokens (`Density`, `UiDensity`, `mono_ts`, `SelectTone`, `ButtonTone::Secondary`, `press_scale`, `border_default`, `border_subtle`, `border_glass_rim_strong`, `control_subtle`, `success_border`, `warning_border`, `danger_border`, `info_border`, `market_up_border`, `market_down_border`), duplicate `hover_card.rs` implementations, fake inline dropdowns, and custom modals/popups are deleted outright—never aliased or wrapped.

---

## 4. Enforcement & Verification Gates

Every change touching UI code must pass all automated gates with **zero allowlist entries**:

| Gate | Command | Requirement |
| --- | --- | --- |
| **Formatting** | `cargo +nightly fmt --all -- --check` | Zero formatting diffs |
| **Linting** | `cargo +nightly clippy --workspace --all-targets -- -D warnings` | Zero warnings; full compliance with `[workspace.lints.clippy]` (`self_named_module_files`, `pub_use`, `field_scoped_visibility_modifiers`, `pub_without_shorthand`, `definition_in_module_root`, `inline_modules`, `multiple_inherent_impl`, `empty_structs_with_brackets`, `empty_enum_variants_with_brackets`, `disallowed_methods`, etc.) |
| **Workspace Audit** | `cargo xtask audit` | All 12 zero-allowlist checks: zero bare `Color::*`, zero bare font size/family overrides, zero bare `px(...)` radii, zero locked-down/obsolete symbols (including `always_visible`, `always_show_scrollbar`, `scrollbar_width`), zero raw `.enable_scroll(..., ScrollAxes::Vertical \| Both)` in upper production crates (`upper-raw-vertical-scroll`; `ScrollAxes::Horizontal` allowed), zero comments in `.rs`/`.metal` files, zero test features, zero prod `pub fn verify_*`, out-of-line `*_tests.rs` hygiene, `*_ffi.rs` bounds (`<= 150` lines), single integration entry, zero `[features]` in `crates/ui/Cargo.toml`, strict SVG asset isolation |
| **Coverage** | `cargo xtask coverage --crate ui` | Scheme A thresholds (`>= 95.00%` crate lines, `>= 90.00%` crate regions, `>= 90.00%` per-file lines across `crates/ui/src/**/*.rs`, excluding `*_tests.rs`/`tests.rs`/`*_ffi.rs`; see [../testing/00-constitution.md](../testing/00-constitution.md)) |
| **Workspace Tests** | `cargo test --workspace` | All unit (`src/**/_tests.rs`) and integration tests (including all 168 structural invariants) pass (`-- --test-threads=1` on macOS) |
| **Performance** | `cargo xtask perf-gate` | All 94 latency metrics pass across all 9 `perf_gate` packages under `[profile.perf-gate]` (and `--profile release`); or `cargo xtask verify` for full orchestration |
| **Visual Showroom** | `cargo run -p ui --example showroom -- --export-dir <dir>` | Clean multi-DPI atlas export (`showroom_{1.0x,1.25x,1.5x,1.75x,2.0x}.png`) |

---

## 5. Document Index

- [01-materials-and-colors.md](./01-materials-and-colors.md) — Surface stack, frosted glass parameters, circadian backdrop, three-tier palette, state vs market colors, follow groups, and data-viz scales.
- [02-typography.md](./02-typography.md) — Platform-native font stacks, `FontFamilyRole` & `.tabular()` separation, 11 `TextRole` tokens, `TextShaper` cache keys, and `TextEditor` masking.
- [03-geometry-and-grid.md](./03-geometry-and-grid.md) — 4px multi-DPI quantum grid, `ControlSize`, `ChromeHeights`, `IconSize`, `RadiusTokens`, `SpacingTokens`, toggle geometry, parity alignment, and physical pixel rounding.
- [04-overlays-and-controls.md](./04-overlays-and-controls.md) — `OverlayPortal`, stacked `FocusTrap`, dynamic anchoring, input interception, closed 7-type overlay suite, control & `*Handle` catalog, focus glow, `3px -> 6px` floating overlay scrollbars, and feedback hierarchy.
- [05-shell-and-panes.md](./05-shell-and-panes.md) — Desktop shell (`TitleBar`, `StatusBar`, `ToastHost`), workspace panes (`PaneHeader`, `PaneToolbar`, `PaneFooter`), `FloatingCanvasToolbar`, `ModalShell` presets, `LocalLayer`, and icon asset rules.
