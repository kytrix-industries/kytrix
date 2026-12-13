use std::ops::{Add, AddAssign, Div, Mul, Neg, Sub, SubAssign};

use bytemuck::{Pod, Zeroable};

#[repr(transparent)]
#[derive(Clone, Copy, Debug, Default, PartialEq, PartialOrd, Pod, Zeroable)]
pub struct LogicalPx(pub f32);

macro_rules! impl_px_ops {
    ($(bin $tr:ident :: $fn:ident($rhs:ty) => |$a:ident, $b:ident| $e:expr;)* $(assign $atr:ident :: $afn:ident => $op:tt;)*) => {
        $(impl $tr<$rhs> for LogicalPx { type Output = Self; fn $fn(self, $b: $rhs) -> Self { let $a = self.0; Self($e) } })*
        $(impl $atr for LogicalPx { fn $afn(&mut self, r: Self) { self.0 $op r.0; } })*
    };
}

impl_px_ops! {
    bin Add::add(Self) => |a, b| a + b.0;
    bin Sub::sub(Self) => |a, b| a - b.0;
    bin Mul::mul(f32) => |a, b| a * b;
    bin Div::div(f32) => |a, b| a / b;
    assign AddAssign::add_assign => +=;
    assign SubAssign::sub_assign => -=;
}
impl Neg for LogicalPx {
    type Output = Self;
    fn neg(self) -> Self {
        Self(-self.0)
    }
}

pub const fn px(value: f32) -> LogicalPx {
    LogicalPx(value)
}

#[inline(always)]
pub(crate) fn fin_f32(v: f32, fb: f32) -> f32 {
    if v.is_finite() { v } else { fb }
}
#[inline(always)]
pub(crate) fn nn_f32(v: f32) -> f32 {
    if v.is_finite() && v > 0.0 { v } else { 0.0 }
}

impl LogicalPx {
    pub const ZERO: Self = Self(0.0);
    pub const fn value(self) -> f32 {
        self.0
    }
    pub fn is_finite(self) -> bool {
        self.0.is_finite()
    }
    pub fn max(self, o: Self) -> Self {
        Self(self.0.max(o.0))
    }
    pub fn min(self, o: Self) -> Self {
        Self(self.0.min(o.0))
    }
    pub fn clamp(self, min: Self, max: Self) -> Self {
        let (a, b) = (
            fin_f32(min.0, f32::NEG_INFINITY),
            fin_f32(max.0, f32::INFINITY),
        );
        let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
        Self(fin_f32(self.0, lo).clamp(lo, hi))
    }
}

#[repr(transparent)]
#[derive(Clone, Copy, Debug, PartialEq, PartialOrd, Pod, Zeroable)]
pub struct ScaleFactor(f32);

impl Default for ScaleFactor {
    fn default() -> Self {
        Self::ONE
    }
}

impl ScaleFactor {
    pub const ONE: Self = Self(1.0);
    pub fn new(f: f32) -> Self {
        if f.is_finite() && f > 0.0 {
            Self(f.clamp(0.25, 16.0))
        } else {
            Self::ONE
        }
    }
    pub const fn factor(self) -> f32 {
        self.0
    }
    pub const fn value(self) -> f32 {
        self.0
    }
    pub fn snap_rect(self, rect: LogicalRect) -> ([f32; 4], [i32; 4]) {
        if rect.is_empty() {
            return ([0.0; 4], [0; 4]);
        }
        let s = f64::from(self.0);
        snap_box_edges(
            f64::from(rect.origin.x.0) * s,
            f64::from(rect.origin.y.0) * s,
            (f64::from(rect.origin.x.0) + f64::from(rect.size.width.0)) * s,
            (f64::from(rect.origin.y.0) + f64::from(rect.size.height.0)) * s,
        )
    }
}

