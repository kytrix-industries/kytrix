# 4px Multi-DPI Quantum Grid, Geometry & Pixel Rounding

## 1. Elimination of Global `Density`

Global `Density` (`Compact`, `Balanced`, `Comfortable`), `DensityMetrics`, `UiDensity`, `ThemeConfig::density`, `Theme::density`, and `AppConfig::density` are **permanently removed**. Kytrix enforces a single, deterministic **4px multi-DPI quantum grid** where structural chrome, control heights, spacing, radii, and icon sizes snap cleanly across `1.0x`, `1.25x`, `1.5x`, `1.75x`, and `2.0x` display scale factors.

`ThemeConfig` contains only:
```rust
pub struct ThemeConfig {
    pub market_scheme: MarketColorScheme,
    pub reduce_motion: bool,
}
```

---

## 2. `ControlSize` & `ChromeHeights`

### 2.1 `ControlSize`

| Variant | `height()` | `pad_x()` | `text_role()` | `icon_size()` | Canonical Context |
| --- | --- | --- | --- | --- | --- |
| `ControlSize::Xs` | `24px` | `8px` (`spacing.sm`) | `TextRole::CompactLabel` (`11px`) | `IconSize::Xs` (`12px`) | `TitleBar`, `PaneHeader`, `PaneToolbar`, `PaneFooter`, `FloatingCanvasToolbar`, dense inline badges/actions |
| `ControlSize::Sm` *(default)* | `28px` | `12px` (`spacing.md`) | `TextRole::ControlLabel` (`12px`) | `IconSize::Sm` (`16px`) | Standard pane body controls, inputs, `Select`, `Combobox`, `SettingRow`, compact dialogs |
| `ControlSize::Md` | `32px` | `12px` (`spacing.md`) | `TextRole::ControlLabel` (`12px`) | `IconSize::Sm` (`16px`) | Modal primary CTAs, prominent search bars, form headers |

### 2.2 Structural Heights (`ChromeHeights` on `Theme`)

| Token (`theme.chrome.*`) | Height | Role |
| --- | --- | --- |
| `status_bar` | `24px` | Bottom `StatusBar` (`SurfaceRole::ShellBar`) |
| `pane_footer` | `28px` | Bottom pane summary/status bar (`Xs` controls) |
| `pane_header` | `32px` | Workspace pane title & tab header (`Xs` controls) |
| `pane_toolbar` | `32px` | Secondary pane filter/instrument toolbar (`Xs` controls) |
| `titlebar` | `36px` | Top desktop `TitleBar` (`SurfaceRole::ShellBar`, `Xs` controls) |
| `modal_header` | `44px` | `ModalShell` header (`ModalTitle` + top-right `X` close button) |
| `modal_footer` | `48px` | Optional `ModalShell` / `ConfirmDialog` action bar |
| `row_height` | `28px` | Standard list, menu, select, and setting row height |
| `compact_row_height` | `24px` | Dense data table / orderbook / trade feed row height |
| `control_xs` | `24px` | Standard `ControlSize::Xs` height |
| `control_sm` | `28px` | Standard `ControlSize::Sm` height |
| `control_md` | `32px` | Standard `ControlSize::Md` height |

---

## 3. `IconSize`, `RadiusTokens`, `SpacingTokens` & Toggle Geometry

### 3.1 `IconSize` (`ui::theme::IconSize`)

| Variant | `px()` | Typical Usage |
| --- | --- | --- |
| `IconSize::Xs` | `12px` | `Xs` buttons/toolbars, inline status chevrons, close `X` inside compact pills, `Checkbox` check glyph |
| `IconSize::Sm` | `16px` | `Sm`/`Md` buttons, `Select`/`Combobox` icons, `DropdownMenu` icons, `Toast`/`AlertBanner` icons, `SettingRow` |
| `IconSize::Md` | `20px` | Modal/section feature icons, empty-state icons |
| `IconSize::Lg` | `24px` | Large empty-state illustrations, hero banners |

### 3.2 `RadiusTokens` (`theme.radius.*`)

| Token | Value | Usage |
| --- | --- | --- |
| `none` | `0px` | `Canvas`, `ShellBar` (`TitleBar`, `StatusBar`), full-bleed split dividers |
| `xs` | `2px` | Dense chart/sparkline bars, tight micro chips |
| `sm` | `4px` | `InputWell`, `Control`, `FlatRow`, `Checkbox`, `Tooltip`, `Kbd`, `Badge` |
| `md` | `8px` | `GlassPanel`, `SectionCard`, `GlassFloating` (`Popover`, `Select`, `Combobox`, `DropdownMenu`, `HoverCard`, `Toast`) |
| `lg` | `12px` | `GlassModal` (`ModalShell`, `ConfirmDialog`) |
| `pill` | `999px` | `Switch` track/thumb, `Radio` ring/dot, `StatusBeacon`, `4px` scrollbar thumb, pill badges |

