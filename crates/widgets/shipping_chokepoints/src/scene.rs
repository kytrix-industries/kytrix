use std::{ops::Range, sync::OnceLock};

use lyon::{
    math::point,
    path::Path,
    tessellation::{
        BuffersBuilder, FillOptions, FillRule, FillTessellator, FillVertex, VertexBuffers,
    },
};

use crate::model::{self, CellSpan, GRID_COLS, GRID_ROWS, LAND_TIERS};

static MAP_ASSET: &[u8] = include_bytes!("../assets/hormuz_map.bin");

const MAGIC: [u8; 4] = *b"KHL2";
const VERSION: u32 = 3;
const SECTION_COUNT: u32 = 6;
const HEADER_LEN: usize = 36;
const SECTION_HEADER_LEN: usize = 16;
const POINT_LEN: usize = 8;
const PIECE_LEN: usize = 12;
const CELL_LEN: usize = 8;
const MIN_RING_POINTS: usize = 3;
const BBOX_EPSILON: f32 = 1e-5;
const ROAD_FLAGS_MASK: u8 = 0b1111;
const TESSELLATION_TOLERANCE: f32 = 1e-6;

#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub enum SceneError {
    #[error("map asset has an invalid magic")]
    InvalidMagic,
    #[error("map asset has an unsupported version")]
    UnsupportedVersion,
    #[error("map asset is truncated")]
    Truncated,
    #[error("map asset has a bounding box that is not the map box")]
    BboxMismatch,
    #[error("map asset has a grid that is not the map grid")]
    GridMismatch,
    #[error("map asset is missing one of its sections")]
    MissingSection,
    #[error("map asset has a piece whose points are not in its section")]
    PointCountOverflow,
    #[error("map asset has an invalid cell table")]
    BadCellRange,
    #[error("map asset has a land section with a cell table")]
    LandHasCells,
    #[error("map asset has a piece that is in no cell")]
    PieceNotInAnyCell,
    #[error("map asset has a piece with metadata the format does not define")]
    BadPiece,
    #[error("map asset has trailing bytes")]
    TrailingBytes,
    #[error("map asset has no land")]
    Empty,
    #[error("map asset has a coordinate that is not finite")]
    NonFiniteCoordinate,
    #[error("map asset could not be tessellated")]
    Tessellation,
}

pub struct MapScene {
    pub land: [LandLayer; LAND_TIERS],
    pub borders: LineLayer,
    pub roads: LineLayer,
}

pub struct LandLayer {
    pub triangles: Vec<[f32; 6]>,
    pub cells: Vec<Range<u32>>,
    pub wide: Vec<[f32; 6]>,
}

pub struct LineLayer {
    pub points: Vec<[f32; 2]>,
    pub pieces: Vec<Piece>,
    pub cells: Vec<Range<u32>>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Piece {
    pub start: u32,
    pub len: u16,
    pub flags: u8,
    pub length_m: u32,
}

impl MapScene {
    pub fn parse(bytes: &[u8]) -> Result<Self, SceneError> {
        parse_header(bytes)?;

        let mut offset = HEADER_LEN;
        let land_0 = RawSection::parse(bytes, &mut offset, SectionKind::LandFinest)?;
        let land_1 = RawSection::parse(bytes, &mut offset, SectionKind::LandFine)?;
        let land_2 = RawSection::parse(bytes, &mut offset, SectionKind::LandMiddle)?;
        let land_3 = RawSection::parse(bytes, &mut offset, SectionKind::LandCoarse)?;
        let borders = RawSection::parse(bytes, &mut offset, SectionKind::Borders)?;
        let roads = RawSection::parse(bytes, &mut offset, SectionKind::Roads)?;
        if offset != bytes.len() {
            return Err(SceneError::TrailingBytes);
        }

        let borders = LineLayer::parse(&borders)?;
        let roads = LineLayer::parse(&roads)?;
        borders.validate(LineKind::Borders)?;
        roads.validate(LineKind::Roads)?;

        Ok(Self {
            land: [
                LandLayer::parse(&land_0)?,
                LandLayer::parse(&land_1)?,
                LandLayer::parse(&land_2)?,
                LandLayer::parse(&land_3)?,
            ],
            borders,
            roads,
        })
    }

