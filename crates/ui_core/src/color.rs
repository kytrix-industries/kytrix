use bytemuck::{Pod, Zeroable};
use color::{AlphaColor, DisplayP3, LinearSrgb, Oklab, Oklch, Srgb};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ColorSpace {
    #[default]
    Oklab,
    Oklch,
    LinearSrgb,
    Srgb,
    DisplayP3,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Color {
    Srgb {
        r: f32,
        g: f32,
        b: f32,
        a: f32,
    },
    LinearSrgb {
        r: f32,
        g: f32,
        b: f32,
        a: f32,
    },
    DisplayP3 {
        r: f32,
        g: f32,
        b: f32,
        a: f32,
    },
    Oklab {
        l: f32,
        a_ch: f32,
        b_ch: f32,
        alpha: f32,
    },
    Oklch {
        l: f32,
        c: f32,
        h: f32,
        alpha: f32,
    },
}

impl Default for Color {
    fn default() -> Self {
        Self::TRANSPARENT
    }
}

impl Color {
    pub const TRANSPARENT: Self = Self::Srgb {
        r: 0.0,
        g: 0.0,
        b: 0.0,
        a: 0.0,
    };
    pub const BLACK: Self = Self::Srgb {
        r: 0.0,
        g: 0.0,
        b: 0.0,
        a: 1.0,
    };
    pub const WHITE: Self = Self::Srgb {
        r: 1.0,
        g: 1.0,
        b: 1.0,
        a: 1.0,
    };

    pub const fn srgb(r: f32, g: f32, b: f32, a: f32) -> Self {
        Self::Srgb { r, g, b, a }
    }

    pub const fn linear(r: f32, g: f32, b: f32, a: f32) -> Self {
        Self::LinearSrgb { r, g, b, a }
    }

    pub const fn display_p3(r: f32, g: f32, b: f32, a: f32) -> Self {
        Self::DisplayP3 { r, g, b, a }
    }

    pub const fn oklab(l: f32, a_ch: f32, b_ch: f32, alpha: f32) -> Self {
        Self::Oklab {
            l,
            a_ch,
            b_ch,
            alpha,
        }
    }

    pub const fn oklch(l: f32, c: f32, h: f32, alpha: f32) -> Self {
        Self::Oklch { l, c, h, alpha }
    }

    pub fn rgb8(r: u8, g: u8, b: u8) -> Self {
        Self::rgba8(r, g, b, 255)
    }

    pub fn rgba8(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self::Srgb {
            r: f32::from(r) / 255.0,
            g: f32::from(g) / 255.0,
            b: f32::from(b) / 255.0,
            a: f32::from(a) / 255.0,
        }
    }

    pub fn hex(rgb: u32) -> Self {
        let r = ((rgb >> 16) & 0xFF) as u8;
        let g = ((rgb >> 8) & 0xFF) as u8;
        let b = (rgb & 0xFF) as u8;
        Self::rgb8(r, g, b)
    }

    pub fn alpha(self) -> f32 {
        match self {
            Self::Srgb { a, .. } | Self::LinearSrgb { a, .. } | Self::DisplayP3 { a, .. } => a,
            Self::Oklab { alpha, .. } | Self::Oklch { alpha, .. } => alpha,
        }
    }

    pub fn is_transparent(self) -> bool {
        let a = self.alpha();
        !a.is_finite() || a <= 0.0
    }

    pub fn with_opacity(self, factor: f32) -> Self {
        let base = self.alpha();
        let clean_base = if base.is_finite() {
            base.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let clean_factor = if factor.is_finite() {
            factor.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let next = (clean_base * clean_factor).clamp(0.0, 1.0);
        match self {
            Self::Srgb { r, g, b, .. } => Self::Srgb { r, g, b, a: next },
            Self::LinearSrgb { r, g, b, .. } => Self::LinearSrgb { r, g, b, a: next },
            Self::DisplayP3 { r, g, b, .. } => Self::DisplayP3 { r, g, b, a: next },
            Self::Oklab { l, a_ch, b_ch, .. } => Self::Oklab {
                l,
                a_ch,
                b_ch,
                alpha: next,
            },
            Self::Oklch { l, c, h, .. } => Self::Oklch {
                l,
                c,
                h,
                alpha: next,
            },
        }
    }

    fn to_linear_alpha(self) -> AlphaColor<LinearSrgb> {
        match self {
            Self::Srgb { r, g, b, a } => {
                AlphaColor::<Srgb>::new([sanitize(r), sanitize(g), sanitize(b), sanitize_alpha(a)])
                    .convert::<LinearSrgb>()
            }
            Self::LinearSrgb { r, g, b, a } => AlphaColor::<LinearSrgb>::new([
                sanitize(r),
                sanitize(g),
                sanitize(b),
                sanitize_alpha(a),
            ]),
            Self::DisplayP3 { r, g, b, a } => AlphaColor::<DisplayP3>::new([
                sanitize(r),
                sanitize(g),
                sanitize(b),
                sanitize_alpha(a),
            ])
            .convert::<LinearSrgb>(),
            Self::Oklab {
                l,
                a_ch,
                b_ch,
                alpha,
            } => AlphaColor::<Oklab>::new([
                sanitize(l),
                sanitize(a_ch),
                sanitize(b_ch),
                sanitize_alpha(alpha),
            ])
            .convert::<LinearSrgb>(),
            Self::Oklch { l, c, h, alpha } => AlphaColor::<Oklch>::new([
                sanitize(l),
                sanitize(c),
                sanitize(h),
                sanitize_alpha(alpha),
            ])
            .convert::<LinearSrgb>(),
        }
    }

    pub fn to_premul_linear(self) -> PremulRgba {
        let lin = self.to_linear_alpha();
        let a = lin.components[3].clamp(0.0, 1.0);
        PremulRgba([
            lin.components[0].clamp(0.0, 1.0) * a,
            lin.components[1].clamp(0.0, 1.0) * a,
            lin.components[2].clamp(0.0, 1.0) * a,
            a,
        ])
    }

    pub fn to_srgb_u8(self) -> [u8; 4] {
        let srgb: AlphaColor<Srgb> = self.to_linear_alpha().convert();
        [
            (srgb.components[0].clamp(0.0, 1.0) * 255.0).round() as u8,
            (srgb.components[1].clamp(0.0, 1.0) * 255.0).round() as u8,
            (srgb.components[2].clamp(0.0, 1.0) * 255.0).round() as u8,
            (srgb.components[3].clamp(0.0, 1.0) * 255.0).round() as u8,
        ]
    }

    pub fn lerp(self, other: Self, t: f32, space: ColorSpace) -> Self {
        let t = if t.is_finite() { t } else { 0.0 };
        let a = self.to_linear_alpha();
        let b = other.to_linear_alpha();
        match space {
            ColorSpace::LinearSrgb => {
                let c = a.lerp_rect(b, t);
                Self::LinearSrgb {
                    r: c.components[0],
                    g: c.components[1],
                    b: c.components[2],
                    a: c.components[3].clamp(0.0, 1.0),
                }
            }
            ColorSpace::Srgb => {
                let ca: AlphaColor<Srgb> = a.convert();
                let cb: AlphaColor<Srgb> = b.convert();
                let c = ca.lerp_rect(cb, t);
                Self::Srgb {
                    r: c.components[0],
                    g: c.components[1],
                    b: c.components[2],
                    a: c.components[3].clamp(0.0, 1.0),
                }
            }
            ColorSpace::DisplayP3 => {
                let ca: AlphaColor<DisplayP3> = a.convert();
                let cb: AlphaColor<DisplayP3> = b.convert();
                let c = ca.lerp_rect(cb, t);
                Self::DisplayP3 {
                    r: c.components[0],
                    g: c.components[1],
                    b: c.components[2],
                    a: c.components[3].clamp(0.0, 1.0),
                }
            }
            ColorSpace::Oklab => {
                let ca: AlphaColor<Oklab> = a.convert();
                let cb: AlphaColor<Oklab> = b.convert();
                let c = ca.lerp_rect(cb, t);
                Self::Oklab {
                    l: c.components[0],
                    a_ch: c.components[1],
                    b_ch: c.components[2],
                    alpha: c.components[3].clamp(0.0, 1.0),
                }
            }
            ColorSpace::Oklch => {
                let ca: AlphaColor<Oklch> = a.convert();
                let cb: AlphaColor<Oklch> = b.convert();
                let c = ca.lerp(cb, t, color::HueDirection::Shorter);
                Self::Oklch {
                    l: c.components[0],
                    c: c.components[1],
                    h: c.components[2],
                    alpha: c.components[3].clamp(0.0, 1.0),
                }
            }
        }
    }
}

fn sanitize(v: f32) -> f32 {
    if v.is_finite() { v } else { 0.0 }
}

fn sanitize_alpha(v: f32) -> f32 {
    if v.is_finite() {
        v.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

#[repr(transparent)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct PremulRgba(pub [f32; 4]);

impl PremulRgba {
    pub const TRANSPARENT: Self = Self([0.0, 0.0, 0.0, 0.0]);
    pub const WHITE: Self = Self([1.0, 1.0, 1.0, 1.0]);
    pub const BLACK: Self = Self([0.0, 0.0, 0.0, 1.0]);

    pub fn scale(self, factor: f32) -> Self {
        let f = if factor.is_finite() {
            factor.clamp(0.0, 1.0)
        } else {
            0.0
        };
        Self([self.0[0] * f, self.0[1] * f, self.0[2] * f, self.0[3] * f])
    }

    pub fn over(self, dst: Self) -> Self {
        let inv = (1.0 - self.0[3]).max(0.0);
        Self([
            self.0[0] + dst.0[0] * inv,
            self.0[1] + dst.0[1] * inv,
            self.0[2] + dst.0[2] * inv,
            self.0[3] + dst.0[3] * inv,
        ])
    }

    pub fn to_rgba8_srgb(self) -> [u8; 4] {
        let a = self.0[3].clamp(0.0, 1.0);
        if a <= 0.0 {
            return [0, 0, 0, 0];
        }
        let inv_a = 1.0 / a;
        let lin = AlphaColor::<LinearSrgb>::new([
            (self.0[0] * inv_a).clamp(0.0, 1.0),
            (self.0[1] * inv_a).clamp(0.0, 1.0),
            (self.0[2] * inv_a).clamp(0.0, 1.0),
            a,
        ]);
        let srgb: AlphaColor<Srgb> = lin.convert();
        [
            (srgb.components[0].clamp(0.0, 1.0) * 255.0).round() as u8,
            (srgb.components[1].clamp(0.0, 1.0) * 255.0).round() as u8,
            (srgb.components[2].clamp(0.0, 1.0) * 255.0).round() as u8,
            (a * 255.0).round() as u8,
        ]
    }

    pub fn from_straight_srgb_u8(rgba: [u8; 4]) -> Self {
        Color::rgba8(rgba[0], rgba[1], rgba[2], rgba[3]).to_premul_linear()
    }
}

pub fn srgb_u8_to_linear(v: u8) -> f32 {
    let x = f32::from(v) / 255.0;
    if x <= 0.04045 {
        x / 12.92
    } else {
        ((x + 0.055) / 1.055).powf(2.4)
    }
}

pub fn linear_to_srgb_u8(v: f32) -> u8 {
    let x = v.clamp(0.0, 1.0);
    let s = if x <= 0.0031308 {
        x * 12.92
    } else {
        1.055 * x.powf(1.0 / 2.4) - 0.055
    };
    (s.clamp(0.0, 1.0) * 255.0).round() as u8
}