pub(crate) fn snap_box_edges(x0: f64, y0: f64, x1: f64, y1: f64) -> ([f32; 4], [i32; 4]) {
    let c = [x0.round(), y0.round(), x1.round(), y1.round()];
    if !c.into_iter().all(f64::is_finite) {
        return ([0.0; 4], [0; 4]);
    }
    let cl = |v: f64| v.clamp(f64::from(i32::MIN / 2), f64::from(i32::MAX / 2)) as i32;
    let (ix0, iy0) = (cl(c[0]), cl(c[1]));
    let (ix1, iy1) = (cl(c[2]).max(ix0), cl(c[3]).max(iy0));
    (
        [
            ix0 as f32,
            iy0 as f32,
            (i64::from(ix1) - i64::from(ix0)) as f32,
            (i64::from(iy1) - i64::from(iy0)) as f32,
        ],
        [ix0, iy0, ix1, iy1],
    )
}

macro_rules! impl_vec2 {
    ($t:ident, $c:ty, $x:ident, $y:ident, $z:expr) => {
        #[repr(C)]
        #[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
        pub struct $t {
            pub $x: $c,
            pub $y: $c,
        }
        impl $t {
            pub const ZERO: Self = Self { $x: $z, $y: $z };
            pub const fn new($x: $c, $y: $c) -> Self {
                Self { $x, $y }
            }
            pub fn is_finite(self) -> bool {
                self.$x.is_finite() && self.$y.is_finite()
            }
        }
    };
}

macro_rules! impl_vec_ops {
    ($t:ty) => {
        impl Add for $t {
            type Output = Self;
            fn add(self, r: Self) -> Self {
                Self::new(self.x + r.x, self.y + r.y)
            }
        }
        impl Sub for $t {
            type Output = Self;
            fn sub(self, r: Self) -> Self {
                Self::new(self.x - r.x, self.y - r.y)
            }
        }
    };
}

impl_vec2!(Vec2, f32, x, y, 0.0);
impl_vec_ops!(Vec2);
impl Vec2 {
    pub const ONE: Self = Self { x: 1.0, y: 1.0 };
    pub fn length(self) -> f32 {
        self.x.hypot(self.y)
    }
}

impl_vec2!(LogicalPoint, LogicalPx, x, y, LogicalPx::ZERO);
impl_vec_ops!(LogicalPoint);