    pub fn land(&self, metres_per_pixel: f32) -> &LandLayer {
        &self.land[model::land_tier(metres_per_pixel)]
    }
}

impl LandLayer {
    pub fn visible_triangles(
        &self,
        cells: CellSpan,
        visible: [f32; 4],
    ) -> impl Iterator<Item = &[f32; 6]> {
        let celled = cells.indices().flat_map(move |cell| {
            let range = &self.cells[cell as usize];
            self.triangles[range.start as usize..range.end as usize].iter()
        });
        celled.chain(self.wide.iter().filter(move |triangle| {
            let [west, south, east, north] = triangle_bounds(triangle);
            west <= visible[2] && east >= visible[0] && south <= visible[3] && north >= visible[1]
        }))
    }

    fn parse(section: &RawSection<'_>) -> Result<Self, SceneError> {
        if !section.cells.is_empty() {
            return Err(SceneError::LandHasCells);
        }
        let options = FillOptions::default()
            .with_fill_rule(FillRule::EvenOdd)
            .with_tolerance(TESSELLATION_TOLERANCE);
        let mut builder = Path::builder();
        let point_count = section.points.len() / POINT_LEN;

        for piece in section.pieces.as_chunks::<PIECE_LEN>().0 {
            let start = read_u32(piece, 0) as usize;
            let len = usize::from(read_u16(piece, 4));
            if piece[6] != 0 || piece[7] != 0 || read_u32(piece, 8) != 0 {
                return Err(SceneError::BadPiece);
            }
            if len < MIN_RING_POINTS || start > point_count || len > point_count - start {
                return Err(SceneError::PointCountOverflow);
            }

            for index in start..start + len {
                let [longitude, latitude] = read_point(section.points, index * POINT_LEN);
                let [x, y] = model::project(longitude, latitude);
                if !x.is_finite() || !y.is_finite() {
                    return Err(SceneError::NonFiniteCoordinate);
                }
                let at = point(x, y);
                if index == start {
                    builder.begin(at);
                } else {
                    builder.line_to(at);
                }
            }
            builder.close();
        }

        let path: Path = builder.build();
        let mut geometry: VertexBuffers<[f32; 2], u32> = VertexBuffers::new();
        let mut tessellator = FillTessellator::new();
        tessellator
            .tessellate_path(
                &path,
                &options,
                &mut BuffersBuilder::new(&mut geometry, |vertex: FillVertex<'_>| {
                    vertex.position().to_array()
                }),
            )
            .map_err(|_| SceneError::Tessellation)?;

        let mut triangles = Vec::with_capacity(geometry.indices.len() / 3);
        for indices in geometry.indices.as_chunks::<3>().0 {
            let [first, second, third] = indices.map(|index| geometry.vertices[index as usize]);
            triangles.push([first[0], first[1], second[0], second[1], third[0], third[1]]);
        }
        if triangles.is_empty() {
            return Err(SceneError::Empty);
        }

        Ok(bucket(triangles))
    }
}

impl LineLayer {
    pub fn visible_pieces(&self, cells: CellSpan) -> impl Iterator<Item = &Piece> {
        cells.indices().flat_map(move |cell| {
            let range = &self.cells[cell as usize];
            self.pieces[range.start as usize..range.end as usize].iter()
        })
    }

    pub fn piece_points(&self, piece: &Piece) -> &[[f32; 2]] {
        let start = piece.start as usize;
        &self.points[start..start + usize::from(piece.len)]
    }

    fn parse(section: &RawSection<'_>) -> Result<Self, SceneError> {
        let mut points = Vec::with_capacity(section.points.len() / POINT_LEN);
        for chunk in section.points.as_chunks::<POINT_LEN>().0 {
            let [longitude, latitude] = read_point(chunk, 0);
            let [x, y] = model::project(longitude, latitude);
            if !x.is_finite() || !y.is_finite() {
                return Err(SceneError::NonFiniteCoordinate);
            }
            points.push([x, y]);
        }

        let mut pieces = Vec::with_capacity(section.pieces.len() / PIECE_LEN);
        for chunk in section.pieces.as_chunks::<PIECE_LEN>().0 {
            if chunk[7] != 0 {
                return Err(SceneError::BadPiece);
            }
            pieces.push(Piece {
                start: read_u32(chunk, 0),
                len: read_u16(chunk, 4),
                flags: chunk[6],
                length_m: read_u32(chunk, 8),
            });
        }

        let mut cells = Vec::with_capacity(section.cells.len() / CELL_LEN);
        for chunk in section.cells.as_chunks::<CELL_LEN>().0 {
            let start = read_u32(chunk, 0);
            let count = read_u32(chunk, 4);
            let end = start.checked_add(count).ok_or(SceneError::BadCellRange)?;
            cells.push(start..end);
        }

        Ok(Self {
            points,
            pieces,
            cells,
        })
    }

