use std::{
    alloc::{GlobalAlloc, Layout},
    mem::size_of,
    sync::atomic::{AtomicU64, Ordering},
};

use serde::Serialize;

use crate::{
    node::{
        id::NodeId,
        tree::{Node, NodeTree},
    },
    paint::{
        instance::GpuPrimitive,
        primitive::{PositionedGlyph, Primitive},
        style::{PaintSpec, Style},
    },
    text::{ShapedLine, TextContent},
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct MemoryReport {
    pub live_bytes: u64,
    pub peak_bytes: u64,
    pub alloc_calls: u64,
    pub free_calls: u64,
}

pub const PROCESS_RESIDENT_BUDGET_BYTES: u64 = 60 * 1_024 * 1_024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct ResidentSample {
    pub resident_bytes: u64,
    pub budget_bytes: u64,
}

impl ResidentSample {
    #[must_use]
    pub const fn within_budget(self) -> bool {
        self.resident_bytes <= self.budget_bytes
    }
}

#[must_use]
pub fn process_resident_sample() -> Option<ResidentSample> {
    process_resident_bytes().map(|resident_bytes| ResidentSample {
        resident_bytes,
        budget_bytes: PROCESS_RESIDENT_BUDGET_BYTES,
    })
}

#[cfg(windows)]
#[must_use]
pub fn process_resident_bytes() -> Option<u64> {
    use windows::Win32::System::{
        ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS},
        Threading::GetCurrentProcess,
    };

    let mut counters = PROCESS_MEMORY_COUNTERS::default();
    let size = u32::try_from(size_of::<PROCESS_MEMORY_COUNTERS>()).ok()?;
    unsafe { GetProcessMemoryInfo(GetCurrentProcess(), &mut counters, size) }.ok()?;
    Some(counters.WorkingSetSize as u64)
}

#[cfg(not(windows))]
#[must_use]
pub fn process_resident_bytes() -> Option<u64> {
    None
}

impl MemoryReport {
    #[must_use]
    pub fn delta_from(self, baseline: Self) -> Self {
        Self {
            live_bytes: self.live_bytes.saturating_sub(baseline.live_bytes),
            peak_bytes: self.peak_bytes.saturating_sub(baseline.peak_bytes),
            alloc_calls: self.alloc_calls.saturating_sub(baseline.alloc_calls),
            free_calls: self.free_calls.saturating_sub(baseline.free_calls),
        }
    }
}

#[derive(Clone, Copy, Debug, Serialize)]
pub struct MemoryFootprint {
    pub report: MemoryReport,
    pub nodes: u64,
    pub model_bytes_per_node: u32,
    pub model_live_bytes: u64,
    pub bytes_per_node: f64,
    #[serde(rename = "f")]
    pub allocation_factor: f64,
}

impl MemoryFootprint {
    #[must_use]
    pub fn new(report: MemoryReport, nodes: u64, model_bytes_per_node: u32) -> Self {
        let model_live_bytes = u64::from(model_bytes_per_node).saturating_mul(nodes);
        let bytes_per_node = if nodes == 0 {
            0.0
        } else {
            report.live_bytes as f64 / nodes as f64
        };
        let allocation_factor = if model_live_bytes == 0 {
            0.0
        } else {
            report.live_bytes as f64 / model_live_bytes as f64
        };
        Self {
            report,
            nodes,
            model_bytes_per_node,
            model_live_bytes,
            bytes_per_node,
            allocation_factor,
        }
    }
}

pub struct CountingAllocator<A> {
    inner: A,
    live_bytes: AtomicU64,
    peak_bytes: AtomicU64,
    alloc_calls: AtomicU64,
    free_calls: AtomicU64,
}

impl<A: GlobalAlloc> CountingAllocator<A> {
    #[must_use]
    pub const fn new(inner: A) -> Self {
        Self {
            inner,
            live_bytes: AtomicU64::new(0),
            peak_bytes: AtomicU64::new(0),
            alloc_calls: AtomicU64::new(0),
            free_calls: AtomicU64::new(0),
        }
    }

    pub fn reset(&self) {
        self.alloc_calls.store(0, Ordering::Relaxed);
        self.free_calls.store(0, Ordering::Relaxed);
        self.peak_bytes
            .store(self.live_bytes.load(Ordering::Relaxed), Ordering::Relaxed);
    }

