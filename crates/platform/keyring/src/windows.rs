use zeroize::Zeroizing;

use crate::{
    api::Keyring,
    error::{KeyringError, map_delete_result, map_get_result, map_keyring_error},
};

#[derive(Clone, Copy, Debug, Default)]
pub struct WindowsKeyring;

impl Keyring for WindowsKeyring {
    fn get(&self, service: &str, account: &str) -> Result<Option<Zeroizing<String>>, KeyringError> {
        let entry = keyring::Entry::new(service, account).map_err(map_keyring_error)?;
        map_get_result(entry.get_password())
    }

    fn set(
        &self,
        service: &str,
        account: &str,
        secret: Zeroizing<String>,
    ) -> Result<(), KeyringError> {
        let entry = keyring::Entry::new(service, account).map_err(map_keyring_error)?;
        entry
            .set_password(secret.as_str())
            .map_err(map_keyring_error)
    }

    fn delete(&self, service: &str, account: &str) -> Result<(), KeyringError> {
        let entry = keyring::Entry::new(service, account).map_err(map_keyring_error)?;
        map_delete_result(entry.delete_credential())
    }
}
