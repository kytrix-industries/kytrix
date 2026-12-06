use smol_str::SmolStr;

use crate::{
    math::DeviceSize,
    resources::{
        DecodeCause,
        image::{DecodedImage, MAX_TILE_DIM, SourceColor},
    },
};

const SVG_FORMAT: &str = "svg";

pub(crate) fn check_source(bytes: &[u8]) -> Result<(), DecodeCause> {
    let tree = parse(bytes)?;
    let size = tree.size();
    if !(size.width().is_finite()
        && size.height().is_finite()
        && size.width() > 0.0
        && size.height() > 0.0)
    {
        return Err(DecodeCause::Corrupt {
            format: SmolStr::new_static(SVG_FORMAT),
            detail: SmolStr::new_static("svg declares a zero or non-finite size"),
        });
    }
    Ok(())
}

pub(crate) fn decode(bytes: &[u8], target: DeviceSize) -> Result<DecodedImage, DecodeCause> {
    let tree = parse(bytes)?;
    let width = pixel_side(target.width.value()).min(MAX_TILE_DIM);
    let height = pixel_side(target.height.value()).min(MAX_TILE_DIM);
    let document = tree.size();
    let limit_bytes = u64::from(width) * u64::from(height) * 4;
    let mut pixmap = resvg::tiny_skia::Pixmap::new(width, height)
        .ok_or(DecodeCause::OutOfMemory { limit_bytes })?;
    let scale_x = width as f32 / document.width().max(f32::MIN_POSITIVE);
    let scale_y = height as f32 / document.height().max(f32::MIN_POSITIVE);
    resvg::render(
        &tree,
        resvg::tiny_skia::Transform::from_scale(scale_x, scale_y),
        &mut pixmap.as_mut(),
    );
    let mut rgba = Vec::with_capacity(width as usize * height as usize * 4);
    for pixel in pixmap.pixels() {
        let alpha = pixel.alpha();
        rgba.extend_from_slice(&[
            crate::resources::image::unpremultiply_srgb_channel(pixel.red(), alpha),
            crate::resources::image::unpremultiply_srgb_channel(pixel.green(), alpha),
            crate::resources::image::unpremultiply_srgb_channel(pixel.blue(), alpha),
            alpha,
        ]);
    }
    let bgra = crate::resources::image::premultiply(&rgba)?;
    Ok(DecodedImage {
        width,
        height,
        bgra,
        color: SourceColor::Srgb,
    })
}

fn parse(bytes: &[u8]) -> Result<usvg::Tree, DecodeCause> {
    usvg::Tree::from_data(bytes, &usvg::Options::default()).map_err(|error| DecodeCause::Corrupt {
        format: SmolStr::new_static(SVG_FORMAT),
        detail: SmolStr::new(error.to_string()),
    })
}

fn pixel_side(value: i32) -> u32 {
    if value <= 0 { 1 } else { (value as u32).max(1) }
}

#[cfg(test)]
mod tests {
    use super::decode;
    use crate::{math::dp, resources::image::SourceColor};

    fn svg(rect: &str) -> Vec<u8> {
        format!("<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"4\" height=\"4\">{rect}</svg>")
            .into_bytes()
    }

    fn pixel(bgra: &[u8], width: u32, x: u32, y: u32) -> [u8; 4] {
        let offset = ((y * width + x) * 4) as usize;
        bgra[offset..offset + 4].try_into().expect("4 字节像素")
    }

    #[test]
    fn svg_semi_transparent_fill_is_linear_premultiplied_like_bitmaps() {
        let bytes = svg("<rect width=\"4\" height=\"4\" fill=\"#FF0000\" fill-opacity=\"0.5\"/>");
        let decoded = decode(&bytes, crate::math::DeviceSize::new(dp(4), dp(4))).expect("svg");
        assert_eq!(decoded.color, SourceColor::Srgb);
        assert_eq!((decoded.width, decoded.height), (4, 4));
        let [blue, green, red, alpha] = pixel(&decoded.bgra, decoded.width, 2, 2);
        assert_eq!(blue, 0);
        assert_eq!(green, 0);
        assert!(
            (186..=190).contains(&red),
            "半透明红必须按线性空间预乘后再 sRGB 编码（实际 red={red}）"
        );
        assert!(
            (126..=129).contains(&alpha),
            "alpha 必须保持 50%（实际 {alpha}）"
        );
    }

    #[test]
    fn svg_semi_transparent_matches_the_bitmap_linear_premultiply_path() {
        for alpha in [64u8, 128, 191] {
            let opacity = f32::from(alpha) / 255.0;
            let svg_bytes = svg(&format!(
                "<rect width=\"4\" height=\"4\" fill=\"#FF0000\" fill-opacity=\"{opacity}\"/>"
            ));
            let svg = decode(&svg_bytes, crate::math::DeviceSize::new(dp(4), dp(4))).expect("svg");
            let mut pixels = Vec::with_capacity(16 * 4);
            for _ in 0..16 {
                pixels.extend_from_slice(&[255, 0, 0, alpha]);
            }
            let png = crate::resources::image::test_png(4, 4, &pixels, None, None);
            let bitmap = crate::resources::image::decode(&png).expect("png");
            assert_eq!(svg.width, bitmap.width);
            assert_eq!(svg.height, bitmap.height);
            for (index, (left, right)) in svg
                .bgra
                .as_chunks::<4>()
                .0
                .iter()
                .zip(bitmap.bgra.as_chunks::<4>().0)
                .enumerate()
            {
                assert_eq!(
                    left[3], right[3],
                    "alpha {alpha} pixel {index}: svg/bitmap alpha 必须一致"
                );
                for channel in 0..3 {
                    assert!(
                        left[channel].abs_diff(right[channel]) <= 1,
                        "alpha {alpha} pixel {index} channel {channel}: svg={left:?} bitmap={right:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn svg_semi_transparent_edge_composites_equally_on_dark_and_light() {
        use crate::resources::image::{srgb_decode, srgb_encode};

        let bytes = svg("<rect width=\"4\" height=\"4\" fill=\"#FF0000\" fill-opacity=\"0.5\"/>");
        let decoded = decode(&bytes, crate::math::DeviceSize::new(dp(4), dp(4))).expect("svg");
        let [blue, green, red, alpha] = pixel(&decoded.bgra, decoded.width, 2, 2);
        assert_eq!((blue, green), (0, 0));
        let alpha = f32::from(alpha) / 255.0;
        let premultiplied = srgb_decode(red);
        let over_black = srgb_encode(premultiplied);
        let over_white = srgb_encode(premultiplied + (1.0 - alpha));
        assert!(
            (185..=191).contains(&over_black),
            "深底上 50% 红色边缘必须落在预期的 sRGB 区间（实际 {over_black}）"
        );
        assert!(
            over_white >= 250,
            "浅底上 50% 红色边缘必须提亮到接近白（实际 {over_white}）"
        );
        assert!((185..=191).contains(&red), "linear-premul 存储值应约 188");
    }

    #[test]
    fn svg_opaque_fill_keeps_srgb_bytes() {
        let bytes = svg("<rect width=\"4\" height=\"4\" fill=\"#FFFFFF\"/>");
        let decoded = decode(&bytes, crate::math::DeviceSize::new(dp(4), dp(4))).expect("svg");
        assert_eq!(
            pixel(&decoded.bgra, decoded.width, 2, 2),
            [255, 255, 255, 255]
        );
    }
}
