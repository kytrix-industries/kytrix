---
name: venue-branding-svg
description: >-
  Use this skill when adding, updating, or auditing exchange/venue brand mark SVGs in
  crates/ui/assets/branding/ from a favicon or logo image. Enforces Kytrix's 16x16
  single-path currentColor SVG contract, optical sizing calibration against existing
  venue marks and Phosphor UI icons, geometry measurement, and visual overlay verification.
---

# Venue Branding SVG Workflow

Generate and audit unified `16×16` monochrome exchange brand marks under `crates/ui/assets/branding/` so every new venue icon matches the existing baseline (`binance`, `okx`, `hyperliquid`, `longbridge`, `polymarket`) and sits harmoniously alongside `crates/ui/assets/phosphor-icons/assets/regular/`.

## 1. Hard SVG Format Contract

Every file in `crates/ui/assets/branding/<venue>.svg` MUST follow the exact single-line structure used by `phosphor-icons/assets/`:

```xml
<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="currentColor"><path d="..."/></svg>
```

Mandatory constraints:

- **Naming**: Lowercase canonical slug matching `VenueId::as_str()` in `crates/data/market_model/src/venue.rs` (e.g., `binance.svg`, `okx.svg`).
- **Root element**: Only `xmlns="http://www.w3.org/2000/svg"`, `viewBox="0 0 16 16"`, and `fill="currentColor"`. Omit `width` and `height`. This aligns directly with `crates/ui/src/kit/icon.rs` (`replace("fill=\"currentColor\"", "fill=\"#ffffff\"")`) and `usvg::Tree::size()` (`16×16`).
- **Single `<path>`**: Exactly one `<path d="..."/>` child with no `fill`, `stroke`, `transform`, or `fill-rule` attributes.
- **No extra nodes or metadata**: No XML comments, `<title>`, `<desc>`, `<defs>`, `<style>`, `<g>`, `<rect>`, `<circle>`, or `<text>`.
- **Hollow cutouts via winding**: When a mark has internal holes (e.g. `polymarket.svg`), encode the outer contour clockwise (CW) and every interior cutout counter-clockwise (CCW) so default `nonzero` and `evenodd` render identically.
- **Coordinate precision**: Round coordinates to at most 2 decimal places; keep all geometry strictly inside `[0.6, 15.4]` (never clipping `[0, 16]`).

## 2. Core Visual & Optical Sizing Rules

1. **Strip favicon backdrop plates**: Remove solid square, rounded-square, or circular favicon backgrounds (as done for OKX and Longbridge) and extract only the core brand symbol.
2. **Measure before drawing**: Never eyeball proportions, aspect ratios, corner radii, bar rhythms, or curve asymmetry. Always extract exact pixel geometry from the source favicon first using [measure_png.py](./scripts/measure_png.py).
3. **Preserve authentic geometry**: Keep original proportions, angles, corner radii, and asymmetries intact (for example, Hyperliquid's subtle vertical wave asymmetry and Polymarket's `±15.9°` fold angle).
4. **Restrained small-size compensation**: Keep details faithful for 2x/HiDPI and vector scaling. Only apply subtle optical stroke compensation when a hollow/wireframe mark's natural stroke falls below `~1.1px` at `16px` (target `1.15–1.25px`, preserving open negative space).
5. **Optical sizing calibration** (centered around `(8, 8)` inside a nominal `14×14` safe zone with `~1px` margin, matching Phosphor `256×256` icons):

| Silhouette Archetype | Target Box inside `16×16` | Approx Margin | Baseline Reference |
| --- | --- | --- | --- |
| Dense 4-corner solid square / grid | `12.6–13.0 × 12.6–13.0` | `~1.55` | `okx.svg` (`12.9 × 12.9`, `r ≈ 9.5%` cell) |
| Balanced square / multi-bar / open emblem | `13.4–14.0 × 13.4–14.0` | `~1.2` | `longbridge.svg` (`13.6 × 13.6`) |
| Pointed diamond / star / sharp cardinal tips | `14.2–14.6 × 14.2–14.6` | `~0.8` | `binance.svg` (`14.4 × 14.4`) |
| Wide horizontal solid / organic mark (`w > h`) | Width `14.4–14.8`, proportional height | `x ~0.7` | `hyperliquid.svg` (`14.6 × 10.72`) |
| Tall hollow / wireframe mark (`h > w`) | Height `14.0–14.4`, proportional width | `y ~0.9` | `polymarket.svg` (`11.3 × 14.2`, stroke `1.22`) |

## 3. Step-by-Step Procedure

### Step 1 — Measure the source favicon

Run [measure_png.py](./scripts/measure_png.py) on the source favicon PNG (use `py -3` on Windows, `python3` on macOS/Linux):

```bash
py -3 .agents/skills/venue-branding-svg/scripts/measure_png.py <favicon.png>
```

Useful flags:

- `--bg auto|alpha|corner` — background detection mode (`auto` uses alpha if transparent corners exist, otherwise compares against the corner RGB color).
- `--bars` — prints vertical bar column spans and heights for striped/chart marks.
- `--contour <out.json>` — exports subpixel edge points for smooth cubic Bézier fitting on organic shapes.

### Step 2 — Construct the single-path SVG

- Choose the silhouette archetype from Section 2 and map measured coordinates into `16×16` centered at `(8, 8)`.
- Prefer minimal clean anchors (cardinal extrema with G1 handles for organic contours, exact `H`/`V`/`L`/`A` commands for geometric marks).
- Write the finished file to `crates/ui/assets/branding/<venue>.svg`.

### Step 3 — Run automated audit and render visual comparison

Run [verify_branding.mjs](./scripts/verify_branding.mjs) to enforce the SVG format contract on all files in `crates/ui/assets/branding/` and render a multi-size visual audit PNG comparing the new icon against all existing venue marks, Phosphor UI icons, and the source favicon overlay:

```bash
node .agents/skills/venue-branding-svg/scripts/verify_branding.mjs \
  --overlay <venue>=<favicon.png> \
  --out-html <temp-dir>/branding_preview.html \
  --out-png <temp-dir>/branding_preview.png
```

### Step 4 — Mandatory visual inspection gate

Open `<temp-dir>/branding_preview.png` and verify every item before finishing:

1. **Overlay fidelity**: Red SVG overlay sits flush on the source favicon with no proportion drift or shifted sub-elements.
2. **Optical parity**: At `16px`, `20px`, `24px`, `32px`, and `48px` (light, dark, and UI pill rows), the new mark looks visually equal in size and weight to all existing `branding/*.svg` marks and Phosphor icons.
3. **1x & 2x legibility**: Both `1x (16×16)` and `2x (32×32)` zoomed rasters preserve the core silhouette without clogged holes or collapsed gaps.

If any check falls short, refine the optical box or geometry and re-run Step 3 until clean.
