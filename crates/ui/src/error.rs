use platform_clipboard::error::ClipboardError;
use platform_desktop_window::error::WindowError;
use smol_str::SmolStr;
use thiserror::Error;

pub type RenderError = platform_desktop_render::error::RenderError;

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

err_enum!(PlatformError {
    Init(SmolStr) => "platform initialization failed: {0}",
    WindowCreate(SmolStr) => "window creation failed: {0}",
    Clipboard(SmolStr) => "clipboard error: {0}",
});

impl From<ClipboardError> for PlatformError {
    fn from(err: ClipboardError) -> Self {
        Self::Clipboard(err.0)
    }
}

impl From<WindowError> for PlatformError {
    fn from(err: WindowError) -> Self {
        match err {
            WindowError::Init(msg) => Self::Init(msg),
            WindowError::WindowCreate(msg) => Self::WindowCreate(msg),
        }
    }
}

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
