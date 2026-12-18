use smol_str::SmolStr;
use thiserror::Error;
use zeroize::Zeroizing;

#[derive(Clone, Debug, Error, Eq, PartialEq)]
pub enum KeyringError {
    #[error("credential store unavailable: {0}")]
    Unavailable(SmolStr),
    #[error("credential store i/o error: {0}")]
    Io(SmolStr),
}

pub fn map_keyring_error(err: keyring::Error) -> KeyringError {
    match err {
        keyring::Error::NoStorageAccess(source) => {
            KeyringError::Unavailable(SmolStr::new(source.to_string()))
        }
        keyring::Error::NoDefaultStore => {
            KeyringError::Unavailable(SmolStr::new_static("no default credential store"))
        }
        other => KeyringError::Io(SmolStr::new(other.to_string())),
    }
}

pub fn map_get_result(
    result: keyring::Result<String>,
) -> Result<Option<Zeroizing<String>>, KeyringError> {
    match result {
        Ok(secret) => Ok(Some(Zeroizing::new(secret))),
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(err) => Err(map_keyring_error(err)),
    }
}

pub fn map_delete_result(result: keyring::Result<()>) -> Result<(), KeyringError> {
    match result {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(err) => Err(map_keyring_error(err)),
    }
}
