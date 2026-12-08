use std::time::Instant;

use smallvec::SmallVec;

use crate::{
    focus::visible::FocusStyle,
    interaction::{
        AnimationHandle,
        style::{HoverStyle, InteractionStyle, PressStyle},
    },
    math::LogicalRect,
    node::{
        id::NodeId,
        signal::{Signal, SignalId, SignalRef, SignalSlot, Transient},
    },
    window::WindowId,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BindChannel {
    Style,
    Text,
    A11y,
    Canvas,
}

impl BindChannel {
    pub(crate) const ALL: [Self; 4] = [Self::Style, Self::Text, Self::A11y, Self::Canvas];

    pub(crate) const fn index(self) -> usize {
        match self {
            Self::Style => 0,
            Self::Text => 1,
            Self::A11y => 2,
            Self::Canvas => 3,
        }
    }

    pub(crate) const fn bind_flag(self) -> crate::node::dirty::DirtyFlags {
        match self {
            Self::Style => crate::node::dirty::DirtyFlags::BIND_STYLE,
            Self::Text => crate::node::dirty::DirtyFlags::BIND_TEXT,
            Self::A11y => crate::node::dirty::DirtyFlags::BIND_A11Y,
            Self::Canvas => crate::node::dirty::DirtyFlags::BIND_CANVAS,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct Owner {
    pub window: WindowId,
    pub node: NodeId,
    pub channel: BindChannel,
}

pub(crate) type OwnerSet = SmallVec<[Owner; 2]>;

#[derive(Default)]
pub(crate) struct DependencyGraph {
    dependents: ahash::HashMap<SignalId, OwnerSet>,
}

impl DependencyGraph {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn dependents_mut(&mut self, id: SignalId) -> Option<&mut OwnerSet> {
        self.dependents.get_mut(&id)
    }

    #[cfg(feature = "test-support")]
    pub(crate) fn dependents(&self) -> &ahash::HashMap<SignalId, OwnerSet> {
        &self.dependents
    }

    pub(crate) fn replace_deps(&mut self, owner: Owner, old: &[SignalId], new: &[SignalId]) {
        for id in old {
            if new.contains(id) {
                continue;
            }
            let empty = match self.dependents.get_mut(id) {
                Some(set) => {
                    set.retain(|existing| *existing != owner);
                    set.is_empty()
                }
                None => false,
            };
            if empty {
                self.dependents.remove(id);
            }
        }
        for id in new {
            if old.contains(id) {
                continue;
            }
            let set = self.dependents.entry(*id).or_default();
            if !set.contains(&owner) {
                set.push(owner);
            }
        }
    }

    pub(crate) fn detach(&mut self, id: SignalId, owner: Owner) {
        let empty = match self.dependents.get_mut(&id) {
            Some(set) => {
                set.retain(|existing| *existing != owner);
                set.is_empty()
            }
            None => false,
        };
        if empty {
            self.dependents.remove(&id);
        }
    }

    pub(crate) fn node_reader_outside(
        &self,
        signals: &[SignalId],
        removed: &ahash::HashSet<NodeId>,
    ) -> Option<NodeId> {
        for signal in signals {
            let Some(owners) = self.dependents.get(signal) else {
                continue;
            };
            for owner in owners {
                if !removed.contains(&owner.node) {
                    return Some(owner.node);
                }
            }
        }
        None
    }

    pub(crate) fn remove_signal(&mut self, id: SignalId) -> Option<OwnerSet> {
        self.dependents.remove(&id)
    }

    #[cfg(test)]
    pub(crate) fn signal_count(&self) -> usize {
        self.dependents.len()
    }
}

pub(crate) struct ReadTracker {
    deps: SmallVec<[SignalId; 8]>,
    hover_ancestors: SmallVec<[NodeId; 2]>,
    reads_focus: bool,
    reads_hover: bool,
    reads_pressed: bool,
    wake: bool,
}

impl ReadTracker {
    pub(crate) fn new() -> Self {
        Self {
            deps: SmallVec::new(),
            hover_ancestors: SmallVec::new(),
            reads_focus: false,
            reads_hover: false,
            reads_pressed: false,
            wake: false,
        }
    }

    pub(crate) fn record(&mut self, id: SignalId) {
        if !self.deps.contains(&id) {
            self.deps.push(id);
        }
    }

    pub(crate) fn record_focus(&mut self) {
        self.reads_focus = true;
    }

    pub(crate) fn record_hover(&mut self) {
        self.reads_hover = true;
    }

    pub(crate) fn record_press(&mut self) {
        self.reads_pressed = true;
    }

    pub(crate) fn record_hover_ancestor(&mut self, ancestor: NodeId) {
        if !self.hover_ancestors.contains(&ancestor) {
            self.hover_ancestors.push(ancestor);
        }
    }

    pub(crate) fn record_wake(&mut self) {
        self.wake = true;
    }

    #[must_use]
    pub(crate) fn hover_ancestors(&self) -> &[NodeId] {
        &self.hover_ancestors
    }

    #[must_use]
    pub(crate) fn wake_requested(&self) -> bool {
        self.wake
    }

    #[must_use]
    pub(crate) fn reads_focus(&self) -> bool {
        self.reads_focus
    }

    #[must_use]
    pub(crate) fn reads_hover(&self) -> bool {
        self.reads_hover
    }

    #[must_use]
    pub(crate) fn reads_pressed(&self) -> bool {
        self.reads_pressed
    }

    pub(crate) fn as_slice(&self) -> &[SignalId] {
        &self.deps
    }

    pub(crate) fn into_inner(self) -> SmallVec<[SignalId; 8]> {
        self.deps
    }
}

pub struct ReadCtx<'a> {
    values: &'a [SignalSlot],
    focus: FocusStyle,
    interaction: InteractionStyle<'a>,
    frame_time: Instant,
    layout_bounds: LogicalRect,
    tracker: &'a mut ReadTracker,
}

impl<'a> ReadCtx<'a> {
    pub(crate) fn new(
        values: &'a [SignalSlot],
        focus: FocusStyle,
        interaction: InteractionStyle<'a>,
        frame_time: Instant,
        layout_bounds: LogicalRect,
        tracker: &'a mut ReadTracker,
    ) -> Self {
        Self {
            values,
            focus,
            interaction,
            frame_time,
            layout_bounds,
            tracker,
        }
    }

    pub fn frame_time(&self) -> Instant {
        self.frame_time
    }

    pub fn read_animation(&self, handle: AnimationHandle) -> f32 {
        handle.value()
    }

    pub fn layout_bounds(&self) -> LogicalRect {
        self.layout_bounds
    }

    pub fn focus(&mut self) -> FocusStyle {
        self.tracker.record_focus();
        self.focus
    }

    pub fn hover(&mut self) -> HoverStyle {
        self.tracker.record_hover();
        self.interaction.hover
    }

    pub fn pressed(&mut self) -> PressStyle {
        self.tracker.record_press();
        self.interaction.press
    }

    pub fn hover_contains(&mut self, ancestor: NodeId) -> bool {
        self.tracker.record_hover();
        self.tracker.record_hover_ancestor(ancestor);
        self.interaction.hover_chain.contains(&ancestor)
    }

    pub fn request_frame(&mut self) {
        self.tracker.record_wake();
    }

    pub fn read<T: 'static>(&mut self, signal: &Signal<T>) -> SignalRef<T> {
        let id = signal.id();
        let slot = self
            .values
            .get(id.index() as usize)
            .expect("signal id out of range: engine invariant broken")
            .live(id);
        self.tracker.record(id);
        slot.read_owned(id)
    }

    pub fn read_transient<T: 'static>(&mut self, transient: &Transient<T>) -> SignalRef<T> {
        let id = transient.id();
        self.slot(id).read_transient(id)
    }

    #[cfg(test)]
    #[must_use]
    pub fn peek<T: 'static>(&self, signal: &Signal<T>) -> SignalRef<T> {
        self.slot(signal.id()).read_owned(signal.id())
    }

    fn slot(&self, id: SignalId) -> &SignalSlot {
        self.values
            .get(id.index() as usize)
            .expect("signal id out of range: engine invariant broken")
            .live(id)
    }
}

