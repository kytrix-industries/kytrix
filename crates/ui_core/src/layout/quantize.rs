use smol_str::SmolStr;
use taffy::{
    geometry::{Rect, Size},
    style::{
        CompactLength, Dimension, GridTemplateComponent, GridTemplateRepetition, LengthPercentage,
        LengthPercentageAuto, MaxTrackSizingFunction, MinTrackSizingFunction, Style,
        TrackSizingFunction,
    },
};

use crate::{
    layout::LayoutOverride,
    math::{DevicePixelRatio, LogicalPx, LogicalRect, px},
};

fn aligned(value: LogicalPx, scale: DevicePixelRatio) -> LogicalPx {
    let raw = value.value();
    if !raw.is_finite() {
        return value;
    }
    let factor = scale.factor();
    px((raw * factor).round() / factor)
}

fn length_percentage(value: LengthPercentage, scale: DevicePixelRatio) -> LengthPercentage {
    let raw = value.into_raw();
    if raw.tag() == CompactLength::LENGTH_TAG {
        LengthPercentage::length(aligned(px(raw.value()), scale).value())
    } else {
        value
    }
}

fn length_percentage_auto(
    value: LengthPercentageAuto,
    scale: DevicePixelRatio,
) -> LengthPercentageAuto {
    let raw = value.into_raw();
    if raw.tag() == CompactLength::LENGTH_TAG {
        LengthPercentageAuto::length(aligned(px(raw.value()), scale).value())
    } else {
        value
    }
}

fn dimension(value: Dimension, scale: DevicePixelRatio) -> Dimension {
    let raw = value.into_raw();
    if raw.tag() == CompactLength::LENGTH_TAG {
        Dimension::length(aligned(px(raw.value()), scale).value())
    } else {
        value
    }
}

fn length_percentage_rect(
    rect: Rect<LengthPercentage>,
    scale: DevicePixelRatio,
) -> Rect<LengthPercentage> {
    Rect {
        left: length_percentage(rect.left, scale),
        right: length_percentage(rect.right, scale),
        top: length_percentage(rect.top, scale),
        bottom: length_percentage(rect.bottom, scale),
    }
}

fn length_percentage_auto_rect(
    rect: Rect<LengthPercentageAuto>,
    scale: DevicePixelRatio,
) -> Rect<LengthPercentageAuto> {
    Rect {
        left: length_percentage_auto(rect.left, scale),
        right: length_percentage_auto(rect.right, scale),
        top: length_percentage_auto(rect.top, scale),
        bottom: length_percentage_auto(rect.bottom, scale),
    }
}

fn min_track(value: MinTrackSizingFunction, scale: DevicePixelRatio) -> MinTrackSizingFunction {
    let raw = value.into_raw();
    if raw.tag() == CompactLength::LENGTH_TAG {
        MinTrackSizingFunction::length(aligned(px(raw.value()), scale).value())
    } else {
        value
    }
}

fn max_track(value: MaxTrackSizingFunction, scale: DevicePixelRatio) -> MaxTrackSizingFunction {
    let raw = value.into_raw();
    if raw.tag() == CompactLength::LENGTH_TAG {
        MaxTrackSizingFunction::length(aligned(px(raw.value()), scale).value())
    } else {
        value
    }
}

fn track(value: TrackSizingFunction, scale: DevicePixelRatio) -> TrackSizingFunction {
    TrackSizingFunction {
        min: min_track(value.min, scale),
        max: max_track(value.max, scale),
    }
}

fn grid_component(
    value: GridTemplateComponent<SmolStr>,
    scale: DevicePixelRatio,
) -> GridTemplateComponent<SmolStr> {
    match value {
        GridTemplateComponent::Single(track_value) => {
            GridTemplateComponent::Single(track(track_value, scale))
        }
        GridTemplateComponent::Repeat(repetition) => {
            GridTemplateComponent::Repeat(GridTemplateRepetition {
                count: repetition.count,
                tracks: repetition
                    .tracks
                    .into_iter()
                    .map(|track_value| track(track_value, scale))
                    .collect(),
                line_names: repetition.line_names,
            })
        }
    }
}

