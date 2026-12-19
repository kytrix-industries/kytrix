# Platform-Native Font Stacks & Three-Tier Typography

## 1. Platform-Native Font Stacks (`crates/ui/src/text/shaper.rs`)

Generic `"sans-serif"` and `"monospace"` CSS placeholders are banned as primary font families. `TextShaper` resolves explicit per-OS font stacks ordered by Latin UI legibility, monospace clarity, CJK SC pairing, and emoji/symbol fallback:

| OS Target | `FontFamilyRole::Sans` Stack | `FontFamilyRole::Mono` Stack |
| --- | --- | --- |
| **Windows** (`target_os = "windows"`) | `["Segoe UI", "Microsoft YaHei UI", "Segoe UI Emoji", "Segoe UI Symbol", GenericFamily::SansSerif]` | `["Cascadia Mono", "Consolas", "Microsoft YaHei UI", "Segoe UI Emoji", GenericFamily::Monospace]` |
| **macOS** (`target_os = "macos"`) | `[".AppleSystemUIFont", "SF Pro Text", "PingFang SC", "Apple Color Emoji", "Apple Symbols", GenericFamily::SansSerif]` | `["SF Mono", "Menlo", "PingFang SC", "Apple Color Emoji", GenericFamily::Monospace]` |
| **Linux** (`not(any(windows, macos))`) | `["Inter", "Noto Sans", "Ubuntu", "Noto Sans CJK SC", "Noto Color Emoji", GenericFamily::SansSerif]` | `["JetBrains Mono", "Noto Sans Mono", "Noto Sans CJK SC", "Noto Color Emoji", GenericFamily::Monospace]` |

---

## 2. `FontFamilyRole` & `.tabular()` Separation

Previously, `mono_ts` coupled `tabular_nums = true` directly to `font_family = "monospace"`, leaking monospace fonts into UI buttons, segmented tabs, and badges. That coupling is permanently deleted:

- **`FontFamilyRole`**:
  ```rust
  #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
  pub enum FontFamilyRole {
      #[default]
      Sans,
      Mono,
  }
  ```
- **`TextStyle` modifier**:
  - `pub family_role: FontFamilyRole` controls the font stack (`Sans` vs `Mono`).
  - `.tabular(mut self) -> Self` (and `.with_tabular_nums(bool)`) enables OpenType `tnum` proportional-to-tabular digit alignment **without changing `family_role`**.
- **Cache-Key Propagation**:
  - `InheritedStyle` propagates `family_role: FontFamilyRole`.
  - `TextShaper` (`FastKey`, `CacheKey`, `build_fields`) hashes `family_role` alongside `font_size`, `font_weight`, `font_slant`, `line_height`, `letter_spacing`, and `tabular_nums` so `Sans` and `Mono` shapes never collide in the glyph or layout cache.

---

## 3. Complete 12-Token `TextRole` Scale

Every text node in `crates/ui`, `crates/widget`, `crates/widgets/*`, and `crates/kytrix` must resolve its `TextStyle` through `Theme::text_style(role: TextRole, color: Color)` (or `ctx.mount_text(...)` / `TextStyle::from_inherited`; `UiContext::text` is `pub(crate)` inside `crates/ui` and unavailable to upper crates). Direct construction of `TextStyle::default()`, `.with_size(...)`, `.font_size = ...`, or `.font_family = ...` in upper crates is forbidden by `cargo xtask audit`.

