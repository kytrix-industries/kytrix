use zeroize::Zeroizing;

use crate::error::KeyringError;

pub trait Keyring: Send + Sync + 'static {
    fn get(&self, service: &str, account: &str) -> Result<Option<Zeroizing<String>>, KeyringError>;
    fn set(
        &self,
        service: &str,
        account: &str,
        secret: Zeroizing<String>,
    ) -> Result<(), KeyringError>;
    fn delete(&self, service: &str, account: &str) -> Result<(), KeyringError>;
}
