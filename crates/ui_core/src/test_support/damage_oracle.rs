use std::fmt;

use crate::{
    math::{DevicePx, DeviceRect, dp},
    test_support::{pixels::channel_span, record::FrameRecord, snapshot::SnapshotImage},
};

pub const TILE_WIDTH: u32 = 64;

pub const TILE_HEIGHT: u32 = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TileCoord {
    pub column: u32,
    pub row: u32,
}

impl TileCoord {
    #[must_use]
    pub const fn containing(x: u32, y: u32) -> Self {
        Self {
            column: x / TILE_WIDTH,
            row: y / TILE_HEIGHT,
        }
    }

    #[must_use]
    pub fn bounds(self, frame: (u32, u32)) -> DeviceRect {
        let x0 = self.column.saturating_mul(TILE_WIDTH).min(frame.0);
        let y0 = self.row.saturating_mul(TILE_HEIGHT).min(frame.1);
        let x1 = self
            .column
            .saturating_add(1)
            .saturating_mul(TILE_WIDTH)
            .min(frame.0);
        let y1 = self
            .row
            .saturating_add(1)
            .saturating_mul(TILE_HEIGHT)
            .min(frame.1);
        DeviceRect::new(device(x0), device(y0), device(x1), device(y1))
    }
}

impl fmt::Display for TileCoord {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "({},{})", self.column, self.row)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DamageSet {
    full: bool,
    rects: Vec<DeviceRect>,
}

impl DamageSet {
    #[must_use]
    pub fn empty() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn full() -> Self {
        Self {
            full: true,
            rects: Vec::new(),
        }
    }

    #[must_use]
    pub fn partial(rects: Vec<DeviceRect>) -> Self {
        Self { full: false, rects }
    }

    #[must_use]
    pub fn from_record(record: &FrameRecord) -> Self {
        if record.damage_full {
            Self::full()
        } else {
            Self::partial(record.damage.clone())
        }
    }

    #[must_use]
    pub fn is_full(&self) -> bool {
        self.full
    }