| `TextRole` | Size | Weight | `FontFamilyRole` | `tabular_nums` | Line Height | Canonical Usage |
| --- | --- | --- | --- | --- | --- | --- |
| `TextRole::DisplayStage` | `32.0px` | `600` (SemiBold) | `Sans` | `true` | `1.15` | Large workspace stage overlay readouts (e.g., sash resize `{N}%`) |
| `TextRole::DisplayKpi` | `20.0px` | `600` (SemiBold) | `Mono` | `true` | `1.20` | Hero price readout, account equity KPI, primary metric figure |
| `TextRole::ModalTitle` | `15.0px` | `600` (SemiBold) | `Sans` | `false` | `1.30` | `ModalShell` and `ConfirmDialog` header titles |
| `TextRole::SectionTitle` | `13.0px` | `600` (SemiBold) | `Sans` | `false` | `1.30` | `SectionCard` headers, settings group titles, popover titles |
| `TextRole::PanelTitle` | `12.0px` | `600` (SemiBold) | `Sans` | `false` | `1.25` | `PaneHeader` titles, tab strip labels, widget section headers |
| `TextRole::Body` | `12.0px` | `400` (Regular) | `Sans` | `false` | `1.40` | Standard readable prose, descriptions, alert messages, form helper text |
| `TextRole::ControlLabel` | `12.0px` | `500` (Medium) | `Sans` | `false` | `1.25` | `Md`/`Sm` `Button`, `Select`, `Combobox`, `SegmentedControl`, `RadioGroup`, `Checkbox`, `Switch`, `TextInput` |
| `TextRole::CompactLabel` | `11.0px` | `500` (Medium) | `Sans` | `false` | `1.25` | `Xs` toolbar controls, compact `Badge`, `StatusBar` items, `Kbd` |
| `TextRole::Numeric` | `12.0px` | `400` (Regular) | `Mono` | `true` | `1.25` | Orderbook prices/sizes, market trades, `NumberInput`, wallet balances |
| `TextRole::NumericCompact` | `11.0px` | `400` (Regular) | `Mono` | `true` | `1.20` | Dense table cells, candlesticks OHLCV ticks, timestamps, countdowns, latency ms |
| `TextRole::Meta` | `11.0px` | `400` (Regular) | `Sans` | `false` | `1.30` | Secondary captions, timestamps prose labels, `Tooltip` copy, muted hints |
| `TextRole::Code` | `12.0px` | `400` (Regular) | `Mono` | `true` | `1.35` | Wallet/contract addresses, API fingerprints, hashes, inline code snippets |

---

## 4. Strict `UI Sans` vs `Mono` Usage Rules

1. **All UI Controls Use `UI Sans`**: `Button`, `IconButton`, `SegmentedControl`, `Select`, `Combobox`, `DropdownMenu`, `ContextMenu`, `TabBar`, `PaneTabStrip`, `Badge` (non-numeric labels), `Checkbox`, `RadioGroup`, `Switch`, `AlertBanner`, `Toast`, `Tooltip`, and `ModalShell` MUST use `Sans` (`ControlLabel`, `CompactLabel`, `Body`, `Meta`, `PanelTitle`, `SectionTitle`, `ModalTitle`).
2. **When `Sans` Needs Digit Alignment**: `TextRole::DisplayStage` provides built-in `32.0px` `Sans` + `tabular_nums = true` for stage-level percentage overlays; for smaller `Sans` labels displaying a counter or percentage inside a button, badge, or status pill where column jitter must be avoided without switching to monospace glyphs, call `.tabular()` on the `Sans` `TextStyle`.
3. **Strict `Mono` Reservation**: `FontFamilyRole::Mono` (`DisplayKpi`, `Numeric`, `NumericCompact`, `Code`) is reserved **exclusively** for:
   - Orderbook bids/asks/depths
   - Candlestick OHLCV & chart axis readouts
   - Live quotes, PnL, funding rates, balances, `NumberInput`
   - Timestamps, countdowns, latency readouts
   - Wallet/contract addresses, keys, hashes, and code blocks

---

## 5. Native `TextEditor` Masking (`SecretInput`)

Secret fields (API keys, passphrases, private keys, tokens) MUST use `ui::controls::input::SecretInput` backed by `TextEditor` with `masked: true` (`set_masked(&mut self, bool)` / `is_masked(&self) -> bool`):

- **Visual & Accessibility Output**: When `masked == true`, `display_text()` and `a11y_value` emit one bullet `•` (`U+2022`) per Unicode scalar of the raw UTF-8 buffer (never masking by replacing the raw buffer with `"***"` in widget state).
- **Clipboard Protection**: `Ctrl+C` (Copy) and `Ctrl+X` (Cut) are suppressed cleanly (no-op) while `masked == true`.
- **Exact Byte-Offset Mapping**: Cursor movement, selection ranges, IME composition preedit/clauses, and pointer hit-testing map seamlessly between the raw UTF-8 byte offsets and the `•`-rendered display string.
- **Reveal Toggle**: `SecretInput` provides an integrated trailing eye icon button (`IconName::Eye` / `IconName::EyeOff`) to toggle visibility when explicitly permitted.
