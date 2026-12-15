---
name: kytrix-ui-system
description: >-
  Use this skill whenever designing, implementing, refactoring, or reviewing any UI surface,
  typography, layout, overlay, control, pane, modal, or shell element across crates/ui,
  crates/widget, crates/widgets/*, and crates/kytrix. Enforces Kytrix's dark-only UI Design
  System Constitution (docs/ui/00..05), token discipline, closed 7-type overlay suite, control
  and feedback selection rules, zero-comment hygiene, and cargo xtask ui-audit gates.
---

# Kytrix UI Design System Skill

Follow `docs/ui/00-constitution.md` through `docs/ui/05-shell-and-panes.md` whenever building or modifying UI in Kytrix. Never introduce bare `Color::*`, bare font sizes/families, bare `px(...)` radii, `Density`/`UiDensity`, custom overlays, or comments in `.rs` files.

---

## 1. Surface & Color Token Quick Reference

### 1.1 Surfaces

- **Upper crates (`widget`, `widgets/*`, `kytrix`)** construct surfaces ONLY via `SurfaceRole` or standard `ui::controls`:
  - `SurfaceRole::Canvas` — `#16161A` + `Theme::circadian_backdrop(...)`
  - `SurfaceRole::ShellBar` — `rgba(24,24,29,0.78)`, `16px` blur, `1px border_subtle`, `0px` radius (`TitleBar 36px`, `StatusBar 24px`)
  - `SurfaceRole::GlassPanel` — `rgba(32,32,39,0.86)`, `20px` blur, `1px border_panel` (`WHITE @ 0.07`), `radius.md` (`8px`)
  - `SurfaceRole::SectionCard` — `rgba(255,255,255,0.025)`, `1px border_subtle` (`WHITE @ 0.06`), `radius.md` (`8px`)
  - `SurfaceRole::InputWell` — `#1A1A20`, `1px border_default` (`WHITE @ 0.10`), `radius.sm` (`4px`)
  - `SurfaceRole::Control` — `#363540` (`#42414E` hover / `#2D2C36` press), `1px border_default`, `radius.sm` (`4px`)
  - `SurfaceRole::FlatRow` — transparent rest, `radius.sm` (`4px`)
- **Crate-internal floating glass (`OverlaySurfaceRole::{GlassFloating, GlassModal}`)** is `pub(crate)` in `crates/ui` and accessed externally ONLY via the 7-type overlay suite (`Select`, `Combobox`, `DropdownMenu`/`ContextMenu`, `Popover`, `HoverCard`, `Tooltip`, `ModalShell`/`ConfirmDialog`).

### 1.2 Semantic Colors (Never Mix System vs Market)

| Intent | Tokens (`theme.palette.*`) | Rule |
| --- | --- | --- |
| **Text** | `text_primary (#EDEBE6)`, `text_secondary (#A9A7A3)`, `text_muted (#858380)`, `text_dim (#575554)` | High-contrast warm neutrals |
| **Primary Accent** | `accent (#DDD6C7)`, `accent_hover (#EAE4D8)`, `accent_press (#C4BCB0)`, `accent_soft`, `accent_border`, `on_accent (#151311)`, `focus_ring` | Warm titanium; primary CTA, focus stroke, active indicator |
| **System Status (Constant)** | `success (#3CCB8C)`, `warning (#E5A84B)`, `danger (#EF6E78)`, `info (#7DA5D8)` + `*_soft` + `*_border` | NEVER affected by `MarketColorScheme`; use `BadgeTone::Success` for connected/healthy status |
| **Market Direction** | `market_up`, `market_up_soft`, `market_up_border`, `market_down`, `market_down_soft`, `market_down_border` | Driven by `MarketColorScheme` (`International` / `Asia`); ONLY for price/PnL/orderbook/candlestick direction |
| **Domain & Data-Viz** | `follow_groups[0..9]`, `chart_series[0..6]`, `sentiment_scale[0..5]`, `severity_scale[0..4]`, `map_palette`, `chart_canvas (#101216)`, `media_badge_bg`, `media_badge_border` | Never hardcode `Color::hex` / `Color::rgb8` / `Color::srgb` in upper crates |
| **Circadian Backdrop** | `theme.circadian` (`CircadianTokens`), `theme.circadian_backdrop(minute_of_day)` | Never hardcode circadian RGB/hex presets outside `crates/ui` |

---

## 2. Typography & 4px Quantum Grid Quick Reference

### 2.1 11 `TextRole` Tokens (`theme.text_style(role, color)`)

| `TextRole` | Size / Weight / Role / `tnum` | Use For |
| --- | --- | --- |
| `DisplayKpi` | `20px` / `600` / `Mono` / `tnum` | Hero KPI & price display |
| `ModalTitle` | `15px` / `600` / `Sans` | `ModalShell` & `ConfirmDialog` titles |
| `SectionTitle` | `13px` / `600` / `Sans` | `SectionCard` & popover headers |
| `PanelTitle` | `12px` / `600` / `Sans` | `PaneHeader` & tab titles |
| `Body` | `12px` / `400` / `Sans` | Descriptions, body copy, banner messages |
| `ControlLabel` | `12px` / `500` / `Sans` | `Sm`/`Md` buttons, inputs, selects, tabs, toggles |
| `CompactLabel` | `11px` / `500` / `Sans` | `Xs` controls, compact `Badge`, `StatusBar`, `Kbd` |
| `Numeric` | `12px` / `400` / `Mono` / `tnum` | Orderbook, trades, `NumberInput`, wallet balances |
| `NumericCompact` | `11px` / `400` / `Mono` / `tnum` | Dense OHLCV/table cells, timestamps, countdowns |
| `Meta` | `11px` / `400` / `Sans` | Captions, muted metadata, `Tooltip` copy |
| `Code` | `12px` / `400` / `Mono` / `tnum` | Addresses, hashes, API keys, code snippets |

- Call `.tabular()` on `Sans` styles when aligning numeric counters in UI controls without switching to `Mono`.
- `Mono` is strictly reserved for orderbook, candlestick, quote, timestamp, address, and code values.

### 2.2 4px Grid Sizes

- **`ControlSize`**: `Xs = 24px` (`pad_x 8px`, `CompactLabel`, `IconSize::Xs 12px`), `Sm = 28px` (`pad_x 12px`, `ControlLabel`, `IconSize::Sm 16px`), `Md = 32px` (`pad_x 12px`, `ControlLabel`, `IconSize::Sm 16px`).
- **`ChromeHeights` (`theme.chrome.*`)**: `status_bar = 24px`, `pane_footer = 28px`, `pane_header = 32px`, `pane_toolbar = 32px`, `titlebar = 36px`, `modal_header = 44px`, `modal_footer = 48px`, `row_height = 28px`, `compact_row_height = 24px`, `control_xs = 24px`, `control_sm = 28px`, `control_md = 32px`.
- **`IconSize`**: `Xs = 12px`, `Sm = 16px`, `Md = 20px`, `Lg = 24px`.
- **`RadiusTokens` (`theme.radius.*`)**: `none = 0`, `xs = 2`, `sm = 4`, `md = 8`, `lg = 12`, `pill = 999`.
- **`SpacingTokens` (`theme.spacing.*`)**: `zero = 0`, `xxs = 2`, `xs = 4`, `sm = 8`, `md = 12`, `lg = 16`, `xl = 20`, `xxl = 24`, `xxxl = 32`.
- **Toggles (`theme.control_geom.*`, `ControlGeometryTokens`)**: `Checkbox` / `Radio` = `16×16px` (`Xs` `12×12px`); `Switch` = `32×16px` (`Xs` `28×16px`) with `12×12px` thumb (`2px` inset).

---

## 3. Control & Feedback Decision Trees

### 3.1 Choosing a Selection Control

1. **View / filter mode switch inside a toolbar or pane** (e.g., `All / Bids / Asks`, `1m / 5m / 1h`) -> `SegmentedControl` (NEVER inside `SettingRow`).
2. **Immediate binary ON/OFF toggle in settings** -> `Switch` (`SwitchHandle`).
3. **Multi-select boolean list or form checkbox** -> `Checkbox` (`CheckboxHandle`).
4. **2–4 mutually exclusive options needing instant visibility** -> `RadioGroup` or `RadioCard` (`RadioGroupHandle`).
5. **Single choice from `< 12` options** -> `Select` (`SelectHandle`).
6. **Single choice from `>= 12` options or requiring search filtering** -> `Combobox` (`ComboboxHandle`).
7. **Action list anchored to button or right-click** -> `DropdownMenu` / `ContextMenu` (`MenuHandle`).

### 3.2 Choosing an Input Control

- Standard text -> `TextInput` (`TextInputHandle`)
- Filter/query box -> `SearchInput` (`SearchInputHandle`: built-in leading `IconName::Search` + trailing `IconName::Close` clear)
- Passwords / API secrets / private keys -> `SecretInput` (`SecretInputHandle`: native `TextEditor` `masked: true`, `•` rendering, copy/cut blocked, `Eye`/`EyeOff` toggle)
- Numeric price/size/limit -> `NumberInput` (`NumberInputHandle`: `Mono` + `.tabular()`, stepper, min/max/step)

### 3.3 Choosing a Feedback Mechanism

- **Transient async confirmation/failure** -> `ToastHost` (bottom-right above `StatusBar`, max 3, non-focus-stealing).
- **Persistent warning/status in a pane or modal** -> `AlertBanner`.
- **Field validation error / helper** -> `FormField`.
- **Destructive / irreversible confirmation** -> `ConfirmDialog` / `ModalShell` (`ModalPreset::Confirm 400px`). Never pop a blocking modal for routine save or network errors.

### 3.4 Choosing a Modal Preset (`ModalShell`)

- `ModalPreset::Confirm` (`400px`): confirmations & recovery prompts.
- `ModalPreset::Form` (`520–640px`): single-form edits, wallet actions, updater.
- `ModalPreset::SplitPicker` (`760–960px`): Settings, Instrument/Prediction pickers, Candlestick indicator/layout picker.
- All `ModalShell` instances include `44px` header (`ModalTitle` + top-right `X`), `16px` body padding, optional `48px` footer, stacked `FocusTrap`, `Esc` pop + focus restore.

---

## 4. Mandatory Overlay, Focus, Scrollbar & Icon Checklists

- **Overlays & Layering**:
  - Route every floating overlay through the closed 7-type suite (`OverlayPortal`: `open_floating_overlay`, `open_modal_overlay`, `dismiss_overlay`, `close_overlay_immediately`, `mount_in_portal`).
  - Use `LocalLayer::{Base, Raised, Overlay, Hud}` via `set_local_layer` ONLY for intra-canvas / intra-pane stacking (e.g., `FloatingCanvasToolbar` over a chart).
  - Outside clicks on non-modal popovers close and swallow the event (`blocked = true`).
  - `Esc` pops strictly one top layer and restores focus; never swallow `Escape` in global shell handlers when an overlay is open.
  - `ArrowUp`/`ArrowDown` highlight only; `Enter` commits.
- **Focus & Scrollbars**:
  - Use `*Handle` APIs (`ButtonHandle`, `IconButtonHandle`, `SegmentedControlHandle`, `TextInputHandle`, `SearchInputHandle`, `SecretInputHandle`, `NumberInputHandle`, `CheckboxHandle`, `SwitchHandle`, `RadioGroupHandle`, `SelectHandle`, `ComboboxHandle`, `MenuHandle`, `PopoverHandle`, `HoverCardHandle`, `PersistentHoverCardHandle`, `ModalHandle`, `TabBarHandle`, `BadgeHandle`, `AlertBannerHandle`, `ProgressBarHandle`, `RatioBarHandle`, `FormFieldHandle`, `ToastHost`) for runtime updates instead of rebuilding parent DOM trees.
  - Non-input controls draw `focus_ring` ONLY on `:focus-visible` (zero ring on mouse click); focused inputs draw `1px` `accent` (or `danger`) border + soft outer glow.
  - Scrollable lists/containers use `ScrollArea` or `VirtualList` (`4px` overlay scrollbar, zero layout width consumption).
- **Pane Alignment**:
  - `PaneHeader` (`32px`), `PaneToolbar` (`32px`), and `PaneFooter` (`28px`) use `ControlSize::Xs` (`24px`) controls so adjacent panes align seamlessly across splitters.
  - Pure canvas widgets (`candlestick`, `global_shipping_chokepoint`) use `FloatingCanvasToolbar` + `LocalLayer`.
- **Icons & Comments**:
  - Use `ui::kit::icon::IconName` (`crates/ui/assets/phosphor-icons/assets/regular`, `chart/`, `branding/`). Only `crates/kytrix/src/brand.rs` may include `kytrix_*.svg`.
  - Zero comments (`//`, `/* */`, `///`, `//!`) in ANY `.rs` file.

