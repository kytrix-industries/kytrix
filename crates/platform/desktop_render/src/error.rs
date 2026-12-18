use smol_str::SmolStr;
use thiserror::Error;

#[derive(Clone, Debug, Error, PartialEq, Eq)]
pub enum RenderError {
    #[error("no compatible GPU adapter found")]
    NoAdapter,
    #[error("GPU device initialization failed: {0}")]
    DeviceInit(SmolStr),
    #[error("surface configuration failed: {0}")]
    Surface(SmolStr),
    #[error("readback failed: {0}")]
    Readback(SmolStr),
}
