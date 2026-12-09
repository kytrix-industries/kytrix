use std::collections::VecDeque;

use market_participants_model::market::selection::InstrumentSelection;
use smol_str::SmolStr;
use ui_core::color::Color;
use ui_kit::theme::Appearance;

use crate::identity::{FollowGroup, PaneId};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FollowGroupBadgeColors {
    pub foreground: Color,
    pub background: Color,
    pub border: Color,
    pub dot: Color,
}

pub fn follow_group_colors(group: FollowGroup, appearance: Appearance) -> FollowGroupBadgeColors {
    match appearance {
        Appearance::Dark => {
            let accent = match group.number() {
                1 => Color::hex(0x38BDF8),
                2 => Color::hex(0x34D399),
                3 => Color::hex(0xFBBF24),
                4 => Color::hex(0xFB7185),
                5 => Color::hex(0xA78BFA),
                6 => Color::hex(0xFB923C),
                7 => Color::hex(0x2DD4BF),
                8 => Color::hex(0xE879F9),
                _ => Color::hex(0xCBD5E1),
            };
            FollowGroupBadgeColors {
                foreground: accent,
                background: accent.with_opacity(0.055),
                border: accent.with_opacity(0.32),
                dot: accent,
            }
        }
        Appearance::Light => {
            let accent = match group.number() {
                1 => Color::hex(0x0369A1),
                2 => Color::hex(0x047857),
                3 => Color::hex(0x92400E),
                4 => Color::hex(0xBE123C),
                5 => Color::hex(0x6D28D9),
                6 => Color::hex(0x9A3412),
                7 => Color::hex(0x115E59),
                8 => Color::hex(0x86198F),
                _ => Color::hex(0x334155),
            };
            FollowGroupBadgeColors {
                foreground: accent,
                background: accent.with_opacity(0.11),
                border: accent.with_opacity(0.36),
                dot: accent,
            }
        }
    }
}

pub fn follow_group_label(group: FollowGroup) -> SmolStr {
    match group.number() {
        1 => SmolStr::new_static("1"),
        2 => SmolStr::new_static("2"),
        3 => SmolStr::new_static("3"),
        4 => SmolStr::new_static("4"),
        5 => SmolStr::new_static("5"),
        6 => SmolStr::new_static("6"),
        7 => SmolStr::new_static("7"),
        8 => SmolStr::new_static("8"),
        _ => SmolStr::new_static("9"),
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FollowMissingTabPolicy {
    #[default]
    PreviewSlot,
    AlwaysAppend,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FollowOutcome {
    Accepted,
    Highlighted,
    RejectedIncompatible,
    Ignored,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FollowBroadcast {
    pub group: FollowGroup,
    pub origin: PaneId,
    pub selection: InstrumentSelection,
    pub revision: u64,
}

#[derive(Clone, Debug, Default)]
struct GroupSlot {
    selection: Option<InstrumentSelection>,
    revision: u64,
    last_origin: Option<PaneId>,
}

#[derive(Default)]
pub struct InstrumentFollowHub {
    groups: [GroupSlot; 9],
    next_revision: u64,
    pending: VecDeque<FollowBroadcast>,
}

impl InstrumentFollowHub {
    pub fn new() -> Self {
        Self {
            groups: std::array::from_fn(|_| GroupSlot::default()),
            next_revision: 1,
            pending: VecDeque::with_capacity(8),
        }
    }

    pub fn current_selection(&self, group: FollowGroup) -> Option<&InstrumentSelection> {
        self.groups[group.index()].selection.as_ref()
    }

    pub fn current_revision(&self, group: FollowGroup) -> u64 {
        self.groups[group.index()].revision
    }

    pub fn enqueue_publish(
        &mut self,
        group: FollowGroup,
        origin: PaneId,
        selection: InstrumentSelection,
    ) -> bool {
        let slot = &mut self.groups[group.index()];
        if slot.selection.as_ref() == Some(&selection) && slot.last_origin.as_ref() == Some(&origin)
        {
            return false;
        }
        let revision = self.next_revision;
        self.next_revision = self.next_revision.wrapping_add(1).max(1);
        slot.selection = Some(selection.clone());
        slot.revision = revision;
        slot.last_origin = Some(origin.clone());
        self.pending.push_back(FollowBroadcast {
            group,
            origin,
            selection,
            revision,
        });
        true
    }

    pub fn seed_silent(&mut self, group: FollowGroup, selection: InstrumentSelection) {
        let slot = &mut self.groups[group.index()];
        if slot.selection.is_none() {
            slot.selection = Some(selection);
            slot.revision = self.next_revision;
            self.next_revision = self.next_revision.wrapping_add(1).max(1);
        }
    }

    pub fn has_pending(&self) -> bool {
        !self.pending.is_empty()
    }

    pub fn drain_pending(&mut self) -> Vec<FollowBroadcast> {
        self.pending.drain(..).collect()
    }

    pub fn clear(&mut self) {
        for slot in &mut self.groups {
            slot.selection = None;
            slot.revision = 0;
            slot.last_origin = None;
        }
        self.pending.clear();
    }
}
