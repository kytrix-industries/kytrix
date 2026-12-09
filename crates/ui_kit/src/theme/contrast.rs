use ui_core::color::Color;

pub fn blend_over(fg: Color, bg: Color) -> Color {
    let f = fg.to_premul_linear().0;
    let b = bg.to_premul_linear().0;
    let inv = (1.0 - f[3]).max(0.0);
    let out_a = (f[3] + b[3] * inv).clamp(0.0, 1.0);
    if out_a <= 1e-6 {
        return Color::TRANSPARENT;
    }
    let r = (f[0] + b[0] * inv) / out_a;
    let g = (f[1] + b[1] * inv) / out_a;
    let bl = (f[2] + b[2] * inv) / out_a;
    Color::linear(
        r.clamp(0.0, 1.0),
        g.clamp(0.0, 1.0),
        bl.clamp(0.0, 1.0),
        out_a,
    )
}

pub fn relative_luminance(color: Color) -> f32 {
    let p = color.to_premul_linear().0;
    let a = p[3].max(1e-6);
    let r = (p[0] / a).clamp(0.0, 1.0);
    let g = (p[1] / a).clamp(0.0, 1.0);
    let b = (p[2] / a).clamp(0.0, 1.0);
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

pub fn wcag_contrast_ratio(foreground: Color, background: Color) -> f32 {
    let eff_fg = if foreground.alpha() < 0.999 {
        blend_over(foreground, background)
    } else {
        foreground
    };
    let l1 = relative_luminance(eff_fg);
    let l2 = relative_luminance(background);
    let (hi, lo) = if l1 >= l2 { (l1, l2) } else { (l2, l1) };
    (hi + 0.05) / (lo + 0.05)
}

pub fn apca_lc(text: Color, background: Color) -> f32 {
    let eff_fg = if text.alpha() < 0.999 {
        blend_over(text, background)
    } else {
        text
    };
    let mut yt = relative_luminance(eff_fg);
    let mut yb = relative_luminance(background);
    if yt < 0.022 {
        yt += (0.022 - yt).powf(1.414);
    }
    if yb < 0.022 {
        yb += (0.022 - yb).powf(1.414);
    }
    let raw = if yb > yt {
        (yb.powf(0.56) - yt.powf(0.57)) * 1.14
    } else {
        (yb.powf(0.65) - yt.powf(0.62)) * 1.14
    };
    if raw.abs() < 0.1 {
        0.0
    } else if raw > 0.0 {
        (raw - 0.027) * 100.0
    } else {
        (raw + 0.027) * 100.0
    }
}
