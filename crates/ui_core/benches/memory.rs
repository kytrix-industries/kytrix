#[cfg(feature = "test-support")]
compile_error!("memory bench 不得带 test-support");

#[cfg(not(feature = "perf-probe"))]
compile_error!("memory bench 需要 --features perf-probe");

mod inv;

use std::alloc::System;

use serde::Serialize;
use smol_str::SmolStr;
use ui_core::{
    app::App,
    math::{LogicalSize, px},
    node::{builder::NodeBuilder, id::NodeId, tree::NodeTree},
    perf::memory::{CountingAllocator, MemoryReport, TypeSize, text_slot_bytes, type_sizes},
    text::TextStylePatch,
    window::WindowOptions,
};

const VIEWPORT: LogicalSize = LogicalSize::new(px(1280.0), px(960.0));
const FRAMES: usize = 3;
const CONTAINER_MODEL_BYTES_PER_NODE: u32 = 657;
const BOX_MODEL_BYTES_PER_NODE: u32 = 1_168;
const MIXED_MODEL_BYTES_PER_NODE: u32 = 1_492;
const TEXT_MODEL_BYTES_PER_NODE: u32 = MIXED_MODEL_BYTES_PER_NODE;
const NODES_BASIS: &str =
    "NodeTree::len() 含 root：10k 夹具实测 nodes=10002（root + 窗口固定节点 + 夹具 10k）";
const BUILD_ALLOC_BASIS: &str =
    "reset 后紧接 mount 的分配调用数（不含 App/runtime/window 创建），与 build 计时同窗口";
const RETAINED_BASIS: &str = "drop(App/runtime) 后仍驻留的字节：计数全局分配器所见的进程级池（tokio 线程池/字体图集/系统分配器保留），不是单场景 resident";
const MODEL_RATIO_BASIS: &str = "model_ratio = live_bytes / (model_bytes_per_node × nodes)：P0 只作观测比值，不是设计 §3.1.7 的分配因子 f";
const ALLOCATION_FACTOR_ABSENT: &str = "allocation_factor 恒 null：设计 f 的分母是 P3a 的 NodeHot/NodeCold 分摊模型，P0 尚未实现，不拿现实现冒充";
const UNAVAILABLE_TYPES: [&str; 8] = [
    "NodeHot",
    "NodeCold",
    "NodeAux",
    "Chunk",
    "RenderSlot",
    "ComputedStyle",
    "LayoutKey",
    "EffectNode",
];

#[global_allocator]
static ALLOCATOR: CountingAllocator<System> = CountingAllocator::new(System);

#[derive(Clone, Copy)]
enum InvFixture {
    Containers10k,
    Boxes10k,
    Mixed10k,
    Mixed50k,
    Containers1k,
    Containers5k,
    Text1kRepeat,
    Text5kRepeat,
    Text1kUnique,
    Text5kUnique,
}

struct Scenario {
    name: &'static str,
    fixture: InvFixture,
    model_bytes_per_node: u32,
}

const CORE_SCENARIOS: [Scenario; 4] = [
    Scenario {
        name: "containers_10k",
        fixture: InvFixture::Containers10k,
        model_bytes_per_node: CONTAINER_MODEL_BYTES_PER_NODE,
    },
    Scenario {
        name: "boxes_10k",
        fixture: InvFixture::Boxes10k,
        model_bytes_per_node: BOX_MODEL_BYTES_PER_NODE,
    },
    Scenario {
        name: "mixed_10k",
        fixture: InvFixture::Mixed10k,
        model_bytes_per_node: MIXED_MODEL_BYTES_PER_NODE,
    },
    Scenario {
        name: "mixed_50k",
        fixture: InvFixture::Mixed50k,
        model_bytes_per_node: MIXED_MODEL_BYTES_PER_NODE,
    },
];