    #[must_use]
    pub fn snapshot(&self) -> MemoryReport {
        MemoryReport {
            live_bytes: self.live_bytes.load(Ordering::Relaxed),
            peak_bytes: self.peak_bytes.load(Ordering::Relaxed),
            alloc_calls: self.alloc_calls.load(Ordering::Relaxed),
            free_calls: self.free_calls.load(Ordering::Relaxed),
        }
    }

    fn record_alloc(&self, bytes: u64) {
        self.alloc_calls.fetch_add(1, Ordering::Relaxed);
        let live = self.live_bytes.fetch_add(bytes, Ordering::Relaxed) + bytes;
        self.peak_bytes.fetch_max(live, Ordering::Relaxed);
    }

    fn record_free(&self, bytes: u64) {
        self.free_calls.fetch_add(1, Ordering::Relaxed);
        self.subtract_live(bytes);
    }

    fn record_shrink(&self, bytes: u64) {
        self.subtract_live(bytes);
    }

    fn subtract_live(&self, bytes: u64) {
        let mut live = self.live_bytes.load(Ordering::Relaxed);
        loop {
            let next = live.saturating_sub(bytes);
            match self.live_bytes.compare_exchange_weak(
                live,
                next,
                Ordering::Relaxed,
                Ordering::Relaxed,
            ) {
                Ok(_) => return,
                Err(current) => live = current,
            }
        }
    }
}

unsafe impl<A: GlobalAlloc> GlobalAlloc for CountingAllocator<A> {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let pointer = unsafe { self.inner.alloc(layout) };
        if !pointer.is_null() {
            self.record_alloc(layout.size() as u64);
        }
        pointer
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        self.record_free(layout.size() as u64);
        unsafe { self.inner.dealloc(pointer, layout) };
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        let pointer = unsafe { self.inner.alloc_zeroed(layout) };
        if !pointer.is_null() {
            self.record_alloc(layout.size() as u64);
        }
        pointer
    }

    unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let grown = new_size as u64;
        let previous = layout.size() as u64;
        let new_pointer = unsafe { self.inner.realloc(pointer, layout, new_size) };
        if !new_pointer.is_null() {
            self.alloc_calls.fetch_add(1, Ordering::Relaxed);
            if grown >= previous {
                let delta = grown - previous;
                let live = self.live_bytes.fetch_add(delta, Ordering::Relaxed) + delta;
                self.peak_bytes.fetch_max(live, Ordering::Relaxed);
            } else {
                self.record_shrink(previous - grown);
            }
        }
        new_pointer
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct TypeSize {
    pub name: &'static str,
    pub bytes: usize,
}

#[must_use]
pub fn type_sizes() -> Vec<TypeSize> {
    vec![
        TypeSize {
            name: "taffy::Cache",
            bytes: size_of::<taffy::Cache>(),
        },
        TypeSize {
            name: "taffy::Style",
            bytes: size_of::<taffy::Style>(),
        },
        TypeSize {
            name: "Style",
            bytes: size_of::<Style>(),
        },
        TypeSize {
            name: "PaintSpec",
            bytes: size_of::<PaintSpec>(),
        },
        TypeSize {
            name: "Node",
            bytes: size_of::<Node>(),
        },
        TypeSize {
            name: "TextContent",
            bytes: size_of::<TextContent>(),
        },
        TypeSize {
            name: "ShapedLine",
            bytes: size_of::<ShapedLine>(),
        },
        TypeSize {
            name: "PositionedGlyph",
            bytes: size_of::<PositionedGlyph>(),
        },
        TypeSize {
            name: "Primitive",
            bytes: size_of::<Primitive>(),
        },
        TypeSize {
            name: "GpuPrimitive",
            bytes: size_of::<GpuPrimitive>(),
        },
    ]
}

#[must_use]
pub fn text_slot_bytes(tree: &NodeTree, node: NodeId) -> Option<usize> {
    tree.text_slot(node).map(size_of_val)
}

#[cfg(test)]
mod tests {
    use std::alloc::{GlobalAlloc, Layout, System};

    use super::{CountingAllocator, MemoryFootprint, MemoryReport, text_slot_bytes, type_sizes};

    fn layout(size: usize) -> Layout {
        Layout::from_size_align(size, 8).expect("layout")
    }

