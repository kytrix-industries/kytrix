use smol_str::SmolStr;
use thiserror::Error;

macro_rules! err_enum {
    ($name:ident { $($v:ident $(($t:ty))? => $msg:literal),* $(,)? }) => {
        #[derive(Clone, Debug, Error, PartialEq, Eq)]
        pub enum $name {
            $(#[error($msg)] $v $(($t))?,)*
        }
    };
}

err_enum!(NodeError {
    StaleNode => "stale or unknown node handle",
    WindowMismatch => "node belongs to a different window",
    LeafParent => "cannot attach child to leaf node",
    Cycle => "parentage cycle rejected",
});

err_enum!(ResourceError {
    Decode(SmolStr) => "image decode failed: {0}",
    Svg(SmolStr) => "svg parse failed: {0}",
});

err_enum!(RenderError {
    NoAdapter => "no compatible GPU adapter found",
    DeviceInit(SmolStr) => "GPU device initialization failed: {0}",
    Surface(SmolStr) => "surface configuration failed: {0}",
    Readback(SmolStr) => "readback failed: {0}",
});

err_enum!(PlatformError {
    Init(SmolStr) => "platform initialization failed: {0}",
    WindowCreate(SmolStr) => "window creation failed: {0}",
    Clipboard(SmolStr) => "clipboard error: {0}",
});

#[derive(Clone, Debug, Error, PartialEq, Eq)]
pub enum EngineError {
    #[error(transparent)]
    Node(#[from] NodeError),
    #[error(transparent)]
    Resource(#[from] ResourceError),
    #[error(transparent)]
    Render(#[from] RenderError),
    #[error(transparent)]
    Platform(#[from] PlatformError),
}