---

## 5. Banned Patterns (`cargo xtask ui-audit`) & Verification Commands

Upper production crates (`widget`, `widget_registry`, `widgets/*`, `kytrix`) fail `cargo xtask ui-audit` on ANY occurrence of:
- `Color::hex(`, `Color::rgb8(`, `Color::rgba8(`, `Color::srgb(`, `Color::from_linear(`
- `.font_size =`, `.with_size(`, `.font_family =`, `TextStyle::default()`
- `.with_radius(px(`, `CornerRadii::all(px(`, `CornerRadii::new(px(`
- `GlassOverlay`, `open_popup`, `open_owned_popup`, `set_popup_root`, `set_focus_trap`, `set_z_index`, `.z_index(`, `mono_ts`, `Density`, `UiDensity`, any `hover_card.rs` in `crates/widgets/*`, `mount_dropdown_trigger`, `mount_dropdown_list`, `mount_secret_field`, `mount_save_error_dialog`
- Any comment in any `.rs` file, any `#[cfg(test` inside `crates/ui/src/**`, any `[features]` in `crates/ui/Cargo.toml`, or unauthorized `.svg` includes.

### Required Verification Commands

```bash
cargo +nightly fmt --all -- --check
cargo +nightly clippy --workspace --all-targets -- -D warnings
cargo xtask ui-audit
cargo xtask coverage --crate ui
cargo test --workspace
cargo xtask perf-gate
cargo run -p ui --example showroom -- --export-dir target/showroom # exports showroom_{1.0x,1.25x,1.5x,1.75x,2.0x}.png
```
