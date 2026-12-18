use std::collections::VecDeque;

use market_model::instrument::InstrumentSelection;
use smol_str::SmolStr;
use ui::{color::Color, kit::icon::IconName, theme::Theme};

use crate::persistence::{FollowGroup, PaneId};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FollowGroupBadgeColors {
    pub foreground: Color,
    pub background: Color,
    pub border: Color,
    pub dot: Color,
}

pub fn follow_group_colors(theme: &Theme, group: FollowGroup) -> FollowGroupBadgeColors {
    let entry = theme.palette.follow_groups[group.index()];
    FollowGroupBadgeColors {
        foreground: entry.foreground,
        background: entry.background,
        border: entry.border,
        dot: entry.dot,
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

pub const fn follow_group_icon(group: Option<FollowGroup>) -> IconName {
    match group {
        Some(g) => match g.number() {
            1 => IconName::NumberSquareOne,
            2 => IconName::NumberSquareTwo,
            3 => IconName::NumberSquareThree,
            4 => IconName::NumberSquareFour,
            5 => IconName::NumberSquareFive,
            6 => IconName::NumberSquareSix,
            7 => IconName::NumberSquareSeven,
            8 => IconName::NumberSquareEight,
            _ => IconName::NumberSquareNine,
        },
        None => IconName::SquareLogo,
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
