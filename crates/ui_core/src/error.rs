use smol_str::SmolStr;
use thiserror::Error;

#[derive(Clone, Debug, Error, PartialEq, Eq)]
pub enum NodeError {
    #[error("stale or unknown node handle")]
    StaleNode,
    #[error("node belongs to a different window")]
    WindowMismatch,
    #[error("cannot attach child to leaf node")]
    LeafParent,
    #[error("parentage cycle rejected")]
    Cycle,
    #[error("invalid window handle")]
    InvalidWindow,
    #[error("window capacity exhausted")]
    WindowLimitReached,
}

#[derive(Clone, Debug, Error, PartialEq, Eq)]
pub enum LayoutError {
    #[error("layout computation failed: {0}")]
    Compute(SmolStr),
}

#[derive(Clone, Debug, Error, PartialEq, Eq)]
pub enum TextError {
    #[error("glyph atlas exhausted")]
    AtlasExhausted,
    #[error("font rasterization failed: {0}")]
    Raster(SmolStr),
    #[error("invalid editable text specification: {0}")]
    InvalidEdit(SmolStr),
}

#[derive(Clone, Debug, Error, PartialEq, Eq)]
pub enum ResourceError {
    #[error("resource memory budget exceeded")]
    BudgetExceeded,
    #[error("image decode failed: {0}")]
    Decode(SmolStr),
    #[error("svg parse failed: {0}")]
    Svg(SmolStr),
    #[error("resource not found")]
    NotFound,
}

#[derive(Clone, Debug, Error, PartialEq, Eq)]
pub enum RenderError {
    #[error("no compatible GPU adapter found")]
    NoAdapter,
    #[error("GPU device initialization failed: {0}")]
    DeviceInit(SmolStr),
    #[error("GPU device lost: {0}")]
    DeviceLost(SmolStr),
    #[error("surface configuration failed: {0}")]
    Surface(SmolStr),
    #[error("readback failed: {0}")]
    Readback(SmolStr),
}

#[derive(Clone, Debug, Error, PartialEq, Eq)]
pub enum PlatformError {
    #[error("platform initialization failed: {0}")]
    Init(SmolStr),
    #[error("window creation failed: {0}")]
    WindowCreate(SmolStr),
    #[error("clipboard error: {0}")]
    Clipboard(SmolStr),
    #[error("accessibility error: {0}")]
    A11y(SmolStr),
    #[error("event loop failed: {0}")]
    EventLoop(SmolStr),
}

#[derive(Clone, Debug, Error, PartialEq, Eq)]
pub enum HeadlessError {
    #[error("png encode failed: {0}")]
    Png(SmolStr),
    #[error("headless assertion failed: {0}")]
    Assertion(SmolStr),
}

#[derive(Clone, Debug, Error, PartialEq, Eq)]
pub enum EngineError {
    #[error(transparent)]
    Node(#[from] NodeError),
    #[error(transparent)]
    Layout(Box<LayoutError>),
    #[error(transparent)]
    Text(Box<TextError>),
    #[error(transparent)]
    Resource(Box<ResourceError>),
    #[error(transparent)]
    Render(Box<RenderError>),
    #[error(transparent)]
    Platform(Box<PlatformError>),
    #[error(transparent)]
    Headless(Box<HeadlessError>),
}

impl From<LayoutError> for EngineError {
    fn from(value: LayoutError) -> Self {
        Self::Layout(Box::new(value))
    }
}

impl From<TextError> for EngineError {
    fn from(value: TextError) -> Self {
        Self::Text(Box::new(value))
    }
}

impl From<ResourceError> for EngineError {
    fn from(value: ResourceError) -> Self {
        Self::Resource(Box::new(value))
    }
}

impl From<RenderError> for EngineError {
    fn from(value: RenderError) -> Self {
        Self::Render(Box::new(value))
    }
}

impl From<PlatformError> for EngineError {
    fn from(value: PlatformError) -> Self {
        Self::Platform(Box::new(value))
    }
}

impl From<HeadlessError> for EngineError {
    fn from(value: HeadlessError) -> Self {
        Self::Headless(Box::new(value))
    }
}
