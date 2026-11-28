use smol_str::{SmolStr, format_smolstr};
use ui_core::{
    a11y::{A11yOverride, A11yPatch, A11yRole},
    app::App,
    event::Action,
    focus::behavior::FocusBehavior,
    math::{LogicalPx, LogicalRect, px},
    node::{builder::NodeBuilder, id::NodeId, signal::Signal},
    paint::style::{Cursor, PaintSpec, StylePatch},
    window::WindowId,
};

use super::{Scene, TEXT_RGBA, card, color, ring, text_style};

pub(crate) const LABELS: [&str; 3] = ["色块 1（红）", "色块 2（绿）", "色块 3（蓝）"];

const BASES: [[u8; 4]; 3] = [
    [0xE5, 0x48, 0x4D, 0xFF],
    [0x30, 0xA4, 0x6C, 0xFF],
    [0x00, 0x91, 0xFF, 0xFF],
];

const HIGHLIGHTS: [[u8; 4]; 3] = [
    [0xF2, 0x55, 0x5A, 0xFF],
    [0x3C, 0xB1, 0x79, 0xFF],
    [0x2B, 0x9F, 0xFF, 0xFF],
];

const HEX: [&str; 3] = ["#E5484D", "#30A46C", "#0091FF"];

const SLOTS: [(LogicalPx, LogicalPx, LogicalPx, LogicalPx); 3] = [
    (px(18.0), px(42.0), px(150.0), px(88.0)),
    (px(202.0), px(42.0), px(150.0), px(88.0)),
    (px(386.0), px(42.0), px(150.0), px(88.0)),
];

pub(crate) fn build(
    app: &mut App,
    window: WindowId,
    panel: NodeId,
    active: Signal<u8>,
) -> Vec<NodeId> {
    let mut swatches = Vec::with_capacity(SLOTS.len());
    for (index, slot) in SLOTS.iter().enumerate() {
        let base = color(BASES[index]);
        let highlight = color(HIGHLIGHTS[index]);
        let node = NodeBuilder::boxed()
            .layout_override(LogicalRect::new(slot.0, slot.1, slot.2, slot.3))
            .paint(PaintSpec {
                background: base,
                corner_radius: [px(12.0); 4],
                ..PaintSpec::default()
            })
            .on_click(Action::custom("swatch.select"))
            .focus(FocusBehavior::Tab)
            .a11y(A11yOverride {
                role: Some(A11yRole::RadioButton),
                label: Some(SmolStr::new_static(LABELS[index])),
                ..A11yOverride::default()
            })
            .bind_style(move |cx| {
                let selected = usize::from(*cx.read(&active)) == index;
                StylePatch {
                    background: Some(if selected { highlight } else { base }),
                    cursor: Some(Cursor::Pointer),
                    focus_ring: Some(ring()),
                    ..StylePatch::default()
                }
            })
            .bind_a11y(move |cx| A11yPatch {
                checked: Some(usize::from(*cx.read(&active)) == index),
                ..A11yPatch::default()
            })
            .build(card::tree(app, window), panel)
            .expect("色块挂载");
        swatches.push(node);
    }
    let _ = card::bound_label(
        app,
        window,
        panel,
        LogicalRect::new(px(18.0), px(142.0), px(520.0), px(20.0)),
        text_style(px(12.5), 400, TEXT_RGBA),
        move |cx| selected_line(*cx.read(&active)),
    );
    swatches
}

fn selected_line(active: u8) -> SmolStr {
    let index = usize::from(active);
    if index < LABELS.len() {
        format_smolstr!("选中：{} · {}", LABELS[index], HEX[index])
    } else {
        SmolStr::new_static("选中：（无）—— 点击任一色块")
    }
}

pub(crate) fn install(app: &mut App, scene: &Scene) {
    let swatches = scene.swatches.clone();
    let active = scene.active;
    app.on_action(Action::custom("swatch.select"), move |ctx| {
        let Some(index) = swatches.iter().position(|node| *node == ctx.node()) else {
            return;
        };
        ctx.write(&active, index as u8);
        let _ = ctx.app_mut().set_clipboard_text(HEX[index]);
    });
}

#[cfg(test)]
mod tests {
    use super::{HEX, LABELS, selected_line};

    #[test]
    fn selected_line_names_the_swatch_and_its_hex() {
        assert_eq!(selected_line(0).as_str(), "选中：色块 1（红） · #E5484D");
        assert_eq!(selected_line(2).as_str(), "选中：色块 3（蓝） · #0091FF");
        assert_eq!(
            selected_line(u8::MAX).as_str(),
            "选中：（无）—— 点击任一色块"
        );
    }

    #[test]
    fn labels_and_hex_are_aligned() {
        assert_eq!(LABELS.len(), HEX.len());
        for (label, hex) in LABELS.iter().zip(HEX) {
            assert!(label.starts_with("色块"));
            assert!(hex.starts_with('#'));
            assert_eq!(hex.len(), 7);
        }
    }
}

#[cfg(all(test, feature = "test-support"))]
mod showcase_tests {
    use ui_core::{
        a11y::A11yRole,
        event::{InputEvent, Modifiers, PointerButton},
        math::LogicalPoint,
    };

    use crate::scene::test_support::{frame, setup_installed};

    #[test]
    fn clicking_a_swatch_selects_it_for_the_a11y_tree() {
        let (mut test, window, _scene) = setup_installed();
        test.enable_a11y_capture();
        frame(&mut test);

        let card = crate::scene::FOCUS_CARD.origin;
        let center = LogicalPoint::new(card.x + 202.0 + 75.0, card.y + 42.0 + 44.0);
        let _ = test.inject(InputEvent::pointer_down(
            center,
            PointerButton::Primary,
            Modifiers::empty(),
        ));
        let _ = test.inject(InputEvent::pointer_up(
            center,
            PointerButton::Primary,
            Modifiers::empty(),
        ));
        frame(&mut test);

        let focused = test
            .app()
            .focus(window)
            .node
            .expect("点击色块后焦点落在它上面");
        let snapshot = test.a11y().expect("选中态变化必须产生 a11y 交付");
        let record = snapshot
            .node_for(focused)
            .expect("被点中的色块必须出现在增量交付里");
        assert_eq!(record.role, A11yRole::RadioButton);
        assert_eq!(
            record.checked,
            Some(true),
            "点击后必须写 Toggled（RadioButton 的选中态通道是 checked，不是 selected）"
        );
        assert_eq!(record.selected, None, "selected 不参与 RadioButton 语义");
        assert!(test.app().a11y_diagnostics().is_empty());
    }
}
