use std::ops::{Add, AddAssign, Div, Mul, Neg, Sub, SubAssign};

use bytemuck::{Pod, Zeroable};

#[repr(transparent)]
#[derive(Clone, Copy, Debug, Default, PartialEq, PartialOrd, Pod, Zeroable)]
pub struct LogicalPx(pub f32);

#[repr(transparent)]
#[derive(Clone, Copy, Debug, Default, PartialEq, PartialOrd, Pod, Zeroable)]
pub struct PhysicalPx(pub f32);

#[repr(transparent)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Pod, Zeroable)]
pub struct DevicePx(pub i32);

#[repr(transparent)]
#[derive(Clone, Copy, Debug, PartialEq, PartialOrd, Pod, Zeroable)]
pub struct ScaleFactor(f32);

impl Default for ScaleFactor {
    fn default() -> Self {
        Self::ONE
    }
}

pub const fn px(value: f32) -> LogicalPx {
    LogicalPx(value)
}

pub const fn phys(value: f32) -> PhysicalPx {
    PhysicalPx(value)
}

pub const fn dp(value: i32) -> DevicePx {
    DevicePx(value)
}

impl LogicalPx {
    pub const ZERO: Self = Self(0.0);

    pub const fn value(self) -> f32 {
        self.0
    }

    pub fn is_finite(self) -> bool {
        self.0.is_finite()
    }

    pub fn abs(self) -> Self {
        Self(self.0.abs())
    }

    pub fn max(self, other: Self) -> Self {
        Self(self.0.max(other.0))
    }

    pub fn min(self, other: Self) -> Self {
        Self(self.0.min(other.0))
    }

    pub fn clamp(self, min: Self, max: Self) -> Self {
        Self(self.0.clamp(min.0, max.0))
    }

    pub fn round(self) -> Self {
        Self(self.0.round())
    }

    pub fn floor(self) -> Self {
        Self(self.0.floor())
    }

    pub fn ceil(self) -> Self {
        Self(self.0.ceil())
    }
}

impl Add for LogicalPx {
    type Output = Self;
    fn add(self, rhs: Self) -> Self {
        Self(self.0 + rhs.0)
    }
}

impl AddAssign for LogicalPx {
    fn add_assign(&mut self, rhs: Self) {
        self.0 += rhs.0;
    }
}

impl Sub for LogicalPx {
    type Output = Self;
    fn sub(self, rhs: Self) -> Self {
        Self(self.0 - rhs.0)
    }
}

impl SubAssign for LogicalPx {
    fn sub_assign(&mut self, rhs: Self) {
        self.0 -= rhs.0;
    }
}

impl Mul<f32> for LogicalPx {
    type Output = Self;
    fn mul(self, rhs: f32) -> Self {
        Self(self.0 * rhs)
    }
}

impl Div<f32> for LogicalPx {
    type Output = Self;
    fn div(self, rhs: f32) -> Self {
        Self(self.0 / rhs)
    }
}

impl Neg for LogicalPx {
    type Output = Self;
    fn neg(self) -> Self {
        Self(-self.0)
    }
}

impl PhysicalPx {
    pub const ZERO: Self = Self(0.0);

    pub const fn value(self) -> f32 {
        self.0
    }

    pub fn is_finite(self) -> bool {
        self.0.is_finite()
    }

    pub fn max(self, other: Self) -> Self {
        Self(self.0.max(other.0))
    }

    pub fn min(self, other: Self) -> Self {
        Self(self.0.min(other.0))
    }

    pub fn round_device(self) -> DevicePx {
        DevicePx(self.0.round() as i32)
    }

    pub fn floor_device(self) -> DevicePx {
        DevicePx(self.0.floor() as i32)
    }

    pub fn ceil_device(self) -> DevicePx {
        DevicePx(self.0.ceil() as i32)
    }
}

impl Add for PhysicalPx {
    type Output = Self;
    fn add(self, rhs: Self) -> Self {
        Self(self.0 + rhs.0)
    }
}

impl Sub for PhysicalPx {
    type Output = Self;
    fn sub(self, rhs: Self) -> Self {
        Self(self.0 - rhs.0)
    }
}

impl Mul<f32> for PhysicalPx {
    type Output = Self;
    fn mul(self, rhs: f32) -> Self {
        Self(self.0 * rhs)
    }
}

impl Div<f32> for PhysicalPx {
    type Output = Self;
    fn div(self, rhs: f32) -> Self {
        Self(self.0 / rhs)
    }
}

