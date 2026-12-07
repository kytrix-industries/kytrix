use crate::{
    math::{DevicePixelRatio, DeviceRect, LogicalPoint, dp},
    render::compositor::{DamageRects, Plan},
};

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ScrollDelta {
    pub slot: u32,
    pub parent: u32,
    pub offset: LogicalPoint,
    pub own_viewport: DeviceRect,
    pub clean: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ScrollThumbOverlay {
    pub scroll_slot: u32,
    pub translate_slot: u32,
    pub base: [f32; 2],
    pub position: [f32; 2],
    pub travel: [f32; 2],
    pub limit: [f32; 2],
    pub damage: crate::math::DeviceRect,
    pub thumb_scroll: u32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ScrollSlotPaint {
    pub offset: LogicalPoint,
    pub viewport: DeviceRect,
    pub parent: u32,
}

impl ScrollSlotPaint {
    pub(crate) fn sentinel() -> Self {
        Self {
            offset: LogicalPoint::ZERO,
            viewport: DeviceRect::default(),
            parent: 0,
        }
    }
}

#[derive(Default)]
pub(crate) struct ScrollTable {
    paint: Vec<LogicalPoint>,
    current: Vec<LogicalPoint>,
    viewports: Vec<DeviceRect>,
    parents: Vec<u32>,
    changed: Vec<u32>,
}

impl ScrollTable {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn apply(&mut self, deltas: &[ScrollDelta], scale: DevicePixelRatio) -> &[u32] {
        self.changed.clear();
        for delta in deltas {
            let index = delta.slot as usize;
            let fresh = index >= self.paint.len();
            if fresh {
                self.paint.resize(index + 1, LogicalPoint::ZERO);
                self.current.resize(index + 1, LogicalPoint::ZERO);
                self.viewports.resize(index + 1, DeviceRect::default());
                self.parents.resize(index + 1, 0);
            }
            self.viewports[index] = delta.own_viewport;
            self.parents[index] = delta.parent;
            if delta.clean || fresh {
                self.paint[index] = delta.offset;
                if self.current[index] != delta.offset {
                    self.current[index] = delta.offset;
                    self.changed.push(delta.slot);
                }
            }
            let _ = scale;
        }
        &self.changed
    }

    pub(crate) fn physical_offset(&self, slot: u32, scale: DevicePixelRatio) -> [f32; 2] {
        let offset = self.accumulated(slot);
        let factor = scale.factor();
        [(-offset.x * factor).value(), (-offset.y * factor).value()]
    }

    fn accumulated(&self, slot: u32) -> LogicalPoint {
        let index = slot as usize;
        let mut total = self
            .current
            .get(index)
            .copied()
            .unwrap_or(LogicalPoint::ZERO);
        let mut parent = self.parents.get(index).copied().unwrap_or(0);
        let mut hops = 0;
        while parent != 0 && hops < crate::interaction::scroll::MAX_CHAIN_HOPS {
            let node = parent as usize;
            total += self
                .current
                .get(node)
                .copied()
                .unwrap_or(LogicalPoint::ZERO)
                - self.paint.get(node).copied().unwrap_or(LogicalPoint::ZERO);
            parent = self.parents.get(node).copied().unwrap_or(0);
            hops += 1;
        }
        total
    }

    #[cfg(test)]
    pub(crate) fn viewport(&self, slot: u32) -> Option<DeviceRect> {
        self.viewports.get(slot as usize).copied()
    }

    #[cfg(test)]
    pub(crate) fn set_offset(&mut self, slot: u32, offset: LogicalPoint) -> bool {
        let index = slot as usize;
        if self.paint.len() <= index {
            self.paint.resize(index + 1, LogicalPoint::ZERO);
            self.current.resize(index + 1, LogicalPoint::ZERO);
            self.viewports.resize(index + 1, DeviceRect::default());
            self.parents.resize(index + 1, 0);
        }
        if self.current[index] == offset {
            return false;
        }
        self.current[index] = offset;
        true
    }

    pub(crate) fn offset(&self, slot: u32) -> LogicalPoint {
        self.current
            .get(slot as usize)
            .copied()
            .unwrap_or(LogicalPoint::ZERO)
    }

    pub(crate) fn to_payload(&self, scale: DevicePixelRatio, out: &mut Vec<[f32; 2]>) {
        out.clear();
        out.extend((0..self.paint.len() as u32).map(|slot| self.physical_offset(slot, scale)));
    }

    pub(crate) fn viewports_to_payload(&self, scale: DevicePixelRatio, out: &mut Vec<[i32; 4]>) {
        out.clear();
        out.extend((0..self.paint.len() as u32).map(|slot| {
            let rect = self.chained_viewport(slot, scale);
            [
                rect.x0.value(),
                rect.y0.value(),
                rect.x1.value(),
                rect.y1.value(),
            ]
        }));
    }

    fn chained_viewport(&self, slot: u32, scale: DevicePixelRatio) -> DeviceRect {
        if slot == 0 {
            return self.viewports.first().copied().unwrap_or_default();
        }
        let mut chain = smallvec::SmallVec::<[u32; 8]>::new();
        let mut cursor = slot;
        let mut hops = 0;
        while cursor != 0 && hops <= crate::interaction::scroll::MAX_CHAIN_HOPS {
            chain.push(cursor);
            cursor = self.parents.get(cursor as usize).copied().unwrap_or(0);
            hops += 1;
        }
        let mut rect = DeviceRect::default();
        let mut first = true;
        let mut above = LogicalPoint::ZERO;
        for node in chain.iter().rev().copied() {
            let shifted = self.shift_viewport(node, above, scale);
            rect = if first {
                shifted
            } else {
                rect.intersect(shifted)
            };
            first = false;
            let index = node as usize;
            above += self
                .current
                .get(index)
                .copied()
                .unwrap_or(LogicalPoint::ZERO)
                - self.paint.get(index).copied().unwrap_or(LogicalPoint::ZERO);
        }
        rect
    }

    fn shift_viewport(
        &self,
        slot: u32,
        above: LogicalPoint,
        scale: DevicePixelRatio,
    ) -> DeviceRect {
        let viewport = self
            .viewports
            .get(slot as usize)
            .copied()
            .unwrap_or_default();
        if above == LogicalPoint::ZERO {
            return viewport;
        }
        let factor = scale.factor();
        let dx = (-above.x * factor).value().round() as i32;
        let dy = (-above.y * factor).value().round() as i32;
        viewport.translate(crate::math::DevicePoint {
            x: dp(dx),
            y: dp(dy),
        })
    }
}

pub(crate) fn scroll_damage(viewport: DeviceRect) -> Option<DeviceRect> {
    let width = viewport.x1 - viewport.x0;
    let height = viewport.y1 - viewport.y0;
    (width > 0 && height > 0).then_some(viewport)
}

pub(crate) fn push_scroll_damage(plan: Plan, viewports: &[DeviceRect]) -> Plan {
    if viewports.is_empty() {
        return plan;
    }
    let base = match plan {
        Plan::Full => return Plan::Full,
        Plan::Partial(rects) => rects,
        Plan::Idle => DamageRects::new(),
    };
    let mut rects = base;
    for viewport in viewports {
        if let Some(damage) = scroll_damage(*viewport)
            && !rects.push(damage)
        {
            return Plan::Full;
        }
    }
    Plan::Partial(rects)
}

#[cfg(test)]
mod tests {
    use super::{ScrollDelta, ScrollTable, push_scroll_damage, scroll_damage};
    use crate::{
        math::{DevicePixelRatio, DeviceRect, LogicalPoint, dp, px},
        render::compositor::{DamageRects, Plan},
    };

    fn scroll_delta(slot: u32, y: f32) -> ScrollDelta {
        ScrollDelta {
            slot,
            parent: 0,
            offset: LogicalPoint::new(px(0.0), px(y)),
            own_viewport: DeviceRect::new(dp(0), dp(0), dp(64), dp(64)),
            clean: true,
        }
    }

    #[test]
    fn the_scroll_table_rewrites_offsets_for_the_compositor_slide() {
        let scale = DevicePixelRatio::ONE;
        let viewport = DeviceRect::new(dp(0), dp(0), dp(64), dp(64));
        let mut table = ScrollTable::new();
        let _ = table.apply(&[scroll_delta(1, 0.0)], scale);
        assert_eq!(
            table.viewport(1),
            Some(viewport),
            "槽位视口是逐块 damage 的来源"
        );
        assert!(table.set_offset(1, LogicalPoint::new(px(0.0), px(30.0))));
        assert_eq!(
            table.physical_offset(1, scale),
            [0.0, -30.0],
            "滑轨写入的偏移必须直接成为载荷平移量"
        );
        assert!(
            !table.set_offset(1, LogicalPoint::new(px(0.0), px(30.0))),
            "同值写入必须报告未变化（damage 只覆盖真的动了的那一帧）"
        );
        assert!(
            table.set_offset(2, LogicalPoint::new(px(5.0), px(0.0))),
            "未出现过的槽位必须按需扩容再写入"
        );
        assert_eq!(
            table.viewport(2),
            Some(DeviceRect::new(dp(0), dp(0), dp(0), dp(0)))
        );
    }

    #[test]
    fn the_scroll_table_converts_to_physical_offsets() {
        let mut table = ScrollTable::new();
        let scale = DevicePixelRatio::new(2.0).expect("scale");
        let deltas = [ScrollDelta {
            slot: 0,
            parent: 0,
            offset: LogicalPoint::new(px(0.0), px(-10.0)),
            own_viewport: DeviceRect::new(dp(0), dp(0), dp(100), dp(100)),
            clean: true,
        }];
        assert_eq!(table.apply(&deltas, scale), &[0]);
        assert_eq!(
            table.physical_offset(0, scale),
            [0.0, 20.0],
            "offset 是「内容位移」，绘制期要加的是它的相反数（−(−10)×2 = +20）"
        );
        let mut out = Vec::new();
        table.to_payload(scale, &mut out);
        assert_eq!(out, vec![[0.0, 20.0]]);
        assert!(table.apply(&deltas, scale).is_empty());
    }

    #[test]
    fn the_scroll_table_carries_the_screen_clip_of_every_slot() {
        let mut table = ScrollTable::new();
        let viewport = DeviceRect::new(dp(10), dp(20), dp(110), dp(220));
        let _ = table.apply(
            &[ScrollDelta {
                slot: 1,
                parent: 0,
                offset: LogicalPoint::new(px(0.0), px(5.0)),
                own_viewport: viewport,
                clean: true,
            }],
            DevicePixelRatio::ONE,
        );
        let mut out = Vec::new();
        table.viewports_to_payload(DevicePixelRatio::ONE, &mut out);
        assert_eq!(
            out,
            vec![[0, 0, 0, 0], [10, 20, 110, 220]],
            "槽位 0 是哨兵（零面积），槽位 1 = 容器视口"
        );
    }

    #[test]
    fn a_nested_slot_accumulates_every_ancestor_offset_into_one_payload_translation() {
        let scale = DevicePixelRatio::ONE;
        let outer_viewport = DeviceRect::new(dp(0), dp(0), dp(100), dp(200));
        let inner_viewport = DeviceRect::new(dp(0), dp(40), dp(100), dp(140));
        let mut table = ScrollTable::new();
        let _ = table.apply(
            &[
                ScrollDelta {
                    slot: 1,
                    parent: 0,
                    offset: LogicalPoint::ZERO,
                    own_viewport: outer_viewport,
                    clean: true,
                },
                ScrollDelta {
                    slot: 2,
                    parent: 1,
                    offset: LogicalPoint::ZERO,
                    own_viewport: inner_viewport,
                    clean: true,
                },
            ],
            scale,
        );
        assert!(table.set_offset(1, LogicalPoint::new(px(0.0), px(48.0))));
        assert_eq!(
            table.physical_offset(1, scale),
            [0.0, -48.0],
            "外层自身槽位的平移是绝对偏移"
        );
        assert_eq!(
            table.physical_offset(2, scale),
            [0.0, -48.0],
            "内层槽位必须叠加外层的累计偏移（一次且仅一次）"
        );
        assert!(table.set_offset(2, LogicalPoint::new(px(0.0), px(16.0))));
        assert_eq!(
            table.physical_offset(2, scale),
            [0.0, -64.0],
            "内层自身偏移与外层累计偏移相加，不得丢失任何一级"
        );
        let mut clip = Vec::new();
        table.viewports_to_payload(scale, &mut clip);
        assert_eq!(clip[1], [0, 0, 100, 200], "外层裁剪区不随自身滚动移动");
        assert_eq!(
            clip[2],
            [0, 0, 100, 92],
            "内层裁剪区 = 外层视口 ∩（内层视口 − 外层累计位移）：40−48 = −8 → 收窄到 0..92"
        );
    }

    #[test]
    fn a_dirty_delta_never_moves_the_paint_baseline_of_its_descendants() {
        let scale = DevicePixelRatio::ONE;
        let outer_viewport = DeviceRect::new(dp(0), dp(0), dp(100), dp(200));
        let inner_viewport = DeviceRect::new(dp(0), dp(40), dp(100), dp(140));
        let mut table = ScrollTable::new();
        let _ = table.apply(
            &[
                ScrollDelta {
                    slot: 1,
                    parent: 0,
                    offset: LogicalPoint::ZERO,
                    own_viewport: outer_viewport,
                    clean: true,
                },
                ScrollDelta {
                    slot: 2,
                    parent: 1,
                    offset: LogicalPoint::ZERO,
                    own_viewport: inner_viewport,
                    clean: true,
                },
            ],
            scale,
        );
        assert!(table.set_offset(1, LogicalPoint::new(px(0.0), px(30.0))));
        let _ = table.apply(
            &[ScrollDelta {
                slot: 1,
                parent: 0,
                offset: LogicalPoint::new(px(0.0), px(10.0)),
                own_viewport: outer_viewport,
                clean: false,
            }],
            scale,
        );
        assert_eq!(
            table.physical_offset(2, scale),
            [0.0, -30.0],
            "交棒期间 UI 帧的陈旧偏移不得重设烘焙基准（否则内层会二次位移）"
        );
        assert!(table.set_offset(1, LogicalPoint::new(px(0.0), px(40.0))));
        assert_eq!(
            table.physical_offset(2, scale),
            [0.0, -40.0],
            "交棒继续推进时内层只跟随一次累计位移"
        );
    }

    #[test]
    fn scrolling_down_moves_baked_content_up() {
        let mut table = ScrollTable::new();
        let scale = DevicePixelRatio::new(1.5).expect("scale");
        let _ = table.apply(
            &[ScrollDelta {
                slot: 1,
                parent: 0,
                offset: LogicalPoint::new(px(0.0), px(1.0)),
                own_viewport: DeviceRect::new(dp(0), dp(0), dp(10), dp(10)),
                clean: true,
            }],
            scale,
        );
        assert_eq!(table.physical_offset(1, scale), [0.0, -1.5]);
        assert_eq!(table.physical_offset(0, scale), [0.0, 0.0], "槽 0 = 不平移");
    }

    #[test]
    fn scroll_damage_is_the_viewport() {
        let viewport = DeviceRect::new(dp(4), dp(5), dp(60), dp(65));
        assert_eq!(scroll_damage(viewport), Some(viewport));
        assert_eq!(
            scroll_damage(DeviceRect::new(dp(4), dp(5), dp(4), dp(65))),
            None
        );
    }

    #[test]
    fn scroll_damage_is_merged_into_the_plan() {
        let viewport = DeviceRect::new(dp(0), dp(0), dp(32), dp(32));
        assert_eq!(
            push_scroll_damage(Plan::Idle, &[viewport]),
            Plan::Partial({
                let mut rects = DamageRects::new();
                assert!(rects.push(viewport));
                rects
            })
        );
        assert_eq!(push_scroll_damage(Plan::Full, &[viewport]), Plan::Full);
        let many = vec![viewport; crate::render::damage::MAX_DAMAGE_RECTS + 1];
        assert_eq!(push_scroll_damage(Plan::Idle, &many), Plan::Full);
    }
}
