#[derive(Clone, Copy, Debug)]
pub struct MetalViewConfig {
    pub maximum_drawable_count: u32,
    pub framebuffer_only: bool,
    pub presents_with_transaction_on_resize: bool,
    pub modal_event_intercept: bool,
}

impl Default for MetalViewConfig {
    fn default() -> Self {
        Self {
            maximum_drawable_count: 3,
            framebuffer_only: true,
            presents_with_transaction_on_resize: true,
            modal_event_intercept: false,
        }
    }
}
