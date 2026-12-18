use smol_str::SmolStr;
use thiserror::Error;

#[derive(Clone, Debug, Error, Eq, PartialEq)]
pub enum ProcessError {
    #[error("automatic installation is not supported on this platform")]
    UnsupportedPlatform,
    #[error("unable to locate current executable path")]
    ExecutablePath,
    #[error("disallowed external url")]
    InvalidUrl,
    #[error("process execution failed: {0}")]
    Execution(SmolStr),
}