impl_vec2!(LogicalSize, LogicalPx, width, height, LogicalPx::ZERO);
impl LogicalSize {
    pub fn is_empty(self) -> bool {
        !self.is_finite() || self.width.0 <= 0.0 || self.height.0 <= 0.0
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct LogicalRect {
    pub origin: LogicalPoint,
    pub size: LogicalSize,
}

impl LogicalRect {
    pub const ZERO: Self = Self {
        origin: LogicalPoint::ZERO,
        size: LogicalSize::ZERO,
    };
    pub const fn new(x: LogicalPx, y: LogicalPx, width: LogicalPx, height: LogicalPx) -> Self {
        Self {
            origin: LogicalPoint::new(x, y),
            size: LogicalSize::new(width, height),
        }
    }
    pub fn right(self) -> LogicalPx {
        self.origin.x + self.size.width
    }
    pub fn bottom(self) -> LogicalPx {
        self.origin.y + self.size.height
    }
    pub fn center(self) -> LogicalPoint {
        LogicalPoint::new(
            px(self.origin.x.0 + self.size.width.0 * 0.5),
            px(self.origin.y.0 + self.size.height.0 * 0.5),
        )
    }
    pub fn is_finite(self) -> bool {
        self.origin.is_finite()
            && self.size.is_finite()
            && (self.origin.x.0 + self.size.width.0).is_finite()
            && (self.origin.y.0 + self.size.height.0).is_finite()
    }
    pub fn is_empty(self) -> bool {
        !self.is_finite() || self.size.width.0 <= 0.0 || self.size.height.0 <= 0.0
    }
    pub fn contains(self, p: LogicalPoint) -> bool {
        !self.is_empty()
            && p.is_finite()
            && p.x >= self.origin.x
            && p.y >= self.origin.y
            && p.x < self.right()
            && p.y < self.bottom()
    }
}

macro_rules! define_quad4 {
    ($name:ident: $a:ident, $b:ident, $c:ident, $d:ident) => {
        #[repr(C)]
        #[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
        pub struct $name {
            pub $a: LogicalPx,
            pub $b: LogicalPx,
            pub $c: LogicalPx,
            pub $d: LogicalPx,
        }
        impl $name {
            pub const ZERO: Self = Self::all(LogicalPx::ZERO);
            pub const fn all(v: LogicalPx) -> Self {
                Self::new(v, v, v, v)
            }
            pub const fn new($a: LogicalPx, $b: LogicalPx, $c: LogicalPx, $d: LogicalPx) -> Self {
                Self { $a, $b, $c, $d }
            }
        }
    };
}

define_quad4!(LogicalEdges: left, top, right, bottom);
impl LogicalEdges {
    pub const fn xy(h: LogicalPx, v: LogicalPx) -> Self {
        Self::new(h, v, h, v)
    }
}

define_quad4!(CornerRadii: top_left, top_right, bottom_right, bottom_left);
impl CornerRadii {
    pub fn is_zero(self) -> bool {
        self.to_array() == [0.0; 4]
    }
    pub fn to_array(self) -> [f32; 4] {
        [
            self.top_left.0,
            self.top_right.0,
            self.bottom_right.0,
            self.bottom_left.0,
        ]
        .map(nn_f32)
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct Affine2D {
    pub m00: f32,
    pub m01: f32,
    pub m10: f32,
    pub m11: f32,
    pub tx: f32,
    pub ty: f32,
}

impl Default for Affine2D {
    fn default() -> Self {
        Self::IDENTITY
    }
}

impl Affine2D {
    pub const IDENTITY: Self = Self {
        m00: 1.0,
        m01: 0.0,
        m10: 0.0,
        m11: 1.0,
        tx: 0.0,
        ty: 0.0,
    };
    pub const fn translate(tx: f32, ty: f32) -> Self {
        Self {
            tx,
            ty,
            ..Self::IDENTITY
        }
    }
    pub const fn scale(sx: f32, sy: f32) -> Self {
        Self {
            m00: sx,
            m11: sy,
            ..Self::IDENTITY
        }
    }
    pub fn rotate(rad: f32) -> Self {
        let (s, c) = rad.sin_cos();
        Self {
            m00: c,
            m01: s,
            m10: -s,
            m11: c,
            ..Self::IDENTITY
        }
    }
    pub fn then(self, n: Self) -> Self {
        Self {
            m00: n.m00 * self.m00 + n.m10 * self.m01,
            m01: n.m01 * self.m00 + n.m11 * self.m01,
            m10: n.m00 * self.m10 + n.m10 * self.m11,
            m11: n.m01 * self.m10 + n.m11 * self.m11,
            tx: n.m00 * self.tx + n.m10 * self.ty + n.tx,
            ty: n.m01 * self.tx + n.m11 * self.ty + n.ty,
        }
    }
    pub fn is_identity(self) -> bool {
        self == Self::IDENTITY
    }
    pub fn is_finite(self) -> bool {
        [self.m00, self.m01, self.m10, self.m11, self.tx, self.ty]
            .into_iter()
            .all(f32::is_finite)
    }
    pub fn transform_xy(self, x: f32, y: f32) -> [f32; 2] {
        [
            self.m00 * x + self.m10 * y + self.tx,
            self.m01 * x + self.m11 * y + self.ty,
        ]
    }
    pub fn transform_point(self, p: LogicalPoint) -> LogicalPoint {
        let [x, y] = self.transform_xy(p.x.0, p.y.0);
        LogicalPoint::new(px(x), px(y))
    }
    pub fn transform_rect(self, r: LogicalRect) -> LogicalRect {
        if r.is_empty() || !self.is_finite() {
            return LogicalRect::ZERO;
        }
        let (x0, y0, x1, y1) = (r.origin.x.0, r.origin.y.0, r.right().0, r.bottom().0);
        let pts = [(x0, y0), (x1, y0), (x0, y1), (x1, y1)].map(|(x, y)| self.transform_xy(x, y));
        if pts.iter().any(|p| !p[0].is_finite() || !p[1].is_finite()) {
            return LogicalRect::ZERO;
        }
        let (mn_x, mx_x) = pts
            .iter()
            .fold((f32::INFINITY, f32::NEG_INFINITY), |(a, b), p| {
                (a.min(p[0]), b.max(p[0]))
            });
        let (mn_y, mx_y) = pts
            .iter()
            .fold((f32::INFINITY, f32::NEG_INFINITY), |(a, b), p| {
                (a.min(p[1]), b.max(p[1]))
            });
        LogicalRect::new(px(mn_x), px(mn_y), px(mx_x - mn_x), px(mx_y - mn_y))
    }
    pub fn inverse(self) -> Option<Self> {
        let [a, b, c, d, tx, ty] =
            [self.m00, self.m01, self.m10, self.m11, self.tx, self.ty].map(f64::from);
        let det = a * d - b * c;
        if !det.is_finite() || det.abs() <= 1e-12 {
            return None;
        }
        let inv = 1.0 / det;
        let (m00, m01, m10, m11) = (d * inv, -b * inv, -c * inv, a * inv);
        let out = Self {
            m00: m00 as f32,
            m01: m01 as f32,
            m10: m10 as f32,
            m11: m11 as f32,
            tx: -(m00 * tx + m10 * ty) as f32,
            ty: -(m01 * tx + m11 * ty) as f32,
        };
        out.is_finite().then_some(out)
    }
}

pub fn snap_hairline_px(v: f32, dpr: f32) -> f32 {
    let v = nn_f32(v);
    let s = ScaleFactor::new(dpr).value();
    if v == 0.0 || (s - 1.0).abs() <= 1e-4 {
        v
    } else if v <= 1.05 {
        (v * s).floor().max(1.0)
    } else {
        (v * s).round().max(1.0)
    }
}

pub fn scale_logical_length(v: f32, dpr: f32) -> f32 {
    let v = fin_f32(v, 0.0);
    let s = ScaleFactor::new(dpr).value();
    if v == 0.0 || (s - 1.0).abs() <= 1e-4 {
        return v;
    }
    let m = v.abs();
    v.signum()
        * if m <= 1.05 {
            (m * s).floor().max(1.0)
        } else {
            (m * s).round()
        }
}

pub fn normalize_corner_radii(radii: [f32; 4], width: f32, height: f32) -> [f32; 4] {
    let (w, h) = (f64::from(nn_f32(width)), f64::from(nn_f32(height)));
    if w <= 0.0 || h <= 0.0 {
        return [0.0; 4];
    }
    let r = radii.map(|v| f64::from(nn_f32(v)));
    let s = [
        (r[0] + r[1], w),
        (r[2] + r[3], w),
        (r[0] + r[3], h),
        (r[1] + r[2], h),
    ]
    .into_iter()
    .fold(
        1.0f64,
        |acc, (sum, side)| {
            if sum > side { acc.min(side / sum) } else { acc }
        },
    );
    r.map(|v| (v * s) as f32)
}

pub fn sd_rounded_rect(p: [f32; 2], half_size: [f32; 2], radii: [f32; 4]) -> f32 {
    let (hw, hh) = (nn_f32(half_size[0]), nn_f32(half_size[1]));
    let nr = normalize_corner_radii(radii, hw * 2.0, hh * 2.0);
    let r = nr[usize::from(p[0] > 0.0) ^ (usize::from(p[1] > 0.0) * 3)];
    let (qx, qy) = (p[0].abs() - hw + r, p[1].abs() - hh + r);
    qx.max(qy).min(0.0) + qx.max(0.0).hypot(qy.max(0.0)) - r
}
