# Desktop Shell, Workspace Panes, Modal Presets & Asset Rules

## 1. Desktop Application Shell (`crates/kytrix`)

The desktop shell sits directly on `SurfaceRole::Canvas` (`#16161A` + `Theme::circadian_backdrop`) with transparent `TitleBar` (`40px`) and `StatusBar` (`24px`) bars (`VisualStyle::default()`, zero fill, blur, or hairline border):

```text
┌─────────────────────────────────────────────────────────────────────────┐
│ TitleBar  (40px, transparent, Md=32px left trigger, center drag, 4x right)│
├─────────────────────────────────────────────────────────────────────────┤
│                        ┌───────────────────┐                            │
│                        │ ToastHost (<= 3)  │ (top = 48px, 320px wide)   │
│                        └───────────────────┘                            │
│   Workspace Split Tree (GlassPanel panes, 4px radius, borderless)       │
│                                                                         │
├─────────────────────────────────────────────────────────────────────────┤
│ StatusBar (24px, transparent, CompactLabel/NumericCompact)              │
└─────────────────────────────────────────────────────────────────────────┘
```

### 1.1 `TitleBar` (`40px`)

- **Surface**: Transparent `VisualStyle::default()` directly over `Canvas` (`SurfaceRole::ShellBar` deleted).
- **Height & Insets**: `theme.chrome.titlebar` (`40px`), `TITLEBAR_INSET_X_PX = 4px` (aligned with `WORKSPACE_INSET_X_PX = 4px`).
- **Left Cluster**: Single `ControlSize::Md` (`32px` height, `TITLEBAR_TRIGGER_HEIGHT = 32.0`) `workspace_trigger` for Workspaces (`Popover`). No venue trigger lives in `TitleBar`.
- **Center Drag Spacer**: Single continuous `center_drag_spacer` (`flex_grow(1.0)`) bridging the left and right clusters (`drag_nodes()` returns `vec![self.center_drag_spacer]`).
- **Right Cluster**: Optional compact `update_badge` (`ControlSize::Xs` `24px`, `ModalShell`) plus settings and window controls:
  - `IconName::Settings` resolves to Phosphor `"gear"`.
  - On non-macOS (`!macos_insets`): Settings, Minimize, Maximize/Restore, and Close form **4 equidistant `38×40px` `IconButtonStyle::TintOnly` buttons** (`IconSize::Xs` = `12px`, `gap: 0px`, `38px` center-to-center spacing, no vertical divider between Settings and Minimize; Settings tints `palette.accent` when the Settings modal is open).
  - On macOS (`macos_insets == true`): native traffic lights replace window buttons while Settings remains `ControlSize::Xs` (`24×24px`) `IconButtonStyle::TintOnly` (`gear`), vertically centered with `4px` right inset.

### 1.2 `StatusBar` (`24px`) & `ConnectionCenter`

- **Surface**: Transparent `VisualStyle::default()` directly over `Canvas`.
- **Height**: `theme.chrome.status_bar` (`24px`).
- **Typography**: `TextRole::CompactLabel` (`UI Sans 11px`) for labels and `TextRole::NumericCompact` (`Mono 11px .tabular()`) for live latency/countdown figures.
- **Health/Connection Status**: Uses `ui::finance::metric::FeedStatusPill` / `BadgeTone::Success` (`p.success`) / `Warning` / `Danger` (and `health_color` for RTT text) — NEVER `BadgeTone::Up` / `market_up`.
- **Right-Slot Connection Center Trigger (Unified Interactive Trigger, 2 Responsive Tiers)**:
  - The entire `right_slot` is a single unified transparent interactive trigger (`VisualStyle::default()` + `theme.radius.base` at rest, `hover_veil` on hover, `active_veil` on press, and `accent_soft` across the full trigger while the `ConnectionCenter` popover is open; inner chip and summary wrappers stay transparent with `pointer_transparent = true`).
  - Tracks `root` width and `left_slot` width budget with an `8px` (`COMPACT_HYSTERESIS_PX = 8.0`) hysteresis band (`compact_mode: bool`).
  - **Expanded mode** (`!compact_mode` and at least one market venue has active WS): renders `[Active WS Venue Chips ...] | [1px×10px Divider] | [IconName::Network (12px) + "{n}/{M}"]`. Each venue chip aggregates all active WS scopes for that `VenueId` (excluding `kytrix:ws`), rendering a zero-beacon `[12px Venue Logo (IconName::Brand*)] + [max rtt_ms (NumericCompact, health-colored)]`.
  - **Compact / Zero-Active-WS mode** (`compact_mode == true` or `0` active WS venues): renders strictly the monochrome summary `[IconName::Network (12px) + "{n}/{M}"]` (`text_muted` at `0/M`, `text_secondary` at `>0/M`), with zero global health beacon and no `Kytrix Cloud` chip on the bottom bar.