    fn validate(&self, kind: LineKind) -> Result<(), SceneError> {
        if self.cells.len() != (GRID_COLS * GRID_ROWS) as usize {
            return Err(SceneError::BadCellRange);
        }

        let mut next = 0;
        for range in &self.cells {
            if range.start != next || range.end > self.pieces.len() as u32 {
                return Err(SceneError::BadCellRange);
            }
            next = range.end;
        }
        if next != self.pieces.len() as u32 {
            return Err(SceneError::PieceNotInAnyCell);
        }

        for piece in &self.pieces {
            let start = piece.start as usize;
            let end = start
                .checked_add(usize::from(piece.len))
                .ok_or(SceneError::PointCountOverflow)?;
            if end > self.points.len() {
                return Err(SceneError::PointCountOverflow);
            }

            let metadata_valid = match kind {
                LineKind::Borders => piece.flags == 0 && piece.length_m == 0,
                LineKind::Roads => piece.flags & !ROAD_FLAGS_MASK == 0,
            };
            if !metadata_valid {
                return Err(SceneError::BadPiece);
            }
        }

        Ok(())
    }
}

pub fn map_scene() -> Result<&'static MapScene, SceneError> {
    static SCENE: OnceLock<Result<MapScene, SceneError>> = OnceLock::new();
    SCENE
        .get_or_init(|| MapScene::parse(MAP_ASSET))
        .as_ref()
        .map_err(Clone::clone)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum SectionKind {
    LandFinest = 1,
    LandFine = 2,
    LandMiddle = 3,
    LandCoarse = 4,
    Borders = 5,
    Roads = 6,
}

impl SectionKind {
    fn from_u32(value: u32) -> Option<Self> {
        match value {
            1 => Some(Self::LandFinest),
            2 => Some(Self::LandFine),
            3 => Some(Self::LandMiddle),
            4 => Some(Self::LandCoarse),
            5 => Some(Self::Borders),
            6 => Some(Self::Roads),
            _ => None,
        }
    }
}

enum LineKind {
    Borders,
    Roads,
}

struct RawSection<'a> {
    points: &'a [u8],
    pieces: &'a [u8],
    cells: &'a [u8],
}

impl<'a> RawSection<'a> {
    fn parse(bytes: &'a [u8], offset: &mut usize, kind: SectionKind) -> Result<Self, SceneError> {
        let header = take(bytes, offset, SECTION_HEADER_LEN)?;
        if SectionKind::from_u32(read_u32(header, 0)) != Some(kind) {
            return Err(SceneError::MissingSection);
        }

        let points = read_u32(header, 4) as usize;
        let pieces = read_u32(header, 8) as usize;
        let cells = read_u32(header, 12) as usize;
        Ok(Self {
            points: take(
                bytes,
                offset,
                points.checked_mul(POINT_LEN).ok_or(SceneError::Truncated)?,
            )?,
            pieces: take(
                bytes,
                offset,
                pieces.checked_mul(PIECE_LEN).ok_or(SceneError::Truncated)?,
            )?,
            cells: take(
                bytes,
                offset,
                cells.checked_mul(CELL_LEN).ok_or(SceneError::Truncated)?,
            )?,
        })
    }
}