const TEXT_SCENARIOS: [Scenario; 6] = [
    Scenario {
        name: "containers_1k",
        fixture: InvFixture::Containers1k,
        model_bytes_per_node: CONTAINER_MODEL_BYTES_PER_NODE,
    },
    Scenario {
        name: "containers_5k",
        fixture: InvFixture::Containers5k,
        model_bytes_per_node: CONTAINER_MODEL_BYTES_PER_NODE,
    },
    Scenario {
        name: "text_1k_repeat",
        fixture: InvFixture::Text1kRepeat,
        model_bytes_per_node: TEXT_MODEL_BYTES_PER_NODE,
    },
    Scenario {
        name: "text_5k_repeat",
        fixture: InvFixture::Text5kRepeat,
        model_bytes_per_node: TEXT_MODEL_BYTES_PER_NODE,
    },
    Scenario {
        name: "text_1k_unique",
        fixture: InvFixture::Text1kUnique,
        model_bytes_per_node: TEXT_MODEL_BYTES_PER_NODE,
    },
    Scenario {
        name: "text_5k_unique",
        fixture: InvFixture::Text5kUnique,
        model_bytes_per_node: TEXT_MODEL_BYTES_PER_NODE,
    },
];

const SETTLE_SCENARIO: Scenario = Scenario {
    name: "settle",
    fixture: InvFixture::Containers1k,
    model_bytes_per_node: CONTAINER_MODEL_BYTES_PER_NODE,
};

const TEXT_PAIRS: [(&str, &str, u64); 4] = [
    ("text_1k_repeat", "containers_1k", 1_000),
    ("text_5k_repeat", "containers_5k", 5_000),
    ("text_1k_unique", "containers_1k", 1_000),
    ("text_5k_unique", "containers_5k", 5_000),
];

#[derive(Serialize)]
struct ScenarioReport {
    scenario: &'static str,
    nodes: u64,
    nodes_basis: &'static str,
    model_bytes_per_node: u32,
    model_live_bytes: u64,
    live_bytes: u64,
    peak_bytes: u64,
    alloc_calls: u64,
    free_calls: u64,
    bytes_per_node: f64,
    model_ratio: f64,
    allocation_factor: Option<f64>,
    build_alloc_calls: u64,
    build_alloc_basis: &'static str,
    retained_bytes: u64,
    retained_basis: &'static str,
    atlas_capacity_bytes: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    text_nodes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    text_bytes_per_node: Option<f64>,
}

#[derive(Serialize)]
struct BenchReport {
    profile: &'static str,
    text_slot_bytes: Option<u64>,
    notes: Vec<&'static str>,
    scenarios: Vec<ScenarioReport>,
    size_of: Vec<TypeSize>,
    size_of_unavailable: Vec<&'static str>,
}

fn main() {
    let mut scenarios = Vec::with_capacity(CORE_SCENARIOS.len() + TEXT_SCENARIOS.len());
    let mut text_slot = None;
    for scenario in CORE_SCENARIOS.iter().chain(TEXT_SCENARIOS.iter()) {
        if scenario.name == TEXT_SCENARIOS[0].name {
            let _ = measure(&SETTLE_SCENARIO);
        }
        let (report, slot) = measure(scenario);
        if text_slot.is_none() {
            text_slot = slot;
        }
        scenarios.push(report);
    }
    annotate_text_bytes(&mut scenarios);
    let text_slot_bytes = text_slot.map(|bytes| u64::try_from(bytes).unwrap_or(u64::MAX));
    let mut size_of = type_sizes();
    if let Some(bytes) = text_slot {
        size_of.push(TypeSize {
            name: "TextSlot",
            bytes,
        });
        size_of.sort_unstable_by_key(|entry| entry.name);
    }
    let report = BenchReport {
        profile: if cfg!(debug_assertions) {
            "debug"
        } else {
            "release"
        },
        text_slot_bytes,
        notes: vec![
            MODEL_RATIO_BASIS,
            ALLOCATION_FACTOR_ABSENT,
            "model_bytes_per_node 是 P0 采样的 bare 模型（容器 657 / box 1168 / mixed 1492 B/node），P3a 定稿后按真实 NodeHot/NodeCold 分摊替换；在那之前 model_ratio 只做纵向自比，不做绝对门禁",
            "live/peak 是计数全局分配器相对「runtime 创建前」的增量：含 App/window/mount/3 帧，不是单棵树裸内存",
            "peak 是进程级高水位相对基线，delta 只做观测，不作门禁",
            "text_bytes_per_node = (text_N 的 live_bytes - containers_N 的 live_bytes - 该帧字形图集 capacity_bytes) / N，N=1000/5000：减容器夹具抵消 App/window/root 固定成本，减图集抵消共享纹理；字体库在 scenario 基线前已加载，不计入；repeat 文本共享布局（设计 §4.4 P2a 的「TextSlot + 每节点文本对象」口径，不含 32 MiB 缓存预算），unique 文本每节点自带布局，只作观测",
        ],
        scenarios,
        size_of,
        size_of_unavailable: UNAVAILABLE_TYPES.to_vec(),
    };
    println!(
        "MEMORY {}",
        serde_json::to_string(&report).expect("bench report serializes")
    );
}