- **Popovers & Retained Zero-Churn Architecture**:
  - Market Sessions (`328px`) and `ConnectionCenter` (`356px`, `PopupSide::Top`, `PopupAlign::End`) use `ui::controls::overlay::Popover` routed through `OverlayPortal` with `ScrollArea` vertical scrolling.
  - `ConnectionCenter` maintains a retained, generation-gated DOM (`ConnectionCenterBody`, keyed by `theme`, `locale`, `viewport_h`, per-channel `u64` generations `market_ws_gen` / `kytrix_ws_gen` / `venue_states_gen` / `network_gen`, and `creds_mask`): steady frames return immediately with zero allocations/DOM mutations, RTT ticks patch leaf `rtt_node` text/color in-place without rebuilding cards or breaking active `IconButton` tooltips/hover or scroll offset, and closed-popover `kytrix_ws_rx` / `network_rx` updates skip UI wakeups.
  - `ConnectionCenter` presents two sections separated by `Separator::horizontal()`:
    - **Market Venues** (`SectionCard` per venue, `356px` popover width, plus header shortcuts to Network & Market Sources settings):
      - **Row a (Single-line Header)**: `[16px Brand Logo (IconName::Brand*)] [Name] [Status Badge (no beacon)]` on the left; right-aligned `24×24px` (`ControlSize::Xs`) `IconButtonStyle::TintOnly` action buttons with localized tooltips across all 5 states (`Unloaded`: `Link`; `Loading`: `Close`; `Loaded`: `Refresh` + `ButtonTone::Danger` `LinkBreak`; `NeedsCredentials`: `PencilSimpleLine`; non-credential `Failed`: `ArrowClockwise` in `p.danger`).
      - **Row b (Failure Banner)**: Full-width `AlertBanner(AlertTone::Danger)` shown strictly for non-credential `VenueLoadState::Failed` errors (`NeedsCredentials` displays only the Warning `Badge`).
      - **Row c (API Endpoints)**: Zero-beacon rows (`API Endpoint: {scope}` / `API 端点: {scope}` left, health-colored `{ms} ms` / `...` right) shown only when `Loaded` for active WS streams or an `IdleProbe` (`probe_scope`) fallback.
      - **Row d (Route)**: `Route: {route}` / `路由: {route}` (`TextRole::Meta`, `p.text_muted`), resolved live from `network_rx` (`ConfigHub`) and current `Locale`.
    - **System Services (`Kytrix Cloud`)**: Uses the colored small brand symbol (`brand::mount_brand_symbol` -> `BrandAsset::SymbolSmall`, `16px`, never `IconName::Cloud`), aligned single-line `[16px Brand Logo] [Name] [Status Badge]` header (auto-managed, empty right action slot, no error banner), zero-beacon `API Endpoint: {scope}` + health-colored RTT row when active, and `Route: {route}` resolved via `ROUTE_KYTRIX`.

### 1.3 `ToastHost`

- Mounted inside `OverlayPortal` at `OverlayLayer::Toast` via a full-width, pointer-transparent wrapper anchored at `top = theme.chrome.titlebar + theme.spacing.sm` (`40 + 8 = 48px`), horizontally centered (`align_center()`), containing a `320px`-wide `column_reverse()` stack (newest toast at top, pushing older toasts downward).
- Displays at most **3** concurrent `ToastItem` cards (borderless `GlassFloating` `radius.base 4px`, `shadow_floating`, with `3px` `radius.pill` left accent bar, non-focus-stealing, auto-dismiss + manual close `X`), sliding in/out via `OverlayDirection::FromTop`.

---

## 2. Workspace Pane Skeleton (`crates/widget` & `crates/widgets/*`)

### 2.1 Standard Pane Anatomy

Each docked pane renders inside borderless `SurfaceRole::GlassPanel` (`rgba(34, 34, 42, 0.78)`, `20px` blur, `0px` outer border, `radius.base 4px`; active drag/drop highlights preserve `accent_border`), using `ui::controls::pane::{PaneHeader, PaneToolbar, PaneFooter}`:

| Slot | Component | Height Token | Control Size | Purpose |
| --- | --- | --- | --- | --- |
| **Header** | `PaneHeader` | `theme.chrome.pane_header` (`32px`) | `ControlSize::Xs` (`24px`) + Glass-Native `Default` (`TintOnly` chrome) | Flush-bottom `PaneTabStrip` (shared `ui::controls::tabs` Underline Tab primitive, `2px accent` bar flush on `1px` bottom divider), follow-group badge (`theme.palette.follow_groups`), `Xs`+Glass-Native `Default` `header_slot` widget controls, `TintOnly` pane actions (`DropdownMenu`, maximize, close) |
| **Toolbar** *(optional)* | `PaneToolbar` | `theme.chrome.pane_toolbar` (`32px`) | `ControlSize::Xs` (`24px`) + Glass-Native `Default` | Search/filter inputs, `SegmentedControl` (`Xs`, view/filter mode only), `Button`/`IconButton` (`Xs` + `ButtonTone::Default`; error-retry actions use `ButtonTone::Default` + `palette.danger` icon or `ButtonTone::Danger`), and unified borderless frosted `Select`/`Combobox` |
| **Body** | Widget content | Flexible (`min_size(0, 0)`) | `Sm`/`Xs` | Data grid, orderbook, list (`ScrollArea`/`VirtualList`/`DataGrid`/`OverlayScrollbar` with `3px -> 6px` floating overlay scrollbar, zero right-side gutter), or `SectionCard` (`12px` padding / `8px` gap) groups |
| **Footer** *(optional)* | `PaneFooter` | `theme.chrome.pane_footer` (`28px`) | `ControlSize::Xs` (`24px`) | Summary counters, sync timestamp (`NumericCompact`), pagination |

### 2.2 Cross-Splitter Header & Toolbar Alignment & `PaneTabStrip` Overflow

Adjacent split panes MUST align cleanly at identical `32px` header (`pane_header`) and `32px` toolbar (`pane_toolbar`) baselines with `1px` `divider` hairlines. Every widget `Button`, `IconButton`, `Select`, `Combobox`, `Input`, and `SegmentedControl` inside `PaneHeader` `header_slot`, `PaneToolbar`, custom widget toolbars, and `FloatingCanvasToolbar` MUST use `ControlSize::Xs` (`24px`) + Glass-Native `Default` (`ButtonTone::Default` for widget toolbar buttons/icon-buttons, unified borderless frosted triggers for `Select`/`Combobox`; while `PaneChrome` actions keep `IconButtonStyle::TintOnly`), forming a cohesive borderless glass-capsule toolbar across left/right splitters with zero height drift. `ButtonTone::Ghost` is reserved for quiet inline/contextual actions (such as inline reset/cancel links or popover list-row icon actions). `PaneHeader` `left` and `header_slot` use `height_percent(1.0)` so `PaneTabStrip` fills the full `31px` content height flush to the `1px` bottom divider while `24px` buttons stay vertically centered.

`PaneTabStrip` (`crates/widget/src/tab_strip.rs`) implements browser-style staged narrow-width compression with a pinned `+` (`add_btn`) button:
- **Pinned `+` Placement**: `add_btn` is mounted directly inside `strip_root` right beside the auto-width `scroll_box` (`ScrollAxes::Horizontal`) so it hugs the last tab when spare width exists and stays pinned visible at the right edge of `strip_root` during overflow.
- **Single Tab (`n <= 1`)**: Shrinks cooperatively (`flex_shrink(1.0)`, `min_width(0px)`), truncating/ellipsizing label text first while keeping the leading icon, inline action (`Coins`), and close (`X`) intact and clickable; if narrowed past `0px` label width, `overflow_hidden()` clips trailing action/close buttons cleanly without overlapping `add_btn`.
- **Multiple Tabs (`n >= 2`)**: Tabs compress cooperatively down to the `64px` (`MULTI_TAB_MIN_WIDTH_PX`) per-tab floor (ellipsizing labels before scrolling); once `n * per_tab_min + gaps > avail_w`, horizontal scrolling engages inside `scroll_box` (`scroll_max_offset.x > 0`), with scroll-aware drag-reorder hit-testing (`node_screen_rect`) and `reorder_indicator` clamped inside `scroll_box`.

### 2.3 `FloatingCanvasToolbar` & Widget Floating HUDs

Pure canvas widgets (such as `candlestick` and `shipping_chokepoints`) that maximize uninterrupted plot/map area use `FloatingCanvasToolbar`:

- Styled with borderless `GlassFloating` aesthetics (`rgba(32, 32, 40, 0.84)`, `radius.base 4px`, `shadow_floating`, `0px` outer border), compact `ControlSize::Xs` (`24px`) + Glass-Native `Default` (`ButtonTone::Default` + unified borderless frosted `Select`/`Combobox`) controls, and `LocalLayer::Hud` intra-pane stacking.
- Widget floating HUD surfaces (`candlestick` floating action/auto-Y HUDs, `shipping_chokepoints` map HUD `count_card` / `legend_card`, and `liquidations`/`market_trades` floating `jump_pill`) are likewise borderless (`0px` outer border) with `radius.base` (`4px`) and `shadow_tooltip` / `shadow_floating`.
- Internal overlays triggered from `FloatingCanvasToolbar` (e.g., Go-To-Date `Popover`, Indicator `ModalShell` `SplitPicker`) still route through `OverlayPortal` rather than `LocalLayer`.