#[cfg(test)]
mod tests {
    use super::{DependencyGraph, Owner, OwnerSet, ReadCtx, ReadTracker};
    use crate::{
        focus::visible::FocusStyle,
        node::{
            id::NodeId,
            signal::{SignalId, StateStore},
        },
        window::WindowId,
    };

    fn node_owner(index: u32) -> Owner {
        Owner {
            window: WindowId::for_test(1),
            node: NodeId::for_test(index, 1),
            channel: super::BindChannel::Style,
        }
    }

    fn signal(index: u32) -> SignalId {
        SignalId::for_test(index)
    }

    #[test]
    fn read_tracker_dedupes_and_keeps_first_order() {
        let mut tracker = ReadTracker::new();
        tracker.record(signal(3));
        tracker.record(signal(1));
        tracker.record(signal(3));

        assert_eq!(tracker.as_slice(), &[signal(3), signal(1)]);
        assert_eq!(tracker.into_inner().len(), 2);
    }

    #[test]
    fn replace_deps_adds_new_edges() {
        let mut graph = DependencyGraph::new();
        let owner = node_owner(0);

        graph.replace_deps(owner, &[], &[signal(0), signal(1)]);

        assert_eq!(
            graph.dependents_mut(signal(0)).map(|set| set.as_slice()),
            Some([owner].as_slice())
        );
        assert_eq!(
            graph.dependents_mut(signal(1)).map(|set| set.as_slice()),
            Some([owner].as_slice())
        );
    }

