use smol_str::SmolStr;
use thiserror::Error;

#[derive(Clone, Debug, Error, PartialEq, Eq)]
pub enum WindowError {
    #[error("platform initialization failed: {0}")]
    Init(SmolStr),
    #[error("window creation failed: {0}")]
    WindowCreate(SmolStr),
}