impl Neg for PhysicalPx {
    type Output = Self;
    fn neg(self) -> Self {
        Self(-self.0)
    }
}

impl DevicePx {
    pub const ZERO: Self = Self(0);

    pub const fn value(self) -> i32 {
        self.0
    }

    pub fn as_u32(self) -> u32 {
        self.0.max(0) as u32
    }

    pub fn saturating_add(self, other: Self) -> Self {
        Self(self.0.saturating_add(other.0))
    }

    pub fn saturating_sub(self, other: Self) -> Self {
        Self(self.0.saturating_sub(other.0))
    }
}

impl Add for DevicePx {
    type Output = Self;
    fn add(self, rhs: Self) -> Self {
        Self(self.0.saturating_add(rhs.0))
    }
}

impl Sub for DevicePx {
    type Output = Self;
    fn sub(self, rhs: Self) -> Self {
        Self(self.0.saturating_sub(rhs.0))
    }
}

impl ScaleFactor {
    pub const ONE: Self = Self(1.0);

    pub fn new(factor: f32) -> Self {
        if factor.is_finite() && factor > 0.0 {
            Self(factor.clamp(0.25, 16.0))
        } else {
            Self::ONE
        }
    }

    pub const fn factor(self) -> f32 {
        self.0
    }

    pub fn to_physical(self, value: LogicalPx) -> PhysicalPx {
        PhysicalPx(value.0 * self.0)
    }

    pub fn to_logical(self, value: PhysicalPx) -> LogicalPx {
        LogicalPx(value.0 / self.0)
    }

    pub fn to_physical_point(self, point: LogicalPoint) -> PhysicalPoint {
        PhysicalPoint::new(self.to_physical(point.x), self.to_physical(point.y))
    }

    pub fn to_logical_point(self, point: PhysicalPoint) -> LogicalPoint {
        LogicalPoint::new(self.to_logical(point.x), self.to_logical(point.y))
    }

    pub fn to_physical_size(self, size: LogicalSize) -> PhysicalSize {
        PhysicalSize::new(self.to_physical(size.width), self.to_physical(size.height))
    }

    pub fn to_device_size(self, size: LogicalSize) -> DeviceSize {
        DeviceSize::new(
            (size.width.0 * self.0).round().max(0.0) as u32,
            (size.height.0 * self.0).round().max(0.0) as u32,
        )
    }

    pub fn snap_rect(self, rect: LogicalRect) -> (PhysicalRect, DeviceRect) {
        let x0 = (rect.origin.x.0 * self.0).round();
        let y0 = (rect.origin.y.0 * self.0).round();
        let x1 = ((rect.origin.x.0 + rect.size.width.0) * self.0).round();
        let y1 = ((rect.origin.y.0 + rect.size.height.0) * self.0).round();
        let ix0 = x0 as i32;
        let iy0 = y0 as i32;
        let ix1 = (x1 as i32).max(ix0);
        let iy1 = (y1 as i32).max(iy0);
        let phys_rect = PhysicalRect::new(
            phys(ix0 as f32),
            phys(iy0 as f32),
            phys((ix1 - ix0) as f32),
            phys((iy1 - iy0) as f32),
        );
        let dev_rect = DeviceRect::new(dp(ix0), dp(iy0), dp(ix1), dp(iy1));
        (phys_rect, dev_rect)
    }