### 3.3 `SpacingTokens` (`theme.spacing.*`)

| Token | Value | Token | Value | Token | Value |
| --- | --- | --- | --- | --- | --- |
| `zero` | `0px` | `sm` | `8px` | `xl` | `20px` |
| `xxs` | `2px` | `md` | `12px` | `xxl` | `24px` |
| `xs` | `4px` | `lg` | `16px` | `xxxl` | `32px` |

### 3.4 Switch, Checkbox & Radio Exact Geometry (`ControlGeometryTokens` on `theme.control_geom`)

`theme.control_geom` exposes `{ check_size: 16px, check_size_xs: 12px, switch_width: 32px, switch_width_xs: 28px, switch_height: 16px, switch_thumb: 12px, switch_inset: 2px }`:

| Control | `Sm` / `Md` Geometry | `Xs` Geometry | Inner Indicator |
| --- | --- | --- | --- |
| `Checkbox` | `16 × 16px`, `radius.sm` (`4px`), `1px` border | `12 × 12px`, `radius.xs` (`2px`), `1px` border | Centered `Check` or `Minus` (indeterminate) icon (`12px` / `10px`) |
| `Radio` | `16 × 16px` circle (`radius.pill`), `1px` border | `12 × 12px` circle (`radius.pill`), `1px` border | Centered inner dot (`6 × 6px` / `4 × 4px`, `radius.pill`) |
| `Switch` | `32 × 16px` track (`radius.pill`) | `28 × 16px` track (`radius.pill`) | `12 × 12px` circular thumb (`2px` top/bottom/side inset) |

---

## 4. Multi-DPI Parity & Physical Pixel Rounding

### 4.1 Multi-Child Flex Row Parity Alignment (`crates/ui/src/layout.rs`)

Centered icons and small indicators inside `FlexDirection::Row` with `AlignItems::CENTER` or `AlignSelf::Center` must share identical odd/even physical pixel parity with their container's physical cross-axis height across `1.0x`, `1.25x`, `1.5x`, `1.75x`, and `2.0x` DPI so centering never shifts by `0.5px` or blurs.

`layout.rs` enforces `snap_centered_icon_px` + even/odd parity snapping across **multi-child Flex rows** specifically and unambiguously for:
1. `NodeKind::Image` icon nodes, OR
2. Nodes carrying an explicit `parity_align: true` hint on `LayoutStyle`, OR
3. Fixed square/circle indicator nodes `<= 24px` (`StatusBeacon`, `Checkbox` box, `Radio` ring, `Switch` track/thumb, `Badge` dot) whose width and height are fixed and equal (`<= 24px`).

General multi-child layout boxes without those predicates are never distorted by parity snapping.

### 4.2 Physical Pixel Rounding & State Shadow Bounds (`crates/ui/src/scene.rs`, `style.rs`, `app.rs`)

- **Corner Radii (`dev_r`)**: Non-pill corner radii are rounded to integer physical pixels via `(r * dpr).round()`, while pill/circle radii (`>= min(w, h) * 0.5`) remain true half-span capsules/circles.
- **Hairline Strokes**: `1px` borders (`border_subtle`, `border_panel`, `border_default`, `border_glass_rim`, `border_glass_rim_strong`, dividers) snap via `snap_hairline_px` so strokes stay razor-sharp at fractional DPI (`1.25x`, `1.5x`, `1.75x`).
- **Focus Rings**: `ring_w = snap_hairline_px(ring.width.0, dpr)` and `ring_o = (ring.offset.0 * dpr).round() + ring_w`, preventing asymmetric top/bottom or left/right ring bleed.
- **State Shadows (`StateStyleTarget::shadow`)**:
  - `StateStyleTarget` includes `pub shadow: Option<ShadowStyle>` (with `.with_shadow(...)`).
  - `Window` exposes resolved active/animated `StateStyleTarget` (including `shadow`) to `scene.rs` (`emit_box_visual`).
  - `reconcile_interactive_states` marks `DirtyFlags::PAINT` whenever active state `shadow` changes.
  - `node_screen_phys_rect` expands damage bounds by the active state shadow extent so focused input `1px` accent borders + soft glow (`blur 6px, spread 1px`) render and clear with zero stale pixel artifacts.
