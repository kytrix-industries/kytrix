---
name: kytrix-ui-system
description: >-
  Use this skill whenever designing, implementing, refactoring, or reviewing any UI surface,
  typography, layout, overlay, control, pane, modal, or shell element across crates/ui,
  crates/widget, crates/widgets/*, and crates/kytrix. Enforces Kytrix's dark-only UI Design
  System Constitution (docs/ui/00..05), token discipline, closed 7-type overlay suite, control
  and feedback selection rules, zero-comment hygiene, and cargo xtask audit / verify gates.
---

# Kytrix UI Design System Skill

Follow `docs/ui/00-constitution.md` through `docs/ui/05-shell-and-panes.md` and `docs/testing/00-constitution.md` whenever building, testing, or modifying UI in Kytrix. Never introduce bare `Color::*`, bare font sizes/families, bare `px(...)` radii, `Density`/`UiDensity`, custom overlays, test-only Cargo features, production `pub fn verify_*` helpers, or comments in `.rs` / `.metal` files. When writing widget or shell tests, use `widget::headless::WidgetHarness`, `kytrix_model::memory::InMemoryKytrixHub`, and `market_model::memory::InMemoryMarketHub`.

---

## 1. Surface & Color Token Quick Reference

### 1.1 Surfaces

- **Upper crates (`widget`, `widgets/*`, `kytrix`)** construct surfaces ONLY via the 6 public borderless Glass-Native `SurfaceRole` tiers or standard `ui::controls` (`TitleBar` `40px` and `StatusBar` `24px` sit transparently on `Canvas` via `VisualStyle::default()`):
  - `SurfaceRole::Canvas` — `#16161A` + `Theme::circadian_backdrop(...)`
  - `SurfaceRole::GlassPanel` — `rgba(34,34,42,0.78)`, `20px` blur, borderless (`0px` outer border), `radius.base` (`4px`) (active drag/drop highlights keep `accent_border`)
  - `SurfaceRole::SectionCard` — `WHITE @ 0.007` linear, borderless (`0px`), `radius.base` (`4px`), default `12px` (`sp.md`) padding / `8px` (`sp.sm`) gap
  - `SurfaceRole::InputWell` — `WHITE @ 0.012` linear (`input_hover` `WHITE @ 0.022`), borderless (`0px`) at rest/hover, `radius.base` (`4px`) (inputs show `1px` `accent`/`danger` stroke + glow strictly on `:focus-within`/`invalid`)
  - `SurfaceRole::Control` — `WHITE @ 0.015` linear rest (`control_hover` `WHITE @ 0.028` / `control_press` `WHITE @ 0.008` / `control_elevated` `WHITE @ 0.042`), borderless (`0px`), `radius.base` (`4px`)
  - `SurfaceRole::FlatRow` — transparent rest, borderless (`0px`), `radius.base` (`4px`); hover `hover_veil` (`WHITE @ 0.018`), pressed `active_veil` (`WHITE @ 0.008`)
- **Crate-internal floating glass (`OverlaySurfaceRole::{GlassFloating, GlassModal}`)** is `pub(crate)` in `crates/ui` (borderless `0px` outer border, `radius.base` `4px`, `glass_floating = rgba(32,32,40,0.84)` + `shadow_floating` / `shadow_tooltip`, `glass_modal = rgba(30,30,38,0.88)` + `shadow_modal`) and accessed externally ONLY via the 7-type overlay suite (`Select`/`MultiSelect`, `Combobox`/`MultiCombobox`, `DropdownMenu`/`ContextMenu`, `Popover`, `HoverCard`, `Tooltip`, `ModalShell`/`ConfirmDialog`). All containers, buttons, selects, inputs, toggles, badges, alert banners, and `Kbd` are borderless at rest with zero press scaling (`SelectTone`, `ButtonTone::Secondary`, `press_scale`, `border_default`, `border_subtle`, `border_glass_rim_strong`, `control_subtle`, and semantic `*_border` tokens are deleted; functional strokes are strictly limited to `divider`, `grid_line`, input `:focus-within`/`invalid`, keyboard `:focus-visible`, drag/drop `accent_border`, `TabBar` underline, and `media_badge_border`).

### 1.2 Semantic Colors (Never Mix System vs Market)

| Intent | Tokens (`theme.palette.*`) | Rule |
| --- | --- | --- |
| **Text** | `text_primary (#EDEBE6)`, `text_secondary (#A9A7A3)`, `text_muted (#858380)`, `text_dim (#575554)` | High-contrast warm neutrals |
| **Primary Accent** | `accent (#DDD6C7)`, `accent_hover (#EAE4D8)`, `accent_press (#C4BCB0)`, `accent_soft`, `accent_soft_hover`, `accent_soft_press`, `accent_border` (drag/blockquote only), `on_accent (#151311)`, `focus_ring` | Warm titanium; primary CTA, borderless active/open wash, focus stroke |
| **System Status (Constant)** | `success (#3CCB8C)`, `warning (#E5A84B)`, `danger (#EF6E78)`, `info (#7DA5D8)` + `*_soft` | NEVER affected by `MarketColorScheme`; borderless colored glass; use `BadgeTone::Success` for connected/healthy status |
| **Market Direction** | `market_up`, `market_up_soft`, `market_down`, `market_down_soft` | Driven by `MarketColorScheme` (`International` / `Asia`); ONLY for price/PnL/orderbook/candlestick direction |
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
- **`ChromeHeights` (`theme.chrome.*`)**: `status_bar = 24px`, `pane_footer = 28px`, `pane_header = 32px`, `pane_toolbar = 32px`, `titlebar = 40px`, `modal_header = 44px`, `modal_footer = 48px`, `row_height = 28px`, `compact_row_height = 24px`, `control_xs = 24px`, `control_sm = 28px`, `control_md = 32px`.
- **`IconSize`**: `Xs = 12px`, `Sm = 16px`, `Md = 20px`, `Lg = 24px`.
- **`RadiusTokens` (`theme.radius.*`)**: `none = 0`, `base = 4`, `pill = 999` (`xs`/`sm`/`md`/`lg` deleted; all rectangular containers, controls, and unified capsules — including Candlestick Y/X-axis pills, `jump_pill`, and sentiment status badges — use `radius.base`; `radius.pill` strictly for circles, dots, tracks, avatars, `Switch`, `Radio`, `3px -> 6px` floating `OverlayScrollbar` thumb, `Toast` `3px` accent bar).
- **`SpacingTokens` (`theme.spacing.*`)**: `zero = 0`, `xxs = 2`, `xs = 4`, `sm = 8`, `md = 12`, `lg = 16`, `xl = 20`, `xxl = 24`, `xxxl = 32`. Compact container defaults: `DropdownMenu`/`ContextMenu` `sp.xs` (`4px`), `Popover`/`HoverCard` `sp.sm` (`8px`), `SectionCard` `sp.md` (`12px`) padding / `sp.sm` (`8px`) gap, `ModalShell` `sp.md` (`12px`) body & header/footer horizontal padding.
- **Toggles (`theme.control_geom.*`, `ControlGeometryTokens`)**: `Checkbox` / `Radio` = `16×16px` (`Xs` `12×12px`); `Switch` = `32×16px` (`Xs` `28×16px`) with `12×12px` thumb (`2px` inset).

---

## 3. Control & Feedback Decision Trees

### 3.1 Choosing a Selection Control

1. **View / filter mode switch inside a toolbar or pane** (e.g., `All / Bids / Asks`, `1m / 5m / 1h`) -> `SegmentedControl` (strict `24/28/32px` borderless `InputWell` track, `20/24/28px` inner options, `~160ms EaseOut` borderless `palette.control_hover` sliding capsule; NEVER inside `SettingRow`). Order book, market trade, and force-order mode switches use `SegmentedControl (ControlSize::Xs)` hosting `MarketModeGlyph` / `MarketModeGlyphHandle` (`ui::finance::mode_glyph`, `16×16px` integer-grid `ChartLayer::Bars`).
2. **Pane / dialog navigation tabs** -> Single Underline `TabBar` (`ControlSize::Xs`/`Sm`, optional `flush_bottom(true)` in `32px` `PaneHeader` shared with `PaneTabStrip`; `TabStyle` deleted).
3. **Immediate binary ON/OFF toggle in settings** -> `Switch` (`SwitchHandle`).
4. **Multi-select boolean list or form checkbox** -> `Checkbox` (`CheckboxHandle`, `radius.base` across all sizes).
5. **2–4 mutually exclusive options needing instant visibility** -> `RadioGroup` or `RadioCard` (`RadioGroupHandle`).
6. **Single or multi choice from `< 12` options** -> `Select` (`SelectHandle`) or `MultiSelect` (`MultiSelectHandle`; sorted first label + compact `16px` `BadgeTone::Neutral` `+N` badge, optional `clearable(bool)`, toggles in-place without closing; `3px -> 6px` floating `OverlayScrollbar` when overflowing, hidden when fitting, zero right-side scrollbar gutter).
7. **Single or multi choice from `>= 12` options or requiring search filtering** -> `Combobox` (`ComboboxHandle`) or `MultiCombobox` (`MultiComboboxHandle`; keeps `SearchInput` focus, toggles in-place preserving query and option order, optional `clearable(bool)`; `3px -> 6px` floating `OverlayScrollbar` when overflowing, hidden when fitting, zero right-side scrollbar gutter).
8. **Action list anchored to button or right-click** -> `DropdownMenu` / `ContextMenu` (`MenuHandle`; `sp.xs 4px` padding, silent container focus on pointer/context-menu open).

### 3.2 Choosing an Input Control

- Standard text -> `TextInput` (`TextInputHandle`)
- Filter/query box -> `SearchInput` (`SearchInputHandle`: built-in leading `IconName::Search` + trailing `IconName::Close` clear)
- Passwords / API secrets / private keys -> `SecretInput` (`SecretInputHandle`: native `TextEditor` `masked: true`, `•` rendering, copy/cut blocked, `Eye`/`EyeOff` toggle)
- Numeric price/size/limit -> `NumberInput` (`NumberInputHandle`: `Mono` + `.tabular()`, stepper, min/max/step)

### 3.3 Choosing a Feedback Mechanism

- **Transient async confirmation/failure** -> `ToastHost` (top-center below `TitleBar`, `top = 48px`, `320px` `column_reverse()`, max 3, `OverlayDirection::FromTop`, non-focus-stealing).
- **Persistent warning/status in a pane or modal** -> `AlertBanner`.
- **Field validation error / helper** -> `FormField`.
- **Destructive / irreversible confirmation** -> `ConfirmDialog` / `ModalShell` (`ModalPreset::Confirm 400px`). Never pop a blocking modal for routine save or network errors.

### 3.4 Choosing a Modal Preset (`ModalShell`)

- `ModalPreset::Confirm` (`400px`): confirmations & recovery prompts.
- `ModalPreset::Form` (`520–640px`): single-form edits, wallet actions, updater.
- `ModalPreset::SplitPicker` (`760–960px`): Settings, Instrument/Prediction pickers, Candlestick indicator/layout picker.
- All `ModalShell` instances include `44px` header (`ModalTitle` + top-right `X`), `12px` (`sp.md`) body & header/footer horizontal padding, optional `48px` footer, stacked `FocusTrap`, `Esc` pop + focus restore.

---

## 4. Mandatory Overlay, Focus, Scrollbar & Icon Checklists

- **Overlays & Layering**:
  - Route every floating overlay through the closed 7-type suite (`OverlayPortal`: `open_floating_overlay`, `open_modal_overlay`, `dismiss_overlay`, `close_overlay_immediately`, `mount_in_portal`).
  - Use `LocalLayer::{Base, Raised, Overlay, Hud}` via `set_local_layer` ONLY for intra-canvas / intra-pane stacking (e.g., `FloatingCanvasToolbar` over a chart).
  - Outside clicks on non-modal popovers close and swallow the event (`blocked = true`).
  - `Esc` pops strictly one top layer and restores focus; never swallow `Escape` in global shell handlers when an overlay is open.
  - `ArrowUp`/`ArrowDown` highlight only; `Enter` commits. Pointer/right-click `DropdownMenu` / `ContextMenu` opens with silent container focus (`focus_visible = false`, `Enter` inert until arrow navigation); keyboard open focuses item `0`.
- **Focus & Scrollbars**:
  - Use `*Handle` APIs (`ButtonHandle`, `IconButtonHandle`, `SegmentedControlHandle`, `TextInputHandle`, `SearchInputHandle`, `SecretInputHandle`, `NumberInputHandle`, `CheckboxHandle`, `SwitchHandle`, `RadioGroupHandle`, `SelectHandle`, `MultiSelectHandle`, `ComboboxHandle`, `MultiComboboxHandle`, `MenuHandle`, `PopoverHandle`, `HoverCardHandle`, `PersistentHoverCardHandle`, `ModalHandle`, `TabBarHandle`, `BadgeHandle`, `AlertBannerHandle`, `ProgressBarHandle`, `RatioBarHandle`, `FormFieldHandle`, `ToastHost`, `OverlayScrollbarHandle`, `ScrollAreaHandle`, `VirtualListHandle`, `DataGridHandle`) for runtime updates instead of rebuilding parent DOM trees.
  - Non-input controls draw `focus_ring` ONLY on `:focus-visible` (zero ring on mouse click); focused inputs draw `1px` `accent` (or `danger`) border + soft outer glow driven strictly by real `match_focus_within` state (no static `.focused(true)` styling; outside clicks & `WindowFocusChanged { focused: false }` immediately emit `FocusOut`; internal accessory buttons use `FocusPolicy::None`).
  - Scrollable lists/containers use `ScrollArea` (`ScrollAreaHandle`), `VirtualList` (`VirtualListHandle`), `DataGrid` (`DataGridHandle`), or `OverlayScrollbar` (`OverlayScrollbarHandle`) via the zero-layout GPU `rect_override` motion engine (`3px` slim pill at rest, `2px` `right`/`bottom` edge inset, `min 20px`, `text_muted @ 0.45`, no track, hidden when content fits; `12px` edge hover strip expanding smoothly `~140ms EaseOut` to `6px` wide and `+6px` each end, `min 32px`, `text_secondary @ 0.90`, `1.0` while dragging; `10px × exp_len` `hit_target` with `Cursor::Pointer` + `PointerDown Primary` capture and 100% click-through empty track; wheel pulse `0.45 -> 0.78 -> 0.45` over `0.50s` delay + `0.25s EaseIn` keeping `3px` width unchanged and never triggered by live stream appends at `offset == 0`; zero right-side scrollbar gutters on `Select`/`MultiSelect`/`Combobox`/`MultiCombobox`/`DepthRow`/selectors/dialogs; never use deleted `always_visible`, `always_show_scrollbar`, `scrollbar_width`, or `mount_virtual_with`).
- **Shell & Pane Alignment**:
  - `TitleBar` (`40px`, `TITLEBAR_INSET_X_PX = 4px`, single left `ControlSize::Md` `32px` `workspace_trigger`, single continuous `center_drag_spacer`, optional `Xs` `24px` `update_badge`) and `StatusBar` (`24px`) are transparent (`VisualStyle::default()`). Market connections live in the `StatusBar` Connection Center `Popover` (`356px`, `Market Venues` + `System Services`), unified `SplitPicker` (`TradingSelector` & `PredictionSelector`) in-place connect cards, and stacked `LongbridgeCredentialsModal` (`ModalPreset::Form`, `520px`). `IconName::Settings` maps to `"gear"`, and non-macOS `TitleBar` renders 4 equidistant `38×40px` `TintOnly` right-cluster buttons (`Settings / Minimize / Maximize / Close`, `gap: 0px`, `IconSize::Xs 12px`, `palette.accent` when settings modal open; macOS keeps `Xs` `24×24px` `TintOnly` `gear`).
  - `PaneHeader` (`32px`), `PaneToolbar` (`32px`), `PaneFooter` (`28px`), and `FloatingCanvasToolbar` unify all widget `Button`, `IconButton`, `Select`, `Combobox`, `Input`, and `SegmentedControl` controls to `ControlSize::Xs` (`24px`) + Glass-Native `Default` (`ButtonTone::Default` + unified borderless frosted `Select`/`Combobox`; `TintOnly` strictly for `PaneChrome`; `ButtonTone::Ghost` reserved for quiet inline/contextual actions) so adjacent panes align seamlessly across splitters. `PaneTabStrip` fills `31px` flush-bottom inside `PaneHeader` via shared `ui::controls::tabs` Underline Tab primitives, using browser-style staged narrow-width overflow priority (single-tab text truncation before button clipping; multi-tab cooperative compression down to `64px` floor then horizontal scroll) and `+` (`add_btn`) pinned inside `strip_root` right beside `scroll_box`.
- **Icons & Comments**:
  - Use `ui::kit::icon::IconName` (`crates/ui/assets/phosphor-icons/assets/regular`, `chart/`, `branding/`). Only `crates/kytrix/src/brand.rs` may include `kytrix_*.svg`.
  - Zero comments (`//`, `/* */`, `///`, `//!`) in ANY `.rs` file.