fn annotate_text_bytes(scenarios: &mut [ScenarioReport]) {
    for (text_name, container_name, count) in TEXT_PAIRS {
        let Some(text) = scenarios.iter().find(|report| report.scenario == text_name) else {
            continue;
        };
        let Some(container) = scenarios
            .iter()
            .find(|report| report.scenario == container_name)
        else {
            continue;
        };
        let text_bytes = text
            .live_bytes
            .saturating_sub(container.live_bytes)
            .saturating_sub(text.atlas_capacity_bytes)
            .saturating_sub(container.atlas_capacity_bytes);
        let per_node = text_bytes as f64 / count as f64;
        if let Some(report) = scenarios
            .iter_mut()
            .find(|report| report.scenario == text_name)
        {
            report.text_nodes = Some(count);
            report.text_bytes_per_node = Some(per_node);
        }
    }
}

fn measure(scenario: &Scenario) -> (ScenarioReport, Option<usize>) {
    ALLOCATOR.reset();
    let process_baseline = ALLOCATOR.snapshot();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("bench runtime");
    let mut app = App::new(runtime.handle().clone());
    let window = app.create_window(WindowOptions {
        title: SmolStr::new_static("memory bench"),
        size: VIEWPORT,
        ..WindowOptions::default()
    });
    let mount_baseline = ALLOCATOR.snapshot();
    let root = app.window(window).expect("window exists").tree().root();
    let first_text = {
        let tree = app.window_mut(window).expect("window exists").tree_mut();
        mount(tree, root, scenario.fixture)
    };
    let build_alloc_calls = ALLOCATOR
        .snapshot()
        .alloc_calls
        .saturating_sub(mount_baseline.alloc_calls);
    for frame in 0..FRAMES {
        if frame + 1 == FRAMES {
            ui_core::perf::probe::request_atlas_snapshot();
        }
        app.frame(window)
            .expect("window exists")
            .expect("frame runs");
    }
    let atlas_capacity_bytes = app
        .window(window)
        .and_then(ui_core::window::Window::frame_profile)
        .and_then(|profile| profile.atlas)
        .map_or(0, |atlas| {
            u64::try_from(
                atlas
                    .glyph
                    .capacity_bytes
                    .saturating_add(atlas.color.capacity_bytes),
            )
            .unwrap_or(u64::MAX)
        });
    let tree = app.window(window).expect("window exists").tree();
    let nodes = u64::try_from(tree.len()).unwrap_or(u64::MAX);
    let text_slot = first_text.and_then(|node| text_slot_bytes(tree, node));
    let report = ALLOCATOR.snapshot().delta_from(process_baseline);
    drop(app);
    drop(runtime);
    let retained_bytes = ALLOCATOR
        .snapshot()
        .live_bytes
        .saturating_sub(process_baseline.live_bytes);
    (
        ScenarioReport {
            scenario: scenario.name,
            nodes,
            nodes_basis: NODES_BASIS,
            model_bytes_per_node: scenario.model_bytes_per_node,
            model_live_bytes: model_live_bytes(nodes, scenario.model_bytes_per_node),
            live_bytes: report.live_bytes,
            peak_bytes: report.peak_bytes,
            alloc_calls: report.alloc_calls,
            free_calls: report.free_calls,
            bytes_per_node: per_node(report.live_bytes, nodes),
            model_ratio: model_ratio(&report, nodes, scenario.model_bytes_per_node),
            allocation_factor: None,
            build_alloc_calls,
            build_alloc_basis: BUILD_ALLOC_BASIS,
            retained_bytes,
            retained_basis: RETAINED_BASIS,
            atlas_capacity_bytes,
            text_nodes: None,
            text_bytes_per_node: None,
        },
        text_slot,
    )
}

