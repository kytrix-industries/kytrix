use smol_str::SmolStr;
use thiserror::Error;

#[derive(Clone, Debug, Error, PartialEq, Eq)]
#[error("clipboard error: {0}")]
pub struct ClipboardError(pub SmolStr);