    #[test]
    fn the_allocator_tracks_live_peak_and_calls() {
        let allocator = CountingAllocator::new(System);
        let block = layout(64);
        let first = unsafe { allocator.alloc(block) };
        assert!(!first.is_null());
        let report = allocator.snapshot();
        assert_eq!(report.live_bytes, 64);
        assert_eq!(report.peak_bytes, 64);
        assert_eq!(report.alloc_calls, 1);
        assert_eq!(report.free_calls, 0);

        let second = unsafe { allocator.alloc(block) };
        assert!(!second.is_null());
        let report = allocator.snapshot();
        assert_eq!(report.live_bytes, 128);
        assert_eq!(report.peak_bytes, 128);
        assert_eq!(report.alloc_calls, 2);

        unsafe { allocator.dealloc(first, block) };
        let report = allocator.snapshot();
        assert_eq!(report.live_bytes, 64);
        assert_eq!(report.peak_bytes, 128);
        assert_eq!(report.free_calls, 1);

        unsafe { allocator.dealloc(second, block) };
        assert_eq!(allocator.snapshot().live_bytes, 0);
        assert_eq!(allocator.snapshot().peak_bytes, 128);
    }

    #[test]
    fn zeroed_and_resized_blocks_adjust_live_bytes() {
        let allocator = CountingAllocator::new(System);
        let block = layout(64);
        let zeroed = unsafe { allocator.alloc_zeroed(block) };
        assert!(!zeroed.is_null());
        assert_eq!(allocator.snapshot().live_bytes, 64);

        let grown = unsafe { allocator.realloc(zeroed, block, 256) };
        assert!(!grown.is_null());
        let report = allocator.snapshot();
        assert_eq!(report.live_bytes, 256);
        assert_eq!(report.peak_bytes, 256);
        assert_eq!(report.alloc_calls, 2);

        let shrunk = unsafe { allocator.realloc(grown, layout(256), 32) };
        assert!(!shrunk.is_null());
        assert_eq!(allocator.snapshot().live_bytes, 32);
        assert_eq!(allocator.snapshot().peak_bytes, 256);

        unsafe { allocator.dealloc(shrunk, layout(32)) };
        assert_eq!(allocator.snapshot().live_bytes, 0);
    }

    #[test]
    fn a_free_without_a_matching_alloc_saturates_live_bytes_at_zero() {
        let allocator = CountingAllocator::new(System);
        allocator.record_free(64);
        allocator.record_shrink(32);
        let report = allocator.snapshot();
        assert_eq!(report.live_bytes, 0, "没有对应 alloc 的释放不得下溢");
        assert_eq!(report.peak_bytes, 0);
        assert_eq!(report.free_calls, 1);

        let block = layout(32);
        let counted = unsafe { allocator.alloc(block) };
        assert!(!counted.is_null());
        assert_eq!(allocator.snapshot().live_bytes, 32);
        unsafe { allocator.dealloc(counted, block) };
        let report = allocator.snapshot();
        assert_eq!(report.live_bytes, 0);
        assert_eq!(report.alloc_calls, 1);
        assert_eq!(report.free_calls, 2);
    }

    #[test]
    fn every_allocation_is_counted_without_a_switch() {
        let allocator = CountingAllocator::new(System);
        let block = layout(32);
        let first = unsafe { allocator.alloc(block) };
        let second = unsafe { allocator.alloc_zeroed(block) };
        assert!(!first.is_null() && !second.is_null());
        let report = allocator.snapshot();
        assert_eq!(report.live_bytes, 64);
        assert_eq!(report.alloc_calls, 2);
        unsafe { allocator.dealloc(first, block) };
        unsafe { allocator.dealloc(second, block) };
        let report = allocator.snapshot();
        assert_eq!(report.live_bytes, 0);
        assert_eq!(report.free_calls, 2);
    }