    #[test]
    fn replace_deps_removes_missing_edges() {
        let mut graph = DependencyGraph::new();
        let owner = node_owner(0);

        graph.replace_deps(owner, &[], &[signal(0), signal(1)]);
        graph.replace_deps(owner, &[signal(0), signal(1)], &[signal(1)]);

        assert!(
            graph.dependents_mut(signal(0)).is_none(),
            "空集合必须删除表项"
        );
        assert!(graph.dependents_mut(signal(1)).is_some());
    }

    #[test]
    fn replace_deps_is_idempotent() {
        let mut graph = DependencyGraph::new();
        let owner = node_owner(0);

        graph.replace_deps(owner, &[], &[signal(0)]);
        graph.replace_deps(owner, &[signal(0)], &[signal(0)]);

        let set = graph.dependents_mut(signal(0)).expect("表项存在");
        assert_eq!(set.len(), 1, "同一 owner 只能有一份");
    }

    #[test]
    fn replace_deps_replaces_not_accumulates() {
        let mut graph = DependencyGraph::new();
        let owner = node_owner(0);

        graph.replace_deps(owner, &[], &[signal(0)]);
        graph.replace_deps(owner, &[signal(0)], &[signal(1)]);

        assert!(graph.dependents_mut(signal(0)).is_none());
        assert!(graph.dependents_mut(signal(1)).is_some());
    }

    #[test]
    fn detach_removes_edge_and_entry() {
        let mut graph = DependencyGraph::new();
        let owner = node_owner(0);
        graph.replace_deps(owner, &[], &[signal(0)]);

        graph.detach(signal(0), owner);

        assert!(
            graph.dependents_mut(signal(0)).is_none(),
            "最后一条边删除后表项必须消失"
        );
        assert!(graph.remove_signal(signal(0)).is_none());
    }

    #[test]
    fn owner_set_inline_capacity() {
        let mut set = OwnerSet::new();
        set.push(node_owner(0));
        set.push(node_owner(1));
        assert!(!set.spilled(), "2 个 owner 必须内联");
        set.push(node_owner(2));
        assert!(set.spilled(), "第 3 个 owner 才溢出到堆");
    }

    #[test]
    fn peek_reads_without_tracking() {
        let mut store = StateStore::with_capacity(1);
        let id = store.push_owned(7u32);
        let mut tracker = ReadTracker::new();
        let signal = crate::node::signal::Signal::<u32>::new(id);
        let ctx = ReadCtx::new(
            store.values(),
            FocusStyle {
                focused: false,
                visible: false,
                within: false,
            },
            crate::interaction::style::InteractionStyle {
                hover: crate::interaction::style::HoverStyle::default(),
                press: crate::interaction::style::PressStyle::default(),
                hover_chain: &[],
            },
            std::time::Instant::now(),
            crate::math::LogicalRect::default(),
            &mut tracker,
        );

        assert_eq!(*ctx.peek(&signal), 7);
        assert!(tracker.as_slice().is_empty(), "peek 不得登记依赖");
    }
}
