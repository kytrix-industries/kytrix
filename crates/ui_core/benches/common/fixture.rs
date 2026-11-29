use std::hint::black_box;

use smol_str::SmolStr;
use ui_core::{
    app::App,
    math::{LogicalRect, LogicalSize, px},
    node::{builder::NodeBuilder, id::NodeId, tree::NodeTree},
    paint::{color::Color, style::PaintSpec},
    window::{WindowId, WindowOptions},
};

pub const VIEWPORT: LogicalSize = LogicalSize::new(px(800.0), px(600.0));

pub fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("bench runtime")
}

pub struct Fixture {
    pub app: App,
    pub window: WindowId,
}

impl Fixture {
    pub fn new(handle: &tokio::runtime::Handle, size: LogicalSize) -> Self {
        let mut app = App::new(handle.clone());
        let window = app.create_window(WindowOptions {
            title: SmolStr::new_static("bench"),
            size,
            ..WindowOptions::default()
        });
        Self { app, window }
    }

    pub fn root(&self) -> NodeId {
        self.app.window(self.window).expect("window").tree().root()
    }

    pub fn tree_mut(&mut self) -> &mut NodeTree {
        self.app.window_mut(self.window).expect("window").tree_mut()
    }

    pub fn frame(&mut self) {
        black_box(self.app.frame(self.window));
    }

    pub fn frames(&mut self, count: usize) {
        for _ in 0..count {
            self.frame();
        }
    }

    pub fn tag_bulk(&mut self) {
        #[cfg(feature = "perf-probe")]
        self.app
            .window_mut(self.window)
            .expect("window")
            .tag_next_frame_class(ui_core::perf::profile::FrameClass::Bulk);
    }
}

pub fn mount_boxes(fixture: &mut Fixture, count: usize) -> Vec<NodeId> {
    let root = fixture.root();
    mount_boxes_in(
        fixture,
        root,
        count,
        Color::from_rgba8([0x00, 0x91, 0xFF, 0xFF]),
    )
}

pub fn mount_boxes_in(
    fixture: &mut Fixture,
    parent: NodeId,
    count: usize,
    color: Color,
) -> Vec<NodeId> {
    let tree = fixture.tree_mut();
    let mut nodes = Vec::with_capacity(count);
    for index in 0..count {
        let x = (index % 8) as f32 * 96.0;
        let y = (index / 8) as f32 * 32.0;
        nodes.push(
            NodeBuilder::boxed()
                .layout_override(LogicalRect::new(px(x), px(y), px(90.0), px(28.0)))
                .paint(PaintSpec {
                    background: color,
                    corner_radius: [px(4.0); 4],
                    ..PaintSpec::default()
                })
                .build(tree, parent)
                .expect("bench box"),
        );
    }
    nodes
}