    #[test]
    fn reset_zeroes_calls_and_lowers_the_peak_to_live() {
        let allocator = CountingAllocator::new(System);
        let block = layout(64);
        let first = unsafe { allocator.alloc(block) };
        let second = unsafe { allocator.alloc(block) };
        unsafe { allocator.dealloc(first, block) };
        allocator.reset();

        let report = allocator.snapshot();
        assert_eq!(report.live_bytes, 64);
        assert_eq!(report.peak_bytes, 64);
        assert_eq!(report.alloc_calls, 0);
        assert_eq!(report.free_calls, 0);

        let third = unsafe { allocator.alloc(block) };
        let report = allocator.snapshot();
        assert_eq!(report.live_bytes, 128);
        assert_eq!(report.peak_bytes, 128);
        assert_eq!(report.alloc_calls, 1);

        unsafe { allocator.dealloc(second, block) };
        unsafe { allocator.dealloc(third, block) };
        assert_eq!(allocator.snapshot().live_bytes, 0);
    }

    #[test]
    fn a_delta_report_subtracts_the_baseline() {
        let baseline = MemoryReport {
            live_bytes: 1_000,
            peak_bytes: 1_000,
            alloc_calls: 4,
            free_calls: 1,
        };
        let later = MemoryReport {
            live_bytes: 3_500,
            peak_bytes: 4_200,
            alloc_calls: 11,
            free_calls: 5,
        };
        let delta = later.delta_from(baseline);
        assert_eq!(delta.live_bytes, 2_500);
        assert_eq!(delta.peak_bytes, 3_200);
        assert_eq!(delta.alloc_calls, 7);
        assert_eq!(delta.free_calls, 4);

        let regressed = baseline.delta_from(later);
        assert_eq!(regressed.live_bytes, 0);
        assert_eq!(regressed.alloc_calls, 0);
    }

    #[test]
    fn a_footprint_normalizes_bytes_per_node_and_the_model_ratio() {
        let report = MemoryReport {
            live_bytes: 1_048_576,
            peak_bytes: 2_097_152,
            alloc_calls: 10,
            free_calls: 2,
        };
        let footprint = MemoryFootprint::new(report, 1_000, 1_024);
        assert_eq!(footprint.nodes, 1_000);
        assert_eq!(footprint.model_live_bytes, 1_024_000);
        assert!((footprint.bytes_per_node - 1_048.576).abs() < 1e-9);
        assert!((footprint.allocation_factor - 1_048_576.0 / 1_024_000.0).abs() < 1e-12);
    }

    #[test]
    fn an_empty_footprint_has_no_ratios() {
        let footprint = MemoryFootprint::new(MemoryReport::default(), 0, 0);
        assert_eq!(footprint.bytes_per_node, 0.0);
        assert_eq!(footprint.model_live_bytes, 0);
        assert_eq!(footprint.allocation_factor, 0.0);
    }

    #[test]
    fn a_report_serializes_as_typed_fields() {
        let report = MemoryReport {
            live_bytes: 64,
            peak_bytes: 128,
            alloc_calls: 3,
            free_calls: 1,
        };
        let json = serde_json::to_value(report).expect("report serializes");
        assert_eq!(json["live_bytes"], 64);
        assert_eq!(json["peak_bytes"], 128);
        assert_eq!(json["alloc_calls"], 3);
        assert_eq!(json["free_calls"], 1);

        let footprint = MemoryFootprint::new(report, 2, 1_024);
        let json = serde_json::to_value(footprint).expect("footprint serializes");
        assert_eq!(json["nodes"], 2);
        assert_eq!(json["model_bytes_per_node"], 1_024);
        assert_eq!(json["model_live_bytes"], 2_048);
        assert_eq!(json["bytes_per_node"], 32.0);
        assert_eq!(json["f"], 64.0 / 2_048.0);
        assert_eq!(json["report"]["live_bytes"], 64);
    }

    #[test]
    fn the_type_table_lists_positive_sizes_for_live_types() {
        let sizes = type_sizes();
        assert!(sizes.iter().all(|entry| entry.bytes > 0));
        let names: Vec<&str> = sizes.iter().map(|entry| entry.name).collect();
        for expected in [
            "taffy::Cache",
            "taffy::Style",
            "Style",
            "PaintSpec",
            "Node",
            "TextContent",
            "ShapedLine",
            "PositionedGlyph",
            "Primitive",
            "GpuPrimitive",
        ] {
            assert!(names.contains(&expected), "missing {expected}");
        }
    }

    #[test]
    fn a_node_without_a_text_slot_reports_no_size() {
        let tree = crate::node::tree::NodeTree::new();
        assert!(text_slot_bytes(&tree, tree.root()).is_none());
    }
}
