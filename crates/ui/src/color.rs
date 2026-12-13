use std::fmt;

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
const fn unit(v: f32) -> f32 {
    if v > 0.0 {
        if v < 1.0 { v } else { 1.0 }
    } else {
        0.0
    }
}

#[inline(always)]
pub const fn srgb_u8_to_linear(v: u8) -> f32 {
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
pub const fn srgb_f32_to_linear(x: f32) -> f32 {
    if x >= 1.0 {
        1.0
    } else if x > 0.0 {
        let pos = x * 255.0;
        let idx = pos as usize;
        if idx >= 255 {
            1.0
        } else {
            let lo = SRGB_TO_LINEAR_LUT[idx];
            lo + (SRGB_TO_LINEAR_LUT[idx + 1] - lo) * (pos - idx as f32)
        }
    } else {
        0.0
    }
}

#[repr(C)]
#[derive(Clone, Copy, PartialEq)]
pub struct Color([f32; 4]);

impl Eq for Color {}

impl Default for Color {
    fn default() -> Self {
        Self::TRANSPARENT
    }
}

impl fmt::Debug for Color {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [r, g, b, a] = self.to_srgb_u8();
        if a == 255 {
            write!(f, "Color(#{r:02X}{g:02X}{b:02X})")
        } else {
            write!(
                f,
                "Color(#{r:02X}{g:02X}{b:02X}{a:02X}, a={:.4})",
                self.0[3]
            )
        }
    }
}

impl Color {
    pub const TRANSPARENT: Self = Self([0.0, 0.0, 0.0, 0.0]);
    pub const BLACK: Self = Self([0.0, 0.0, 0.0, 1.0]);
    pub const WHITE: Self = Self([1.0, 1.0, 1.0, 1.0]);

    #[inline(always)]
    pub const fn srgb(r: f32, g: f32, b: f32, a: f32) -> Self {
        Self([
            srgb_f32_to_linear(r),
            srgb_f32_to_linear(g),
            srgb_f32_to_linear(b),
            unit(a),
        ])
    }

    #[inline(always)]
    pub const fn rgb8(r: u8, g: u8, b: u8) -> Self {
        Self([
            SRGB_TO_LINEAR_LUT[r as usize],
            SRGB_TO_LINEAR_LUT[g as usize],
            SRGB_TO_LINEAR_LUT[b as usize],
            1.0,
        ])
    }

    #[inline(always)]
    pub const fn rgba8(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self([
            SRGB_TO_LINEAR_LUT[r as usize],
            SRGB_TO_LINEAR_LUT[g as usize],
            SRGB_TO_LINEAR_LUT[b as usize],
            a as f32 / 255.0,
        ])
    }

    #[inline(always)]
    pub const fn hex(rgb: u32) -> Self {
        Self::rgb8((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8)
    }

    #[inline(always)]
    pub(crate) const fn from_linear(r: f32, g: f32, b: f32, a: f32) -> Self {
        Self([unit(r), unit(g), unit(b), unit(a)])
    }

    #[inline(always)]
    pub(crate) const fn linear_rgba(self) -> [f32; 4] {
        self.0
    }

    #[inline(always)]
    pub const fn alpha(self) -> f32 {
        self.0[3]
    }

    #[inline(always)]
    pub const fn is_transparent(self) -> bool {
        self.0[3] <= 0.0
    }

    #[inline(always)]
    pub const fn with_opacity(mut self, factor: f32) -> Self {
        self.0[3] = unit(self.0[3] * unit(factor));
        self
    }

    #[inline(always)]
    pub const fn to_premul_linear(self) -> [f32; 4] {
        let [r, g, b, a] = self.0;
        [r * a, g * a, b * a, a]
    }

    #[inline]
    pub fn to_srgb_u8(self) -> [u8; 4] {
        let [r, g, b, a] = self.0;
        [
            linear_to_srgb_u8(r),
            linear_to_srgb_u8(g),
            linear_to_srgb_u8(b),
            (a * 255.0 + 0.5) as u8,
        ]
    }

    #[inline]
    pub fn lerp(self, other: Self, t: f32) -> Self {
        let t = unit(t);
        if t == 0.0 {
            return self;
        }
        if t == 1.0 {
            return other;
        }
        let [r0, g0, b0, a0] = self.0;
        let [r1, g1, b1, a1] = other.0;
        let inv_t = 1.0 - t;
        let out_a = a0 * inv_t + a1 * t;
        if out_a <= 1e-6 {
            return Self::TRANSPARENT;
        }
        let w0 = a0 * inv_t;
        let w1 = a1 * t;
        let inv_a = 1.0 / out_a;
        Self([
            unit((r0 * w0 + r1 * w1) * inv_a),
            unit((g0 * w0 + g1 * w1) * inv_a),
            unit((b0 * w0 + b1 * w1) * inv_a),
            unit(out_a),
        ])
    }
}