pub(crate) fn layout_style(style: &Style<SmolStr>, scale: DevicePixelRatio) -> Style<SmolStr> {
    let mut result = style.clone();
    result.inset = length_percentage_auto_rect(style.inset, scale);
    result.size = Size {
        width: dimension(style.size.width, scale),
        height: dimension(style.size.height, scale),
    };
    result.min_size = Size {
        width: length_percentage_auto(style.min_size.width, scale),
        height: length_percentage_auto(style.min_size.height, scale),
    };
    result.max_size = Size {
        width: length_percentage_auto(style.max_size.width, scale),
        height: length_percentage_auto(style.max_size.height, scale),
    };
    result.margin = length_percentage_auto_rect(style.margin, scale);
    result.padding = length_percentage_rect(style.padding, scale);
    result.border = length_percentage_rect(style.border, scale);
    result.gap = Size {
        width: length_percentage(style.gap.width, scale),
        height: length_percentage(style.gap.height, scale),
    };
    result.flex_basis = dimension(style.flex_basis, scale);
    result.scrollbar_width = aligned(px(style.scrollbar_width), scale).value();
    result.grid_template_rows = style
        .grid_template_rows
        .iter()
        .cloned()
        .map(|value| grid_component(value, scale))
        .collect();
    result.grid_template_columns = style
        .grid_template_columns
        .iter()
        .cloned()
        .map(|value| grid_component(value, scale))
        .collect();
    result.grid_auto_rows = style
        .grid_auto_rows
        .iter()
        .copied()
        .map(|value| track(value, scale))
        .collect();
    result.grid_auto_columns = style
        .grid_auto_columns
        .iter()
        .copied()
        .map(|value| track(value, scale))
        .collect();
    result
}

pub(crate) fn layout_override(value: LayoutOverride, scale: DevicePixelRatio) -> LayoutOverride {
    let rect = value.rect;
    LayoutOverride {
        rect: LogicalRect::new(
            aligned(rect.origin.x, scale),
            aligned(rect.origin.y, scale),
            aligned(rect.size.width, scale),
            aligned(rect.size.height, scale),
        ),
    }
}

#[cfg(test)]
mod tests {
    use taffy::{
        geometry::{MinMax, Rect, Size},
        style::{
            Dimension, GridTemplateComponent, LengthPercentage, LengthPercentageAuto,
            MaxTrackSizingFunction, MinTrackSizingFunction,
        },
    };

    use super::{layout_override, layout_style};
    use crate::{
        layout::LayoutOverride,
        math::{DevicePixelRatio, LogicalRect, px},
    };

    fn scale(factor: f32) -> DevicePixelRatio {
        DevicePixelRatio::new(factor).expect("valid scale")
    }

    fn close(actual: f32, expected: f32) {
        assert!(
            (actual - expected).abs() < 1.0e-5,
            "expected {expected}, got {actual}"
        );
    }

    #[test]
    fn explicit_box_lengths_follow_the_device_grid() {
        let style = taffy::Style::<smol_str::SmolStr> {
            padding: Rect {
                left: LengthPercentage::length(2.0),
                right: LengthPercentage::length(2.0),
                top: LengthPercentage::length(2.0),
                bottom: LengthPercentage::length(2.0),
            },
            gap: Size {
                width: LengthPercentage::length(2.0),
                height: LengthPercentage::length(2.0),
            },
            margin: Rect {
                left: LengthPercentageAuto::length(0.5),
                right: LengthPercentageAuto::length(0.5),
                top: LengthPercentageAuto::length(0.5),
                bottom: LengthPercentageAuto::length(0.5),
            },
            size: Size {
                width: Dimension::length(30.5),
                height: Dimension::percent(0.5),
            },
            min_size: Size {
                width: LengthPercentageAuto::length(10.5),
                height: LengthPercentageAuto::auto(),
            },
            flex_basis: Dimension::length(1.5),
            inset: Rect {
                left: LengthPercentageAuto::length(4.5),
                right: LengthPercentageAuto::auto(),
                top: LengthPercentageAuto::length(4.5),
                bottom: LengthPercentageAuto::auto(),
            },
            border: Rect {
                left: LengthPercentage::length(1.0),
                right: LengthPercentage::length(1.0),
                top: LengthPercentage::length(1.0),
                bottom: LengthPercentage::length(1.0),
            },
            ..Default::default()
        };

        let one = layout_style(&style, scale(1.0));
        close(one.padding.left.into_raw().value(), 2.0);
        close(one.margin.left.into_raw().value(), 1.0);
        close(one.size.width.into_raw().value(), 31.0);
        close(one.min_size.width.into_raw().value(), 11.0);
        close(one.flex_basis.into_raw().value(), 2.0);
        close(one.inset.left.into_raw().value(), 5.0);
        assert_eq!(
            one.size.height.into_raw().tag(),
            taffy::style::CompactLength::PERCENT_TAG
        );
        close(one.size.height.into_raw().value(), 0.5);

        let fractional = layout_style(&style, scale(1.25));
        close(fractional.padding.left.into_raw().value(), 2.4);
        close(fractional.gap.width.into_raw().value(), 2.4);
        close(fractional.margin.left.into_raw().value(), 0.8);
        close(fractional.size.width.into_raw().value(), 30.4);
        close(fractional.min_size.width.into_raw().value(), 10.4);
        close(fractional.flex_basis.into_raw().value(), 1.6);
        close(fractional.inset.left.into_raw().value(), 4.8);
        close(fractional.border.left.into_raw().value(), 0.8);
    }