---

## 3. `ModalShell` Presets & Structure

All dialogs and modals across `crates/kytrix`, `crates/widget`, and `crates/widgets/*` MUST use `ui::controls::overlay::ModalShell` (or `ConfirmDialog` for binary confirmations):

| `ModalPreset` | Width Range | Canonical Use Cases |
| --- | --- | --- |
| `ModalPreset::Confirm` | `400px` | Destructive confirmations, workspace recovery, reset prompts (`ConfirmDialog`) |
| `ModalPreset::Form` | `520px – 640px` | Wallet import/send, alert creation, updater progress, single-panel edit forms, stacked `LongbridgeCredentialsModal` (`520px` via `OverlayPortal`) |
| `ModalPreset::SplitPicker` | `760px – 960px` | Settings modal, unified `TradingSelector` (`760px`) & `PredictionSelector` (`960px`) with in-place venue connect cards, candlestick indicator/layout picker |

### Mandatory `ModalShell` Anatomy

1. **Surface**: Borderless `OverlaySurfaceRole::GlassModal` (`rgba(30, 30, 38, 0.88)`, `36px` blur, `0px` outer border, `radius.base 4px`, `shadow_modal`) over `scrim` (`rgba(8, 8, 11, 0.64)`).
2. **Header (`44px`, `theme.chrome.modal_header`, `12px` horizontal padding `theme.spacing.md`)**: Left-aligned `TextRole::ModalTitle` (`15px SemiBold Sans`) + optional subtitle/badge + top-right `IconButton` (`IconName::Close`, `ControlSize::Xs`).
3. **Body (`12px` padding, `theme.spacing.md`)**: Scrollable via `ScrollArea` (`3px -> 6px` floating `OverlayScrollbar`, zero right-side scrollbar gutter) when content overflows; grouped via `SectionCard` (`12px` padding, `8px` gap) and `SettingRow` (`Select`/`Combobox`/`RadioGroup`/`Switch`, never `SegmentedControl`).
4. **Footer (`48px`, `theme.chrome.modal_footer`, `12px` horizontal padding `theme.spacing.md`, optional)**: Right-aligned `Default`/cancel + `Primary` `accent` action buttons (`ControlSize::Md` or `Sm`), separated by `1px` `divider`.

---

## 4. `LocalLayer` Intra-Canvas Stacking Rules

When non-floating siblings must overlap inside a single clipped pane or chart canvas (e.g., chart grid behind candlesticks behind crosshairs behind a `FloatingCanvasToolbar`), use `LocalLayer` exclusively:

- `LocalLayer` (`ui::app::LocalLayer`) is applied via `Window::set_local_layer(node, layer)` / `UiContext::set_local_layer(node, layer)`:
  - `LocalLayer::Base` (`0`): Primary canvas/surface content.
- `LocalLayer::Raised` (`1`): Watermarks, secondary plot overlays, sticky headers.
- `LocalLayer::Overlay` (`2`): Crosshairs, drag drop-zone previews (`DropPreviewOverlay`), in-pane hover tooltips.
- `LocalLayer::Hud` (`3`): `FloatingCanvasToolbar`, floating corner KPI pills.

**Forbidden**: Using `LocalLayer` to simulate popovers, dropdown menus, hover cards, or modals. Anything that can extend beyond the parent pane boundary or capture focus/outside clicks MUST use `OverlayPortal` via the 7-type overlay suite.

---

## 5. Icon & SVG Asset Sourcing Rules

1. **Single Icon Gateway (`ui::kit::icon::IconName`)**: All UI icons in `crates/ui`, `crates/widget`, `crates/widgets/*`, and `crates/kytrix` must be rendered via `Icon::new(IconName::...)` (never raw SVG strings or external icon crates).
2. **Permitted Asset Directories** (loaded solely in `crates/ui/src/kit/icon.rs`):
   - `crates/ui/assets/phosphor-icons/assets/regular/*.svg` (all standard UI icons)
   - `crates/ui/assets/chart/*.svg` (chart series style glyphs)
   - `crates/ui/assets/branding/*.svg` (exchange/venue marks following `.agents/skills/venue-branding-svg/SKILL.md`)
3. **App Brand Marks Exception**: Only `crates/kytrix/src/brand.rs` may include top-level `assets/branding/kytrix_*.svg` (via `../../../assets/branding/kytrix_*.svg`) directly for the desktop window/brand logo (`crates/ui/assets/branding/` holds only venue marks). Zero other `.svg` `include_str!` / `include_bytes!` calls are permitted anywhere in the workspace (`cargo xtask audit` enforces this).
