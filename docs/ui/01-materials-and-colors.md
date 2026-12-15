# Materials & Three-Tier Semantic Color System

## 1. Dark-Only Frosted Glass Surface Stack

Kytrix uses a single dark-only material hierarchy. Upper crates (`widget`, `widgets/*`, `kytrix`) may only construct surfaces through public `SurfaceRole` or standard `ui::controls` wrappers. Floating glass surfaces (`GlassFloating`, `GlassModal`) are crate-internal (`pub(crate) enum OverlaySurfaceRole`) and accessible externally solely through the closed 7-type overlay suite (`Select`, `Combobox`, `DropdownMenu`/`ContextMenu`, `Popover`, `HoverCard`, `Tooltip`, `ModalShell`/`ConfirmDialog`).

### 1.1 Public `SurfaceRole`

| Role | Fill / Base | Backdrop Blur | Border | Radius | Notes |
| --- | --- | --- | --- | --- | --- |
| `SurfaceRole::Canvas` | `#16161A` (`palette.canvas`) | None | None | `0px` (`none`) | Root clear surface + circadian radial ambient spotlight & progressive frost (`CircadianTokens`) |
| `SurfaceRole::ShellBar` | `rgba(24, 24, 29, 0.78)` (`palette.shell_bar`) | `16px` | `1px` `border_subtle` (`WHITE @ 0.06`) | `0px` (`none`) | Desktop `TitleBar` (`36px`) and `StatusBar` (`24px`); bottom/top edge hairline divider |
| `SurfaceRole::GlassPanel` | `rgba(32, 32, 39, 0.86)` (`palette.glass_panel`) | `20px` | `1px` `border_panel` (`WHITE @ 0.07`) | `8px` (`radius.md`) | Workspace docked panes and primary glass containers |
| `SurfaceRole::SectionCard` | `rgba(255, 255, 255, 0.025)` (`palette.section_card`) | None | `1px` `border_subtle` (`WHITE @ 0.06`) | `8px` (`radius.md`) | Grouped sub-panels inside panes, settings sections, and cards |
| `SurfaceRole::InputWell` | `#1A1A20` (`palette.input_well`) | None | `1px` `border_default` (`WHITE @ 0.10`) | `4px` (`radius.sm`) | Recessed wells for `TextInput`, `SearchInput`, `SecretInput`, `NumberInput`, `Combobox` input |
| `SurfaceRole::Control` | `#363540` rest (`#42414E` hover, `#2D2C36` press) | None | `1px` `border_default` (`WHITE @ 0.10`) | `4px` (`radius.sm`) | Interactive surface for buttons, triggers, segmented pills, and toggles |
| `SurfaceRole::FlatRow` | `Color::TRANSPARENT` rest | None | None | `4px` (`radius.sm`) | List rows, menu items, table rows; hover uses `hover_veil`, active uses `active_veil` |

### 1.2 Crate-Internal `OverlaySurfaceRole`

| Role | Fill / Base | Backdrop Blur | Border | Radius | Shadow & Scrim |
| --- | --- | --- | --- | --- | --- |
| `OverlaySurfaceRole::GlassFloating` | `rgba(30, 30, 37, 0.94)` (`palette.glass_floating`) | `32px` | `1px` `border_glass_rim` (`WHITE @ 0.12`) | `8px` (`radius.md`), or `4px` (`radius.sm`) for `Tooltip` | `shadow_floating` (`offset (0, 10)`, `blur 24px`, `spread -2px`, `BLACK @ 0.62`); `shadow_tooltip` for `Tooltip` |
| `OverlaySurfaceRole::GlassModal` | `rgba(28, 28, 35, 0.96)` (`palette.glass_modal`) | `36px` | `1px` `border_glass_rim_strong` (`WHITE @ 0.15`) | `12px` (`radius.lg`) | `shadow_modal` (`offset (0, 16)`, `blur 36px`, `spread -4px`, `BLACK @ 0.74`); backdrop `scrim` `rgba(8, 8, 11, 0.64)` |

`Theme::overlay_surface_visual(&self, role: OverlaySurfaceRole) -> VisualStyle` is `pub(crate)` so upper crates cannot fabricate arbitrary floating glass boxes outside `OverlayPortal`.

---

## 2. Circadian Ambient Backdrop (`CircadianTokens`)

Circadian backdrop computation is owned by `crates/ui/src/theme.rs` via `CircadianTokens` (`theme.circadian`: `{ day: CircadianPreset, evening: CircadianPreset, night: CircadianPreset, frost_edge_height: LogicalPx, quantize_secs: i64 }`) embedded on `Theme` and exposed through `Theme::circadian_backdrop(&self, minute_of_day: f32) -> CanvasBackdrop`. Upper shell code (`crates/kytrix/src/chrome/backdrop.rs`) must never define bare RGB/hex lighting constants.