    #[test]
    fn percent_auto_and_growth_values_are_untouched() {
        let style = taffy::Style::<smol_str::SmolStr> {
            size: Size {
                width: Dimension::percent(0.5),
                height: Dimension::auto(),
            },
            margin: Rect {
                left: LengthPercentageAuto::auto(),
                right: LengthPercentageAuto::percent(0.25),
                top: LengthPercentageAuto::auto(),
                bottom: LengthPercentageAuto::auto(),
            },
            flex_grow: 1.5,
            flex_shrink: 0.25,
            aspect_ratio: Some(1.5),
            scrollbar_width: 3.5,
            ..Default::default()
        };
        let aligned = layout_style(&style, scale(1.75));
        assert_eq!(aligned.size.width, style.size.width);
        assert_eq!(aligned.size.height, style.size.height);
        assert_eq!(aligned.margin, style.margin);
        assert_eq!(aligned.flex_grow, 1.5);
        assert_eq!(aligned.flex_shrink, 0.25);
        assert_eq!(aligned.aspect_ratio, Some(1.5));
        close(aligned.scrollbar_width, 6.0 / 1.75);
    }

    #[test]
    fn fixed_grid_tracks_are_quantized_but_fractional_tracks_are_not() {
        let track = |min: MinTrackSizingFunction, max: MaxTrackSizingFunction| MinMax { min, max };
        let style = taffy::Style::<smol_str::SmolStr> {
            grid_template_columns: vec![
                GridTemplateComponent::Single(track(
                    MinTrackSizingFunction::length(2.5),
                    MaxTrackSizingFunction::length(2.5),
                )),
                GridTemplateComponent::Single(track(
                    MinTrackSizingFunction::percent(0.5),
                    MaxTrackSizingFunction::percent(0.5),
                )),
            ],
            grid_auto_rows: vec![track(
                MinTrackSizingFunction::length(1.5),
                MaxTrackSizingFunction::length(1.5),
            )],
            ..Default::default()
        };
        let aligned = layout_style(&style, scale(1.0));
        let GridTemplateComponent::Single(first) = aligned.grid_template_columns[0] else {
            panic!("single track");
        };
        close(first.min.into_raw().value(), 3.0);
        close(first.max.into_raw().value(), 3.0);
        let GridTemplateComponent::Single(percent) = aligned.grid_template_columns[1] else {
            panic!("single track");
        };
        assert_eq!(
            percent.min.into_raw().tag(),
            taffy::style::CompactLength::PERCENT_TAG
        );
        close(percent.min.into_raw().value(), 0.5);
        let auto = aligned.grid_auto_rows[0];
        close(auto.min.into_raw().value(), 2.0);
        close(auto.max.into_raw().value(), 2.0);
    }

    #[test]
    fn layout_override_origin_and_size_are_quantized() {
        let value = LayoutOverride::new(LogicalRect::new(px(10.5), px(20.25), px(30.5), px(10.5)));
        let aligned = layout_override(value, scale(1.25));
        close(aligned.rect.origin.x.value(), 10.4);
        close(aligned.rect.origin.y.value(), 20.0);
        close(aligned.rect.size.width.value(), 30.4);
        close(aligned.rect.size.height.value(), 10.4);
    }
}