    pub fn is_integral(self) -> bool {
        (self.0 - self.0.round()).abs() <= 1e-4
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct Vec2 {
    pub x: f32,
    pub y: f32,
}

impl ScaleFactor {
    pub const fn value(self) -> f32 {
        self.0
    }
}

impl Vec2 {
    pub const ZERO: Self = Self { x: 0.0, y: 0.0 };
    pub const ONE: Self = Self { x: 1.0, y: 1.0 };

    pub const fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }

    pub fn is_finite(self) -> bool {
        self.x.is_finite() && self.y.is_finite()
    }

    pub fn length(self) -> f32 {
        self.x.hypot(self.y)
    }
}

impl Add for Vec2 {
    type Output = Self;
    fn add(self, rhs: Self) -> Self {
        Self {
            x: self.x + rhs.x,
            y: self.y + rhs.y,
        }
    }
}

impl Sub for Vec2 {
    type Output = Self;
    fn sub(self, rhs: Self) -> Self {
        Self {
            x: self.x - rhs.x,
            y: self.y - rhs.y,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct LogicalPoint {
    pub x: LogicalPx,
    pub y: LogicalPx,
}

impl LogicalPoint {
    pub const ZERO: Self = Self {
        x: LogicalPx::ZERO,
        y: LogicalPx::ZERO,
    };

    pub const fn new(x: LogicalPx, y: LogicalPx) -> Self {
        Self { x, y }
    }

    pub fn is_finite(self) -> bool {
        self.x.is_finite() && self.y.is_finite()
    }

    pub fn distance(self, other: Self) -> f32 {
        (self.x.0 - other.x.0).hypot(self.y.0 - other.y.0)
    }
}

impl Add for LogicalPoint {
    type Output = Self;
    fn add(self, rhs: Self) -> Self {
        Self::new(self.x + rhs.x, self.y + rhs.y)
    }
}

impl AddAssign for LogicalPoint {
    fn add_assign(&mut self, rhs: Self) {
        self.x += rhs.x;
        self.y += rhs.y;
    }
}

impl Sub for LogicalPoint {
    type Output = Self;
    fn sub(self, rhs: Self) -> Self {
        Self::new(self.x - rhs.x, self.y - rhs.y)
    }
}

impl Neg for LogicalPoint {
    type Output = Self;
    fn neg(self) -> Self {
        Self::new(-self.x, -self.y)
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct LogicalSize {
    pub width: LogicalPx,
    pub height: LogicalPx,
}

impl LogicalSize {
    pub const ZERO: Self = Self {
        width: LogicalPx::ZERO,
        height: LogicalPx::ZERO,
    };

    pub const fn new(width: LogicalPx, height: LogicalPx) -> Self {
        Self { width, height }
    }

    pub fn is_finite(self) -> bool {
        self.width.is_finite() && self.height.is_finite()
    }

    pub fn is_empty(self) -> bool {
        self.width.0 <= 0.0 || self.height.0 <= 0.0 || !self.is_finite()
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

    pub const fn from_origin_size(origin: LogicalPoint, size: LogicalSize) -> Self {
        Self { origin, size }
    }

    pub fn left(self) -> LogicalPx {
        self.origin.x
    }

    pub fn top(self) -> LogicalPx {
        self.origin.y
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
        self.origin.is_finite() && self.size.is_finite()
    }

    pub fn is_empty(self) -> bool {
        !self.is_finite() || self.size.width.0 <= 0.0 || self.size.height.0 <= 0.0
    }

    pub fn contains(self, point: LogicalPoint) -> bool {
        if self.is_empty() || !point.is_finite() {
            return false;
        }
        point.x >= self.origin.x
            && point.y >= self.origin.y
            && point.x < self.right()
            && point.y < self.bottom()
    }

    pub fn translate(self, delta: LogicalPoint) -> Self {
        Self::from_origin_size(self.origin + delta, self.size)
    }

    pub fn inset(self, edges: LogicalEdges) -> Self {
        let w = (self.size.width.0 - edges.left.0 - edges.right.0).max(0.0);
        let h = (self.size.height.0 - edges.top.0 - edges.bottom.0).max(0.0);
        Self::new(
            self.origin.x + edges.left,
            self.origin.y + edges.top,
            px(w),
            px(h),
        )
    }

    pub fn outset(self, amount: LogicalPx) -> Self {
        let a = amount.0.max(0.0);
        Self::new(
            px(self.origin.x.0 - a),
            px(self.origin.y.0 - a),
            px(self.size.width.0 + a * 2.0),
            px(self.size.height.0 + a * 2.0),
        )
    }

    pub fn intersect(self, other: Self) -> Self {
        if self.is_empty() || other.is_empty() {
            return Self::ZERO;
        }
        let x0 = self.origin.x.0.max(other.origin.x.0);
        let y0 = self.origin.y.0.max(other.origin.y.0);
        let x1 = self.right().0.min(other.right().0);
        let y1 = self.bottom().0.min(other.bottom().0);
        if x1 <= x0 || y1 <= y0 {
            Self::ZERO
        } else {
            Self::new(px(x0), px(y0), px(x1 - x0), px(y1 - y0))
        }
    }

    pub fn intersects(self, other: Self) -> bool {
        !self.intersect(other).is_empty()
    }

    pub fn union(self, other: Self) -> Self {
        if self.is_empty() {
            return if other.is_empty() { Self::ZERO } else { other };
        }
        if other.is_empty() {
            return self;
        }
        let x0 = self.origin.x.0.min(other.origin.x.0);
        let y0 = self.origin.y.0.min(other.origin.y.0);
        let x1 = self.right().0.max(other.right().0);
        let y1 = self.bottom().0.max(other.bottom().0);
        Self::new(px(x0), px(y0), px(x1 - x0), px(y1 - y0))
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct LogicalEdges {
    pub left: LogicalPx,
    pub top: LogicalPx,
    pub right: LogicalPx,
    pub bottom: LogicalPx,
}

impl LogicalEdges {
    pub const ZERO: Self = Self {
        left: LogicalPx::ZERO,
        top: LogicalPx::ZERO,
        right: LogicalPx::ZERO,
        bottom: LogicalPx::ZERO,
    };

    pub const fn all(value: LogicalPx) -> Self {
        Self {
            left: value,
            top: value,
            right: value,
            bottom: value,
        }
    }

    pub const fn new(left: LogicalPx, top: LogicalPx, right: LogicalPx, bottom: LogicalPx) -> Self {
        Self {
            left,
            top,
            right,
            bottom,
        }
    }

    pub const fn xy(horizontal: LogicalPx, vertical: LogicalPx) -> Self {
        Self {
            left: horizontal,
            top: vertical,
            right: horizontal,
            bottom: vertical,
        }
    }

    pub fn max_side(self) -> LogicalPx {
        self.left.max(self.top).max(self.right).max(self.bottom)
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct CornerRadii {
    pub top_left: LogicalPx,
    pub top_right: LogicalPx,
    pub bottom_right: LogicalPx,
    pub bottom_left: LogicalPx,
}

impl CornerRadii {
    pub const ZERO: Self = Self {
        top_left: LogicalPx::ZERO,
        top_right: LogicalPx::ZERO,
        bottom_right: LogicalPx::ZERO,
        bottom_left: LogicalPx::ZERO,
    };

    pub const fn all(radius: LogicalPx) -> Self {
        Self {
            top_left: radius,
            top_right: radius,
            bottom_right: radius,
            bottom_left: radius,
        }
    }

    pub const fn new(
        top_left: LogicalPx,
        top_right: LogicalPx,
        bottom_right: LogicalPx,
        bottom_left: LogicalPx,
    ) -> Self {
        Self {
            top_left,
            top_right,
            bottom_right,
            bottom_left,
        }
    }

    pub fn is_zero(self) -> bool {
        self.top_left.0 <= 0.0
            && self.top_right.0 <= 0.0
            && self.bottom_right.0 <= 0.0
            && self.bottom_left.0 <= 0.0
    }

    pub fn to_array(self) -> [f32; 4] {
        [
            self.top_left.0.max(0.0),
            self.top_right.0.max(0.0),
            self.bottom_right.0.max(0.0),
            self.bottom_left.0.max(0.0),
        ]
    }

    pub fn to_physical_array(self, scale: ScaleFactor) -> [f32; 4] {
        let s = scale.factor();
        [
            self.top_left.0.max(0.0) * s,
            self.top_right.0.max(0.0) * s,
            self.bottom_right.0.max(0.0) * s,
            self.bottom_left.0.max(0.0) * s,
        ]
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct PhysicalPoint {
    pub x: PhysicalPx,
    pub y: PhysicalPx,
}

impl PhysicalPoint {
    pub const ZERO: Self = Self {
        x: PhysicalPx::ZERO,
        y: PhysicalPx::ZERO,
    };

    pub const fn new(x: PhysicalPx, y: PhysicalPx) -> Self {
        Self { x, y }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct PhysicalSize {
    pub width: PhysicalPx,
    pub height: PhysicalPx,
}

impl PhysicalSize {
    pub const ZERO: Self = Self {
        width: PhysicalPx::ZERO,
        height: PhysicalPx::ZERO,
    };

    pub const fn new(width: PhysicalPx, height: PhysicalPx) -> Self {
        Self { width, height }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct PhysicalRect {
    pub origin: PhysicalPoint,
    pub size: PhysicalSize,
}

impl PhysicalRect {
    pub const ZERO: Self = Self {
        origin: PhysicalPoint::ZERO,
        size: PhysicalSize::ZERO,
    };

    pub const fn new(x: PhysicalPx, y: PhysicalPx, width: PhysicalPx, height: PhysicalPx) -> Self {
        Self {
            origin: PhysicalPoint::new(x, y),
            size: PhysicalSize::new(width, height),
        }
    }

    pub fn right(self) -> PhysicalPx {
        self.origin.x + self.size.width
    }

    pub fn bottom(self) -> PhysicalPx {
        self.origin.y + self.size.height
    }

    pub fn is_empty(self) -> bool {
        self.size.width.0 <= 0.0 || self.size.height.0 <= 0.0
    }

    pub fn to_array(self) -> [f32; 4] {
        [
            self.origin.x.0,
            self.origin.y.0,
            self.size.width.0,
            self.size.height.0,
        ]
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct DeviceSize {
    pub width: u32,
    pub height: u32,
}

impl DeviceSize {
    pub const ZERO: Self = Self {
        width: 0,
        height: 0,
    };

    pub const fn new(width: u32, height: u32) -> Self {
        Self { width, height }
    }

    pub const fn is_empty(self) -> bool {
        self.width == 0 || self.height == 0
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct DeviceRect {
    pub x0: DevicePx,
    pub y0: DevicePx,
    pub x1: DevicePx,
    pub y1: DevicePx,
}

impl DeviceRect {
    pub const EMPTY: Self = Self {
        x0: DevicePx::ZERO,
        y0: DevicePx::ZERO,
        x1: DevicePx::ZERO,
        y1: DevicePx::ZERO,
    };

    pub fn new(x0: DevicePx, y0: DevicePx, x1: DevicePx, y1: DevicePx) -> Self {
        Self {
            x0,
            y0,
            x1: x1.max(x0),
            y1: y1.max(y0),
        }
    }

    pub fn from_origin_size(x: DevicePx, y: DevicePx, width: i32, height: i32) -> Self {
        let w = width.max(0);
        let h = height.max(0);
        Self {
            x0: x,
            y0: y,
            x1: DevicePx(x.0.saturating_add(w)),
            y1: DevicePx(y.0.saturating_add(h)),
        }
    }

    pub fn from_size(size: DeviceSize) -> Self {
        Self::new(
            dp(0),
            dp(0),
            dp(size.width.min(i32::MAX as u32) as i32),
            dp(size.height.min(i32::MAX as u32) as i32),
        )
    }

    pub fn width(self) -> DevicePx {
        DevicePx(self.x1.0.saturating_sub(self.x0.0).max(0))
    }

    pub fn height(self) -> DevicePx {
        DevicePx(self.y1.0.saturating_sub(self.y0.0).max(0))
    }

    pub fn is_empty(self) -> bool {
        self.x1 <= self.x0 || self.y1 <= self.y0
    }

    pub fn intersect(self, other: Self) -> Self {
        if self.is_empty() || other.is_empty() {
            return Self::EMPTY;
        }
        let x0 = self.x0.max(other.x0);
        let y0 = self.y0.max(other.y0);
        let x1 = self.x1.min(other.x1);
        let y1 = self.y1.min(other.y1);
        if x1 <= x0 || y1 <= y0 {
            Self::EMPTY
        } else {
            Self { x0, y0, x1, y1 }
        }
    }

    pub fn union(self, other: Self) -> Self {
        if self.is_empty() {
            return if other.is_empty() { Self::EMPTY } else { other };
        }
        if other.is_empty() {
            return self;
        }
        Self {
            x0: self.x0.min(other.x0),
            y0: self.y0.min(other.y0),
            x1: self.x1.max(other.x1),
            y1: self.y1.max(other.y1),
        }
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
            m00: 1.0,
            m01: 0.0,
            m10: 0.0,
            m11: 1.0,
            tx,
            ty,
        }
    }

    pub const fn scale(sx: f32, sy: f32) -> Self {
        Self {
            m00: sx,
            m01: 0.0,
            m10: 0.0,
            m11: sy,
            tx: 0.0,
            ty: 0.0,
        }
    }

    pub fn scale_about(sx: f32, sy: f32, pivot: [f32; 2]) -> Self {
        Self::translate(-pivot[0], -pivot[1])
            .then(Self::scale(sx, sy))
            .then(Self::translate(pivot[0], pivot[1]))
    }

    pub fn rotate(radians: f32) -> Self {
        let (sin, cos) = radians.sin_cos();
        Self {
            m00: cos,
            m01: sin,
            m10: -sin,
            m11: cos,
            tx: 0.0,
            ty: 0.0,
        }
    }

    pub fn rotate_about(radians: f32, pivot: [f32; 2]) -> Self {
        Self::translate(-pivot[0], -pivot[1])
            .then(Self::rotate(radians))
            .then(Self::translate(pivot[0], pivot[1]))
    }

    pub fn then(self, next: Self) -> Self {
        Self {
            m00: next.m00 * self.m00 + next.m10 * self.m01,
            m01: next.m01 * self.m00 + next.m11 * self.m01,
            m10: next.m00 * self.m10 + next.m10 * self.m11,
            m11: next.m01 * self.m10 + next.m11 * self.m11,
            tx: next.m00 * self.tx + next.m10 * self.ty + next.tx,
            ty: next.m01 * self.tx + next.m11 * self.ty + next.ty,
        }
    }

    pub fn is_identity(self) -> bool {
        self == Self::IDENTITY
    }

    pub fn is_finite(self) -> bool {
        self.m00.is_finite()
            && self.m01.is_finite()
            && self.m10.is_finite()
            && self.m11.is_finite()
            && self.tx.is_finite()
            && self.ty.is_finite()
    }

    pub fn transform_xy(self, x: f32, y: f32) -> [f32; 2] {
        [
            self.m00 * x + self.m10 * y + self.tx,
            self.m01 * x + self.m11 * y + self.ty,
        ]
    }

    pub fn transform_point(self, point: LogicalPoint) -> LogicalPoint {
        let [x, y] = self.transform_xy(point.x.0, point.y.0);
        LogicalPoint::new(px(x), px(y))
    }

    pub fn transform_rect(self, rect: LogicalRect) -> LogicalRect {
        if rect.is_empty() {
            return LogicalRect::ZERO;
        }
        let corners = [
            self.transform_xy(rect.left().0, rect.top().0),
            self.transform_xy(rect.right().0, rect.top().0),
            self.transform_xy(rect.left().0, rect.bottom().0),
            self.transform_xy(rect.right().0, rect.bottom().0),
        ];
        let mut min_x = f32::INFINITY;
        let mut min_y = f32::INFINITY;
        let mut max_x = f32::NEG_INFINITY;
        let mut max_y = f32::NEG_INFINITY;
        for [x, y] in corners {
            min_x = min_x.min(x);
            min_y = min_y.min(y);
            max_x = max_x.max(x);
            max_y = max_y.max(y);
        }
        LogicalRect::new(px(min_x), px(min_y), px(max_x - min_x), px(max_y - min_y))
    }

    pub fn inverse(self) -> Option<Self> {
        let det =
            f64::from(self.m00) * f64::from(self.m11) - f64::from(self.m01) * f64::from(self.m10);
        if !det.is_finite() || det.abs() <= 1e-12 {
            return None;
        }
        let inv_det = 1.0 / det;
        let m00 = (f64::from(self.m11) * inv_det) as f32;
        let m01 = (-f64::from(self.m01) * inv_det) as f32;
        let m10 = (-f64::from(self.m10) * inv_det) as f32;
        let m11 = (f64::from(self.m00) * inv_det) as f32;
        let tx =
            (-(f64::from(m00) * f64::from(self.tx) + f64::from(m10) * f64::from(self.ty))) as f32;
        let ty =
            (-(f64::from(m01) * f64::from(self.tx) + f64::from(m11) * f64::from(self.ty))) as f32;
        let out = Self {
            m00,
            m01,
            m10,
            m11,
            tx,
            ty,
        };
        out.is_finite().then_some(out)
    }

    pub fn to_gpu_rows(self) -> [[f32; 4]; 2] {
        [
            [self.m00, self.m10, self.tx, 0.0],
            [self.m01, self.m11, self.ty, 0.0],
        ]
    }
}

pub fn sd_rounded_rect(p: [f32; 2], half_size: [f32; 2], radii: [f32; 4]) -> f32 {
    let r = if p[0] > 0.0 {
        if p[1] > 0.0 { radii[2] } else { radii[1] }
    } else if p[1] > 0.0 {
        radii[3]
    } else {
        radii[0]
    };
    let r = r.clamp(0.0, half_size[0].min(half_size[1]).max(0.0));
    let qx = p[0].abs() - half_size[0] + r;
    let qy = p[1].abs() - half_size[1] + r;
    qx.max(qy).min(0.0) + qx.max(0.0).hypot(qy.max(0.0)) - r
}