    #[must_use]
    pub fn rects(&self) -> &[DeviceRect] {
        &self.rects
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TileDiff {
    pub tile: TileCoord,
    pub bounds: DeviceRect,
    pub changed_pixels: u32,
    pub max_channel_span: u8,
    pub changed_bounds: DeviceRect,
}

impl fmt::Display for TileDiff {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "tile {} bounds {}: {} changed pixels, max channel span {}, changed bounds {}",
            self.tile,
            Rectangle(self.bounds),
            self.changed_pixels,
            self.max_channel_span,
            Rectangle(self.changed_bounds)
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NearestDamageRect {
    pub index: usize,
    pub separation_px: u32,
}

impl fmt::Display for NearestDamageRect {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "damage rect #{} is {} px away",
            self.index, self.separation_px
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UncoveredTile {
    pub diff: TileDiff,
    pub nearest_damage: Option<NearestDamageRect>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DamageOracleReport {
    pub frame: (u32, u32),
    pub damage: DamageSet,
    pub damage_tiles: Vec<TileCoord>,
    pub diff_tiles: Vec<TileDiff>,
    pub uncovered: Vec<UncoveredTile>,
    pub over_damaged: Vec<TileCoord>,
}

impl DamageOracleReport {
    #[must_use]
    pub fn is_covered(&self) -> bool {
        self.uncovered.is_empty()
    }
}

impl fmt::Display for DamageOracleReport {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "damage oracle: frame {}x{}, {} diff tiles, {} damage tiles, {} uncovered, {} over-damaged,
             damage full={} rects={}",
            self.frame.0,
            self.frame.1,
            self.diff_tiles.len(),
            self.damage_tiles.len(),
            self.uncovered.len(),
            self.over_damaged.len(),
            self.damage.is_full(),
            self.damage.rects().len()
        )?;
        for uncovered in &self.uncovered {
            write!(formatter, "\n  missing {}", uncovered.diff)?;
            match uncovered.nearest_damage {
                Some(nearest) => write!(formatter, "; nearest {nearest}")?,
                None => write!(formatter, "; no damage rect in this frame")?,
            }
        }
        for tile in &self.over_damaged {
            write!(
                formatter,
                "\n  over-damaged tile {} has no changed pixels",
                tile
            )?;
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DamageOracleError {
    FrameSizeMismatch {
        before: (u32, u32),
        after: (u32, u32),
    },
    MalformedBuffer {
        frame: (u32, u32),
        expected_bytes: u64,
        before_bytes: u64,
        after_bytes: u64,
    },
    MissingDamage {
        report: Box<DamageOracleReport>,
    },
}

impl fmt::Display for DamageOracleError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::FrameSizeMismatch { before, after } => write!(
                formatter,
                "damage oracle needs matching frame sizes: before {}x{}, after {}x{}",
                before.0, before.1, after.0, after.1
            ),
            Self::MalformedBuffer {
                frame,
                expected_bytes,
                before_bytes,
                after_bytes,
            } => write!(
                formatter,
                "damage oracle needs {expected_bytes} rgba bytes for {}x{}: before {before_bytes}, after {after_bytes}",
                frame.0, frame.1
            ),
            Self::MissingDamage { report } => {
                write!(formatter, "diff pixels outside damage: {report}")
            }
        }
    }
}

impl std::error::Error for DamageOracleError {}

pub fn assert_diff_within_damage(
    before: &SnapshotImage,
    after: &SnapshotImage,
    damage: &DamageSet,
) -> Result<DamageOracleReport, DamageOracleError> {
    if (before.width, before.height) != (after.width, after.height) {
        return Err(DamageOracleError::FrameSizeMismatch {
            before: (before.width, before.height),
            after: (after.width, after.height),
        });
    }
    let frame = (before.width, before.height);
    let expected_bytes = frame_bytes(frame);
    let before_bytes = before.rgba8.len() as u64;
    let after_bytes = after.rgba8.len() as u64;
    if before_bytes != expected_bytes || after_bytes != expected_bytes {
        return Err(DamageOracleError::MalformedBuffer {
            frame,
            expected_bytes,
            before_bytes,
            after_bytes,
        });
    }
    let columns = tile_columns(frame);
    let rows = tile_rows(frame);
    let tiles = scan_tiles(before, after);
    let damage_mask = damage_tile_mask(damage, frame);
    let mut damaged = Vec::with_capacity(damage_mask.iter().filter(|covered| **covered).count());
    let mut diff_tiles = Vec::with_capacity(tiles.iter().flatten().count());
    let mut uncovered = Vec::new();
    let mut over_damaged = Vec::new();
    for row in 0..rows {
        for column in 0..columns {
            let index = tile_index(column, row, columns);
            let tile = TileCoord { column, row };
            if damage_mask[index] {
                damaged.push(tile);
            }
            match tiles[index] {
                Some(diff) => {
                    diff_tiles.push(diff);
                    if !damage_mask[index] {
                        uncovered.push(UncoveredTile {
                            diff,
                            nearest_damage: nearest_damage(tile, frame, damage.rects()),
                        });
                    }
                }
                None if damage_mask[index] => over_damaged.push(tile),
                None => {}
            }
        }
    }
    let report = DamageOracleReport {
        frame,
        damage: damage.clone(),
        damage_tiles: damaged,
        diff_tiles,
        uncovered,
        over_damaged,
    };
    if report.is_covered() {
        Ok(report)
    } else {
        Err(DamageOracleError::MissingDamage {
            report: Box::new(report),
        })
    }
}

fn scan_tiles(before: &SnapshotImage, after: &SnapshotImage) -> Vec<Option<TileDiff>> {
    let frame = (before.width, before.height);
    let columns = tile_columns(frame);
    let rows = tile_rows(frame);
    let mut tiles: Vec<Option<TileDiff>> = vec![None; (columns as usize) * (rows as usize)];
    let before_pixels = before.rgba8.as_chunks::<4>().0;
    let after_pixels = after.rgba8.as_chunks::<4>().0;
    for y in 0..frame.1 {
        let row_offset = (y as usize) * (frame.0 as usize);
        for x in 0..frame.0 {
            let index = row_offset + (x as usize);
            let span = channel_span(before_pixels[index], after_pixels[index]);
            if span == 0 {
                continue;
            }
            let tile = TileCoord::containing(x, y);
            let slot = &mut tiles[tile_index(tile.column, tile.row, columns)];
            let changed = DeviceRect::new(device(x), device(y), device(x + 1), device(y + 1));
            match slot {
                Some(diff) => {
                    diff.changed_pixels += 1;
                    diff.max_channel_span = diff.max_channel_span.max(span);
                    diff.changed_bounds = diff.changed_bounds.union(changed);
                }
                None => {
                    *slot = Some(TileDiff {
                        tile,
                        bounds: tile.bounds(frame),
                        changed_pixels: 1,
                        max_channel_span: span,
                        changed_bounds: changed,
                    });
                }
            }
        }
    }
    tiles
}

fn damage_tile_mask(damage: &DamageSet, frame: (u32, u32)) -> Vec<bool> {
    let columns = tile_columns(frame);
    let rows = tile_rows(frame);
    let mut mask = vec![damage.is_full(); (columns as usize) * (rows as usize)];
    if damage.is_full() {
        return mask;
    }
    for rect in damage.rects() {
        mark_damage_tiles(&mut mask, frame, columns, *rect);
    }
    mask
}

fn mark_damage_tiles(mask: &mut [bool], frame: (u32, u32), columns: u32, rect: DeviceRect) {
    if rect.is_empty() {
        return;
    }
    let x0 = clamp_axis(rect.x0.value(), frame.0);
    let y0 = clamp_axis(rect.y0.value(), frame.1);
    let x1 = clamp_axis(rect.x1.value(), frame.0);
    let y1 = clamp_axis(rect.y1.value(), frame.1);
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    let first_column = x0 / TILE_WIDTH;
    let last_column = (x1 - 1) / TILE_WIDTH;
    let first_row = y0 / TILE_HEIGHT;
    let last_row = (y1 - 1) / TILE_HEIGHT;
    for row in first_row..=last_row {
        let base = (row * columns) as usize;
        for column in first_column..=last_column {
            mask[base + column as usize] = true;
        }
    }
}

fn nearest_damage(
    tile: TileCoord,
    frame: (u32, u32),
    rects: &[DeviceRect],
) -> Option<NearestDamageRect> {
    let bounds = tile.bounds(frame);
    rects
        .iter()
        .enumerate()
        .filter(|(_, rect)| !rect.is_empty())
        .map(|(index, rect)| NearestDamageRect {
            index,
            separation_px: separation(bounds, *rect),
        })
        .min_by_key(|nearest| nearest.separation_px)
}

fn separation(a: DeviceRect, b: DeviceRect) -> u32 {
    axis_separation(a.x0.value(), a.x1.value(), b.x0.value(), b.x1.value()).saturating_add(
        axis_separation(a.y0.value(), a.y1.value(), b.y0.value(), b.y1.value()),
    )
}

fn axis_separation(a0: i32, a1: i32, b0: i32, b1: i32) -> u32 {
    let gap = if a1 <= b0 {
        i64::from(b0) - i64::from(a1) + 1
    } else if b1 <= a0 {
        i64::from(a0) - i64::from(b1) + 1
    } else {
        0
    };
    u32::try_from(gap).unwrap_or(u32::MAX)
}

fn frame_bytes(frame: (u32, u32)) -> u64 {
    u64::from(frame.0)
        .saturating_mul(u64::from(frame.1))
        .saturating_mul(4)
}

fn tile_columns(frame: (u32, u32)) -> u32 {
    frame.0.div_ceil(TILE_WIDTH)
}

fn tile_rows(frame: (u32, u32)) -> u32 {
    frame.1.div_ceil(TILE_HEIGHT)
}

fn tile_index(column: u32, row: u32, columns: u32) -> usize {
    (row * columns + column) as usize
}

fn clamp_axis(value: i32, limit: u32) -> u32 {
    let limit = i32::try_from(limit).unwrap_or(i32::MAX);
    u32::try_from(value.clamp(0, limit)).unwrap_or(0)
}

fn device(value: u32) -> DevicePx {
    dp(i32::try_from(value).unwrap_or(i32::MAX))
}

struct Rectangle(DeviceRect);

impl fmt::Display for Rectangle {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "({},{})-({},{})",
            self.0.x0.value(),
            self.0.y0.value(),
            self.0.x1.value(),
            self.0.y1.value()
        )
    }
}