### 2.1 Circadian Lighting Presets

| Phase | Time Window (local) | Spot Hex | Core / Glow | Falloff | Top Tint RGB + Alpha Weight |
| --- | --- | --- | --- | --- | --- |
| `DAY_GLACIER_BLUE` | `09:00 – 18:00` | `#4ABFFE` | `0.21` / `0.17` (`* 1.8` spot gain) | `1.25` | `rgb(200, 228, 255)`, `16/255 * 0.14` |
| `EVENING_WARM_AMBER` | `18:00 – 24:00` | `#FE983B` | `0.19` / `0.16` (`* 1.8` spot gain) | `1.25` | `rgb(255, 214, 176)`, `15/255 * 0.14` |
| `NIGHT_MIDNIGHT_INDIGO` | `00:00 – 09:00` | `#6278E7` | `0.11` / `0.095` (`* 1.8` spot gain) | `1.35` | `rgb(176, 188, 236)`, `11/255 * 0.14` |

### 2.2 Constants & Blending

- `TRANSITION_WINDOW_MIN = 30.0` (`±15.0` min smoothstep transition around `00:00`, `09:00`, `18:00`).
- `FROST_EDGE_HEIGHT_PX = 160.0` (top and bottom progressive frost edge height).
- `BACKDROP_QUANTIZE_SECS = 15` (timer quantization interval to avoid redundant backdrop updates).
- `RIM_WIDTH_PX = 12.0`, `FROST_GRAIN = 0.01`, `TOP_DIFFUSION = 0.70`, `BOTTOM_ARCH = 0.54`.

---

## 3. Three-Tier `TerminalPalette` Tokens

### 3.1 Tier 1 & 2: Surfaces, Borders, Veils & Shadows

| Token | Value | Usage |
| --- | --- | --- |
| `canvas` | `#16161A` | Root window background & clear color |
| `canvas_ambient` | `#23222A` | Fallback radial ambient gradient anchor |
| `shell_bar` | `rgba(24, 24, 29, 0.78)` | `TitleBar` and `StatusBar` fill |
| `glass_panel` | `rgba(32, 32, 39, 0.86)` | Docked workspace panes |
| `section_card` | `rgba(255, 255, 255, 0.025)` | Grouped settings/sub-section cards |
| `input_well` | `#1A1A20` | Recessed text/search/secret/number input background |
| `control` | `#363540` | Default interactive control fill |
| `control_hover` | `#42414E` | Hovered control fill |
| `control_press` | `#2D2C36` | Pressed control fill |
| `control_subtle` | `#2A2931` | Subtle secondary/quiet control container |
| `glass_floating` | `rgba(30, 30, 37, 0.94)` | Popovers, menus, selects, hover cards, tooltips |
| `glass_modal` | `rgba(28, 28, 35, 0.96)` | `ModalShell` & `ConfirmDialog` |
| `scrim` | `rgba(8, 8, 11, 0.64)` | Modal backdrop dimmer |
| `border_subtle` | `WHITE @ 0.06` | `ShellBar`, `SectionCard`, quiet hairline containers |
| `border_panel` | `WHITE @ 0.07` | `GlassPanel` perimeter stroke |
| `border_default` | `WHITE @ 0.10` | `InputWell`, `Control`, interactive outlines |
| `border_glass_rim` | `WHITE @ 0.12` | `GlassFloating` crisp specular rim |
| `border_glass_rim_strong` | `WHITE @ 0.15` | `GlassModal` crisp specular rim |
| `hover_veil` | `WHITE @ 0.025` | Row/ghost hover overlay |
| `active_veil` | `BLACK @ 0.16` | Pressed/recessed overlay |
| `divider` | `WHITE @ 0.06` | 1px horizontal/vertical `Separator` |
| `grid_line` | `WHITE @ 0.04` | Chart/table hairline grid |
| `shadow_floating` | `(0, 10)`, blur `24px`, spread `-2px`, `BLACK @ 0.62` | Floating overlays |
| `shadow_modal` | `(0, 16)`, blur `36px`, spread `-4px`, `BLACK @ 0.74` | Modals & dialogs |
| `shadow_tooltip` | `(0, 4)`, blur `12px`, spread `-2px`, `BLACK @ 0.48` | Tooltips |

### 3.2 Tier 3: Text Hierarchy & Warm Titanium Accent

