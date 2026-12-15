# Desktop Shell, Workspace Panes, Modal Presets & Asset Rules

## 1. Desktop Application Shell (`crates/kytrix`)

The desktop shell sits directly on `SurfaceRole::Canvas` (`#16161A` + `Theme::circadian_backdrop`) and frames the workspace with top/bottom `SurfaceRole::ShellBar` bars:

```text
┌─────────────────────────────────────────────────────────────────────────┐
│ TitleBar  (36px, SurfaceRole::ShellBar, Xs=24px controls, 1px bottom)   │
├─────────────────────────────────────────────────────────────────────────┤
│                                                                         │
│   Workspace Split Tree (GlassPanel panes, 8px radius, 1px border_panel) │
│                                                                         │
│                                                  ┌───────────────────┐  │
│                                                  │ ToastHost (<= 3)  │  │
├──────────────────────────────────────────────────┴───────────────────┴──┤
│ StatusBar (24px, SurfaceRole::ShellBar, CompactLabel/NumericCompact)    │
└─────────────────────────────────────────────────────────────────────────┘
```

### 1.1 `TitleBar` (`36px`)

- **Surface**: `SurfaceRole::ShellBar` (`rgba(24, 24, 29, 0.78)`, `16px` blur, `1px border_subtle`, `0px` radius).
- **Height**: `theme.chrome.titlebar` (`36px`).
- **Controls**: `ControlSize::Xs` (`24px` height) triggers for Workspaces (`Popover`), Venues (`Popover`), Updater (`ModalShell`), Settings (`ModalShell`), and native window caption controls (`Minimize`, `Maximize`/`Restore`, `Close`).

### 1.2 `StatusBar` (`24px`)

- **Surface**: `SurfaceRole::ShellBar`.
- **Height**: `theme.chrome.status_bar` (`24px`).
- **Typography**: `TextRole::CompactLabel` (`UI Sans 11px`) for labels and `TextRole::NumericCompact` (`Mono 11px .tabular()`) for live latency/countdown figures.
- **Health/Connection Status**: Uses `ui::finance::metric::FeedStatusPill` / `BadgeTone::Success` (`p.success`) / `Warning` / `Danger` — NEVER `BadgeTone::Up` / `market_up`.
- **Popovers**: Market Sessions and WebSocket Health popovers use `ui::controls::overlay::Popover` (anchored to their `StatusBar` triggers, routed through `OverlayPortal`).

### 1.3 `ToastHost`

- Mounted inside `OverlayPortal` at `OverlayLayer::Toast`, anchored bottom-right immediately above `StatusBar` (`24px` + `spacing.sm` = `32px` from bottom, `spacing.md` = `12px` from right).
- Displays at most **3** concurrent `ToastItem` cards (`GlassFloating` styling, non-focus-stealing, auto-dismiss + manual close `X`).

---

## 2. Workspace Pane Skeleton (`crates/widget` & `crates/widgets/*`)

### 2.1 Standard Pane Anatomy

Each docked pane renders inside `SurfaceRole::GlassPanel` (`rgba(32, 32, 39, 0.86)`, `20px` blur, `1px border_panel`, `radius.md 8px`), using `ui::controls::pane::{PaneHeader, PaneToolbar, PaneFooter}`:

| Slot | Component | Height Token | Control Size | Purpose |
| --- | --- | --- | --- | --- |
| **Header** | `PaneHeader` | `theme.chrome.pane_header` (`32px`) | `ControlSize::Xs` (`24px`) | Tab strip (`PaneTabStrip`), follow-group badge (`theme.palette.follow_groups`), pane actions (`DropdownMenu`, maximize, close) |
| **Toolbar** *(optional)* | `PaneToolbar` | `theme.chrome.pane_toolbar` (`32px`) | `ControlSize::Xs` (`24px`) | Search/filter inputs, `SegmentedControl` (view/filter mode only), timeframe/venue triggers (`Select`/`Popover`) |
| **Body** | Widget content | Flexible (`min_size(0, 0)`) | `Sm`/`Xs` | Data grid, orderbook, list (`ScrollArea`/`VirtualList` with `4px` overlay scrollbar), or `SectionCard` groups |
| **Footer** *(optional)* | `PaneFooter` | `theme.chrome.pane_footer` (`28px`) | `ControlSize::Xs` (`24px`) | Summary counters, sync timestamp (`NumericCompact`), pagination |