---

## 5. Banned Patterns (`cargo xtask audit`) & Verification Commands

Upper production crates (`widget`, `widget_registry`, `widgets/*`, `kytrix`) fail `cargo xtask audit` on ANY occurrence of:
- `Color::hex(`, `Color::rgb8(`, `Color::rgba8(`, `Color::srgb(`, `Color::from_linear(`
- `.font_size =`, `.with_size(`, `.font_family =`, `TextStyle::default()`
- `.with_radius(px(`, `CornerRadii::all(px(`, `CornerRadii::new(px(`
- `GlassOverlay`, `open_popup`, `open_owned_popup`, `set_popup_root`, `set_focus_trap`, `set_z_index`, `.z_index(`, `mono_ts`, `Density`, `UiDensity`, `SelectTone`, `press_scale`, `border_default`, `border_subtle`, `border_glass_rim_strong`, `control_subtle`, any `hover_card.rs` in `crates/widgets/*`, `mount_dropdown_trigger`, `mount_dropdown_list`, `mount_secret_field`, `mount_save_error_dialog`
- `always_visible`, `always_show_scrollbar`, `scrollbar_width`, and raw `.enable_scroll(..., ScrollAxes::Vertical | ScrollAxes::Both)` (`upper-raw-vertical-scroll`; `ScrollAxes::Horizontal` remains allowed)
- Any comment in any `.rs` or `.metal` file, any test-only Cargo feature (`workspace-no-test-features`), any production `pub fn verify_*` (`no-prod-verify-fns`), any inline `#[cfg(test)] mod ... { ... }` or test outside `*_tests.rs` / `tests.rs` (`src-test-module-hygiene`), any `*_ffi.rs` outside allowlist or `> 150` non-empty lines (`ffi-shell-bounds`), `> 1` regular integration test entry per crate (`single-integration-entry`), any `[features]` in `crates/ui/Cargo.toml`, or unauthorized `.svg` includes.

### Required Verification Commands

```bash
cargo +nightly fmt --all -- --check
cargo xtask audit
cargo +nightly clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo xtask coverage --crate ui
cargo xtask perf-gate
cargo xtask verify --fast
cargo run -p ui --example showroom -- --export-dir target/showroom # exports showroom_{1.0x,1.25x,1.5x,1.75x,2.0x}.png
```