| Token | Value | Role |
| --- | --- | --- |
| `text_primary` | `#EDEBE6` | Primary headings, active labels, key figures |
| `text_secondary` | `#A9A7A3` | Body copy, inactive tab labels, icons |
| `text_muted` | `#858380` | Placeholders, metadata, timestamps, scrollbar rest thumb |
| `text_dim` | `#575554` | Disabled text, subtle axis ticks |
| `accent` | `#DDD6C7` | Primary warm titanium accent (active CTA, focused input border, toggle active) |
| `accent_hover` | `#EAE4D8` | Primary accent hover |
| `accent_press` | `#C4BCB0` | Primary accent press |
| `accent_soft` | `#DDD6C7 @ 0.08` | Subtle highlighted row / selected pill background |
| `accent_border` | `#DDD6C7 @ 0.34` | Subtle active chip/badge border |
| `on_accent` | `#151311` | High-contrast ink on `accent` fills |
| `focus_ring` | `#DDD6C7 @ 0.68` | `:focus-visible` keyboard focus outline |

### 3.3 Constant System State Colors vs Market Semantic Colors

**Hard Architectural Boundary**: System operational status (`success`, `warning`, `danger`, `info`) MUST NEVER flip when the user switches `MarketColorScheme` between `International` (green up / red down) and `Asia` (red up / green down).

| Category | Token | Hex / Derivation | Allowed Usage |
| --- | --- | --- | --- |
| **System State (Constant)** | `success` / `success_soft` / `success_border` | `#3CCB8C` / `@ 0.08` / `@ 0.32` | Connected WebSocket, healthy venue, saved/verified state, `ProgressBar` success, `AlertBanner` success, `BadgeTone::Success` |
| **System State (Constant)** | `warning` / `warning_soft` / `warning_border` | `#E5A84B` / `@ 0.08` / `@ 0.32` | Degraded latency, stale cache, non-destructive caution |
| **System State (Constant)** | `danger` / `danger_soft` / `danger_border` | `#EF6E78` / `@ 0.08` / `@ 0.32` | Validation errors, connection failures, destructive actions, `ProgressBar` danger |
| **System State (Constant)** | `info` / `info_soft` / `info_border` | `#7DA5D8` / `@ 0.08` / `@ 0.32` | Informational notices, updates, neutral callouts |
| **Market Direction (`MarketColorScheme`)** | `market_up` / `market_up_soft` / `market_up_border` | `International`: `#3CCB8C`; `Asia`: `#EF6E78` (`@ 0.08`, `@ 0.32`) | Price gain, positive PnL, bid side, bullish candlestick, `BadgeTone::Up` |
| **Market Direction (`MarketColorScheme`)** | `market_down` / `market_down_soft` / `market_down_border` | `International`: `#EF6E78`; `Asia`: `#3CCB8C` (`@ 0.08`, `@ 0.32`) | Price drop, negative PnL, ask side, bearish candlestick, `BadgeTone::Down` |

---

## 4. Follow Groups & Data-Viz Semantic Scales in `Theme`

All widget-level palettes are absorbed into `TerminalPalette` so upper crates never instantiate `Color::hex` / `Color::rgb8` / `Color::srgb`:

### 4.1 `follow_groups: [FollowGroupPalette; 9]`

Each entry provides `{ foreground: Color, background: Color, border: Color, dot: Color }` where `background = fg @ 0.06` and `border = fg @ 0.34`:

| Group | Accent Hex | Group | Accent Hex | Group | Accent Hex |
| --- | --- | --- | --- | --- | --- |
| `1` | `#66D2FF` | `4` | `#FF9FB0` | `7` | `#4EE2CF` |
| `2` | `#56E0AA` | `5` | `#CAB6FF` | `8` | `#F5A3FF` |
| `3` | `#FCD052` | `6` | `#FFAC66` | `9` | `#DDD6C7` |

### 4.2 Data-Visualization Semantic Scales

- **`chart_series: [Color; 6]`**: `[#E5A84B, #7DA5D8, #B29AF0, #5CC2B6, #E57A9E, #A8A6A1]` (accessible via `Theme::series_color(index)`).
- **`sentiment_scale: [Color; 5]`**: `[danger (#EF6E78), #E58E5C, warning (#E5A84B), #74C69D, success (#3CCB8C)]` (5-step Fear-to-Greed scale).
- **`severity_scale: [Color; 4]`**: `[info (#7DA5D8), warning (#E5A84B), #E5805B, danger (#EF6E78)]` (4-step intensity/alert scale).
- **`map_palette: MapScalePalette`**: Semantic fields `ocean` (`#0B1320`), `land` (`#1D2430`), `border` (`#4E607A`), `road` (`#323D4E`), `road_minor` (`#283242`), `country_label`, `city_label`, `water_label`, `vessel_highlight_base` (`info`) for `global_shipping_chokepoint`.
- **`chart_canvas: Color`**: `#101216` deep obsidian plot backdrop for candlestick/chart panes.
- **`media_badge_bg: Color` / `media_badge_border: Color`**: `rgba(16, 18, 22, 0.82)` and `WHITE @ 0.14` dark translucent media overlay badge tokens for `x` and media cards.