### 2.2 Cross-Splitter Header & Toolbar Alignment

Adjacent split panes MUST align cleanly at identical `32px` header (`pane_header`) and `32px` toolbar (`pane_toolbar`) baselines with `1px` `divider` / `border_subtle` hairlines. Because every control inside headers and toolbars is `ControlSize::Xs` (`24px`) inside a `32px` container (`4px` vertical breathing room), icons and labels align across left/right splitters with zero height drift.

### 2.3 `FloatingCanvasToolbar` for Pure Canvas Widgets

Pure canvas widgets (such as `candlestick` and `global_shipping_chokepoint`) that maximize uninterrupted plot/map area use `FloatingCanvasToolbar`:

- Styled with `GlassFloating` pill aesthetics (`radius.md`), compact `ControlSize::Xs` (`24px`) controls, and `LocalLayer::Hud` intra-pane stacking.
- Internal overlays triggered from `FloatingCanvasToolbar` (e.g., Go-To-Date `Popover`, Indicator `ModalShell` `SplitPicker`) still route through `OverlayPortal` rather than `LocalLayer`.

---

## 3. `ModalShell` Presets & Structure

All dialogs and modals across `crates/kytrix`, `crates/widget`, and `crates/widgets/*` MUST use `ui::controls::overlay::ModalShell` (or `ConfirmDialog` for binary confirmations):

| `ModalPreset` | Width Range | Canonical Use Cases |
| --- | --- | --- |
| `ModalPreset::Confirm` | `400px` | Destructive confirmations, workspace recovery, reset prompts (`ConfirmDialog`) |
| `ModalPreset::Form` | `520px – 640px` | Wallet import/send, alert creation, updater progress, single-panel edit forms |
| `ModalPreset::SplitPicker` | `760px – 960px` | Settings modal, instrument/trading/prediction pickers, candlestick indicator/layout picker |

### Mandatory `ModalShell` Anatomy

1. **Surface**: `OverlaySurfaceRole::GlassModal` (`rgba(28, 28, 35, 0.96)`, `36px` blur, `1px border_glass_rim_strong`, `radius.lg 12px`, `shadow_modal`) over `scrim` (`rgba(8, 8, 11, 0.64)`).
2. **Header (`44px`, `theme.chrome.modal_header`)**: Left-aligned `TextRole::ModalTitle` (`15px SemiBold Sans`) + optional subtitle/badge + top-right `IconButton` (`IconName::Close`, `ControlSize::Xs`).
3. **Body (`16px` padding, `theme.spacing.lg`)**: Scrollable via `ScrollArea` (`4px` overlay scrollbar) when content overflows; grouped via `SectionCard` and `SettingRow` (`Select`/`Combobox`/`RadioGroup`/`Switch`, never `SegmentedControl`).
4. **Footer (`48px`, `theme.chrome.modal_footer`, optional)**: Right-aligned secondary/cancel + primary `accent` action buttons (`ControlSize::Md` or `Sm`), separated by `1px` `border_subtle`.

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
3. **App Brand Marks Exception**: Only `crates/kytrix/src/brand.rs` may include top-level `assets/branding/kytrix_*.svg` (via `../../../assets/branding/kytrix_*.svg`) directly for the desktop window/brand logo (`crates/ui/assets/branding/` holds only venue marks). Zero other `.svg` `include_str!` / `include_bytes!` calls are permitted anywhere in the workspace (`cargo xtask ui-audit` enforces this).