fn model_live_bytes(nodes: u64, model_bytes_per_node: u32) -> u64 {
    u64::from(model_bytes_per_node).saturating_mul(nodes)
}

fn per_node(live_bytes: u64, nodes: u64) -> f64 {
    if nodes == 0 {
        0.0
    } else {
        live_bytes as f64 / nodes as f64
    }
}

fn model_ratio(report: &MemoryReport, nodes: u64, model_bytes_per_node: u32) -> f64 {
    let model = model_live_bytes(nodes, model_bytes_per_node);
    if model == 0 {
        0.0
    } else {
        report.live_bytes as f64 / model as f64
    }
}

fn mount(tree: &mut NodeTree, root: NodeId, fixture: InvFixture) -> Option<NodeId> {
    match fixture {
        InvFixture::Containers10k => {
            inv::fixtures::mount_containers_10k(tree, root);
            None
        }
        InvFixture::Boxes10k => {
            inv::fixtures::mount_boxes_10k(tree, root);
            None
        }
        InvFixture::Mixed10k => inv::fixtures::mount_mixed_10k(tree, root),
        InvFixture::Mixed50k => inv::fixtures::mount_mixed_50k(tree, root),
        InvFixture::Containers1k => {
            mount_plain_cells(tree, root, 1_000);
            None
        }
        InvFixture::Containers5k => {
            mount_plain_cells(tree, root, 5_000);
            None
        }
        InvFixture::Text1kRepeat => Some(mount_repeat_text(tree, root, 1_000)),
        InvFixture::Text5kRepeat => Some(mount_repeat_text(tree, root, 5_000)),
        InvFixture::Text1kUnique => Some(mount_unique_text(tree, root, 1_000)),
        InvFixture::Text5kUnique => Some(mount_unique_text(tree, root, 5_000)),
    }
}

fn mount_plain_cells(tree: &mut NodeTree, root: NodeId, count: usize) {
    for index in 0..count {
        NodeBuilder::boxed()
            .layout_override(inv::fixtures::cell(index))
            .build(tree, root)
            .expect("plain cell mounts");
    }
}

fn mount_repeat_text(tree: &mut NodeTree, root: NodeId, count: usize) -> NodeId {
    let mut first = None;
    for index in 0..count {
        let node = NodeBuilder::text(
            SmolStr::new_static("Kytrix benchmark 0123"),
            TextStylePatch::new(px(13.0)),
        )
        .layout_override(inv::fixtures::cell(index))
        .build(tree, root)
        .expect("repeat text mounts");
        if first.is_none() {
            first = Some(node);
        }
    }
    first.expect("text fixture mounts at least one node")
}

fn mount_unique_text(tree: &mut NodeTree, root: NodeId, count: usize) -> NodeId {
    let mut first = None;
    for index in 0..count {
        let content = SmolStr::from(format!("Kytrix benchmark {index:04}"));
        let node = NodeBuilder::text(content, TextStylePatch::new(px(13.0)))
            .layout_override(inv::fixtures::cell(index))
            .build(tree, root)
            .expect("unique text mounts");
        if first.is_none() {
            first = Some(node);
        }
    }
    first.expect("text fixture mounts at least one node")
}
