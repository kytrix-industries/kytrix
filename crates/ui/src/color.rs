use color::{AlphaColor, LinearSrgb, Oklab, Srgb};

const LUT_BASE: u32 = 0x3900_0000;
const LUT_SHIFT: u32 = 14;
const LUT_LEN: usize = ((0x3F80_0000 - LUT_BASE) >> LUT_SHIFT) as usize;

pub(crate) const fn pow_u32(mut b: f64, mut e: u32) -> f64 {
    let mut out = 1.0;
    while e > 0 {
        if e & 1 != 0 {
            out *= b;
        }
        b *= b;
        e >>= 1;
    }
    out
}

pub(crate) const fn nth_root(x: f64, n: u32) -> f64 {
    if x <= 0.0 {
        return 0.0;
    }
    let (nf, nm1, mut y, mut i) = (n as f64, (n - 1) as f64, 1.0, 0);
    while i < 64 {
        y = (nm1 * y + x / pow_u32(y, n - 1)) / nf;
        i += 1;
    }
    y
}

const SRGB_TO_LINEAR_LUT: [f32; 256] = {
    let (mut t, mut i) = ([0.0f32; 256], 0usize);
    while i < 256 {
        let x = i as f64 / 255.0;
        t[i] = (if x <= 0.04045 {
            x / 12.92
        } else {
            pow_u32(nth_root((x + 0.055) / 1.055, 5), 12)
        }) as f32;
        i += 1;
    }
    t
};

const LINEAR_TO_SRGB_LUT: [u8; LUT_LEN] = {
    let (mut t, mut i) = ([0u8; LUT_LEN], 0usize);
    while i < LUT_LEN {
        let x =
            f32::from_bits(LUT_BASE + ((i as u32) << LUT_SHIFT) + (1 << (LUT_SHIFT - 1))) as f64;
        let s = if x <= 0.0031308 {
            x * 12.92
        } else {
            1.055 * pow_u32(nth_root(x, 12), 5) - 0.055
        };
        let v = s * 255.0 + 0.5;
        t[i] = if v <= 0.0 {
            0
        } else if v >= 255.0 {
            255
        } else {
            v as u8
        };
        i += 1;
    }
    t
};

#[inline(always)]
pub fn srgb_u8_to_linear(v: u8) -> f32 {
    SRGB_TO_LINEAR_LUT[v as usize]
}
#[inline(always)]
pub fn linear_to_srgb_u8(v: f32) -> u8 {
    let b = v.to_bits();
    if b > LUT_BASE && b < 0x3F80_0000 {
        LINEAR_TO_SRGB_LUT[((b - LUT_BASE) >> LUT_SHIFT) as usize]
    } else if b.wrapping_sub(0x3F80_0000) <= 0x4000_0000 {
        255
    } else {
        0
    }
}
#[inline(always)]
pub fn srgb_f32_to_linear(x: f32) -> f32 {
    if x >= 1.0 {
        1.0
    } else if x > 0.04045 {
        ((x + 0.055) / 1.055).powf(2.4)
    } else if x > 0.0 {
        x / 12.92
    } else {
        0.0
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ColorSpace {
    #[default]
    Oklab,
    LinearSrgb,
    Srgb,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Color(ColorSpace, [f32; 4]);

impl Default for Color {
    fn default() -> Self {
        Self::TRANSPARENT
    }
}

impl Color {
    pub const TRANSPARENT: Self = Self::srgb(0.0, 0.0, 0.0, 0.0);
    pub const BLACK: Self = Self::srgb(0.0, 0.0, 0.0, 1.0);
    pub const WHITE: Self = Self::srgb(1.0, 1.0, 1.0, 1.0);

    pub const fn srgb(r: f32, g: f32, b: f32, a: f32) -> Self {
        Self(ColorSpace::Srgb, [r, g, b, a])
    }
    pub const fn linear(r: f32, g: f32, b: f32, a: f32) -> Self {
        Self(ColorSpace::LinearSrgb, [r, g, b, a])
    }
    pub fn rgb8(r: u8, g: u8, b: u8) -> Self {
        Self::rgba8(r, g, b, 255)
    }
    pub fn rgba8(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self(ColorSpace::Srgb, [r, g, b, a].map(|v| v as f32 / 255.0))
    }
    pub fn hex(rgb: u32) -> Self {
        Self::rgb8((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8)
    }
    pub const fn alpha(self) -> f32 {
        self.1[3]
    }
    pub fn is_transparent(self) -> bool {
        !self.1[3].is_finite() || self.1[3] <= 0.0
    }
    pub fn with_opacity(mut self, factor: f32) -> Self {
        self.1[3] = (unit(self.1[3]) * unit(factor)).clamp(0.0, 1.0);
        self
    }

    fn to_linear_alpha(self) -> AlphaColor<LinearSrgb> {
        let [c0, c1, c2, a] = self.1;
        match self.0 {
            ColorSpace::Srgb => AlphaColor::new([
                srgb_f32_to_linear(c0),
                srgb_f32_to_linear(c1),
                srgb_f32_to_linear(c2),
                unit(a),
            ]),
            ColorSpace::LinearSrgb => AlphaColor::new([c0, c1, c2, a].map(unit)),
            ColorSpace::Oklab => {
                let cl = |v: f32| {
                    if v.is_finite() {
                        v.clamp(-16.0, 16.0)
                    } else {
                        0.0
                    }
                };
                let raw: AlphaColor<LinearSrgb> =
                    AlphaColor::<Oklab>::new([cl(c0), cl(c1), cl(c2), unit(a)]).convert();
                AlphaColor::new(raw.components.map(unit))
            }
        }
    }

    pub fn to_premul_linear(self) -> [f32; 4] {
        let c = self.to_linear_alpha().components;
        let a = unit(c[3]);
        [unit(c[0]) * a, unit(c[1]) * a, unit(c[2]) * a, a]
    }

    pub fn to_srgb_u8(self) -> [u8; 4] {
        if self.0 == ColorSpace::Srgb {
            return self.1.map(|v| (unit(v) * 255.0).round() as u8);
        }
        let c = self.to_linear_alpha().components;
        [
            linear_to_srgb_u8(c[0]),
            linear_to_srgb_u8(c[1]),
            linear_to_srgb_u8(c[2]),
            (unit(c[3]) * 255.0).round() as u8,
        ]
    }

    pub fn lerp(self, other: Self, t: f32, space: ColorSpace) -> Self {
        let t = if t.is_finite() { t } else { 0.0 };
        if space == ColorSpace::Srgb && self.0 == ColorSpace::Srgb && other.0 == ColorSpace::Srgb {
            let mut c = [0, 1, 2, 3].map(|i| {
                let x = unit(self.1[i]);
                x + (unit(other.1[i]) - x) * t
            });
            c[3] = c[3].clamp(0.0, 1.0);
            return Self(ColorSpace::Srgb, c);
        }
        let (a, b) = (self.to_linear_alpha(), other.to_linear_alpha());
        let mut c = match space {
            ColorSpace::LinearSrgb => a.lerp_rect(b, t).components,
            ColorSpace::Srgb => {
                a.convert::<Srgb>()
                    .lerp_rect(b.convert::<Srgb>(), t)
                    .components
            }
            ColorSpace::Oklab => {
                a.convert::<Oklab>()
                    .lerp_rect(b.convert::<Oklab>(), t)
                    .components
            }
        };
        c[3] = unit(c[3]);
        Self(space, c)
    }
}

#[inline(always)]
fn unit(v: f32) -> f32 {
    if v.is_finite() {
        v.clamp(0.0, 1.0)
    } else {
        0.0
    }
}