fn parse_header(bytes: &[u8]) -> Result<(), SceneError> {
    if bytes.len() < MAGIC.len() {
        return Err(SceneError::Truncated);
    }
    if bytes[..MAGIC.len()] != MAGIC {
        return Err(SceneError::InvalidMagic);
    }
    if bytes.len() < HEADER_LEN {
        return Err(SceneError::Truncated);
    }
    if read_u32(bytes, 4) != VERSION {
        return Err(SceneError::UnsupportedVersion);
    }

    let stored = [
        read_f32(bytes, 8),
        read_f32(bytes, 12),
        read_f32(bytes, 16),
        read_f32(bytes, 20),
    ];
    let expected = [
        model::MAP_WEST,
        model::MAP_SOUTH,
        model::MAP_EAST,
        model::MAP_NORTH,
    ];
    for (stored, expected) in stored.into_iter().zip(expected) {
        if !stored.is_finite() || (stored - expected).abs() > BBOX_EPSILON {
            return Err(SceneError::BboxMismatch);
        }
    }

    if read_u32(bytes, 24) != GRID_COLS || read_u32(bytes, 28) != GRID_ROWS {
        return Err(SceneError::GridMismatch);
    }
    if read_u32(bytes, 32) != SECTION_COUNT {
        return Err(SceneError::MissingSection);
    }
    Ok(())
}

fn take<'a>(bytes: &'a [u8], offset: &mut usize, len: usize) -> Result<&'a [u8], SceneError> {
    let end = offset.checked_add(len).ok_or(SceneError::Truncated)?;
    let slice = bytes.get(*offset..end).ok_or(SceneError::Truncated)?;
    *offset = end;
    Ok(slice)
}

fn bucket(triangles: Vec<[f32; 6]>) -> LandLayer {
    let mut buckets: Vec<Vec<[f32; 6]>> = vec![Vec::new(); (GRID_COLS * GRID_ROWS) as usize];
    let mut wide = Vec::new();
    for triangle in triangles {
        match cell_of(&triangle) {
            Some(cell) => buckets[cell as usize].push(triangle),
            None => wide.push(triangle),
        }
    }

    let mut sorted = Vec::with_capacity(buckets.iter().map(Vec::len).sum());
    let mut cells = Vec::with_capacity(buckets.len());
    for bucket in buckets {
        let start = sorted.len() as u32;
        sorted.extend(bucket);
        cells.push(start..sorted.len() as u32);
    }
    LandLayer {
        triangles: sorted,
        cells,
        wide,
    }
}

fn cell_of(triangle: &[f32; 6]) -> Option<u32> {
    let [west, _, east, _] = model::mercator_bounds();
    let [min_x, min_y, max_x, max_y] = triangle_bounds(triangle);
    let first_column = column_of(min_x, west, east);
    let last_column = column_of(max_x, west, east);
    let first_row = row_of(min_y);
    let last_row = row_of(max_y);
    if last_column - first_column > 1 || last_row - first_row > 1 {
        return None;
    }

    let column = column_of((triangle[0] + triangle[2] + triangle[4]) / 3.0, west, east);
    let row = row_of((triangle[1] + triangle[3] + triangle[5]) / 3.0);
    Some(row * GRID_COLS + column)
}

fn triangle_bounds(triangle: &[f32; 6]) -> [f32; 4] {
    [
        triangle[0].min(triangle[2]).min(triangle[4]),
        triangle[1].min(triangle[3]).min(triangle[5]),
        triangle[0].max(triangle[2]).max(triangle[4]),
        triangle[1].max(triangle[3]).max(triangle[5]),
    ]
}

fn column_of(x: f32, west: f32, east: f32) -> u32 {
    ((x - west) / (east - west) * GRID_COLS as f32)
        .floor()
        .clamp(0.0, GRID_COLS as f32 - 1.0) as u32
}

fn row_of(y: f32) -> u32 {
    let latitude = model::latitude_of(y);
    ((latitude - model::MAP_SOUTH) / (model::MAP_NORTH - model::MAP_SOUTH) * GRID_ROWS as f32)
        .floor()
        .clamp(0.0, GRID_ROWS as f32 - 1.0) as u32
}

fn read_u32(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(read_array(bytes, offset))
}

fn read_u16(bytes: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([bytes[offset], bytes[offset + 1]])
}

fn read_f32(bytes: &[u8], offset: usize) -> f32 {
    f32::from_le_bytes(read_array(bytes, offset))
}

fn read_point(bytes: &[u8], offset: usize) -> [f32; 2] {
    [read_f32(bytes, offset), read_f32(bytes, offset + 4)]
}

fn read_array(bytes: &[u8], offset: usize) -> [u8; 4] {
    [
        bytes[offset],
        bytes[offset + 1],
        bytes[offset + 2],
        bytes[offset + 3],
    ]
}
